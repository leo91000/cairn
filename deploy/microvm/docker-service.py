#!/usr/bin/env python3
"""Start the Firecracker guest's Docker daemon on demand from guest PID 1."""

import http.client
import json
import os
import select
import signal
import socket
import struct
import subprocess
import sys

RUNTIME = "/run/cairn-guest-docker"
ACTIVATION = RUNTIME + "/privileged/start.sock"
ACTIVITY = RUNTIME + "/activity.sock"
LOG = RUNTIME + "/privileged/dockerd.log"
DOCKER_SOCKET = "/var/run/docker.sock"
AGENT_ID = 1000
# Linux exec accepts up to six MiB of arguments and environment. JSON can
# escape one byte into six bytes.
MAX_ACTIVATION_BYTES = 40 * 1024 * 1024
CREDENTIALS = struct.Struct("3i")
CALLER = struct.Struct("!H")
SERVICE = "/oldroot/mnt/docker-service.py"


def request():
    mask = os.umask(0)
    os.umask(mask)
    payload = json.dumps({"cwd": os.getcwd(), "environment": dict(os.environ), "umask": mask}).encode()
    if len(payload) > MAX_ACTIVATION_BYTES:
        raise SystemExit("Guest Docker activation request is too large")
    sys.stdout.buffer.write(payload)


def activate_as_root():
    uid = int(os.environ.get("SUDO_UID", 0))
    if uid not in (0, AGENT_ID) or (uid == AGENT_ID and os.environ.get("SUDO_GID") != str(AGENT_ID)):
        raise SystemExit("Unsupported managed guest identity")
    payload = sys.stdin.buffer.read(MAX_ACTIVATION_BYTES + 1)
    if not payload or len(payload) > MAX_ACTIVATION_BYTES:
        raise SystemExit("Invalid guest Docker activation request")
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(5)
        client.connect(ACTIVATION)
        client.sendall(CALLER.pack(uid))
        client.sendall(payload)
        client.shutdown(socket.SHUT_WR)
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
    # Leave headroom within the environment supervisor's two-second budget.
    connection = DockerConnection("localhost", timeout=1.9)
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


def daemon_entry():
    # This process has already dropped to the caller's UID. Resolve the working
    # directory there and let the original sudo command authorize startup.
    request = json.loads(sys.stdin.buffer.read(MAX_ACTIVATION_BYTES))
    os.chdir(request["cwd"])
    os.umask(request["umask"])
    with open(os.devnull, "rb") as empty:
        os.dup2(empty.fileno(), sys.stdin.fileno())
    os.execve(
        "/usr/bin/sudo",
        ["/usr/bin/sudo", "-n", "dockerd", "--host=unix://" + DOCKER_SOCKET],
        request["environment"],
    )


def launch(packet, uid):
    # Keep workload environment data in memory. The privileged process never
    # evaluates it or uses it as its own environment.
    with (
        os.fdopen(os.memfd_create("cairn-docker-activation", os.MFD_CLOEXEC), "w+b") as request,
        open(LOG, "w", encoding="utf-8") as log,
    ):
        request.write(packet)
        request.seek(0)
        return subprocess.Popen(
            ["/usr/bin/python3", "-I", "-S", SERVICE, "daemon"],
            stdin=request,
            stdout=log,
            stderr=subprocess.STDOUT,
            user=uid,
            group=uid,
            extra_groups=(),
            env={},
        )


def activate(listener, daemon):
    client, _ = listener.accept()
    with client:
        client.settimeout(3)
        _, uid, _ = CREDENTIALS.unpack(
            client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, CREDENTIALS.size)
        )
        if uid != 0:
            return daemon
        try:
            with client.makefile("rb") as reader:
                caller = reader.read(CALLER.size)
                packet = reader.read(MAX_ACTIVATION_BYTES + 1)
            if len(caller) != CALLER.size or not packet or len(packet) > MAX_ACTIVATION_BYTES:
                return daemon
            uid, = CALLER.unpack(caller)
            if uid not in (0, AGENT_ID):
                return daemon
            if daemon is None or daemon.poll() is not None:
                daemon = launch(packet, uid)
            client.sendall(b"1")
        except OSError:
            print("Could not launch guest Docker", file=sys.stderr)
    return daemon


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
            # Observation exposes one byte and accepts no client input.
            observation.bind(ACTIVITY)
            os.chmod(ACTIVITY, 0o666)
            observation.listen()
            activation.bind(ACTIVATION)
            activation.listen()
            with open(RUNTIME + "/ready", "x", encoding="utf-8"):
                pass
            while not stopping:
                readable, _, _ = select.select([observation, activation], [], [], 1)
                if activation in readable:
                    daemon = activate(activation, daemon)
                if observation in readable:
                    client, _ = observation.accept()
                    with client:
                        try:
                            client.sendall(activity())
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
    if sys.argv[1:] == ["request"]:
        request()
    elif sys.argv[1:] == ["activate"] and os.geteuid() == 0:
        activate_as_root()
    elif sys.argv[1:] == ["daemon"]:
        daemon_entry()
    elif not sys.argv[1:] and os.geteuid() == 0:
        serve()
    else:
        raise SystemExit("Unknown guest Docker service command")
