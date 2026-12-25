#!/usr/bin/python3 -I
"""Run disposable foreground tools against the native administrator mbx pool."""
import argparse
import ctypes
import json
import os
from pathlib import Path
import re
import select
import signal
import subprocess
import sys
import time

BIN = Path(__file__).resolve().parent
DEFAULTS = {
    "idleSeconds": 900,
    "pressureIdleSeconds": 120,
    "expireSeconds": 0,
    "stopGraceSeconds": 30,
}


def configuration(memory):
    cache = json.loads(os.environ["CAIRN_BUILD_CACHE"])
    namespace = cache["namespace"]
    pool = cache["pool"]
    if cache["client"] != "administrator" or not re.fullmatch(
        r"[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}", namespace
    ):
        raise ValueError("Invalid administrator pool")
    for value in (pool["memoryMiB"], pool["cpus"]):
        if type(value) is not int or value < 1:
            raise ValueError("Invalid pool budget")
    if not 0 < memory <= pool["memoryMiB"]:
        raise ValueError("Invalid reservation")

    try:
        policy = json.loads((BIN.parent / "resources" / f"{namespace}.json").read_text())
    except FileNotFoundError:
        policy = {}
    if not isinstance(policy, dict):
        raise ValueError("Invalid resource policy")
    for field, seconds in policy.items():
        minimum = 0 if field == "expireSeconds" else 1
        if field not in DEFAULTS or type(seconds) is not int or not minimum <= seconds <= 86400:
            raise ValueError("Invalid policy field or delay")

    directory = BIN.parent / "cache" / namespace
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    env = {
        "HOME": os.environ["HOME"],
        "PATH": "/usr/bin:/bin",
        "MBX_CACHE_DIR": str(directory),
        "MBX_SCHEDULER": "true",
        "MBX_SCHEDULER_PRESSURE": "true",
        # With pinned mbx 2.5.1, run the reservation worker directly.
        # Otherwise a second mbx can outlive a killed supervisor while
        # queued, before the pipe holder starts and can see EOF.
        "MBX_RESERVE_WORKER": "1",
        "MBX_SCHEDULER_CPUS": str(pool["cpus"]),
        "MBX_SCHEDULER_MEMORY": f"{pool['memoryMiB']}MiB",
    }
    return {**DEFAULTS, **policy}, env


def under_pressure():
    try:
        psi = Path("/proc/pressure/memory").read_text()
    except OSError:
        return False
    match = re.search(r"^some avg10=([\d.]+)", psi, re.MULTILINE)
    return bool(match and float(match[1]) >= 10)


def log(message):
    # A quiet agent may stop draining a busy service's stderr. Bound our
    # own write without changing file status flags shared with that service.
    def timeout(_signum, _frame):
        raise TimeoutError

    previous = signal.signal(signal.SIGALRM, timeout)
    try:
        signal.setitimer(signal.ITIMER_REAL, 0.1)
        line = f"Cairn: {message}\n".encode()
        return os.write(2, line) == len(line)
    except OSError:
        return False
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)


class Control:
    def __init__(self, policy):
        self.policy = policy
        self.buffer = b""
        self.keep()

    def keep(self):
        self.renewed = time.monotonic()
        self.prompted = None
        self.retry_after = 0

    def read(self):
        data = os.read(0, 4096)
        if not data:
            log("Control stream closed.")
            return None
        self.buffer += data
        while b"\n" in self.buffer:
            line, self.buffer = self.buffer.split(b"\n", 1)
            if line.strip() == b"stop":
                return False
            if line.strip() == b"keep":
                self.keep()
                log("Resource retained.")
        if len(self.buffer) > 4096:
            raise ValueError("Invalid control line")
        return True

    def expired(self):
        now = time.monotonic()
        expiry = self.policy["expireSeconds"]
        if self.prompted is not None:
            if expiry and now - self.prompted >= expiry:
                log("Confirmation expired.")
                return True
            return False

        delay = self.policy["idleSeconds"]
        if under_pressure():
            delay = min(delay, self.policy["pressureIdleSeconds"])
        if now - self.renewed >= delay and now >= self.retry_after:
            warning = f" Stopping in {expiry}s without confirmation." if expiry else ""
            if log(f"Still using this resource? Send keep or stop.{warning}"):
                self.prompted = time.monotonic()
            else:
                self.retry_after = now + 1
        return False


# This supervisor is single-threaded. Arm the Linux parent death signal
# before exec, then verify the parent did not already disappear. Popen's
# exec error pipe prevents a fast test from hiding a failed service exec.
PR_SET_PDEATHSIG = 1
prctl = ctypes.CDLL(None).prctl
supervisor = os.getpid()


def protect_child():
    if prctl(PR_SET_PDEATHSIG, signal.SIGKILL, 0, 0, 0) or os.getppid() != supervisor:
        raise RuntimeError("Unable to bind child lifetime")


def launch(command, stdin=subprocess.DEVNULL, **kwargs):
    return subprocess.Popen(
        command, stdin=stdin, start_new_session=True, preexec_fn=protect_child, **kwargs
    )


def stop(child, sig, grace):
    if child is None or child.poll() is not None:
        return
    child.send_signal(sig)
    try:
        child.wait(timeout=grace)
    except subprocess.TimeoutExpired:
        child.kill()
        child.wait()


