#!/usr/bin/env python3
"""Qualifies a native node on a disposable Mac: installation, executions, crashes, update, removal.

It changes system files, so it only runs where CAIRN_NATIVE_DISPOSABLE_HOST=1. The
manager is synthetic and local; every credential below is made up for this test.
"""
import base64
import hashlib
import http.client
import http.server
import importlib.util
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import uuid
import zipfile

REPOSITORY = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location('macos_host', REPOSITORY / 'deploy/nodes/macos-host.py')
host = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(host)
CODE = 'c' * 43
TOKEN = 't' * 43
STATE = host.ROOT / 'state'
DATA = host.ROOT / 'data'
ENGINES = ('codex', 'codex-code-mode-host', 'claude', 'opencode', 'node', 'gh', 'agy')


def sudo(*args, check=True, **options):
    result = subprocess.run(['sudo', '-n', *map(str, args)], capture_output=True, text=True, timeout=400, **options)
    if check and result.returncode:
        raise AssertionError(f'{args[:3]} failed ({result.returncode}):\n{result.stdout}\n{result.stderr}')
    return result


def eventually(check, message, timeout=60):
    deadline = time.monotonic() + timeout
    error = None
    while time.monotonic() < deadline:
        try:
            value = check()
            if value:
                return value
            error = None
        except (OSError, ValueError, KeyError, http.client.HTTPException) as failure:
            error = failure
        time.sleep(0.1)
    raise AssertionError(f'{message} ({timeout}s, {error!r})')


# --- Synthetic release -------------------------------------------------------------


def bundle(target, files, compress=zipfile.ZIP_DEFLATED, directory=False):
    entries = [dict(path=path, size=len(content), sha256=hashlib.sha256(content).hexdigest(), mode='0555')
               for path, content in files.items()]
    manifest = json.dumps(dict(version=1, os='macos', arch='arm64', files=entries))
    with zipfile.ZipFile(target, 'w', compress) as output:
        if directory:
            output.writestr('bin/', '')
        for path, content in files.items():
            output.writestr(path, content)
        output.writestr('manifest.json', manifest)


def engines():
    version = b'#!/bin/sh\necho 1.2.3\n'
    files = {'bin/' + name: version for name in ENGINES}
    provider = (REPOSITORY / 'scripts/tests/native_chat_fixture.py').read_bytes()
    # The fixture answers the chat protocol. Version checks come first.
    files['bin/codex'] = provider.replace(b'def main():\n', b"def main():\n    if sys.argv[1:] == ['--version']:\n        return print('codex-cli 1.2.3')\n", 1)
    return files


class Manager(http.server.BaseHTTPRequestHandler):
    """The manager endpoints that installation and updates use."""

    protocol_version = 'HTTP/1.1'

    def log_message(self, *_):
        pass

    def respond(self, status, body=b'{}'):
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        name = self.path.removeprefix('/internal/nodes/')
        if name not in ('native-host.py', 'macos-host.py'):
            return self.respond(404)
        return self.respond(200, (REPOSITORY / 'deploy/nodes' / name).read_bytes())

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get('Content-Length', 0))) or b'{}')
        state = self.server.state
        operation = self.path.removeprefix('/internal/nodes/')
        authorized = self.headers.get('Authorization') == 'Bearer ' + TOKEN or body.get('code') == CODE
        if not authorized:
            return self.respond(401)
        if operation == 'native-release':
            assert (body['os'], body['arch']) == ('macos', 'arm64'), body
            return self.respond(200, json.dumps(state['release']).encode())
        if operation == 'enroll':
            state['enrolled'] = body
            return self.respond(200, json.dumps(dict(nodeId=str(uuid.uuid4()), token=TOKEN)).encode())
        if operation == 'maintenance':
            state['maintenance'].append(body['action'])
            return self.respond(200, b'{"maintenance":"ready-to-update"}')
        if operation == 'poll':
            time.sleep(0.5)
            return self.respond(200, b'null')
        if operation == 'heartbeat':
            state['heartbeat'] = body
            return self.respond(503)
        for kind, path in state['artifacts'].items():
            if operation == f'native-{kind}/macos-arm64':
                return self.respond(200, path.read_bytes())
        return self.respond(404)


