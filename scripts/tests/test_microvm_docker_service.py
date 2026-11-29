"""Test Docker activity against a disposable guest API socket."""

import importlib.util
from pathlib import Path
import socket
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
