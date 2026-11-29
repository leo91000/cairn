#!/usr/bin/env python3
"""Start the Firecracker guest's Docker daemon on demand from guest PID 1."""

import os
import signal
import socket
import subprocess
import sys

SOCKET = "/run/cairn-docker/start.sock"
LOG = "/run/cairn-docker/dockerd.log"


def start():
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(5)
        client.connect(SOCKET)
        if client.recv(1) != b"1":
            raise SystemExit("Guest Docker daemon could not start")


def serve():
    daemon = None
    stopping = False

    def stop(_signal, _frame):
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
            # PID 1 creates the socket's parent with mode 0700. Connecting
            # requests a fixed action without accepting any client parameters.
            listener.bind(SOCKET)
            listener.listen()
            listener.settimeout(1)
            while not stopping:
                try:
                    client, _ = listener.accept()
                except TimeoutError:
                    continue
                with client:
                    try:
                        if daemon is None or daemon.poll() is not None:
                            with open(LOG, "w", encoding="utf-8") as log:
                                daemon = subprocess.Popen(
                                    ["/usr/bin/dockerd", "--host=unix:///var/run/docker.sock"],
                                    stdin=subprocess.DEVNULL,
                                    stdout=log,
                                    stderr=subprocess.STDOUT,
                                    env={"HOME": "/root", "PATH": "/usr/sbin:/usr/bin:/sbin:/bin"},
                                )
                    except OSError as error:
                        print(f"Could not launch guest Docker: {error}", file=sys.stderr)
                        continue
                    try:
                        client.sendall(b"1")
                    except OSError:
                        pass
    finally:
        if daemon is not None and daemon.poll() is None:
            daemon.terminate()
            try:
                daemon.wait(timeout=2)
            except subprocess.TimeoutExpired:
                daemon.kill()


if __name__ == "__main__":
    if os.geteuid() != 0:
        raise SystemExit("Guest Docker service requires root")
    if sys.argv[1:] == ["start"]:
        start()
    elif not sys.argv[1:]:
        serve()
    else:
        raise SystemExit("Unknown guest Docker service command")