def release(artifacts, runtime):
    value = dict(version='0.0.0', os='macos', arch='arm64', nativeHostProtocol=host.node.NATIVE_HOST_PROTOCOL,
                 runtimeId=runtime)
    for kind, (digest, size, endpoint, _, _) in host.node.ARTIFACTS.items():
        content = artifacts[kind].read_bytes()
        value.update({digest: hashlib.sha256(content).hexdigest(), size: len(content),
                      endpoint: f'/internal/nodes/native-{kind}/macos-arm64'})
    return value


# --- Executions --------------------------------------------------------------------


def api(path, body=None, method='POST', raw=False, timeout=120):
    connection = host.node.UnixControllerConnection(STATE / 'controller.sock', timeout=timeout)
    try:
        token = (DATA / 'runner-secret').read_text().strip()
        connection.request(method, path, body=None if body is None else json.dumps(body).encode(),
                           headers={'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json'})
        response = connection.getresponse()
        payload = response.read()
        if response.status >= 400:
            raise ValueError(f'{method} {path}: {response.status} {payload[:500]!r}')
        return payload if raw else json.loads(payload or b'null')
    finally:
        connection.close()


class Node:
    def __init__(self, tools):
        self.tools = tools
        self.mode = None
        self.runtime = 'synthetic-1'

    def administrator(self):
        target = dict(mode='administrator', generation=str(uuid.uuid4()))
        assert api('/native-mode', target)['status'] == 'applied'
        self.mode = target

    def start(self, run, script, mode=None):
        attempt, turn = str(uuid.uuid4()), str(uuid.uuid4())
        stage = DATA / 'runs' / run
        for name in ('workspace', 'home/.codex', 'home/.claude', 'home/.agents/skills/frozen', 'output', 'chat-input'):
            (stage / name).mkdir(parents=True, mode=0o700, exist_ok=True)
        (stage / 'home/.agents/skills/frozen/SKILL.md').write_text('frozen skill')
        (stage / 'workspace/seed').write_text('initial project')
        # The volume holds the conversation at the path that the manager wrote.
        workspace = host.POOL / run / 'workspace'
        workload = 'workload-' + attempt
        path = self.tools() / 'bin' / workload
        path.parent.chmod(0o755)
        path.write_text('#!/bin/sh\nset -eux\n' + script)
        path.chmod(0o555)
        plan = dict(
            id=attempt, runId=run, turnId=turn, backend='native', runtimeId=self.runtime, nodeLeaseRequired=True,
            nativeMode=mode or self.mode, expires=None, cwd=str(workspace), projectRoot=str(workspace),
            guestDataRoot=str(host.VOLUME_ROOT), sandbox='yolo', resources=dict(cpu=1, memoryMiB=512, diskMiB=256),
            storage=dict(owner=run, policy=dict(reserveMiB=64, reservePercent=1)),
            chat=dict(provider='codex', runId=run, attemptId=attempt,
                      execution=dict(messageId=attempt, text='synthetic input', recovery=False), cwd=str(workspace),
                      inputDirectory='/run/cairn-chat', output=str(host.POOL / run / 'output/result.md'), model='fixture',
                      reasoning='low', sandbox='yolo', writableRoots=[str(workspace)],
                      instructions='Skills are in /home/node/.agents/skills.', args=['--fixture-workload', workload]),
            imports=[dict(source=str(stage / 'workspace'), target=str(workspace)),
                     dict(source=str(stage / 'home'), target='/home/node')])
        plans = DATA / 'runner-plans'
        plans.mkdir(mode=0o700, exist_ok=True)
        (plans / (attempt + '.json')).write_text(json.dumps(plan))
        api(f'/runs/{attempt}/lease', dict(remainingMs=120000))
        api(f'/runs/{attempt}')
        return attempt, turn

    def ready(self, run, attempt, name='ready'):
        marker = host.POOL / run / 'workspace' / name
        def check():
            if (STATE / (attempt + '.exit')).exists():
                raise AssertionError('The execution ended early:\n' + output(attempt))
            return marker.exists() and marker.read_text() == attempt
        return eventually(check, 'The execution did not become ready')


