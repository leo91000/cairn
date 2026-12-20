"""Unprivileged regression for the disposable local-runtime entrypoint guard."""
import os
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch
import native_runtime_test as runtime

class NativeRuntimeEntrypointTests(unittest.TestCase):
    def test_attempt_has_its_own_slice_inside_the_supervisor_budget(self):
        supervisor = 'cairn-smoke-123.service'
        attempt = 'aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa'
        workload = '/cairn.slice/cairn-smoke.slice/cairn-smoke-123.slice/cairn-smoke-123-workloads.slice'
        guard = 'cairn-smoke-123-workloads-' + 'a' * 32 + '.slice'
        service = f'cairn-native-{attempt}.service'
        path = f'{workload}/{guard}/{service}'
        expected = Path('/sys/fs/cgroup') / path.lstrip('/')
        self.assertEqual(runtime.attempt_group(path, supervisor, attempt), expected)
        for invalid in [f'{workload}/{service}', path.replace('a' * 32, 'b' * 32),
                        path.replace('123-workloads.slice', '456-workloads.slice')]:
            with self.subTest(path=invalid), self.assertRaises(AssertionError):
                runtime.attempt_group(invalid, supervisor, attempt)

    def test_idle_caps_require_service_and_workload_limits_and_no_attempt_override(self):
        with tempfile.TemporaryDirectory() as root:
            service = Path(root) / 'attempt.slice' / 'native.service'
            service.mkdir(parents=True)
            device = os.makedev(7, 1)
            (service / 'io.max').write_text('7:1 rbps=67108864 wbps=67108864\n')
            workload_max = service.parent.parent / 'io.max'
            workload_max.write_text('7:1 rbps=268435456 wbps=268435456\n')
            guard = service.parent / 'io.max'
            for entry in ['', '7:2 rbps=67108864 wbps=67108864\n', '7:1 rbps=max wbps=max\n']:
                guard.write_text(entry)
                self.assertTrue(runtime.idle_io_caps(service, device))
            guard.write_text('7:1 rbps=max wbps=67108864\n')
            self.assertFalse(runtime.idle_io_caps(service, device))
            guard.write_text('')
            workload_max.write_text('7:1 rbps=536870912 wbps=268435456\n')
            self.assertFalse(runtime.idle_io_caps(service, device))
            workload_max.write_text('')
            self.assertFalse(runtime.idle_io_caps(service, device))

    def test_repair_restores_each_loop_before_releasing_it(self):
        with tempfile.TemporaryDirectory() as root, patch.object(runtime, 'command'):
            pool = Mock()
            fixture = runtime.FixturePool(pool, Path(root))
            for minor in (1, 2):
                pool.stat.return_value.st_dev = os.makedev(7, minor)
                bdi = Path(root) / f'7:{minor}' / 'bdi'
                bdi.mkdir(parents=True)
                ratio = bdi / 'max_ratio_fine'
                strict = bdi / 'strict_limit'
                ratio.write_text(str(10000 * minor))
                strict.write_text('0')
                fixture.mount('image')
                ratio.write_text('200')
                strict.write_text('1')
                fixture.unmount()
                self.assertEqual(strict.read_text(), '0')
                self.assertEqual(ratio.read_text(), str(10000 * minor))

    def test_queue_read_failures_do_not_prevent_fixture_cleanup(self):
        with tempfile.TemporaryDirectory() as root, patch.object(runtime, 'command') as command:
            pool = Mock()
            pool.stat.return_value.st_dev = os.makedev(7, 1)
            fixture = runtime.FixturePool(pool, Path(root))
            queue = Path(root) / '7:1/queue/scheduler'
            queue.mkdir(parents=True)
            with self.assertRaises(IsADirectoryError):
                try:
                    fixture.mount('image')
                finally:
                    fixture.unmount()
            command.assert_called_with('umount', str(pool))
            self.assertFalse(fixture.mounted)

            queue.rmdir()
            queue.write_text('none')
            bound = Path(root) / '7:1/bdi/strict_limit'
            bound.parent.mkdir()
            bound.write_text('0')
            fixture.mount('image')
            bound.write_text('1')
            queue.unlink()
            with self.assertRaises(FileNotFoundError):
                fixture.unmount()
            command.assert_called_with('umount', str(pool))
            self.assertEqual(bound.read_text(), '0')
            self.assertFalse(fixture.mounted)

    def test_namespace_pid_is_resolved_only_within_the_owned_cgroup(self):
        with tempfile.TemporaryDirectory() as root:
            proc = Path(root)
            def task(pid, group, namespace_pid):
                directory = proc / str(pid)
                directory.mkdir()
                (directory / 'cgroup').write_text('0::' + group + '\n')
                (directory / 'status').write_text(f'NSpid:\t{pid}\t{namespace_pid}\n')
            task(31, '/unrelated', 31)
            task(101, '/attempt.service', 31)
            task(102, '/attempt.service-neighbor', 31)
            self.assertEqual(runtime.owned_namespace_pid('/attempt.service', 31, proc), 101)
            (proc / '101/cgroup').write_text('0::/attempt.service/child\n')
            self.assertEqual(runtime.owned_namespace_pid('/attempt.service', 31, proc), 101)
            task(103, '/attempt.service/other', 31)
            with self.assertRaisesRegex(AssertionError, 'Expected one owned process'):
                runtime.owned_namespace_pid('/attempt.service', 31, proc)
            with self.assertRaises(AssertionError):
                runtime.owned_namespace_pid('/', 31, proc)

    def test_disposable_entrypoint_reaches_mocked_prerequisites_before_host_operations(self):
        class PrerequisitesReached(Exception):
            pass

        prerequisites = Mock(side_effect=PrerequisitesReached)
        # Give main only this mocked host method. No installer, service or
        # mapping operation can run even if the expected early stop regresses.
        host_stub = SimpleNamespace(require_docker_host=prerequisites)
        temporary_directory = tempfile.TemporaryDirectory
        environment = dict(CAIRN_NATIVE_DISPOSABLE_HOST='1')
        with temporary_directory(prefix='native-entrypoint-test-') as root:
            with patch.dict(os.environ, environment), \
                    patch.object(runtime, 'host', host_stub), \
                    patch.object(runtime.os, 'geteuid', return_value=0), \
                    patch.object(sys, 'argv', ['native_runtime_test.py', sys.executable, sys.executable, sys.executable]), \
                    patch.object(runtime, 'native_fixture', side_effect=AssertionError('Unexpected host fixture.')), \
                    patch.object(runtime, 'command', side_effect=AssertionError('Unexpected host command.')), \
                    patch('builtins.print'):
                with self.assertRaises(PrerequisitesReached):
                    runtime.main()
        prerequisites.assert_called_once_with()


if __name__ == '__main__':
    unittest.main()
