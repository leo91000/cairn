#!/usr/bin/env python3
"""Start the Firecracker guest's Docker daemon on demand from guest PID 1."""

import http.client
import json
import os
import secrets
import select
import signal
import socket
import struct
import subprocess
import sys
import time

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


def peer_uid(stream):
    return CREDENTIALS.unpack(
        stream.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, CREDENTIALS.size)
    )[1]


def caller_payload():
    # The kernel's exec environment precedes Python's locale coercion.
    with open("/proc/self/environ", "rb") as original:
        entries = original.read().split(b"\0")
    environment = {}
    for entry in entries:
        key, separator, value = entry.partition(b"=")
        if separator:
            environment[os.fsdecode(key)] = os.fsdecode(value)
    mask = os.umask(0)
    os.umask(mask)
    payload = json.dumps({"cwd": os.getcwd(), "environment": environment, "umask": mask}).encode()
    if len(payload) > MAX_ACTIVATION_BYTES:
        raise SystemExit("Guest Docker activation request is too large")
    return payload


def rendezvous(token):
    return "\0cairn-docker-" + token


def start():
    payload = caller_payload()
    token = secrets.token_hex(16)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
        listener.bind(rendezvous(token))
        listener.listen()
        listener.settimeout(0.1)
        authorization = subprocess.Popen(
            [
                "/usr/bin/sudo", "-n", "/usr/bin/docker", "--config",
                "/oldroot/mnt/docker-config", "cairngueststart", token,
            ],
            stdin=subprocess.DEVNULL,
        )
        try:
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                if authorization.poll() is not None:
                    # No privileged connection received a request.
                    return 75
                try:
                    client, _ = listener.accept()
                except TimeoutError:
                    continue
                with client:
                    if peer_uid(client) != 0:
                        continue
                    client.settimeout(5)
                    # The environment travels outside the sudo command's I/O,
                    # including when its input and output are audited.
                    client.sendall(payload)
                    client.shutdown(socket.SHUT_WR)
                return 0 if authorization.wait(timeout=6) == 0 else 1
            return 1
        finally:
            if authorization.poll() is None:
                try:
                    authorization.terminate()
                except OSError:
                    pass


def activate_as_root(token):
    uid = int(os.environ.get("SUDO_UID", 0))
    if uid not in (0, AGENT_ID) or (uid == AGENT_ID and os.environ.get("SUDO_GID") != str(AGENT_ID)):
        raise SystemExit("Unsupported managed guest identity")
    if len(token) != 32 or any(character not in "0123456789abcdef" for character in token):
        raise SystemExit("Invalid guest Docker activation address")
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as caller:
        caller.settimeout(5)
        caller.connect(rendezvous(token))
        if peer_uid(caller) != uid:
            raise SystemExit("Guest Docker activation identity mismatch")
        with caller.makefile("rb") as request:
            payload = request.read(MAX_ACTIVATION_BYTES + 1)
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
        if peer_uid(client) != 0:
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
    if sys.argv[1:] == ["start"]:
        raise SystemExit(start())
    elif len(sys.argv) == 3 and sys.argv[1] == "activate" and os.geteuid() == 0:
        activate_as_root(sys.argv[2])
    elif sys.argv[1:] == ["daemon"]:
        daemon_entry()
    elif not sys.argv[1:] and os.geteuid() == 0:
        serve()
    else:
        raise SystemExit("Unknown guest Docker service command")
