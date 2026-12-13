"""Add the same insertion-only observation to both pinned native fixtures."""
import argparse
import ast
import hashlib
import json
from pathlib import Path
import shutil
import symtable


OBSERVER = '_cairn_ci_phase_observer'


def scopes(table):
    yield table
    for child in table.get_children():
        yield from scopes(child)


def instrument(source, role):
    if role not in ('reference', 'candidate') or 'native_phase_diagnostics' in source:
        raise ValueError('Invalid or already observed native fixture')
    if any(name in scope.get_identifiers() for scope in scopes(symtable.symtable(source, '<native-fixture>', 'exec'))
           for name in (OBSERVER, 'start_diagnostics')):
        raise ValueError('Native fixture uses a reserved diagnostic binding')
    resume_anchor = "            resumed = start(run, measure='nativeEvicted')\n"
    if resume_anchor not in source:
        resume_anchor = "            resumed = start(run, measure='nativeLocalRestart')\n"
    insertions = [
        ("                writes = managed(docker_run) / 'docker-writes'\n", '''                def pool_watch():
                    group = Path('/sys/fs/cgroup') / owned_group.lstrip('/')
                    for _ in range(880):
                        try:
                            info = {}
                            for name, aid in [('a', administrator_docker), ('b', administrator_parallel)]:
                                attempt_group = group.with_name('cairn-native-' + aid + '.service')
                                def record(suffix):
                                    file = state / (aid + '.' + suffix)
                                    return json.loads(file.read_text()) if file.exists() else {}
                                suspension = record('native-suspension.json')
                                stopped = record('stop-reason.json')
                                reason = stopped.get('reason')
                                events = attempt_group / 'cgroup.events'
                                info[name] = dict(exited=(state / (aid + '.exit')).exists(),
                                    freeze=(attempt_group / 'cgroup.freeze').exists() and (attempt_group / 'cgroup.freeze').read_text().strip() == '1',
                                    stopped=bool(stopped), ready=suspension.get('ready') is True,
                                    finished=suspension.get('finished') is True, confirmed=suspension.get('confirmed') is True,
                                    pending=suspension.get('confirmed') is None,
                                    reason=reason if reason in ('lease_expired', 'storage_protection_failed', 'node_disk_limit', 'time_limit', 'cancelled', 'conversation_disk_limit') else None,
                                    cgroup=events.exists(), frozen=events.exists() and 'frozen 1' in events.read_text())
                                if info[name]['pending'] and info[name]['cgroup']:
                                    report = subprocess.run(['systemctl', 'show', attempt_group.name, '--property=FreezerState', '--value'],capture_output=True, timeout=1,text=True)
                                    value = report.stdout.strip()
                                    info[name]['systemd'] = value if value in ('freezing','thawing','frozen','running') else 'unknown'
                            space = os.statvfs(state / 'native-data')
                            info.update(free=space.f_bavail*space.f_frsize, alive=Path('/proc', str(managed_pid)).exists(),
                                size=writes.stat().st_size if writes.exists() else None)
                            print('[DEBUG-pool974]', json.dumps(info), flush=True)
                        except Exception as error:
                            print('[DEBUG-pool974]', type(error).__name__, flush=True)
                        time.sleep(0.25)
                threading.Thread(target=pool_watch,daemon=True).start()
'''),
        ("    binary = Path(sys.argv[1]).resolve(strict=True)\n",
         "    from native_phase_diagnostics import start as start_diagnostics\n    " + OBSERVER + " = start_diagnostics(" + repr(role) + ")\n"),
        ("    def progress(phase):\n", "        " + OBSERVER + ".enter(phase)\n"),
        ("            progress('attempt-ready')\n", "            " + OBSERVER + ".watch(supervisor, attempt)\n"),
        ("            started_runs.add(run)\n", "            progress('namespace-check-before')\n"),
        ("                assert api('/runs/' + attempt + '/artifact', dict(runId=run, path='/tmp/native-artifact'), raw=True) == b'temporary-artifact'\n",
         "                progress('artifact-check-complete')\n"),
        ("                before = manager('metrics')['remoteRequests']\n", "                progress('restored-measure-trigger')\n"),
        ("                eventually(lambda: (managed(run) / 'measure-ready').exists())\n", "                progress('restored-measure-read')\n"),
        (resume_anchor, "            progress('post-local-resume-complete')\n"),
    ]
    observed = source
    for anchor, addition in insertions:
        if observed.count(anchor) != 1:
            raise ValueError('Native fixture phase shape changed; refusing diagnostic overlay')
        # Imports belong before first binary use; progress is inserted into its
        # body. Every other marker follows an unchanged existing statement.
        if anchor.startswith('    binary ='):
            observed = observed.replace(anchor, addition + anchor, 1)
        else:
            observed = observed.replace(anchor, anchor + addition, 1)
    ast.parse(observed)
    main = next(scope for scope in symtable.symtable(observed, '<native-fixture>', 'exec').get_children() if scope.get_name() == 'main')
    for name in ('progress', 'start'):
        nested = [scope for scope in main.get_children() if scope.get_name() == name]
        if len(nested) != 1 or not nested[0].lookup(OBSERVER).is_free():
            raise ValueError('Native diagnostic observer must close over its main binding')
    restored = observed
    for _, addition in insertions:
        if restored.count(addition) != 1:
            raise ValueError('Ambiguous native diagnostic insertion')
        restored = restored.replace(addition, '', 1)
    if restored != source or ast.dump(ast.parse(restored), include_attributes=False) != ast.dump(ast.parse(source), include_attributes=False):
        raise ValueError('Native diagnostic overlay changed qualification behavior')
    return observed


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('repo', type=Path)
    parser.add_argument('role', choices=('reference', 'candidate'))
    args = parser.parse_args()
    target = args.repo / 'scripts/tests/native_runtime_test.py'
    source = target.read_text()
    observed = instrument(source, args.role)
    target.write_text(observed)
    shutil.copyfile(Path(__file__).with_name('native_phase_diagnostics.py'), target.with_name('native_phase_diagnostics.py'))
    sha = lambda value: hashlib.sha256(value.encode()).hexdigest()
    print(json.dumps(dict(role=args.role, observer='native-phases', observationOnly=True,
                          originalSha256=sha(source), observedSha256=sha(observed))))


if __name__ == '__main__':
    main()
