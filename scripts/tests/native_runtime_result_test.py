"""Unprivileged checks of native exit records and health observations."""
import ast
import http.client
import http.server
from contextlib import redirect_stderr
import importlib.util
import io
import json
import socket
import subprocess
from pathlib import Path
import sys
import tempfile
import threading
import types
import unittest
import urllib.error
from unittest.mock import Mock, call, patch

# No privileged fixture is started for these observation and parsing checks.
path = Path(__file__).with_name('native_runtime_test.py')
spec = importlib.util.spec_from_file_location('native_runtime_test', path)
runtime = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runtime)


class InstalledNodeMasterTest(unittest.TestCase):
    def test_connector_comparison_uses_the_node_daemon_for_the_reference_binary(self):
        identity = Path('/fixture/node')
        daemon = ['node-daemon', str(identity)]
        for reference, connector, expected in (
            (False, False, daemon),
            (True, False, ['native-controller']),
            (True, True, daemon),
        ):
            with self.subTest(reference=reference, connector=connector):
                self.assertEqual(runtime.fixture_entrypoint(identity,
                    reference_fixture=reference, connector_reference=connector), expected)

    def test_offline_master_observes_heartbeat_without_applying_configuration(self):
        server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), runtime.OfflineFixtureMaster)
        server.heartbeat_seen = threading.Event()
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            for path in ['/internal/nodes/project-catalog', '/internal/nodes/heartbeat']:
                connection = http.client.HTTPConnection('127.0.0.1', server.server_port, timeout=3)
                try:
                    connection.request('POST', path, body=b'{}')
                    response = connection.getresponse()
                    self.assertEqual(response.status, 503)
                    self.assertEqual(response.read(), b'')
                    self.assertEqual(server.heartbeat_seen.is_set(), path.endswith('/heartbeat'))
                finally:
                    connection.close()
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=3)
        self.assertFalse(thread.is_alive())


class RootfulDockerDiagnosticTest(unittest.TestCase):
    def setUp(self):
        source = Path(__file__).with_name('native_rootful_consumer.py')
        function = next(node for node in ast.parse(source.read_text()).body if isinstance(node, ast.FunctionDef) and node.name == 'docker')
        self.process = Mock()
        scope = dict(binary=Path('/private/docker-bin'), socket='unix:///private/docker.sock',
                     environment={}, subprocess=types.SimpleNamespace(run=self.process), sys=sys)
        exec(compile(ast.Module(body=[function], type_ignores=[]), str(source), 'exec'), scope)
        self.docker = scope['docker']

    def test_info_keeps_the_readiness_loop_exception_contract(self):
        self.process.return_value = subprocess.CompletedProcess(['docker', 'info'], 1, b'', b'not ready')
        error = io.StringIO()
        with redirect_stderr(error), self.assertRaises(subprocess.CalledProcessError):
            self.docker('info')
        self.assertEqual(error.getvalue(), '')

    def test_failed_run_exposes_bounded_real_error_without_masking_cli_status(self):
        self.process.return_value = subprocess.CompletedProcess(['docker', 'run'], 127, b'', b'x' * 20000 + b'OCI fixture error')
        error = io.StringIO()
        with redirect_stderr(error), self.assertRaises(subprocess.CalledProcessError) as caught:
            self.docker('run', 'fixture')
        self.assertEqual(caught.exception.returncode, 127)
        self.assertIn('OCI fixture error', error.getvalue())
        self.assertLess(len(error.getvalue()), 8400)
        self.process.return_value = subprocess.CompletedProcess(['docker', 'inspect'], 0, b'identity\n', b'')
        self.assertEqual(self.docker('inspect'), 'identity')

    def test_private_daemons_use_retained_paths_owned_config_and_a_private_containerd(self):
        source = Path(__file__).with_name('native_rootful_consumer.py')
        calls = []

        class SetupComplete(Exception):
            pass

        class OwnedProcess:
            def __init__(self):
                self.returncode = None

            def poll(self):
                return self.returncode

            def terminate(self):
                self.returncode = 0

            def kill(self):
                self.returncode = -9

            def wait(self, timeout=None):
                return self.returncode

        def launch(arguments, **kwargs):
            process = OwnedProcess()
            calls.append((arguments, process))
            return process

        def invoke(arguments, **kwargs):
            if 'import' in arguments:
                raise SetupComplete()
            self.assertIn('info', arguments)
            return subprocess.CompletedProcess(arguments, 0, b'{}', b'')

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / 'bin'
            binary.mkdir()
            probe = root / 'probe'
            probe.write_bytes(b'fixture binary')
            retained = root / 'retained/workspaces'
            retained.mkdir(parents=True)
            logical = root / 'logical/workspace'
            logical.mkdir(parents=True)
            runtime_path = root / 'runtime'
            arguments = [str(source), str(binary), str(probe), str(retained), str(runtime_path)]
            with patch.object(sys, 'argv', arguments), patch.dict('os.environ', {'CAIRN_NATIVE_DISPOSABLE_HOST': '1'}, clear=True), \
                    patch('os.geteuid', return_value=0), patch.object(Path, 'cwd', return_value=logical), \
                    patch.object(Path, 'is_socket', return_value=True), patch('subprocess.Popen', side_effect=launch), \
                    patch('subprocess.run', side_effect=invoke), self.assertRaises(SetupComplete):
                exec(compile(source.read_text(), str(source), 'exec'), {'__name__': 'rootful_fixture_test'})
            self.assertEqual(len(calls), 2)
            containerd, daemon = (item[0] for item in calls)
            self.assertIn('--root=' + str(retained / 'administrator-docker/containerd/daemon'), containerd)
            self.assertIn('--address=' + str(runtime_path / 'containerd.sock'), containerd)
            self.assertIn('--containerd=' + str(runtime_path / 'containerd.sock'), daemon)
            self.assertIn('--data-root=' + str(retained / 'administrator-docker'), daemon)
            self.assertIn('--config-file=' + str(runtime_path / 'daemon.json'), daemon)
            self.assertFalse((logical / 'administrator-docker').exists())
            self.assertTrue(all(process.returncode == 0 for _, process in calls))



