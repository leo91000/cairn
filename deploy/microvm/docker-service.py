#!/usr/bin/env python3
"""Start the Firecracker guest's Docker daemon on demand from guest PID 1."""

import http.client
import json
import os
import select
import signal
import socket
import subprocess
import sys

RUNTIME = "/run/cairn-guest-docker"
ACTIVATION = RUNTIME + "/privileged/start.sock"
ACTIVITY = RUNTIME + "/activity.sock"
LOG = RUNTIME + "/privileged/dockerd.log"
DOCKER_SOCKET = "/var/run/docker.sock"
SYSTEM_ENV = {"HOME": "/root", "PATH": "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"}


def start():
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(5)
        client.connect(ACTIVATION)
        if client.recv(1) != b"1":
            raise SystemExit("Guest Docker daemon could not start")


class DockerConnection(http.client.HTTPConnection):
    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(self.timeout)
        self.sock.connect(DOCKER_SOCKET)


def activity():
    # Use Docker's socket directly so observing an idle guest cannot start it.
    if not os.path.exists(DOCKER_SOCKET):
        return b"0"
    connection = DockerConnection("localhost", timeout=0.5)
    try:
        connection.request("GET", "/containers/json")
        response = connection.getresponse()
        if response.status == 200:
            payload = response.read(1_000_001)
            if len(payload) <= 1_000_000:
                containers = json.loads(payload)
                if isinstance(containers, list):
                    return b"1" if containers else b"0"
    except (OSError, ValueError, http.client.HTTPException):
        pass
    finally:
        connection.close()
    return b"?"


def launch():
    with open(LOG, "w", encoding="utf-8") as log:
        return subprocess.Popen(
            ["dockerd", "--host=unix://" + DOCKER_SOCKET],
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=subprocess.STDOUT,
            env=SYSTEM_ENV,
        )


def serve():
    daemon = None
    stopping = False

    def stop(_signal, _frame):
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    try:
        with (
            socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as activation,
            socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as observation,
        ):
            # Observation exposes only one byte, with no Docker authority or
            # client parameters. Starting the daemon requires the private path.
            observation.bind(ACTIVITY)
            os.chmod(ACTIVITY, 0o666)
            observation.listen()
            activation.bind(ACTIVATION)
            activation.listen()
            while not stopping:
                readable, _, _ = select.select([activation, observation], [], [], 1)
                for listener in readable:
                    client, _ = listener.accept()
                    with client:
                        if listener is activation:
                            try:
                                if daemon is None or daemon.poll() is not None:
                                    daemon = launch()
                                result = b"1"
                            except OSError as error:
                                print(f"Could not launch guest Docker: {error}", file=sys.stderr)
                                result = b"?"
                        else:
                            result = activity()
                        try:
                            client.sendall(result)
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
