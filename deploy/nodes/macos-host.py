#!/usr/bin/env python3
"""Native node installation and verified updates on a Mac.

The release protocol, downloads and updates are those of native-host.py. This file
holds what differs: an APFS data volume, launchd, and the account that owns the node.

`install` and `uninstall` need root for the volume and the launchd services. The node
and its agents run in the account that called sudo, never as root.
"""
import getpass
import importlib.util
import json
import os
from pathlib import Path
import platform
import plistlib
import pwd
import re
import secrets
import shutil
import signal
import subprocess
import sys
import tempfile
import time

SOURCE = Path(__file__).resolve()
SPEC = importlib.util.spec_from_file_location('native_host', SOURCE.with_name('native-host.py'))
node = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(node)

# The owner runs the files of this directory with sudo, so only root can change them.
SUPERVISOR = Path('/opt/cairn-native')
# The node updates these files itself, in the account that also runs its agents.
INSTALL = SUPERVISOR / 'releases'
# Short enough for Unix sockets below it: macOS limits their paths to 103 bytes.
ROOT = Path('/usr/local/var/cairn')
# Agents see real paths, and conversations store them. This one is the same on every node.
VOLUME_ROOT = Path('/data')
POOL = VOLUME_ROOT / 'runs'
VOLUME_NAME = 'Cairn'
SYNTHETIC = Path('/etc/synthetic.conf')
FSTAB = Path('/etc/fstab')
DAEMONS = Path('/Library/LaunchDaemons')
SERVICE = 'dev.cairn.node'
VOLUME_SERVICE = 'dev.cairn.volume'
KEYCHAIN = '/Library/Keychains/System.keychain'
LOG = Path('/var/log/cairn-node.log')
# Installed by bootstrap.sh, which reaches the manager without its address.
GATEWAY_SERVICE = 'dev.cairn.node-gateway'
GATEWAY_FILES = (Path('/opt/cairn-gateway'), Path('/var/lib/cairn-gateway'))
GATEWAY_LOG = Path('/var/log/cairn-node-gateway.log')
MINIMUM_VERSION = (14, 0)
SYSTEM_PATH = '/usr/bin:/bin:/usr/sbin:/sbin'
# Isolated: root must not load Python modules from the owner's account.
PYTHON = ('/usr/bin/python3', '-I')


class InstallError(ValueError):
    """A message for the owner, without credentials or manager URLs."""


def command(*args, check=True, **options):
    options.setdefault('timeout', 120)
    if 'input' not in options:
        options['stdin'] = subprocess.DEVNULL
    result = subprocess.run([str(value) for value in args], capture_output=True, text=True, **options)
    if check and result.returncode != 0:
        # diskutil reports most failures on its standard output.
        reason = (result.stderr.strip() or result.stdout.strip())[-500:]
        raise InstallError(f'{Path(args[0]).name} {args[1] if len(args) > 1 else ""} failed: {reason}')
    return result


def diskutil(*args):
    """`diskutil VERB... -plist TARGET`, or an empty result for an unknown target."""
    result = subprocess.run(['/usr/sbin/diskutil', *args], capture_output=True, stdin=subprocess.DEVNULL, timeout=60)
    try:
        value = plistlib.loads(result.stdout)
    except plistlib.InvalidFileException:
        return {}
    return {} if result.returncode or value.get('Error') else value


def require_mac():
    if platform.system() != 'Darwin' or platform.machine() != 'arm64':
        raise InstallError('A Mac with Apple silicon is required.')
    version = tuple(int(part) for part in platform.mac_ver()[0].split('.')[:2])
    if version < MINIMUM_VERSION:
        raise InstallError('macOS 14 or newer is required.')


def node_account(account):
    """Refuses a second account: it could not read what the first one installed."""
    if ROOT.exists():
        uid = ROOT.lstat().st_uid
        if uid not in (0, account.pw_uid):
            raise InstallError(f'Cairn was installed here from the account {pwd.getpwuid(uid).pw_name}. '
                               'Run this command from that account.')


def owner():
    """The account that called sudo. Its agents get exactly its access."""
    if os.geteuid() != 0:
        raise InstallError('Run this installer with sudo.')
    name = os.environ.get('SUDO_USER', '')
    if not name or name == 'root':
        raise InstallError('Run this installer with sudo from the account that will run the agents, not as root.')
    return pwd.getpwnam(name)


# --- Data volume -----------------------------------------------------------------