def output(attempt):
    text = b''
    log = STATE / (attempt + '.log')
    for record in log.read_text().splitlines() if log.exists() else []:
        try:
            text += base64.b64decode(json.loads(record).get('data') or '')
        except ValueError:
            continue
    return text.decode(errors='replace')[-6000:]


def growing(path):
    size = path.stat().st_size
    time.sleep(0.6)
    return path.stat().st_size > size


def finished(attempt, codes=(0, 143)):
    record = STATE / (attempt + '.exit')
    eventually(record.exists, 'The execution kept running')
    value = json.loads(record.read_text())
    code = value if isinstance(value, int) else value['StatusCode']
    assert code in codes, (value, output(attempt))


# Each daemon leaves the execution's session and process group. One of them is root's.
DAEMONS = '''
detach() { "$@" -c 'import os,sys,time
if os.fork(): os._exit(0)
os.setsid()
if os.fork(): os._exit(0)
while True:
    open(sys.argv[1], "a").write("x")
    time.sleep(0.1)' "$file" </dev/null >/dev/null 2>&1 & }
file=$PWD/own-daemon; detach /usr/bin/python3
file=$PWD/root-daemon; detach sudo -n /usr/bin/python3
while ! test -s own-daemon || ! test -s root-daemon; do sleep 0.1; done
'''


def daemons(run):
    return [host.POOL / run / 'workspace' / name for name in ('own-daemon', 'root-daemon')]


# --- Checks ------------------------------------------------------------------------


def check_first_turn(node, run):
    script = '''
test "$(id -u)" -ne 0
test "$PWD" = "%(root)s/workspace"
test "$HOME" = "%(root)s/home"
test "$(cat seed)" = "initial project"
test "$(cat "$HOME/.agents/skills/frozen/SKILL.md")" = "frozen skill"
test "$(command -v cairn)" != ""
test "$(command -v codex)" != ""
printf state > "$HOME/.claude/user-state"
mkdir -p "$HOME/.cache" && printf cached > "$HOME/.cache/entry"
case "$TMPDIR" in "%(root)s"/*) ;; *) exit 90;; esac
printf temporary > "$TMPDIR/file"
printf kept > persisted
# What test suites and package managers leave behind. The node is not root.
for parent in "$TMPDIR" "$HOME"; do
  mkdir -p "$parent/module/nested" "$parent/closed"
  printf source > "$parent/module/nested/file"
  chmod 555 "$parent/module/nested" "$parent/module"
  chmod 000 "$parent/closed"
done
sudo -n mkdir -m 700 "$TMPDIR/root-only"
sudo -n touch "$TMPDIR/root-only/file"
# Longer than the interval between two disk measurements.
sleep 3
''' % dict(root=host.POOL / run)
    attempt, turn = node.start(run, script)
    receipt = eventually(lambda: turn_receipt(attempt, turn), 'The turn did not finish')
    assert receipt['code'] == 0, output(attempt)
    api(f'/runs/{attempt}/environment', dict(operation='close', requestId=str(uuid.uuid4())))
    finished(attempt)


def turn_receipt(attempt, turn):
    if (STATE / (attempt + '.exit')).exists():
        return dict(code=-1)
    value = api(f'/runs/{attempt}/turn/{turn}', method='GET', timeout=25)
    return value if value.get('turnId') == turn else None


def long_script(extra=''):
    return ('test "$(cat persisted)" = kept\ntest "$(cat "$HOME/.claude/user-state")" = state\n' + DAEMONS + extra
            + 'basename "$0" | sed s/workload-// | tr -d "\\n" > ready\nsleep 600\n')


