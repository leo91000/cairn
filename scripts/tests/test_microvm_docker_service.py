"""Test Docker activity against a disposable guest API socket."""

import base64
import importlib.util
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import Mock, patch


SERVICE = Path(__file__).resolve().parents[2] / "deploy/microvm/docker-service.py"
SPEC = importlib.util.spec_from_file_location("guest_docker_service", SERVICE)
GUEST_DOCKER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(GUEST_DOCKER)


class DockerActivityTests(unittest.TestCase):
    def test_activation_preserves_the_exec_environment(self):
        script = (
            "import runpy, sys\n"
            "module = runpy.run_path(sys.argv[1])\n"
            "sys.stdout.buffer.write(module['caller_payload']())\n"
        )
        for environment in ({b"LC_CTYPE": b"C"}, {}, {b"CAIRN_TEST": b"\xe9"}):
            with self.subTest(environment=environment):
                with tempfile.TemporaryDirectory() as temporary:
                    cwd = os.fsencode(temporary) + b"/probe-\xe9"
                    os.mkdir(cwd)
                    result = subprocess.run(
                        [sys.executable, "-I", "-S", "-c", script, str(SERVICE)],
                        cwd=cwd,
                        env=environment,
                        capture_output=True,
                        check=True,
                        timeout=5,
                    )
                    payload = json.loads(result.stdout)
                    expected = b"".join(key + b"=" + value + b"\0" for key, value in environment.items())
                    self.assertEqual(base64.b64decode(payload["cwd"]), cwd)
                    self.assertEqual(base64.b64decode(payload["environment"]), expected)

    def test_activity_serves_overlapping_observations(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = str(Path(temporary) / "activity.sock")
            stopping = threading.Event()
            concurrent = threading.Barrier(2, timeout=2)

            def activity():
                concurrent.wait()
                return b"1"

            with (
                socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener,
                socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as first,
                socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as second,
            ):
                listener.bind(path)
                listener.listen()
                listener.settimeout(0.25)
                workers = [
                    threading.Thread(target=GUEST_DOCKER.observe_activity, args=(listener, stopping, activity))
                    for _ in range(GUEST_DOCKER.ACTIVITY_WORKERS)
                ]
                for worker in workers:
                    worker.start()
                try:
                    for client in (first, second):
                        client.settimeout(2)
                        client.connect(path)
                    self.assertEqual(first.recv(1), b"1")
                    self.assertEqual(second.recv(1), b"1")
                finally:
                    stopping.set()
                    for worker in workers:
                        worker.join()

    def test_starting_daemon_holds_environment_before_http_is_ready(self):
        with tempfile.TemporaryDirectory() as root:
            path = str(Path(root) / "docker.sock")
            daemon = GUEST_DOCKER.Daemon(Mock(poll=Mock(return_value=None)))
            inventory_seen = threading.Event()
            with patch.object(GUEST_DOCKER, "DOCKER_SOCKET", path):
                self.assertEqual(GUEST_DOCKER.observe_docker(daemon, inventory_seen), b"1")
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
                    listener.bind(path)
                    listener.listen()
                    # Moby listens on this socket before it serves HTTP.
                    self.assertEqual(GUEST_DOCKER.observe_docker(daemon, inventory_seen), b"1")

    def test_startup_preserves_real_inventory_and_has_a_deadline(self):
        process = Mock(poll=Mock(return_value=None))
        inventory_seen = threading.Event()
        with patch.object(GUEST_DOCKER.time, "monotonic", return_value=0) as clock:
            with patch.object(GUEST_DOCKER, "activity", side_effect=[b"0", b"?", b"?", b"?"]) as probe:
                daemon = GUEST_DOCKER.Daemon(process)
                self.assertEqual(GUEST_DOCKER.observe_docker(daemon, inventory_seen), b"0")
                self.assertEqual(GUEST_DOCKER.observe_docker(daemon, inventory_seen), b"?")
                probe.assert_called_with()

                daemon = GUEST_DOCKER.Daemon(process)
                clock.return_value = GUEST_DOCKER.DAEMON_STARTUP_SECONDS
                self.assertEqual(GUEST_DOCKER.observe_docker(daemon, inventory_seen), b"?")
                probe.assert_called_with()

                daemon = GUEST_DOCKER.Daemon(process)
                process.poll.return_value = 1
                self.assertEqual(GUEST_DOCKER.observe_docker(daemon, inventory_seen), b"?")
                probe.assert_called_with()

    def test_missing_socket_after_readiness_is_unknown(self):
        with tempfile.TemporaryDirectory() as root:
            path = str(Path(root) / "lost.sock")
            with patch.object(GUEST_DOCKER, "DOCKER_SOCKET", path):
                for startup_expired in (False, True):
                    with self.subTest(startup_expired=startup_expired):
                        inventory_seen = threading.Event()
                        self.assertEqual(GUEST_DOCKER.observe_docker(None, inventory_seen), b"0")
                        process = Mock(poll=Mock(return_value=None))
                        daemon = GUEST_DOCKER.Daemon(process)
                        if startup_expired:
                            daemon.startup_deadline = 0
                        with patch.object(GUEST_DOCKER, "activity", return_value=b"1"):
                            self.assertEqual(GUEST_DOCKER.observe_docker(daemon, inventory_seen), b"1")

                        self.assertEqual(GUEST_DOCKER.observe_docker(daemon, inventory_seen), b"?")
                        process.poll.return_value = 1
                        self.assertEqual(GUEST_DOCKER.observe_docker(daemon, inventory_seen), b"?")
                        replacement = GUEST_DOCKER.Daemon(process)
                        self.assertEqual(GUEST_DOCKER.observe_docker(replacement, inventory_seen), b"?")

    def test_missing_socket_after_unobserved_daemon_exit_is_unknown(self):
        inventory_seen = threading.Event()
        daemon = GUEST_DOCKER.Daemon(Mock(poll=Mock(return_value=1)))
        with tempfile.TemporaryDirectory() as root:
            path = str(Path(root) / "lost.sock")
            with patch.object(GUEST_DOCKER, "DOCKER_SOCKET", path):
                self.assertEqual(GUEST_DOCKER.observe_docker(None, inventory_seen), b"0")
                self.assertEqual(GUEST_DOCKER.observe_docker(daemon, inventory_seen), b"?")

    def test_activity_accepts_a_slow_successful_inventory(self):
        response = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n[{}]"
        status, _ = self.observe_response((response,), delay=0.75)
        self.assertEqual(status, b"1")

    def test_activity_rejects_a_truncated_inventory(self):
        response = b"HTTP/1.1 200 OK\r\nContent-Length: 24\r\n\r\n[]"
        status, _ = self.observe_response((response,))
        self.assertEqual(status, b"?")

    def test_activity_uses_one_deadline_for_headers_and_body(self):
        response = (
            b"HTTP/1.1 200 OK\r\n",
            b"Connection: close\r\nContent-Length: 2\r\n\r\n",
            b"[]",
        )
        status, last_chunk_started = self.observe_response(response, delay=0.2, timeout=0.5)
        self.assertEqual(status, b"?")
        self.assertFalse(last_chunk_started)

    def observe_response(self, response, *, delay=0, timeout=GUEST_DOCKER.ACTIVITY_TIMEOUT_SECONDS):
        with tempfile.TemporaryDirectory() as root:
            path = str(Path(root) / "docker.sock")
            last_chunk_started = threading.Event()
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
                listener.bind(path)
                listener.listen()
                listener.settimeout(3)

                def reply():
                    client, _ = listener.accept()
                    with client:
                        client.settimeout(3)
                        client.recv(4096)
                        for index, chunk in enumerate(response):
                            time.sleep(delay)
                            if index == len(response) - 1:
                                last_chunk_started.set()
                            try:
                                client.sendall(chunk)
                            except BrokenPipeError:
                                return

                server = threading.Thread(target=reply)
                server.start()
                try:
                    with patch.object(GUEST_DOCKER, "DOCKER_SOCKET", path):
                        result = GUEST_DOCKER.activity(timeout)
                        return result, last_chunk_started.is_set()
                finally:
                    server.join()


if __name__ == "__main__":
    unittest.main()