def volumes():
    """APFS volumes named Cairn in the startup disk's container."""
    container = diskutil('info', '-plist', '/').get('APFSContainerReference')
    if not container:
        raise InstallError('The startup disk must use APFS.')
    listed = diskutil('apfs', 'list', '-plist', container).get('Containers', [])
    found = [volume for entry in listed for volume in entry.get('Volumes', []) if volume.get('Name') == VOLUME_NAME]
    return container, found


def mount_point():
    """/data cannot be created on the sealed system volume. synthetic.conf adds it."""
    if VOLUME_ROOT.is_symlink() or (VOLUME_ROOT.exists() and not VOLUME_ROOT.is_dir()):
        raise InstallError(f'{VOLUME_ROOT} already exists and is not a directory.')
    if VOLUME_ROOT.is_dir():
        return

    name = VOLUME_ROOT.name
    lines = SYNTHETIC.read_text().splitlines() if SYNTHETIC.exists() else []
    if not any(line.split('\t')[0] == name for line in lines):
        node.atomic_bytes(SYNTHETIC, ('\n'.join([*lines, name]) + '\n').encode(), mode=0o644)
    # Creates the new entries at once. It reports failure even after a success.
    command('/System/Library/Filesystems/apfs.fs/Contents/Resources/apfs.util', '-t', check=False)
    if not VOLUME_ROOT.is_dir():
        raise InstallError(f'macOS creates {VOLUME_ROOT} at the next start. Restart this Mac, then run the same command again.')


def file_vault():
    return 'FileVault is On' in command('/usr/bin/fdesetup', 'status', check=False).stdout


def save_passphrase(identifier, passphrase):
    # `security -i` reads the command on its input: process arguments are public.
    command('/usr/bin/security', '-i', input=(
        f'add-generic-password -U -a {identifier} -s {VOLUME_SERVICE} -l "Cairn data volume" '
        f'-T /usr/bin/security -w {passphrase} {KEYCHAIN}\n'))
    saved = command('/usr/bin/security', 'find-generic-password', '-a', identifier, '-s', VOLUME_SERVICE, '-w', KEYCHAIN)
    if saved.stdout.strip() != passphrase:
        raise InstallError('The System keychain did not keep the data volume password.')


def create_volume(container):
    command('/usr/sbin/diskutil', 'apfs', 'addVolume', container, 'APFS', VOLUME_NAME, '-nomount')
    _, found = volumes()
    if len(found) != 1:
        raise InstallError('The new data volume was not found.')
    identifier = found[0]['APFSVolumeUUID']
    if file_vault():
        passphrase = secrets.token_hex(32)
        try:
            save_passphrase(identifier, passphrase)
            command('/usr/sbin/diskutil', 'apfs', 'encryptVolume', identifier, '-user', 'disk', '-stdinpassphrase',
                    input=passphrase)
        except InstallError:
            # Nothing was written to it yet. A retry starts again from nothing.
            command('/usr/sbin/diskutil', 'apfs', 'deleteVolume', identifier)
            raise
    return identifier


def mount_script(identifier):
    """Runs as root at each start. It only uses programs from the system volume."""
    mount = f'/usr/sbin/diskutil mount -mountPoint {VOLUME_ROOT} {identifier}'
    find = f'/usr/bin/security find-generic-password -a {identifier} -s {VOLUME_SERVICE} -w {KEYCHAIN}'
    unlock = f'/usr/sbin/diskutil apfs unlockVolume {identifier} -mountpoint {VOLUME_ROOT} -stdinpassphrase'
    return (f'/sbin/mount | /usr/bin/grep -q " on {VOLUME_ROOT} " && exit 0; '
            f'if {find} >/dev/null 2>&1; then {find} | /usr/bin/tr -d "\\n" | {unlock}; else {mount}; fi')


def mounted_volume():
    return diskutil('info', '-plist', str(VOLUME_ROOT)) if os.path.ismount(VOLUME_ROOT) else {}


def service_file(label):
    return DAEMONS / (label + '.plist')


def load_service(definition):
    label = definition['Label']
    path = service_file(label)
    unload_service(label)
    node.atomic_bytes(path, plistlib.dumps(definition), mode=0o644)
    command('/bin/launchctl', 'enable', 'system/' + label)
    command('/bin/launchctl', 'bootstrap', 'system', path)


