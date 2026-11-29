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
ACTIVATION = RUNTIME + "/start.sock"
ACTIVITY = RUNTIME + "/activity.sock"
LOG = RUNTIME + "/privileged/dockerd.log"
DOCKER_SOCKET = "/var/run/docker.sock"
AGENT_ID = 1000
MAX_ACTIVATION_BYTES = 128 * 1024
CREDENTIALS = struct.Struct("3i")
SERVICE = "/oldroot/mnt/docker-service.py"


def start():
    mask = os.umask(0)
    os.umask(mask)
    request = json.dumps({"cwd": os.getcwd(), "environment": dict(os.environ), "umask": mask}).encode()
    if len(request) > MAX_ACTIVATION_BYTES:
        raise SystemExit("Guest Docker activation request is too large")
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as client:
        client.settimeout(5)
        # Linux assigns a private abstract reply address.
        client.bind("")
        client.connect(ACTIVATION)
        client.sendall(request)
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
    packet, ancillary, flags, address = listener.recvmsg(
        MAX_ACTIVATION_BYTES, socket.CMSG_SPACE(CREDENTIALS.size)
    )
    if not address or flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC):
        return daemon
    uid = next(
        (
            CREDENTIALS.unpack(data)[1]
            for level, kind, data in ancillary
            if level == socket.SOL_SOCKET and kind == socket.SCM_CREDENTIALS
        ),
        None,
    )
    result = b"?"
    if uid in (0, AGENT_ID):
        try:
            if daemon is None or daemon.poll() is not None:
                daemon = launch(packet, uid)
            result = b"1"
        except OSError:
            print("Could not launch guest Docker", file=sys.stderr)
    try:
        listener.sendto(result, socket.MSG_DONTWAIT, address)
    except OSError:
        pass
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
            socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as activation,
            socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as observation,
        ):
            # Observation exposes one byte and accepts no client input.
            observation.bind(ACTIVITY)
            os.chmod(ACTIVITY, 0o666)
            observation.listen()
            activation.setsockopt(socket.SOL_SOCKET, socket.SO_PASSCRED, 1)
            activation.bind(ACTIVATION)
            os.chown(ACTIVATION, 0, AGENT_ID)
            os.chmod(ACTIVATION, 0o660)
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
        start()
    elif sys.argv[1:] == ["daemon"]:
        daemon_entry()
    elif not sys.argv[1:] and os.geteuid() == 0:
        serve()
    else:
        raise SystemExit("Unknown guest Docker service command")
