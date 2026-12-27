"""Real manager/runner container replacement and candidate retry through the supervisor CLI.

The registry seam maps approved references to locally built fixture images. Docker
Compose, mounts, image runtime metadata, health, leases and the beacon relay are
real. The runner serves readiness only: this test requires no KVM or agent login.
"""
import http.server
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
import uuid

REPO = Path(__file__).resolve().parents[1]
DOCKER = shutil.which('docker')
BASE = 'python:3.13-slim-trixie@sha256:3dd7cc108ec1493442514f5c2a871af6af0ec31d768ff6e378a93340c3b3db5f'


def command(args, timeout=180, expected_failure_phase=None, **kwargs):
    # The supervisor discards Docker's stderr. The fixture's Docker seam
    # records the real failed commands, with fixture secrets redacted.
    installation = kwargs.get('env', {}).get('CAIRN_INSTALLATION_ROOT')
    failures = Path(installation) / 'docker-failures.jsonl' if installation else None
    seen = failures.stat().st_size if failures and failures.exists() else 0
    try:
        output = subprocess.check_output(args, stderr=subprocess.PIPE, timeout=timeout, **kwargs)
    except subprocess.CalledProcessError as error:
        if expected_failure_phase:
            for line in error.stderr.splitlines():
                if not line.startswith(b'{'):
                    continue
                event = json.loads(line)
                if event.get('event') == 'installation_update_failed' and event.get('phase') == expected_failure_phase:
                    return

        details = [f'$ {shlex.join(map(str, args))}', f'exit {error.returncode}',
                   error.stderr.decode(errors='replace').rstrip()]

        if failures and failures.exists():
            with failures.open() as log:
                log.seek(seen)
                for record in map(json.loads, log):
                    details += [f'Docker command failed: $ {shlex.join(record["args"])}',
                                f'exit {record["exit"]}', record['stderr'].rstrip()]

        raise RuntimeError('Container fixture command failed:\n' + '\n'.join(details)) from error

    if expected_failure_phase:
        raise AssertionError(f'An unhealthy candidate must fail during {expected_failure_phase}')
    return output


def reserve_port(reservation):
    reservation.bind(('127.0.0.1', 0))
    return reservation.getsockname()[1]


def wait(check):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        try:
            value = check()
            if value:
                return value
        except (OSError, urllib.error.HTTPError):
            pass
        time.sleep(0.1)
    raise AssertionError('Container fixture did not become ready')