def unload_service(label, timeout=330):
    target = 'system/' + label
    deadline = time.monotonic() + timeout
    while command('/bin/launchctl', 'print', target, check=False).returncode == 0:
        command('/bin/launchctl', 'bootout', target, check=False, timeout=timeout)
        if time.monotonic() > deadline:
            raise InstallError(f'{label} did not stop.')
        time.sleep(0.2)


def prepare_volume(account):
    container, found = volumes()
    if len(found) > 1:
        raise InstallError(f'Several APFS volumes are named {VOLUME_NAME}. Rename the ones that Cairn did not create.')
    current = mounted_volume()
    if current and (not found or current.get('VolumeUUID') != found[0]['APFSVolumeUUID']):
        raise InstallError(f'Another volume is mounted at {VOLUME_ROOT}.')

    mount_point()
    if not current and any(VOLUME_ROOT.iterdir()):
        raise InstallError(f'{VOLUME_ROOT} is not empty.')
    configured = service_file(VOLUME_SERVICE).exists()
    if found and not configured:
        raise InstallError(f'An APFS volume named {VOLUME_NAME} already exists. Rename it, or delete it if an earlier '
                           'Cairn installation left it: diskutil apfs deleteVolume ' + found[0]['DeviceIdentifier'])

    identifier = found[0]['APFSVolumeUUID'] if found else create_volume(container)
    # Without this line, macOS mounts the volume in /Volumes before our service runs.
    entry = f'UUID={identifier} {VOLUME_ROOT} apfs rw,noauto,nobrowse,owners'
    lines = FSTAB.read_text().splitlines() if FSTAB.exists() else []
    if entry not in lines:
        node.atomic_bytes(FSTAB, ('\n'.join([*lines, entry]) + '\n').encode(), mode=0o644)
    load_service({
        'Label': VOLUME_SERVICE,
        'ProgramArguments': ['/bin/sh', '-c', mount_script(identifier)],
        'RunAtLoad': True,
        # A start can come before the disk is ready.
        'KeepAlive': {'SuccessfulExit': False},
        'ThrottleInterval': 5,
    })
    deadline = time.monotonic() + 60
    while mounted_volume().get('VolumeUUID') != identifier:
        if time.monotonic() > deadline:
            raise InstallError(f'The data volume was not mounted at {VOLUME_ROOT}.')
        time.sleep(0.2)

    command('/usr/sbin/diskutil', 'enableOwnership', VOLUME_ROOT)
    command('/usr/bin/mdutil', '-i', 'off', VOLUME_ROOT, check=False)
    os.chown(VOLUME_ROOT, account.pw_uid, account.pw_gid)
    VOLUME_ROOT.chmod(0o755)
    POOL.mkdir(mode=0o700, exist_ok=True)
    os.close(own_directory(POOL, account.pw_uid, account.pw_gid, 0o700))


def own_directory(path, uid, gid, mode):
    """Returns a descriptor of the directory. Agents can replace some of these paths, and
    root must not follow a link that they left there."""
    path.mkdir(parents=True, exist_ok=True)
    try:
        descriptor = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC)
    except OSError:
        raise InstallError(f'{path} must be a directory, not a link.') from None
    os.fchown(descriptor, uid, gid)
    os.fchmod(descriptor, mode)
    return descriptor


def prepare_directories(account):
    os.close(own_directory(SUPERVISOR, 0, 0, 0o755))
    uid, gid = account.pw_uid, account.pw_gid
    os.close(own_directory(INSTALL, uid, gid, 0o755))
    os.close(own_directory(ROOT, uid, gid, 0o700))
    os.close(own_directory(ROOT / 'data', uid, gid, 0o700))
    state = own_directory(ROOT / 'state', uid, gid, 0o700)
    try:
        os.symlink(POOL, 'native-data', dir_fd=state)
        os.chown('native-data', uid, gid, dir_fd=state, follow_symlinks=False)
    except FileExistsError:
        pass
    finally:
        os.close(state)


# --- Supervisor hooks ------------------------------------------------------------


def check_host():
    require_mac()
    if not os.path.ismount(VOLUME_ROOT) or (ROOT / 'state/native-data').resolve() != POOL:
        raise InstallError(f'The Cairn data volume is not mounted at {VOLUME_ROOT}.')