class RetainedWorkspaceTest(unittest.TestCase):
    def test_prepared_peer_canary_uses_its_project_directory_after_stop(self):
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory)
            project = 'prepared-project'
            prepared = state / 'native-data/peer/data/workspaces' / project
            prepared.mkdir(parents=True)
            (prepared / 'persisted').write_bytes(b'peer work')
            self.assertEqual((runtime.retained_workspace(state, 'peer', project) / 'persisted').read_bytes(), b'peer work')
            self.assertEqual(runtime.retained_workspace(state, 'ordinary'), state / 'native-data/ordinary/data/workspaces')
            self.assertFalse((prepared.parent / 'persisted').exists())


class FixtureDiskReservationsTest(unittest.TestCase):
    def test_online_grant_and_stale_replay_keep_future_resume_reservations(self):
        reservations = runtime.FixtureDiskReservations()
        api = Mock()
        self.assertEqual(reservations.reserve('run', 256), 256)
        reservations.grow(api, 'run', 'attempt', 384)
        reservations.grow(api, 'run', 'attempt', 256)
        self.assertEqual(api.call_args_list, [
            call('/disk-growth', dict(grants=[dict(attemptId='attempt', allowanceMiB=384, reason='granted')])),
            call('/disk-growth', dict(grants=[dict(attemptId='attempt', allowanceMiB=256, reason='granted')])),
        ])
        # The same fixture ledger survives controller restarts, as it does in main.
        for _ in range(3):
            self.assertEqual(reservations.reserve('run', 256), 384)
        self.assertEqual(reservations.reserve('another-run', 256), 256)

    def test_rejected_grant_does_not_raise_the_next_reservation(self):
        reservations = runtime.FixtureDiskReservations()
        reservations.reserve('run', 256)
        with self.assertRaisesRegex(RuntimeError, 'rejected'):
            reservations.grow(Mock(side_effect=RuntimeError('rejected')), 'run', 'attempt', 384)
        self.assertEqual(reservations.reserve('run', 256), 256)

    def test_docker_and_later_plain_turns_keep_the_largest_reservation(self):
        reservations = runtime.FixtureDiskReservations()
        self.assertEqual(reservations.reserve('run', 2048), 2048)
        reservations.grow(Mock(), 'run', 'attempt', 384)
        self.assertEqual(reservations.reserve('run', 256), 2048)


