"""Qualification readiness regressions without Docker or host services."""
import base64
from contextlib import redirect_stderr
import io
import itertools
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import native_docker_workload as workload
import native_runtime_test as runtime
import native_administrator_network as network


class ComposeReadinessTests(unittest.TestCase):
    def run_probe(self, redis_results, postgres_results=None):
        elapsed, calls = [0.0], []
        results = iter(redis_results)
        postgres = iter(postgres_results) if postgres_results is not None else itertools.repeat(
            SimpleNamespace(returncode=0, stdout='1\n', stderr=''))

        def run(args, **options):
            self.assertGreater(options['timeout'], 0)
            self.assertLessEqual(options['timeout'], min(10, 45 - elapsed[0]))
            service = args[args.index('-T') + 1]
            calls.append((service, options['timeout']))
            if service == 'db':
                # A Unix-only initialization server must never qualify as an
                # application server, even when pg_isready would report success.
                self.assertIn('-h 127.0.0.1', args[-1])
                self.assertIn('SELECT 1', args[-1])
                result = next(postgres)
            else:
                result = next(results)
            if isinstance(result, Exception):
                elapsed[0] += options['timeout']
                raise result
            return result

        def sleep(seconds):
            elapsed[0] += seconds
            self.assertLessEqual(elapsed[0], 45)

        with patch.object(workload.subprocess, 'run', side_effect=run), \
                patch.object(workload.time, 'monotonic', side_effect=lambda: elapsed[0]), \
                patch.object(workload.time, 'sleep', side_effect=sleep):
            workload.wait_compose_services(Path('compose.json'))
        return elapsed[0], calls

    def test_postgres_ready_before_redis_does_not_finish_the_probe(self):
        def result(code, text):
            return SimpleNamespace(returncode=code, stdout=text, stderr='')
        elapsed, calls = self.run_probe([
            result(1, 'Connection refused'), result(0, 'LOADING'), result(0, 'PONG\n'),
        ])
        self.assertEqual([service for service, _ in calls], ['db', 'redis', 'redis', 'redis'])
        self.assertGreater(elapsed, 0)

    def test_initialization_socket_does_not_satisfy_application_readiness(self):
        pong = SimpleNamespace(returncode=0, stdout='PONG', stderr='')
        refused = SimpleNamespace(returncode=1, stdout='', stderr='TCP connection refused')
        ready = SimpleNamespace(returncode=0, stdout='1\n', stderr='')
        _, calls = self.run_probe([pong], postgres_results=[refused, ready])
        self.assertEqual([service for service, _ in calls], ['db', 'redis', 'db'])

    def test_failed_readiness_keeps_the_original_shared_deadline(self):
        refused = SimpleNamespace(returncode=1, stdout='', stderr='Connection refused')
        with self.assertRaisesRegex(AssertionError, 'redis.*Connection refused'):
            self.run_probe([refused] * 300)

    def test_a_hung_probe_cannot_reset_the_shared_deadline(self):
        expired = subprocess.TimeoutExpired(['synthetic'], 10)
        with self.assertRaisesRegex(AssertionError, 'redis.*timed out'):
            self.run_probe([expired] * 5)