def environment(directory):
    release = json.loads((directory / 'release.json').read_text())
    return {'PATH': SYSTEM_PATH, 'LANG': 'en_US.UTF-8', 'HOME': str(Path.home()), 'DATA_DIR': str(ROOT / 'data'),
            'RUNNER_STATE_DIR': str(ROOT / 'state'), 'RUNNER_URL': 'http://127.0.0.1:4311',
            'RUNNER_BIND': '127.0.0.1:4311', 'CAIRN_NODE_BACKEND': 'native',
            'CAIRN_NATIVE_TOOLS': str(directory / 'tools'), 'APP_RUNTIME_ID': release['runtimeId'],
            'CAIRN_NATIVE_BROWSER': str(INSTALL / 'browsers' / release['browserSha256'])}


def verify_workload_tools(directory):
    with tempfile.TemporaryDirectory(prefix='cairn-native-probe-') as home:
        values = {'PATH': str(directory / 'tools/bin') + ':' + SYSTEM_PATH, 'HOME': home, 'LANG': 'en_US.UTF-8',
                  'AGY_CLI_DISABLE_AUTO_UPDATE': 'true'}
        commands = [[str(directory / 'cairn'), '--version']]
        for entry in node.tool_inventory(json.loads((directory / 'tools/manifest.json').read_text())):
            argument = '--help' if entry['path'] == 'bin/codex-code-mode-host' else '--version'
            commands.append([str(directory / 'tools' / entry['path']), argument])
        for arguments in commands:
            # The first start of each program includes Apple's signature check.
            subprocess.run(arguments, check=True, timeout=90, cwd=home, env=values, stdin=subprocess.DEVNULL,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


node.INSTALL = INSTALL
node.ROOT = ROOT
node.PLATFORM = ('macos', 'arm64')
node.ENDPOINT_SUFFIX = '/macos-arm64'
node.PREREQUISITES['protocol'] = 'Incompatible native supervisor protocol. Rerun the installation command shown by the manager when the node is idle.'
node.check_host = check_host
node.environment = environment
node.verify_workload_tools = verify_workload_tools


# --- Commands --------------------------------------------------------------------


def as_owner(account, *args, **options):
    """Runs one step of this file without root. The account cannot read the installer's
    temporary directory, so this uses the installed copy."""
    return subprocess.run(['/usr/bin/sudo', '-H', '-u', account.pw_name, '--', *PYTHON, str(SUPERVISOR / SOURCE.name),
                           *args], check=False, **options)


def enroll(manager):
    """The part of an installation that needs no root."""
    manager = node.origin(manager)
    check_host()
    code = sys.stdin.readline().strip()
    if not re.fullmatch('[A-Za-z0-9_-]{43}', code):
        raise InstallError('Invalid enrollment code. Copy it from Cairn again.')
    try:
        release = node.request_release(manager, code=code)
    except node.urllib.error.HTTPError as error:
        reason = {403: 'This enrollment code is for another system. In Cairn, choose macOS when you add this machine.',
                  401: 'The enrollment code expired or was already used. Create a new one in Cairn.',
                  503: 'This Cairn installation has no release for Macs. Update Cairn, then run the same command again.'}
        raise InstallError(reason.get(error.code, f'The manager refused the installation (HTTP {error.code}).')) from None
    directory = node.prepare(manager, release, code=code)
    verify_workload_tools(directory)
    subprocess.run([str(directory / 'cairn'), 'node-enroll', manager, str(ROOT / 'data/node')], input=code.encode(),
                   env=environment(directory), check=True)
    node.atomic_json(ROOT / 'settings.json', {'manager': manager})
    node.select(directory)


def start_supervisor(account):
    node_account(account)
    # Only root can replace a file here, so the log cannot redirect launchd elsewhere.
    LOG.touch(mode=0o640)
    os.chown(LOG, account.pw_uid, account.pw_gid)
    load_service({
        'Label': SERVICE,
        'ProgramArguments': [*PYTHON, str(SUPERVISOR / SOURCE.name), 'run'],
        'UserName': account.pw_name,
        'EnvironmentVariables': {'HOME': account.pw_dir, 'PATH': SYSTEM_PATH},
        'RunAtLoad': True,
        # The volume can appear after this service at startup. A deliberate stop ends with 0.
        'KeepAlive': {'SuccessfulExit': False},
        'ThrottleInterval': 10,
        # The node drains its executions before it exits.
        'ExitTimeOut': 300,
        'ProcessType': 'Interactive',
        'Umask': 0o077,
        'SoftResourceLimits': {'NumberOfFiles': 65536},
        'StandardErrorPath': str(LOG),
        'StandardOutPath': str(LOG),
    })


def install(manager):
    manager = node.origin(manager)
    require_mac()
    account = owner()
    node_account(account)
    prepare_volume(account)
    prepare_directories(account)
    for name in (SOURCE.name, 'native-host.py'):
        source = SOURCE.with_name(name)
        if source.parent != SUPERVISOR:
            node.atomic_bytes(SUPERVISOR / name, source.read_bytes(), mode=0o755)

    if (ROOT / 'data/node/identity.json').exists():
        # A restart stops the executions in progress, so leave its time to the owner.
        if command('/bin/launchctl', 'print', 'system/' + SERVICE, check=False).returncode == 0:
            print('This Mac was already enrolled; its supervisor was updated. When the node is idle, load it with: '
                  f'sudo {" ".join(PYTHON)} {SUPERVISOR / SOURCE.name} restart')
            return
        start_supervisor(account)
        print('This Mac was already enrolled; its node was started again.')
        return
    code = getpass.getpass('Native node enrollment code: ').strip()
    enrolled = as_owner(account, 'enroll', manager, input=code + '\n', text=True)
    if enrolled.returncode != 0:
        raise InstallError('The enrollment did not finish. Correct the problem above, then run the same command again.')
    start_supervisor(account)
    print(f'This Mac is enrolled. Agents will run as {account.pw_name}, with the access of that account. In Cairn, open '
          'Machines, turn on administrator mode for this Mac, then choose the people and agents who may use it.')


def uninstall(delete_data):
    require_mac()
    owner()
    # Stopping the service also ends the executions it owns.
    unload_service(SERVICE)
    service_file(SERVICE).unlink(missing_ok=True)
    if not delete_data:
        print(f'The node is stopped. Its conversations stay in {VOLUME_ROOT}. Add --delete-data to erase them.')
        return

    _, found = volumes()
    mounted = mounted_volume().get('VolumeUUID')
    if any(volume['APFSVolumeUUID'] != mounted for volume in found):
        raise InstallError(f'A volume named {VOLUME_NAME} is not the one mounted at {VOLUME_ROOT}; nothing was erased. '
                           'Rename it if Cairn did not create it, then run this command again.')
    unload_service(VOLUME_SERVICE)
    for volume in found:
        identifier = volume['APFSVolumeUUID']
        command('/usr/sbin/diskutil', 'apfs', 'deleteVolume', identifier)
        command('/usr/bin/security', 'delete-generic-password', '-a', identifier, '-s', VOLUME_SERVICE, KEYCHAIN, check=False)
        if FSTAB.exists():
            kept = [line for line in FSTAB.read_text().splitlines() if not line.startswith(f'UUID={identifier} ')]
            node.atomic_bytes(FSTAB, ''.join(line + '\n' for line in kept).encode(), mode=0o644)
    service_file(VOLUME_SERVICE).unlink(missing_ok=True)
    unload_service(GATEWAY_SERVICE)
    service_file(GATEWAY_SERVICE).unlink(missing_ok=True)
    for log in (LOG, GATEWAY_LOG):
        log.unlink(missing_ok=True)
    for path in GATEWAY_FILES:
        shutil.rmtree(path, ignore_errors=True)
    shutil.rmtree(ROOT, ignore_errors=True)
    shutil.rmtree(SUPERVISOR, ignore_errors=True)
    print('Cairn was removed from this Mac. Delete the machine in Cairn as well.')


def main(arguments):
    if len(arguments) == 2 and arguments[0] == 'install':
        install(arguments[1])
    elif len(arguments) == 2 and arguments[0] == 'enroll':
        enroll(arguments[1])
    elif arguments == ['run']:
        signal.signal(signal.SIGTERM, node.stop)
        signal.signal(signal.SIGINT, node.stop)
        node.run()
    elif arguments == ['restart']:
        start_supervisor(owner())
    elif arguments in (['uninstall'], ['uninstall', '--delete-data']):
        uninstall(len(arguments) == 2)
    else:
        raise InstallError('Use install <manager HTTPS origin>, run, restart or uninstall [--delete-data].')


if __name__ == '__main__':
    try:
        main(sys.argv[1:])
    except node.PrerequisiteError as error:
        sys.exit('Cairn node: ' + error.diagnostic)
    except InstallError as error:
        sys.exit('Cairn node: ' + str(error))
    except Exception as error:
        # Cairn raises plain ValueErrors with fixed texts. Other messages can carry manager
        # URLs or response bodies.
        sys.exit('Cairn node failed: ' + (str(error) if type(error) is ValueError else type(error).__name__))