def main():
    database = os.environ['CAIRN_BEACON_TEST_DATABASE_URL']
    name = 'cairn-update-' + uuid.uuid4().hex[:12]
    images = []
    beacon = None
    messages = []
    cookie, csrf = '', ''

    def request(route, body=None):
        req = urllib.request.Request(origin + route, headers={
            'Content-Type': 'application/json', 'Origin': origin,
            'Cookie': cookie, 'X-CSRF-Token': csrf,
        }, data=None if body is None else json.dumps(body).encode())
        with urllib.request.urlopen(req, timeout=10) as response:
            return json.load(response), response.headers

    class Mailbox(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            messages.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{}')

        def log_message(self, *_):
            pass

    mailbox = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Mailbox)
    threading.Thread(target=mailbox.serve_forever, daemon=True).start()
    with (
        tempfile.TemporaryDirectory(prefix=name) as directory,
        socket.socket() as manager_reservation,
        socket.socket() as runner_reservation,
        socket.socket() as beacon_reservation,
    ):
        # Compose shares the host network with Beacon and the mailbox. Keep the
        # ports bound through image builds and release each just before launch.
        manager_port = reserve_port(manager_reservation)
        runner_port = reserve_port(runner_reservation)
        beacon_port = reserve_port(beacon_reservation)
        origin = f'http://127.0.0.1:{beacon_port}'

        root = Path(directory)
        root.chmod(0o755)
        compose_file = root / 'compose.actual.json'
        docker = [DOCKER, 'compose', '-f', str(compose_file)]
        try:
            for folder in ('data', 'home', 'workspaces', 'runner-state', 'bin', 'build'):
                (root / folder).mkdir()
            build = root / 'build'
            shutil.copy(REPO / 'target/debug/cairn', build / 'cairn')
            node = command(['node', '-p', 'process.execPath']).decode().strip()
            shutil.copy(node, build / 'node')
            (build / 'runner.py').write_text('''import http.server, json, os, signal, sys
signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
from pathlib import Path
runtime = os.environ['APP_RUNTIME_ID']
Path('/runner-state/kept').touch(exist_ok=True)
class Ready(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(json.dumps({'status': 'ok', 'backend': 'firecracker', 'runtimeId': runtime}).encode())
    def log_message(self, *_):
        pass
http.server.HTTPServer(('127.0.0.1', int(os.environ['PORT'])), Ready).serve_forever()
''')
            (build / 'Dockerfile').write_text(f'''FROM {BASE}
COPY cairn node /usr/local/bin/
COPY runner.py /runner.py
ARG RUNTIME
ENV APP_RUNTIME_ID=$RUNTIME
''')
            registry = {}
            runtime_ids = {}
            for runtime in ('previous', 'approved', 'failed', 'failed-http'):
                tag = f'{name}:{runtime}'
                command([DOCKER, 'build', '-t', tag, '--build-arg', f'RUNTIME={runtime}', str(build)])
                images.append(tag)
                metadata = json.loads(command([DOCKER, 'image', 'inspect', tag]))[0]
                # Only the private fixture registry is substituted; the supervisor
                # still requires the production repository and an immutable digest.
                reference = 'ghcr.io/leo91000/cairn@' + metadata['Id']
                registry[reference] = metadata['Id']
                runtime_ids[reference] = runtime
            previous, approved, failed, failed_http = registry
            (root / 'registry.json').write_text(json.dumps(registry))
            (root / 'bin/docker').write_text('''#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys
root = pathlib.Path(os.environ['CAIRN_INSTALLATION_ROOT'])
registry = json.loads((root / 'registry.json').read_text())
args = sys.argv[1:]
source = root / 'compose.json'

def docker(*arguments, **kwargs):
    # Record each real failed command for the fixture error, without fixture secrets.
    result = subprocess.run([os.environ['FIXTURE_DOCKER'], *arguments], stderr=subprocess.PIPE, **kwargs)
    stderr = result.stderr.decode(errors='replace')
    sys.stderr.write(stderr)
    if result.returncode:
        manager = json.loads(source.read_text())['services']['manager']
        secrets = [manager.get('environment', {}).get('CAIRN_INSTALLATION_CLAIM_CODE', '')]
        token = root / 'data/maintenance-token'
        if token.exists():
            secrets.append(token.read_text().strip())

        command, details = ['docker', *arguments], stderr
        for secret in filter(None, secrets):
            command = [argument.replace(secret, '<REDACTED>') for argument in command]
            details = details.replace(secret, '<REDACTED>')

        with open(root / 'docker-failures.jsonl', 'a') as log:
            log.write(json.dumps({'args': command, 'exit': result.returncode, 'stderr': details}) + '\\n')
    return result

if args[0] == 'pull':
    assert args[-1] in registry
    sys.exit(0)
if args[:2] == ['image', 'inspect']:
    result = docker('image', 'inspect', registry[args[-1]], stdout=subprocess.PIPE)
    if result.returncode:
        sys.exit(result.returncode)
    metadata = json.loads(result.stdout)
    metadata[0]['RepoDigests'] = [args[-1]]
    print(json.dumps(metadata))
    sys.exit(0)
target = root / 'compose.actual.json'
if 'up' in args or not target.exists():
    config = json.loads(source.read_text())
    for service in ('manager', 'runner'):
        ref = config['services'][service]['image']
        config['services'][service]['image'] = registry[ref]
        if service == 'manager' and ref == list(registry)[2] and not (root / 'candidate-repaired').exists():
            config['services'][service]['entrypoint'] = ['/bin/sh', '-c', 'exit 1']
        if service == 'manager' and ref == list(registry)[3] and not (root / 'candidate-repaired').exists():
            config['services'][service]['entrypoint'] = ['python3', '-c', 'import signal, sys, time; signal.signal(signal.SIGTERM, lambda *_: sys.exit(0)); time.sleep(600)']
    target.write_text(json.dumps(config))
args[args.index('-f') + 1] = str(target)
if 'ps' in args:
    result = docker(*args, stdout=subprocess.PIPE)
    if result.returncode:
        sys.exit(result.returncode)
    output = result.stdout.decode().strip()
    if output:
        value = json.loads(output)
        for reference, image in registry.items():
            if value['Image'] == image:
                value['Image'] = reference
        print(json.dumps(value))
    sys.exit(0)
if 'exec' in args:
    args[-1] = args[-1].replace('127.0.0.1:4310', '127.0.0.1:' + os.environ['FIXTURE_MANAGER_PORT'])
    args[-1] = args[-1].replace('127.0.0.1:4311', '127.0.0.1:' + os.environ['FIXTURE_RUNNER_PORT'])
sys.exit(docker(*args).returncode)
''')
            (root / 'bin/docker').chmod(0o755)
            healthcheck = {'test': ['CMD', 'node', '-e',
                "fetch('http://127.0.0.1:" + str(runner_port) + "/health').then(r=>process.exit(r.ok?0:1)).catch(()=>process.exit(1))"],
                'interval': '1s', 'timeout': '2s', 'retries': 5}
            config = {'name': name, 'services': {
                'manager': {
                    'image': previous, 'network_mode': 'host', 'user': f'{os.getuid()}:{os.getgid()}',
                    'entrypoint': ['/usr/local/bin/cairn', 'serve'],
                    'environment': {'DATA_DIR': '/data', 'AGENT_HOME': '/home/node',
                        'HOST': '127.0.0.1', 'PORT': str(manager_port), 'WORKER_ENABLED': 'false',
                        'WORKSPACE_ROOTS': '/workspaces', 'PUBLIC_URL': f'http://127.0.0.1:{manager_port}',
                        'RUNNER_URL': f'http://127.0.0.1:{runner_port}', 'CAIRN_BEACON_ORIGIN': origin,
                        'CAIRN_NODE_IMAGE': previous},
                    'volumes': [f'{root}/data:/data', f'{root}/home:/home/node', f'{root}/workspaces:/workspaces'],
                    'healthcheck': {**healthcheck, 'test': ['CMD', 'node', '-e',
                        "fetch('http://127.0.0.1:" + str(manager_port) + "/health').then(r=>process.exit(r.ok?0:1)).catch(()=>process.exit(1))"]},
                },
                'runner': {
                    'image': previous, 'network_mode': 'host', 'user': f'{os.getuid()}:{os.getgid()}',
                    'entrypoint': ['python3', '/runner.py'], 'environment': {'PORT': str(runner_port)},
                    'volumes': [f'{root}/runner-state:/runner-state'], 'healthcheck': healthcheck,
                },
            }}
            (root / 'compose.json').write_text(json.dumps(config))
            (root / 'installation.json').write_text(json.dumps({'origin': origin, 'image': previous}))
            env = {'PATH': str(root / 'bin') + ':' + os.environ['PATH'],
                   'CAIRN_INSTALLATION_ROOT': str(root), 'FIXTURE_DOCKER': DOCKER,
                   'FIXTURE_MANAGER_PORT': str(manager_port), 'FIXTURE_RUNNER_PORT': str(runner_port)}

            def service(image):
                return subprocess.Popen([str(REPO / 'target/debug/cairn-beacon')],
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env={
                        'CAIRN_BEACON_DATABASE_URL': database, 'CAIRN_BEACON_ORIGIN': origin,
                        'CAIRN_BEACON_LISTEN': f'127.0.0.1:{beacon_port}',
                        'CAIRN_BEACON_EMAIL_FROM': 'fixture@example.test', 'CAIRN_BEACON_EMAIL_KEY': 'fixture-only',
                        'CAIRN_BEACON_EMAIL_ENDPOINT': f'http://127.0.0.1:{mailbox.server_port}/emails',
                        'CAIRN_INSTALLATION_IMAGE': image,
                    })

            beacon_reservation.close()
            beacon = service(approved)
            wait(lambda: request('/api/account/options'))
            challenge, _ = request('/api/account/email-code', {'email': f'{name}@example.test'})
            code = re.search(r'\b\d{8}\b', messages[-1]['text'])[0]
            session, headers = request('/api/account/verify', {'challenge': challenge['challenge'], 'code': code})
            cookie, csrf = headers['Set-Cookie'].split(';')[0], session['csrf']
            claim, _ = request('/api/installations/claim-code', {})
            config['services']['manager']['environment']['CAIRN_INSTALLATION_CLAIM_CODE'] = claim['code']
            (root / 'compose.json').write_text(json.dumps(config))

            manager_reservation.close()
            runner_reservation.close()
            command([str(root / 'bin/docker'), 'compose', '-f', str(root / 'compose.json'), 'up', '-d', '--wait'], env=env)
            installation = wait(lambda: request('/api/installations')[0])[0]['id']
            base = f'/api/installations/{installation}/api'
            wait(lambda: request(base + '/agents'))
            chat, _ = request(base + '/chats', {})
            identity = (root / 'data/installation-relay/identity.json').read_bytes()
            (root / 'workspaces/kept').write_text('retained workspace')
            (root / 'home/kept').write_text('synthetic coding-agent credential')
            (root / 'runner-state/kept').write_text('retained runner state')
            # No one-use claim code remains in recreated containers.
            del config['services']['manager']['environment']['CAIRN_INSTALLATION_CLAIM_CODE']
            (root / 'compose.json').write_text(json.dumps(config))

            def acquire(owner):
                lease_script = """
const fs = require('fs');
fetch('http://127.0.0.1:%d/internal/deployment-lease', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + fs.readFileSync('/data/maintenance-token', 'utf8').trim() },
    body: JSON.stringify({ owner: %s }),
}).then(async r => process.exit(r.ok && (await r.json()).paused === true ? 0 : 1)).catch(() => process.exit(1));
""" % (manager_port, json.dumps(owner))
                command(docker + ['exec', '-T', 'manager', 'node', '-e', lease_script])

            def container_starts():
                identifiers = command(docker + ['ps', '-q', 'manager', 'runner']).decode().split()
                rows = json.loads(command([DOCKER, 'inspect', *identifiers]))
                return sorted((row['Id'], row['State']['StartedAt']) for row in rows)

            for image in (approved, failed, failed_http):
                if image in (failed, failed_http):
                    beacon.terminate()
                    beacon.wait(timeout=15)
                    beacon = service(image)
                    wait(lambda: request('/api/account/options'))
                before = command(docker + ['ps', '-q', 'manager', 'runner'])
                committed = json.loads((root / 'installation.json').read_text())['image']
                repaired = root / 'candidate-repaired'
                repaired.unlink(missing_ok=True)
                if image == failed_http:
                    owner = str(uuid.uuid4())
                    acquire(owner)
                    journal = json.loads((root / 'installation.json').read_text())
                    # Simulate an interrupted replacement with a durable lease acknowledgement.
                    journal.update(pendingImage=image, leaseOwner=owner, leaseAcquired=True)
                    (root / 'installation.json').write_text(json.dumps(journal))
                    deployment = json.loads((root / 'compose.json').read_text())
                    deployment['services']['manager'].update(image=image, restart='unless-stopped')
                    deployment['services']['runner']['image'] = image
                    (root / 'compose.json').write_text(json.dumps(deployment))
                    command([str(root / 'bin/docker'), 'compose', '-f', str(root / 'compose.json'), 'up', '-d'], env=env)
                    wait(lambda: json.loads(command(docker + ['ps', '--all', '--format', 'json', 'manager']))['State'] == 'running')
                update = ['python3', str(REPO / 'deploy/installations/host.py'), origin, '--update']
                if image in (failed, failed_http):
                    command(update, env=env, timeout=300, expected_failure_phase='compose_up')
                    pending = json.loads((root / 'installation.json').read_text())
                    assert pending['image'] == committed and pending['pendingImage'] == image
                    assert pending['leaseAcquired'] and pending.get('leaseOwner')
                    deployment = json.loads((root / 'compose.json').read_text())
                    assert all(deployment['services'][name]['image'] == image for name in ('manager', 'runner'))
                    # Repair the fixture's launch fault, then retry the same approved candidate.
                    repaired.write_text('ready')
                command(update, env=env, timeout=300)
                after = command(docker + ['ps', '-q', 'manager', 'runner'])
                assert before != after, 'Updates must replace actual containers'
                current = json.loads((root / 'installation.json').read_text())
                assert current['image'] == image and not current.get('leaseOwner')
                assert not current.get('pendingImage')
                wait(lambda: request(base + '/chats/' + chat['id']))
                assert identity == (root / 'data/installation-relay/identity.json').read_bytes()
                assert (root / 'workspaces/kept').read_text() == 'retained workspace'
                assert (root / 'home/kept').read_text() == 'synthetic coding-agent credential'
                assert (root / 'runner-state/kept').read_text() == 'retained runner state'
                health = json.load(urllib.request.urlopen(f'http://127.0.0.1:{manager_port}/health'))
                assert health['runtimeId'] == runtime_ids[image] and not health['maintenance']
                if image == approved:
                    owner = str(uuid.uuid4())
                    acquire(owner)
                    # The launch completed, but its durable commit was interrupted.
                    journal = {'image': previous, 'origin': origin, 'pendingImage': approved,
                               'leaseOwner': owner, 'leaseAcquired': True}
                    (root / 'installation.json').write_text(json.dumps(journal))
                    starts = container_starts()
                    assert len(starts) == 2
                    deployment = (root / 'compose.json').read_bytes()
                    command(update, env=env, timeout=30)
                    assert container_starts() == starts, 'A ready candidate must settle without replacing or restarting containers'
                    assert (root / 'compose.json').read_bytes() == deployment
                    journal = json.loads((root / 'installation.json').read_text())
                    assert journal == {'image': approved, 'origin': origin}
                    health = json.load(urllib.request.urlopen(f'http://127.0.0.1:{manager_port}/health'))
                    assert not health['maintenance'], 'Adoption must release the same-owner lease'
            print('Real containers: approved replacement, healthy-candidate adoption without restart and exited/HTTP-dead-candidate retry preserve conversations, identity, workspace, credentials and runner state')
        finally:
            if compose_file.exists():
                subprocess.run(docker + ['down', '--timeout', '10'], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
            if beacon:
                beacon.terminate()
                beacon.wait(timeout=15)
            for image in images:
                subprocess.run([DOCKER, 'image', 'rm', image], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
            subprocess.run([DOCKER, 'run', '--rm', '-v', f'{root}:/fixture', BASE,
                            'sh', '-c', 'rm -rf /fixture/*'], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
            mailbox.shutdown()
            mailbox.server_close()


if __name__ == '__main__':
    main()