def release(permit, admitted):
    exited = os.waitid(os.P_PID, permit.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
    permit.stdin.close()
    if admitted and not exited:
        try:
            permit.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass

    # mbx 2.5.1 can fork a second scheduler that ignores SIGTERM in the
    # queue. Only the permit has this private session. Its unreaped leader
    # pins the group ID. Never signal a group after reaping its leader.
    if permit.returncode is None:
        try:
            os.killpg(permit.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        permit.wait()
    permit.stdout.close()
    return not admitted or (not exited and permit.returncode == 0)


def supervise(args, service_command, test_command, policy, env):
    # Check before creating any pipes that could reuse closed descriptors.
    if args.interactive and (sys.stdin is None or sys.stderr is None):
        log("No live control stream. Use ::: TEST for noninteractive jobs.")
        return 1

    owner = os.getppid()
    interrupted = 0

    def cancel(sig, _frame):
        nonlocal interrupted
        interrupted = 128 + sig

    # An inherited SIG_IGN auto-reaps children and discards test status.
    signal.signal(signal.SIGCHLD, signal.SIG_DFL)
    for sig in (signal.SIGINT, signal.SIGHUP, signal.SIGTERM):
        signal.signal(sig, cancel)

    poller = select.poll()
    descriptors = []

    def watch(child):
        # Observe exit directly without reaping the permit group leader.
        fd = os.pidfd_open(child.pid)
        descriptors.append(fd)
        poller.register(fd, select.POLLIN)
        return fd

    control = Control(policy) if args.interactive else None
    if control:
        poller.register(0, select.POLLIN)
    # mbx disables scheduling inside its command. Keep the reservation on
    # a separate pipe so the service and test retain their normal environment.
    permit = launch(
        [BIN / "mbx", "reserve", "--memory", f"{args.memory_mib}MiB", "--",
         "/bin/sh", "-c", "echo ready && exec /bin/cat >/dev/null"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, cwd=env["MBX_CACHE_DIR"], env=env,
    )
    service = test = None

    def monitor():
        nonlocal service, test
        service_fd = test_fd = None
        permit_fd = watch(permit)
        admission = permit.stdout.fileno()
        poller.register(admission, select.POLLIN)
        while True:
            events = dict(poller.poll(250))
            if interrupted:
                return interrupted
            if permit_fd in events:
                log("Reservation lost.")
                return 1
            if test_fd in events:
                code = test.wait()
                # If both exited between wakeups, keep the test failure but
                # never claim a pass with an already-dead service.
                if code == 0 and service.poll() is not None:
                    log("Service exited before test success could be confirmed.")
                    return 1
                return code if code >= 0 else 128 - code
            if service_fd in events:
                log("Service exited early.")
                return 1
            if test:
                continue

            if os.getppid() != owner:
                log("Owner exited.")
                return 0 if service else 1
            if control and 0 in events:
                keep = control.read()
                if keep is None and not service:
                    log("No live control stream. Use ::: TEST for noninteractive jobs.")
                    return 1
                if not keep:
                    return 0
            if control and service and control.expired():
                return 0
            if admission not in events:
                continue
            if os.read(admission, 64) != b"ready\n":
                log("Invalid scheduler response.")
                return 1
            poller.unregister(admission)
            service = launch(service_command)
            service_fd = watch(service)
            if control:
                control.keep()
                log("Resource started. Send keep or stop.")
            else:
                test = launch(test_command)
                test_fd = watch(test)

    try:
        result = monitor()
    finally:
        for fd in descriptors:
            os.close(fd)
        grace = policy["stopGraceSeconds"]
        stop(test, signal.SIGTERM, grace)
        stop(service, getattr(signal, args.signal), grace)
        released = release(permit, service is not None)

    if not released:
        log("Reservation failed during shutdown.")
        return result or 1
    return result or interrupted


def main():
    parser = argparse.ArgumentParser(
        prog="cairn-resource",
        usage="%(prog)s run --memory-mib N [--signal SIGTERM|SIGINT] [--interactive] -- SERVICE [ARGS...] [::: TEST [ARGS...]]",
    )
    parser.add_argument("action", choices=["run"])
    parser.add_argument("--memory-mib", type=int, required=True)
    parser.add_argument("--signal", choices=["SIGINT", "SIGTERM"], default="SIGTERM")
    parser.add_argument("--interactive", action="store_true")
    if "--" not in sys.argv and any(arg in ("-h", "--help") for arg in sys.argv):
        parser.print_help()
        return 0
    if "--" not in sys.argv:
        parser.error("Expected -- before service")
    end = sys.argv.index("--")
    args = parser.parse_args(sys.argv[1:end])
    commands = sys.argv[end + 1:]
    split = commands.index(":::") if ":::" in commands else len(commands)
    service, test = commands[:split], commands[split + 1:]
    if not service or (args.interactive and split != len(commands)) or (not args.interactive and not test):
        parser.error("Supply either ::: TEST or --interactive")

    try:
        policy, env = configuration(args.memory_mib)
    except (ValueError, KeyError, TypeError, OSError):
        log("Invalid administrator pool, memory request or resource policy.")
        return 1
    try:
        return supervise(args, service, test, policy, env)
    except (OSError, ValueError, subprocess.SubprocessError):
        log("Could not launch or supervise command.")
        return 1


if __name__ == "__main__":
    sys.exit(main())