class DockerProbeBindingTest(unittest.TestCase):
    def test_probe_executable_binding_is_not_shadowed_before_holder_launch(self):
        module = ast.parse(path.read_text())
        main = next(node for node in module.body if isinstance(node, ast.FunctionDef) and node.name == 'main')
        assignments = [node for node in ast.walk(main) if isinstance(node, ast.Name)
                       and isinstance(node.ctx, ast.Store) and node.id == 'probe']
        self.assertEqual(len(assignments), 1, 'The executable path must retain its single binding.')



class ControllerResultTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.exit_file = Path(self.directory.name) / 'attempt.exit'

    def read(self, content):
        self.exit_file.write_text(content)
        return runtime.read_controller_result(self.exit_file)

    def test_legacy_and_workload_seventy_are_not_finalization_failure(self):
        for code in (0, 1, 70, 143, 255):
            with self.subTest(code=code):
                self.assertEqual(self.read(str(code)), {'StatusCode': code, 'FinalizationFailed': False})

    def test_finalization_proof_matches_wait(self):
        self.exit_file.write_text('{"FinalizationFailed":true,"StatusCode":70}')
        expected = {'StatusCode': 70, 'FinalizationFailed': True}
        self.assertEqual(runtime.read_controller_result(self.exit_file), expected)
        self.assertEqual(runtime.match_controller_result(self.exit_file, expected), expected)
        with self.assertRaises(AssertionError):
            runtime.match_controller_result(self.exit_file, {'StatusCode': 70})
        with self.assertRaises(AssertionError):
            runtime.match_controller_result(self.exit_file, {'StatusCode': 1, 'FinalizationFailed': True})
        self.exit_file.write_text('70')
        self.assertEqual(runtime.match_controller_result(self.exit_file, {'StatusCode': 70}),
                         {'StatusCode': 70, 'FinalizationFailed': False})
        with self.assertRaises(AssertionError):
            runtime.match_controller_result(self.exit_file, expected)

    def test_readonly_fault_consumes_authenticated_result_without_workload_log(self):
        self.exit_file.write_text('{"StatusCode":70,"FinalizationFailed":true}')
        proof = {'StatusCode': 70, 'FinalizationFailed': True}
        self.assertEqual(runtime.require_finalization_failure(self.exit_file, proof), proof)
        for wait in ({'StatusCode': 70}, {'StatusCode': 1}, {'StatusCode': 70, 'FinalizationFailed': False}):
            with self.subTest(wait=wait), self.assertRaises(AssertionError):
                runtime.require_finalization_failure(self.exit_file, wait)
        self.exit_file.write_text('70')
        with self.assertRaises(AssertionError):
            runtime.require_finalization_failure(self.exit_file, {'StatusCode': 70})

    def test_short_turn_close_accepts_normal_exit_and_fencing_with_finalization(self):
        for code in (0, 143):
            proof = {'StatusCode': code, 'PhysicalFinalized': True}
            self.exit_file.write_text(json.dumps(proof))
            runtime.require_clean_short_close(self.exit_file, proof)

    def test_short_turn_close_requires_successful_physical_finalization(self):
        for proof in (
            {'StatusCode': 143},
            {'StatusCode': 0, 'PhysicalFinalized': False},
            {'StatusCode': 143, 'PhysicalFinalized': True, 'FinalizationFailed': True},
            {'StatusCode': 70, 'FinalizationFailed': True},
            {'StatusCode': 137, 'PhysicalFinalized': True},
        ):
            self.exit_file.write_text(json.dumps(proof))
            with self.subTest(proof=proof), self.assertRaises(AssertionError):
                runtime.require_clean_short_close(self.exit_file, proof)

    def test_short_turn_close_requires_wait_and_saved_receipt_to_agree(self):
        wait = {'StatusCode': 143, 'PhysicalFinalized': True}
        for change in (
            {'PhysicalFinalized': False},
            {'FinalizationFailed': True},
            {'StatusCode': 0},
        ):
            self.exit_file.write_text(json.dumps(wait | change))
            with self.subTest(change=change), self.assertRaises(AssertionError):
                runtime.require_clean_short_close(self.exit_file, wait)

    def test_only_true_flag_with_code_seventy_is_authenticated(self):
        for content, expected in [
            ('{"StatusCode":70}', False),
            ('{"StatusCode":70,"FinalizationFailed":false}', False),
            ('{"StatusCode":70,"FinalizationFailed":"true"}', False),
            ('{"StatusCode":1,"FinalizationFailed":true}', False),
            ('{"StatusCode":70,"FinalizationFailed":true}', True),
        ]:
            with self.subTest(content=content):
                self.assertEqual(self.read(content)['FinalizationFailed'], expected)

    def test_rejects_malformed_and_invalid_codes(self):
        for content in ('', 'garbage', '{}', 'true', 'null', '[]', '256', '-1',
                        '{"StatusCode":true}', '{"StatusCode":"70"}',
                        '{"StatusCode":70.0}', '{"StatusCode":256}', '{"StatusCode":-1}'):
            with self.subTest(content=content):
                with self.assertRaises(ValueError):
                    self.read(content)


class FixturePoolPressureTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.state = Path(temporary.name)
        self.pool = self.state / 'native-data'
        self.pool.mkdir()
        self.pressure = self.pool / '.fixture-pool-pressure'
        self.budget = dict(limits=dict(diskMiB=8192), slots=2)
        self.budgets = []
        self.free = 4 * 1024**2
        self.ticks = 0
        self.paused = False
        self.allocations = []
        self.enterContext(patch.object(Path, 'is_mount', return_value=True))
        self.enterContext(patch.object(runtime.os, 'statvfs', self.space))
        self.enterContext(patch.object(runtime.os, 'posix_fallocate', self.allocate, create=True))
        self.enterContext(patch.object(runtime.time, 'monotonic', lambda: self.ticks / 10))
        self.enterContext(patch.object(runtime.time, 'sleep', self.sleep))

    def space(self, pool):
        self.assertEqual(pool, self.pool)
        return types.SimpleNamespace(f_blocks=2048, f_frsize=4096, f_bavail=self.free // 4096)

    def allocate(self, fd, offset, length):
        self.assertEqual(offset, self.pressure.stat().st_size)
        self.assertGreater(length, 0)
        self.allocations.append(length)
        runtime.os.ftruncate(fd, offset + length)
        self.free -= length

    def sleep(self, seconds):
        self.assertEqual(seconds, 0.1)
        self.ticks += 1
        # The daemons release blocks after entry, before the next monitor sample.
        if self.ticks in (2, 6):
            self.free += 1024**2
        if self.ticks % 10 == 0:
            self.paused = self.free <= 1024**2

    def api(self, path, body=None, **options):
        if path == '/health':
            return dict(budget=self.budget)
        if path == '/node-budget':
            self.budgets.append(body)
            return
        self.assertEqual(path, '/disks/docker/storage-status')
        return dict(paused=self.paused, waitingFor='disk-space' if self.paused else None)

    def assert_released(self):
        self.assertFalse(self.pressure.exists())
        self.assertEqual(self.budgets, [dict(limits=dict(diskMiB=16384), slots=2), self.budget])

    def test_refills_released_blocks_until_the_monitor_confirms_disk_pause(self):
        with runtime.fixture_pool_pressure(self.state, self.api, 'docker'):
            self.assertTrue(self.paused)
            self.assertEqual(self.ticks, 10)
            self.assertEqual(self.allocations, [3584 * 1024, 1024**2, 1024**2])
            self.assertEqual(self.free, 512 * 1024)
        self.assert_released()

    def test_does_not_accept_a_pause_if_pressure_lifted_during_the_status_read(self):
        def stale_status(path, *args, **options):
            result = self.api(path, *args, **options)
            if path.endswith('/storage-status') and self.paused:
                self.free += 1024**2
            return result

        with self.assertRaisesRegex(AssertionError, 'paused=True, diskWait=True'):
            with runtime.fixture_pool_pressure(self.state, stale_status, 'docker', timeout=2):
                self.fail('Accepted a stale pause after pressure lifted.')
        self.assert_released()

    def test_pressure_alone_or_pause_for_another_reason_cannot_qualify(self):
        def wrong_status(path, *args, **options):
            if path.endswith('/storage-status'):
                if self.ticks % 2:
                    return dict(paused=True, waitingFor='storage-observation')
                return dict(paused=False, waitingFor='disk-space')
            return self.api(path, *args, **options)

        with self.assertRaisesRegex(AssertionError, 'freeBytes=524288, fills=3, statusErrors=0'):
            with runtime.fixture_pool_pressure(self.state, wrong_status, 'docker'):
                self.fail('Accepted a pause without confirmed disk pressure.')
        self.assertEqual(self.ticks, 600)
        self.assert_released()

    def test_status_errors_are_bounded_and_do_not_leak_the_response(self):
        def offline(path, *args, **options):
            if path.endswith('/storage-status'):
                self.assertGreater(options['timeout'], 0)
                self.assertLessEqual(options['timeout'], 1 - self.ticks / 10)
                raise OSError('private response')
            return self.api(path, *args, **options)

        with self.assertRaisesRegex(AssertionError, 'statusErrors=10') as failure:
            with runtime.fixture_pool_pressure(self.state, offline, 'docker', timeout=1):
                self.fail('Accepted missing status.')
        self.assertNotIn('private response', str(failure.exception))
        self.assert_released()

    def test_refill_failure_propagates_and_releases_the_pressure_file_and_budget(self):
        def fail_refill(fd, offset, length):
            if offset:
                raise OSError('allocation failed')
            self.allocate(fd, offset, length)

        with patch.object(runtime.os, 'posix_fallocate', fail_refill):
            with self.assertRaisesRegex(OSError, 'allocation failed'):
                with runtime.fixture_pool_pressure(self.state, self.api, 'docker'):
                    self.fail('Accepted failed allocation.')
        self.assert_released()

    def test_does_not_remove_an_existing_pressure_file(self):
        self.pressure.write_bytes(b'preserve')
        with self.assertRaises(FileExistsError):
            with runtime.fixture_pool_pressure(self.state, self.api, 'docker'):
                self.fail('Reused another pressure file.')
        self.assertEqual(self.pressure.read_bytes(), b'preserve')
        self.assertEqual(self.budgets[-1], self.budget)


class RunningLocalStorageTest(unittest.TestCase):
    def test_waits_for_the_same_unpaused_snapshot_after_local_write_pressure(self):
        ready = dict(paused=False, published=dict(local=True, generation=2))
        samples = [dict(paused=True), dict(availability='unavailable'), ready]
        api = Mock(side_effect=samples)
        with patch.object(runtime.time, 'sleep'):
            snapshot = runtime.running_local_storage(api, 'run')
        self.assertIs(snapshot, ready)
        self.assertIs(snapshot['paused'], False)
        self.assertEqual(api.call_args_list, [call('/disks/run/storage-status')] * len(samples))

    def test_ready_snapshot_is_not_replaced_by_a_later_pressure_observation(self):
        ready = dict(paused=False)
        api = Mock(side_effect=[ready, dict(paused=True)])
        self.assertIs(runtime.running_local_storage(api, 'run'), ready)
        api.assert_called_once_with('/disks/run/storage-status')

    def test_persistent_pressure_fails_at_the_bounded_observation_deadline(self):
        api = Mock(return_value=dict(paused=True))
        with patch.object(runtime.time, 'monotonic', side_effect=[0, 1, 26]), \
                patch.object(runtime.time, 'sleep'):
            with self.assertRaisesRegex(AssertionError, 'Timed out waiting for native runtime evidence'):
                runtime.running_local_storage(api, 'run')
        api.assert_called_once_with('/disks/run/storage-status')


class ReadyControllerHealthTest(unittest.TestCase):
    def test_waits_for_the_first_fresh_native_mode_snapshot_after_restart(self):
        pending = dict(backend='native', status='ok', telemetryAgeMs=0, nativeMode=dict(status='pending'))
        observations = [
            dict(backend='native', status='degraded', telemetryAgeMs=None),
            dict(backend='native', status='degraded', telemetryAgeMs=None),
            dict(backend='native', status='degraded', nativeMode=dict(status='applied')),
            dict(backend='native', status='ok', nativeMode={}),
            pending,
        ]
        api = Mock(side_effect=observations)
        with patch.object(runtime.time, 'sleep'):
            snapshot = runtime.ready_controller_health(api)
        self.assertIs(snapshot, pending)
        self.assertEqual(snapshot['nativeMode']['status'], 'pending')
        self.assertEqual(api.call_args_list, [call('/health', method='GET')] * len(observations))

    def test_returns_first_complete_snapshot_even_if_its_mode_is_unexpected(self):
        applied = dict(backend='native', status='ok', nativeMode=dict(status='applied'))
        api = Mock(return_value=applied)
        self.assertIs(runtime.ready_controller_health(api), applied)
        api.assert_called_once_with('/health', method='GET')


class RetainedHealthTest(unittest.TestCase):
    def test_busy_missing_and_stale_credit_wait_for_the_same_fresh_positive_snapshot(self):
        run = 'stopped-run'
        credited = dict(status='ok', usage=dict(diskBytes=4096),
                        diskGrowth=dict(retainedBytes={run: 4096}))
        observations = [
            dict(status='ok', diskGrowth=dict(retainedBytes={})),
            dict(status='degraded'),
            dict(status='ok', diskGrowth=None),
            dict(status='ok', diskGrowth=dict(retainedBytes={'another-run': 4096})),
            dict(status='ok', diskGrowth=dict(retainedBytes={run: 0})),
            dict(status='degraded', diskGrowth=dict(retainedBytes={run: 4096})),
            credited,
        ]
        api = Mock(side_effect=observations)
        with patch.object(runtime.time, 'sleep'):
            snapshot = runtime.retained_health(api, run)
        # These are the real qualification assertions. Reading an immediate
        # busy snapshot reproduces its KeyError instead of proving any credit.
        self.assertGreater(snapshot['diskGrowth']['retainedBytes'][run], 0)
        self.assertGreater(snapshot['usage']['diskBytes'], 0)
        self.assertIs(snapshot, credited)
        self.assertEqual(api.call_args_list, [call('/health', method='GET')] * len(observations))

    def test_an_already_credited_sample_is_not_replaced_with_another_read(self):
        snapshot = dict(status='ok', diskGrowth=dict(retainedBytes={'run': 7}))
        api = Mock(side_effect=[snapshot, dict(status='ok', diskGrowth=dict(retainedBytes={}))])
        self.assertIs(runtime.retained_health(api, 'run'), snapshot)
        api.assert_called_once_with('/health', method='GET')

    def test_missing_credit_uses_the_existing_bounded_observation_deadline(self):
        api = Mock(return_value=dict(status='ok', diskGrowth=dict(retainedBytes={})))
        with patch.object(runtime.time, 'monotonic', side_effect=[0, 1, 61]), \
                patch.object(runtime.time, 'sleep'):
            with self.assertRaisesRegex(AssertionError, 'Timed out waiting for native runtime evidence'):
                runtime.retained_health(api, 'run')
        api.assert_called_once_with('/health', method='GET')


class ControllerRequestTest(unittest.TestCase):
    def setUp(self):
        # Exercise the fixture's nested API and HTTP framing without starting systemd.
        api = next(node for node in ast.walk(ast.parse(path.read_text()))
                   if isinstance(node, ast.FunctionDef) and node.name == 'api')
        scope = dict(vars(runtime), state=Path('/fixture'), token='fixture')
        exec(compile(ast.Module(body=[api], type_ignores=[]), str(path), 'exec'), scope)

        self.api = scope['api']

    def test_eviction_receipt_reaches_a_peer_that_rejects_after_headers(self):
        client, peer = socket.socketpair()
        send = runtime.host.UnixControllerConnection.send
        received = []

        def send_and_reject(connection, data):
            # Have the peer finish before http.client can make a second write.
            connection.sock = client
            send(connection, data)
            with peer:
                received.append(peer.recv(len(data), socket.MSG_WAITALL))
                peer.sendall(b'HTTP/1.1 409 Conflict\r\nContent-Length: 0\r\nConnection: close\r\n\r\n')

        with client, peer, patch.object(runtime.host.UnixControllerConnection, 'send', send_and_reject):
            client.settimeout(3)
            peer.settimeout(3)
            with self.assertRaises(urllib.error.HTTPError) as caught:
                self.api('/disks/run/evict', {'attempt': 'first'})

        self.assertEqual(caught.exception.code, 409)
        self.assertEqual(len(received), 1)
        self.assertEqual(received[0].split(b'\r\n\r\n', 1)[1], b'{"attempt": "first"}')

    def test_transport_failure_propagates_without_replaying_eviction(self):
        with patch.object(runtime.host.UnixControllerConnection, 'send', side_effect=BrokenPipeError) as send:
            with self.assertRaises(BrokenPipeError):
                self.api('/disks/run/evict', {'attempt': 'first'})
        send.assert_called_once()

    def test_only_explicit_payloads_include_json_in_the_single_write(self):
        for method, route, args, expected in (
            ('POST', '/disks/run/storage-status', (), None),
            ('POST', '/runs/attempt', (), None),
            ('POST', '/runs/attempt/wait', (), None),
            ('DELETE', '/runs/attempt', (), None),
            ('GET', '/health', (), None),
            ('POST', '/runs/attempt/lease', ({'remainingMs': 1000},), b'{"remainingMs": 1000}'),
            ('POST', '/runs/attempt', ({},), b'{}'),
        ):
            with self.subTest(method=method, route=route, args=args):
                connection = runtime.host.UnixControllerConnection
                with patch.object(connection, 'send') as send, patch.object(connection, 'getresponse') as response:
                    response.return_value.status = 200
                    response.return_value.read.return_value = b'{}'
                    self.api(route, *args, method=method)

                send.assert_called_once()
                headers, body = send.call_args.args[0].split(b'\r\n\r\n', 1)
                self.assertTrue(headers.startswith(f'{method} {route} HTTP/1.1\r\n'.encode()))
                self.assertEqual(body, expected or b'')
                if expected is not None:
                    self.assertIn(f'Content-Length: {len(expected)}'.encode(), headers.split(b'\r\n'))


class CompletedLocalDiskTest(unittest.TestCase):
    def status(self):
        return dict(mode='native', availability='available', localBytes=4096, paused=False, waitingFor=None)

    def receipt(self):
        return dict(storage='local-directory-v1', logicalBytes=4096, allocatedBytes=8192, files=1)

    def test_stopped_directory_requires_retained_data_and_inspection_under_lease(self):
        receipt = self.receipt()
        manager = Mock(return_value=receipt)
        api = Mock(return_value=self.status())
        self.assertIs(runtime.completed_local_disk(api, manager, 'run'), receipt)
        api.assert_called_once_with('/disks/run/storage-status')
        manager.assert_called_once_with('inspect', run='run')

    def test_vm_image_missing_paused_or_unallocated_data_is_not_a_clean_close(self):
        for change in (dict(mode='vm-image'), dict(availability='unavailable'), dict(paused=True)):
            with self.subTest(change=change), self.assertRaises(AssertionError):
                runtime.completed_local_disk(Mock(return_value=self.status() | change), Mock(return_value=self.receipt()), 'run')
        for change in (dict(storage='journal'), dict(allocatedBytes=0)):
            with self.subTest(change=change), self.assertRaises(AssertionError):
                runtime.completed_local_disk(Mock(return_value=self.status()), Mock(return_value=self.receipt() | change), 'run')


if __name__ == '__main__':
    unittest.main()