class AdministratorNetworkQualificationTests(unittest.TestCase):
    def test_standalone_readiness_activates_the_supervisor(self):
        with tempfile.TemporaryDirectory(prefix='native-docker-activation-') as temporary:
            root = Path(temporary)
            activation = root / 'activate/docker.sock'
            runtime = root / 'fixture-runtime'
            runtime.write_text(f'#!{sys.executable}\n' + '''
from pathlib import Path
import socket
import sys
import time

root = Path(__file__).parent
started = root / 'supervisor-started'
if sys.argv[1:] == ['native-administrator-docker-ready']:
    assert not started.exists()
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.connect(str(root / 'activate/docker.sock'))
    deadline = time.monotonic() + 3
    while not started.exists():
        assert time.monotonic() < deadline
        time.sleep(0.01)
    print('/fixture-cgroup')
else:
    assert sys.argv[1:] == ['native-administrator-docker']
    started.touch()
''')
            runtime.chmod(0o700)
            with patch.object(network, 'ACTIVATION_SOCKET', activation), (root / 'supervisor.log').open('w') as log:
                helper, parent = network.start_administrator_docker(str(runtime), log)
            self.assertEqual(helper.wait(timeout=3), 0)
            self.assertEqual(parent, '/fixture-cgroup')

    def test_mount_inspection_observes_live_threads_after_the_leader_exits(self):
        import select
        import time

        with tempfile.TemporaryDirectory(prefix='native-thread-root-') as temporary:
            marker = Path(temporary) / 'mounted'
            marker.touch()
            # Join the leader in a native worker before announcing readiness.
            # Exiting Python's main thread via ctypes bypasses interpreter cleanup.
            source = Path(__file__).with_name('native_thread_root_fixture.c')
            child = Path(temporary) / 'thread-root'
            subprocess.run(['cc', '-pthread', '-Wall', '-Wextra', '-Werror', source, '-o', child],
                           check=True, timeout=30)

            process = subprocess.Popen([child], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            try:
                self.assertTrue(select.select([process.stdout], [], [], 3)[0])
                self.assertEqual(process.stdout.readline().strip(), 'ready')
                leader = Path('/proc', str(process.pid), 'root')
                deadline = time.monotonic() + 3
                while leader.exists() and time.monotonic() < deadline:
                    time.sleep(0.01)
                self.assertFalse(leader.exists(), 'Leader root remained visible after pthread_join')
                roots = network.live_thread_roots(process.pid)
                self.assertTrue(any((root / marker.relative_to('/')).exists() for root in roots),
                                'A live thread still sees the marker despite the missing leader root')
            finally:
                try:
                    process.communicate('x', timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.communicate(timeout=3)
                self.assertEqual(process.returncode, 0)

    def test_retained_bind_rejects_a_replaced_directory_after_mount_success(self):
        import os
        import tempfile
        with tempfile.TemporaryDirectory(prefix='native-bind-') as temporary:
            original, replacement = Path(temporary) / 'original', Path(temporary) / 'replacement'
            original.mkdir()
            replacement.mkdir()
            descriptor = os.open(original, os.O_RDONLY | os.O_DIRECTORY)
            try:
                with patch.object(network.subprocess, 'run'):
                    with self.assertRaisesRegex(AssertionError, 'Retained directory was not restored'):
                        network.bind_directory(descriptor, str(replacement))
            finally:
                os.close(descriptor)

    def test_owned_systemd_unit_has_explicit_sbin_tool_lookup(self):
        arguments = network.unit_command('fixture.service', 'attempt', '/candidate/cairn',
                                         '/candidate/rootfs.tar', '/candidate/go', '/candidate/tools')
        environments = [argument.removeprefix('--setenv=') for argument in arguments
                        if argument.startswith('--setenv=')]
        environment = dict(value.split('=', 1) for value in environments)
        self.assertEqual(environment['PATH'].split(':'), ['/usr/sbin', '/usr/bin', '/sbin', '/bin'])
        # Ubuntu keeps iptables-save in /usr/sbin, whereas systemd's compiled
        # default can omit it. A real subprocess lookup models that split.
        import os
        import tempfile
        with tempfile.TemporaryDirectory(prefix='native-tool-path-') as root:
            root = Path(root)
            for directory in ['usr/sbin', 'usr/bin', 'sbin', 'bin']:
                (root / directory).mkdir(parents=True)
            tool = root / 'usr/sbin/iptables-save'
            tool.write_text('#!/bin/sh\nprintf fixture-tool\n')
            tool.chmod(0o755)
            with self.assertRaises(FileNotFoundError):
                subprocess.run(['iptables-save'], env={'PATH': str(root / 'usr/bin')}, check=True)
            path = ':'.join(str(root / directory.lstrip('/')) for directory in environment['PATH'].split(':'))
            result = subprocess.run(['iptables-save'], env={'PATH': path}, check=True, capture_output=True, text=True)
            self.assertEqual(result.stdout, 'fixture-tool')

    def test_failed_qualifier_preserves_bounded_synthetic_diagnostics(self):
        result = SimpleNamespace(returncode=1, stdout='fixture phase reached\n', stderr='fortified compiler failure\n')
        with patch.object(runtime.subprocess, 'run', return_value=result) as run:
            with self.assertRaisesRegex(AssertionError, 'fortified compiler failure') as error:
                runtime.qualify_administrator_network('/candidate/cairn', '/candidate/docker-tools')
        self.assertIn('fixture phase reached', str(error.exception))
        self.assertEqual(run.call_args.kwargs['timeout'], 150)

    def test_success_requires_the_completed_probe_receipt(self):
        for output, succeeds in [('', False), ('READY cgroup\n', False), ('PASS cgroup ancestry, TCP/UDP publication\n', True)]:
            result = SimpleNamespace(returncode=0, stdout=output, stderr='')
            with self.subTest(output=output), patch.object(runtime.subprocess, 'run', return_value=result):
                if succeeds:
                    runtime.qualify_administrator_network('/candidate/cairn', '/candidate/docker-tools')
                else:
                    with self.assertRaisesRegex(AssertionError, 'completion receipt=False'):
                        runtime.qualify_administrator_network('/candidate/cairn', '/candidate/docker-tools')

    def test_timeout_and_large_failure_keep_only_the_bounded_tail(self):
        error = subprocess.TimeoutExpired(['fixture'], 150, output=b'early output\n', stderr=b'network still pending\n')
        with patch.object(runtime.subprocess, 'run', side_effect=error):
            with self.assertRaisesRegex(AssertionError, 'network still pending'):
                runtime.qualify_administrator_network('/candidate/cairn', '/candidate/docker-tools')
        result = SimpleNamespace(returncode=1, stdout='old output' + 'x' * 20000, stderr='last diagnostic')
        with patch.object(runtime.subprocess, 'run', return_value=result):
            with self.assertRaises(AssertionError) as captured:
                runtime.qualify_administrator_network('/candidate/cairn', '/candidate/docker-tools')
        self.assertLess(len(str(captured.exception)), 17000)
        self.assertNotIn('old output', str(captured.exception))
        self.assertIn('last diagnostic', str(captured.exception))


class WorkloadTimeoutTests(unittest.TestCase):
    def explain(self, records):
        """Time out immediately and return what the fixture printed."""
        printed = io.StringIO()
        with tempfile.TemporaryDirectory() as directory, redirect_stderr(printed):
            log = Path(directory, 'attempt.log')
            if records is not None:
                log.write_text(records)
            with self.assertRaisesRegex(AssertionError, 'Timed out waiting for native runtime evidence.'):
                runtime.eventually_or_explain(lambda: None, lambda: runtime.workload_output(
                    log, 'private-token', dict(grant='private-grant')), timeout=0)
        return printed.getvalue()

    def record(self, text):
        return json.dumps(dict(type='output', data=base64.b64encode(text.encode()).decode())) + '\n'

    def test_timeout_names_the_failed_command_without_its_secrets(self):
        printed = self.explain(self.record('certificate error private-to') + self.record('ken private-grant ')
                               + self.record(runtime.SECRET) + '{"type":"out')
        self.assertEqual(printed, 'certificate error [fixture-secret] [fixture-secret] [fixture-secret]\n')

    def test_missing_log_keeps_the_timeout(self):
        self.assertEqual(self.explain(None), 'Workload output unavailable: FileNotFoundError\n')

    def test_success_prints_nothing(self):
        self.assertEqual(runtime.eventually_or_explain(lambda: 'ready', self.fail), 'ready')


if __name__ == '__main__':
    unittest.main()