def check_stop(node, run):
    attempt, _ = node.start(run, long_script())
    node.ready(run, attempt)
    files = daemons(run)
    assert all(map(growing, files))
    health = api('/health', method='GET')
    print('health', json.dumps({key: health.get(key) for key in ('capabilities', 'usage', 'budget', 'pool')}), flush=True)
    api('/runs/' + attempt, method='DELETE')
    finished(attempt, codes=(137, 143))
    assert not any(map(growing, files)), 'A stopped execution left a process.'


def check_background_job(node, run):
    attempt, _ = node.start(run, long_script())
    node.ready(run, attempt)
    control = f'/runs/{attempt}/environment'
    started = api(control, dict(operation='start_job', requestId='job', name='job',
                                command='echo started > job-output; sleep 1; echo done >> job-output'))
    result = host.POOL / run / 'workspace/job-output'
    eventually(lambda: result.exists() and result.read_text() == 'started\ndone\n', 'The background job did not finish')
    assert started['jobId']
    api('/runs/' + attempt, method='DELETE')
    finished(attempt, codes=(137, 143))
    result.unlink()


def controller_pid():
    listed = sudo('launchctl', 'print', 'system/' + host.SERVICE).stdout
    supervisor = int(re.search(r'\bpid = (\d+)', listed).group(1))
    children = subprocess.run(['pgrep', '-P', str(supervisor)], capture_output=True, text=True).stdout.split()
    assert len(children) == 1, (listed, children)
    return int(children[0])


def check_crash(node, run):
    attempt, _ = node.start(run, long_script())
    node.ready(run, attempt)
    files = daemons(run)
    os.kill(controller_pid(), 9)
    eventually(lambda: not any(map(growing, files)), 'A crashed node left its execution running', timeout=90)
    eventually(lambda: api('/health', method='GET')['status'] == 'ok', 'launchd did not start the node again', timeout=90)
    # `CONTROLLER_INTERRUPTED`: the manager may resume this turn.
    finished(attempt, codes=(75,))


def check_simulator(node, run):
    """Agents use the owner's simulators from outside a graphical session."""
    attempt, turn = node.start(run, '''
printf 'print("compiled")' > hello.swift
xcrun swiftc hello.swift -o hello
test "$(./hello)" = compiled
runtime=$(xcrun simctl list runtimes | sed -n 's/^iOS .* - //p' | tail -1)
device=$(xcrun simctl create cairn-check "iPhone 16" "$runtime")
trap 'xcrun simctl delete "$device"' EXIT
xcrun simctl bootstatus "$device" -b
xcrun simctl io "$device" screenshot screen.png
test -s screen.png
''')

    def receipt():
        api(f'/runs/{attempt}/lease', dict(remainingMs=120000))
        return turn_receipt(attempt, turn)

    result = eventually(receipt, 'The simulator did not finish', timeout=480)
    assert result['code'] == 0, output(attempt)
    api(f'/runs/{attempt}/environment', dict(operation='close', requestId=str(uuid.uuid4())))
    finished(attempt)


def check_lease(node, run):
    attempt, _ = node.start(run, long_script())
    node.ready(run, attempt)
    api(f'/runs/{attempt}/lease', dict(remainingMs=3000))
    eventually(lambda: not any(map(growing, daemons(run))), 'An expired lease did not stop the execution', timeout=60)
    finished(attempt, codes=(70, 137, 143))


def check_disk_allowance(node, run):
    attempt, _ = node.start(run, long_script('dd if=/dev/zero of=large bs=1m count=400\n'))
    eventually((STATE / (attempt + '.exit')).exists, 'The execution exceeded its disk allowance without a stop', timeout=90)
    assert not any(map(growing, daemons(run)))
    (host.POOL / run / 'workspace/large').unlink()


def check_protected_refusal(node, run):
    protected = dict(mode='protected', generation=node.mode['generation'])
    try:
        node.start(run, 'true\n', mode=protected)
    except ValueError as error:
        assert '409' in str(error) or '503' in str(error), error
        return
    raise AssertionError('A protected execution started without isolation.')


