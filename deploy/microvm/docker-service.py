#!/usr/bin/env python3
"""Start the Firecracker guest's Docker daemon on demand from guest PID 1."""

import base64
import http.client
import json
import os
import secrets
import signal
import socket
import struct
import subprocess
import sys
import threading
import time

RUNTIME = "/run/cairn-guest-docker"
ACTIVATION = RUNTIME + "/privileged/start.sock"
ACTIVITY = RUNTIME + "/activity.sock"
LOG = RUNTIME + "/privileged/dockerd.log"
DOCKER_SOCKET = "/var/run/docker.sock"
AGENT_ID = 1000
# Linux exec accepts up to six MiB of arguments and environment. Allow for
# base64 expansion and the working directory.
MAX_ACTIVATION_BYTES = 9 * 1024 * 1024
ACTIVITY_WORKERS = 4
# Leave headroom within the environment supervisor's two-second budget.
ACTIVITY_TIMEOUT_SECONDS = 1.9
# Cover the wrapper's 200 readiness polls with room for command startup.
DAEMON_STARTUP_SECONDS = 25
STARTUP_PROBE_SECONDS = 0.25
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
        environment = base64.b64encode(original.read()).decode("ascii")
    mask = os.umask(0)
    os.umask(mask)
    cwd = base64.b64encode(os.getcwdb()).decode("ascii")
    payload = json.dumps({"cwd": cwd, "environment": environment, "umask": mask}).encode()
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


def interrupt_probe(probe_socket):
    try:
        probe_socket.shutdown(socket.SHUT_RDWR)
    except OSError:
        pass  # The request may have completed as the deadline expired.


def activity(timeout=ACTIVITY_TIMEOUT_SECONDS):
    """Return None for a missing socket, or an observed inventory status."""
    # Use Docker's socket directly so observing an idle guest cannot start it.
    if not os.path.exists(DOCKER_SOCKET):
        return None
    connection = DockerConnection("localhost", timeout=timeout)
    deadline = time.monotonic() + timeout
    watchdog = None
    try:
        connection.connect()
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return b"?"
        # Socket timeouts bound individual reads. Interrupt the original
        # socket at the overall deadline, including close-delimited responses.
        watchdog = threading.Timer(remaining, interrupt_probe, args=(connection.sock,))
        watchdog.daemon = True
        watchdog.start()
        connection.request("GET", "/containers/json")
        with connection.getresponse() as response:
            if response.status != 200:
                return b"?"
            payload = response.read(1_000_001)
            # A sized read can end early without raising IncompleteRead.
            if len(payload) > 1_000_000 or response.length not in (0, None):
                return b"?"
        containers = json.loads(payload)
        if isinstance(containers, list) and time.monotonic() < deadline:
            return b"1" if containers else b"0"
    except (OSError, ValueError, http.client.HTTPException):
        pass
    finally:
        if watchdog is not None:
            watchdog.cancel()
        connection.close()
    return b"?"


class Daemon:
    def __init__(self, process):
        self.process = process
        self.startup_deadline = time.monotonic() + DAEMON_STARTUP_SECONDS
        self.ready = threading.Event()

    def starting(self):
        return (
            not self.ready.is_set()
            and time.monotonic() < self.startup_deadline
            and self.process.poll() is None
        )


def observe_docker(daemon, inventory_seen):
    if daemon is not None and daemon.starting():
        deadline = time.monotonic() + ACTIVITY_TIMEOUT_SECONDS
        result = activity(STARTUP_PROBE_SECONDS)
        if result in (None, b"?"):
            # Docker binds its socket before it begins serving requests.
            if daemon.starting():
                return b"1"
            # Startup ended during the short probe. Use the remaining budget.
            result = activity(max(0, deadline - time.monotonic()))
    else:
        result = activity()

    if result in (b"0", b"1"):
        inventory_seen.set()
        if daemon is not None:
            daemon.ready.set()
        return result

    # After activation the daemon may have served clients before the first
    # inventory. An exited process and a missing socket cannot prove inactivity.
    if result is None and daemon is None and not inventory_seen.is_set():
        return b"0"
    return b"?"


def daemon_entry():
    # This process has already dropped to the caller's UID. Resolve the working
    # directory there and let the original sudo command authorize startup.
    request = json.loads(sys.stdin.buffer.read(MAX_ACTIVATION_BYTES))
    os.chdir(base64.b64decode(request["cwd"], validate=True))
    os.umask(request["umask"])
    environment = {}
    for entry in base64.b64decode(request["environment"], validate=True).split(b"\0"):
        key, separator, value = entry.partition(b"=")
        if separator:
            environment[key] = value
    with open(os.devnull, "rb") as empty:
        os.dup2(empty.fileno(), sys.stdin.fileno())
    os.execve(
        "/usr/bin/sudo",
        ["/usr/bin/sudo", "-n", "dockerd", "--host=unix://" + DOCKER_SOCKET],
        environment,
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
            if daemon is None or daemon.process.poll() is not None:
                daemon = Daemon(launch(packet, uid))
            client.sendall(b"1")
        except OSError:
            print("Could not launch guest Docker", file=sys.stderr)
    return daemon


def observe_activity(listener, stopping, read_activity):
    while not stopping.is_set():
        try:
            client, _ = listener.accept()
        except TimeoutError:
            continue
        except OSError:
            return
        with client:
            try:
                client.sendall(read_activity())
            except OSError:
                pass


def serve():
    daemon = None
    stopping = threading.Event()
    inventory_seen = threading.Event()

    def stop(_signal, _frame):
        stopping.set()

    def read_activity():
        return observe_docker(daemon, inventory_seen)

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
            observation.settimeout(0.25)
            for _ in range(ACTIVITY_WORKERS):
                threading.Thread(
                    target=observe_activity, args=(observation, stopping, read_activity), daemon=True
                ).start()
            activation.bind(ACTIVATION)
            activation.listen()
            activation.settimeout(1)
            with open(RUNTIME + "/ready", "x", encoding="utf-8"):
                pass
            while not stopping.is_set():
                try:
                    daemon = activate(activation, daemon)
                except TimeoutError:
                    continue
    finally:
        stopping.set()
        if daemon is not None and daemon.process.poll() is None:
            daemon.process.terminate()
            try:
                daemon.process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                daemon.process.kill()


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
