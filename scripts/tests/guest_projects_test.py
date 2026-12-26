"""Exercise guest project publication with real mounts in a disposable namespace."""
import json
from pathlib import Path
import subprocess


def main():
    root = Path(__file__).resolve().parent.parent.parent
    build = subprocess.run(
        [
            "node",
            "scripts/dev/test-backend.mjs",
            "-p",
            "cairn-installation",
            "--test",
            "integration",
            "--no-run",
            "--message-format=json",
        ],
        cwd=root, check=True, text=True, stdout=subprocess.PIPE,
    )
    executable = next(
        row["executable"] for line in build.stdout.splitlines()
        if (row := json.loads(line)).get("reason") == "compiler-artifact"
        and row.get("target", {}).get("name") == "integration" and row.get("executable")
    )
    subprocess.run(
        ["sudo", "-n", "unshare", "--mount", "--propagation", "private", "sh", "-c",
         'set -eu; '
         'mount -t tmpfs tmpfs /var/lib; mount -t tmpfs tmpfs /tmp; '
         'umask 022; export TMPDIR=/tmp CAIRN_PROJECT_MOUNT_TEST=1; '
         '"$1" guest_projects:: --ignored --nocapture --test-threads=1 --skip policy_persistence_; '
         'install -m 0755 "$1" /tmp/guest-project-test; cd /tmp; '
         'exec setpriv --bounding-set=-dac_override,-dac_read_search '
         '--inh-caps=-all --ambient-caps=-all '
         '/tmp/guest-project-test guest_projects::policy_persistence_ --ignored --nocapture --test-threads=1',
         "guest-project-test", executable],
        cwd=root, check=True,
    )


if __name__ == "__main__":
    main()