def check_deletion(node, run):
    api(f'/disks/{run}/delete', dict(retirementId=str(uuid.uuid4())))
    assert not (host.POOL / run).exists(), 'The files of a deleted conversation remain.'


def check_privileges():
    """Nothing that the owner runs with sudo can be changed by agents."""
    for path in (host.SUPERVISOR, *host.SUPERVISOR.glob('*.py'), host.LOG.parent):
        status = path.lstat()
        assert status.st_uid == 0 and not status.st_mode & 0o022, path
    installed = host.SUPERVISOR / 'macos-host.py'
    refused = sudo('env', 'SUDO_USER=nobody', *host.PYTHON, installed, 'restart', check=False)
    assert refused.returncode != 0 and 'Run this command from that account' in refused.stderr, refused.stderr

    data = host.ROOT / 'data'
    moved = data.rename(host.ROOT / 'data-moved')
    try:
        data.symlink_to('/Library/LaunchDaemons')
        account = host.pwd.getpwuid(os.geteuid()).pw_name
        script = ('import importlib.util, pwd, sys; spec = importlib.util.spec_from_file_location("host", sys.argv[1]); '
                  'host = importlib.util.module_from_spec(spec); spec.loader.exec_module(host); '
                  'host.prepare_directories(pwd.getpwnam(sys.argv[2]))')
        refused = sudo(sys.executable, '-c', script, installed, account, check=False)
        assert refused.returncode != 0 and 'not a link' in refused.stderr, refused.stderr
        assert Path('/Library/LaunchDaemons').stat().st_uid == 0
    finally:
        data.unlink()
        moved.rename(data)


def check_update(node, manager):
    state = manager.state
    state['release'] = release(state['artifacts'], 'synthetic-2')
    node.runtime = 'synthetic-2'
    eventually(lambda: api('/health', method='GET')['runtimeId'] == 'synthetic-2', 'The node did not update', timeout=120)
    eventually(lambda: 'complete' in state['maintenance'], 'The update was not reported')


def check_headless(binary, work):
    """An account without a session still owns its executions."""
    name = 'cairnheadless'
    sudo('sysadminctl', '-addUser', name, '-password', '-', input='synthetic-' + uuid.uuid4().hex + '\n')
    label = 'dev.cairn.native.' + str(uuid.uuid4())
    probe = 'dev.cairn.headless-probe'
    directory = Path('/usr/local/var/cairn-headless')
    try:
        uid = int(subprocess.run(['id', '-u', name], capture_output=True, text=True, check=True).stdout)
        sudo('mkdir', '-p', directory)
        installed = directory / 'cairn'
        sudo('cp', binary, installed)
        job = work / 'job.plist'
        job.write_bytes(plistlib.dumps(dict(
            Label=label, ProgramArguments=[str(installed), 'native-attach', str(directory)], RunAtLoad=True,
            LimitLoadToSessionType=['Aqua', 'Background', 'LoginWindow', 'StandardIO', 'System'])))
        sudo('cp', job, directory / 'job.plist')
        sudo('chown', '-R', name, directory)
        daemon = work / (probe + '.plist')
        daemon.write_bytes(plistlib.dumps(dict(
            Label=probe, UserName=name, RunAtLoad=True, StandardErrorPath=str(directory / 'log'),
            StandardOutPath=str(directory / 'log'),
            ProgramArguments=[str(installed), 'native-launch', str(directory / 'job.plist'), str(directory / 'io.sock')])))
        sudo('cp', daemon, host.DAEMONS / daemon.name)
        sudo('launchctl', 'bootstrap', 'system', host.DAEMONS / daemon.name)
        try:
            eventually(lambda: sudo('cat', directory / 'coalition.json', check=False).returncode == 0,
                       'launchd did not run a job for an account without a session', timeout=40)
        except AssertionError:
            print(sudo('cat', directory / 'log', check=False).stdout, flush=True)
            print(sudo('launchctl', 'print', f'user/{uid}', check=False).stdout[:1500], flush=True)
            raise
    finally:
        sudo('launchctl', 'bootout', 'system/' + probe, check=False)
        sudo('rm', '-f', host.DAEMONS / (probe + '.plist'))
        sudo('rm', '-rf', directory)
        sudo('sysadminctl', '-deleteUser', name, check=False)


