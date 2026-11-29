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
from unittest.mock import patch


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
                patch.object(GUEST_DOCKER, "activity", activity),
            ):
                listener.bind(path)
                listener.listen()
                listener.settimeout(0.25)
                workers = [
                    threading.Thread(target=GUEST_DOCKER.observe_activity, args=(listener, stopping))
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

    def test_activity_accepts_a_slow_successful_inventory(self):
        with tempfile.TemporaryDirectory() as root:
            path = str(Path(root) / "docker.sock")
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
                listener.bind(path)
                listener.listen()
                listener.settimeout(3)

                def reply():
                    client, _ = listener.accept()
                    with client:
                        client.settimeout(3)
                        client.recv(4096)
                        time.sleep(0.75)
                        try:
                            client.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n[{}]")
                        except BrokenPipeError:
                            pass

                server = threading.Thread(target=reply)
                server.start()
                try:
                    with patch.object(GUEST_DOCKER, "DOCKER_SOCKET", path):
                        self.assertEqual(GUEST_DOCKER.activity(), b"1")
                finally:
                    server.join()


if __name__ == "__main__":
    unittest.main()