def main():
    if os.environ.get('CAIRN_NATIVE_DISPOSABLE_HOST') != '1' or os.geteuid() == 0:
        sys.exit('Run this on a disposable Mac, from an ordinary account with passwordless sudo.')
    binary = Path(sys.argv[1]).resolve(strict=True)
    work = Path(tempfile.mkdtemp(prefix='cairn-qualification-'))
    failures = []

    def check(name, action, *args):
        started = time.monotonic()
        try:
            action(*args)
            print(f'PASS {name} ({time.monotonic() - started:.1f}s)', flush=True)
            return True
        except Exception:
            failures.append(name)
            print(f'FAIL {name} ({time.monotonic() - started:.1f}s)\n{traceback.format_exc()}', flush=True)
            return False

    bundle(work / 'tools.zip', engines(), directory=True)
    bundle(work / 'browser.zip', {'mcp-server.mjs': b'// synthetic\n'})
    manager = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Manager)
    manager.daemon_threads = True
    artifacts = dict(binary=binary, tools=work / 'tools.zip', browser=work / 'browser.zip')
    manager.state = dict(artifacts=artifacts, release=release(artifacts, 'synthetic-1'), maintenance=[])
    threading.Thread(target=manager.serve_forever, daemon=True).start()
    origin = f'http://127.0.0.1:{manager.server_port}'
    installer = REPOSITORY / 'deploy/nodes/native-install.sh'

    def install():
        result = subprocess.run(['sudo', '-n', 'bash', str(installer), origin], input=CODE + '\n',
                                capture_output=True, text=True, timeout=400, start_new_session=True)
        print(result.stdout + result.stderr, flush=True)
        assert result.returncode == 0
        assert manager.state['enrolled']['capabilities']['os'] == 'macos'
        # The node accepts work only once its controller answers.
        eventually(lambda: api('/health', method='GET')['status'] == 'ok', 'The controller did not start', timeout=60)

    try:
        check('jobs of an account without a session', check_headless, binary, work)
        if check('installation', install):
            node = Node(lambda: (host.INSTALL / 'current').resolve() / 'tools')
            node.administrator()
            api('/node-budget', dict(limits=dict(diskMiB=8192, cpu=2, memoryMiB=2048), slots=2))
            run = str(uuid.uuid4())
            if check('a complete turn', check_first_turn, node, run):
                check('protected mode is refused', check_protected_refusal, node, str(uuid.uuid4()))
                check('a stop ends every process', check_stop, node, run)
                check('a background job', check_background_job, node, run)
                check('an expired lease', check_lease, node, run)
                check('a crashed node', check_crash, node, run)
                check('the disk allowance', check_disk_allowance, node, run)
                check('deletion of a conversation', check_deletion, node, run)
                check('a Swift program and an iOS simulator', check_simulator, node, str(uuid.uuid4()))
            check('files that root runs', check_privileges)
            check('an update', check_update, node, manager)
            check('a second installation', install)
    finally:
        if failures and host.LOG.exists():
            print('--- node log\n' + host.LOG.read_text(errors='replace')[-20000:], flush=True)

    def remove():
        print(sudo(*host.PYTHON, host.SUPERVISOR / 'macos-host.py', 'uninstall', '--delete-data').stdout, flush=True)
        assert not host.ROOT.exists() and not host.SUPERVISOR.exists() and not host.LOG.exists()
        assert not host.volumes()[1], 'The data volume remains.'

    check('removal', remove)
    if failures:
        sys.exit('Failed: ' + ', '.join(failures))
    print('PASS: native node on macOS')


if __name__ == '__main__':
    main()
