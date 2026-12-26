# Share Rust compilations in Cairn

This optional integration uses [Mr Boxington 2.5.1](https://github.com/jdx/mr-boxington/releases/tag/v2.5.1).
It starts disabled. In **Settings → Installation → Cargo build cache** (Android
Storage and cleanup), enable sharing for new native administrator turns with unrestricted provider
shell access (`yolo`). Workspace-only, read-only and planning turns cannot
write the shared host cache and keep their regular Cargo environment. Management
grants can also change the policy. Each machine must be provisioned separately.
Protected native conversations and VMs keep their current Cargo setup unless
separately enabled for a private server as described below.

All participating projects on a machine trust each other's compiled code.
A task can alter shared files, including executables that later run in a
different task. Only provision machines where all administrator work is trusted.
Use a private bucket. Its writers must be trusted by every reader. Administrator
tasks have host access and can read provisioned credentials. Build scripts
and children of Cargo may inherit the dedicated AWS environment variables.
Do not place general-purpose cloud credentials here.

## Provision a Linux x86-64 administrator machine

Run from the matching Cairn source tree with a trusted, standalone Node.js 24
executable. Use the actual workload user and group if customized. Keep the
parent directory and programs owned by root. The cache may be on a separate
filesystem mounted at the cache directory. Leave space for active compilations.

```sh
set -eu
work=$(mktemp -d)
archive=mbx-x86_64-unknown-linux-musl.tar.gz
gh release download v2.5.1 -R jdx/mr-boxington -p "$archive" -D "$work"
echo "a150274516d2e5acc7ae4b5238c728ba669bc2cabe59bc55278cf2c06134ec22  $work/$archive" | sha256sum -c -
tar -xzf "$work/$archive" -C "$work" mbx
root=/opt/cairn-mbx
sudo install -d -m 0755 "$root" "$root/bin"
sudo install -d -m 0700 -o cairn-workload -g cairn-workload "$root/cache"
sudo install -m 0755 "$work/mbx" "$root/bin/mbx"
sudo install -m 0755 "$(node -p 'process.execPath')" "$root/node"
sudo install -m 0755 scripts/ops/cairn-cargo.mjs "$root/bin/cargo"
sudo install -m 0755 scripts/ops/cairn-rustc "$root/bin/cairn-rustc"
```

Cairn prepends this directory only for eligible provider launches. Plain
`cargo` uses the shared action store and compiler scheduler. Absolute Cargo
paths and tools that replace PATH can bypass it. Without the shim the existing
Cargo runs normally. A missing mbx executable or unwritable cache directory
also falls back to Cargo with a warning. Keep mbx global configuration out of
these workload homes, especially other remote configuration.

The local target defaults to 100 GiB per installation on each machine.
Automatic GC uses logical bytes and may exceed the target for live files.
Each workspace keeps its own target directory. The store is outside task
disk grants and node-managed storage. Disabling sharing affects subsequent
turns, leaves running jobs alone and does not erase the cache.

### Patched mbx build

Stock mbx 2.5.1 works, but two of its defaults suit a machine shared by many
conversations poorly. `deploy/mbx/mbx-2.5.1-cairn.patch` changes them:

- **Prefetch can be turned off.** Stock mbx downloads results ahead of demand,
  up to half of the local cache target per build and longest compile first. Those
  are mostly linked binaries of other branches. The launcher sets
  `MBX_HOST_PREFETCH=off`, which the patched build honors and stock mbx ignores.
  Hits still download their own result, and `mbx prefetch` still works.
- **The local prediction list may grow to 32 MiB.** mbx can only look up a
  compilation listed for its `Cargo.lock`. Stock mbx limits that list to 15 MiB,
  so check, test, Clippy and cross-target builds of one lockfile evict each
  other's entries, which then compile without a lookup. The list published to
  the remote keeps the 15 MiB limit, so stock and patched machines can share it.
  A new machine therefore still starts with an incomplete list.

Build it from the upstream tag, then install the result as `bin/mbx` instead
of the release binary. Replace a binary in use with an atomic rename.

```sh
git clone --depth 1 -b v2.5.1 https://github.com/jdx/mr-boxington "$work/src"
patch=$PWD/deploy/mbx/mbx-2.5.1-cairn.patch
cd "$work/src"
git apply "$patch"
cargo test --locked -p mbx-cache-core --lib
CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  cargo build --locked --release -p mbx --bin mbx
```

## Native administrator scheduling and diagnostics

Upgrade the Cargo launcher before installing the optional compiler guard on
each administrator node. The two files are part of host provisioning.
Start a new turn after upgrading. Existing jobs keep their original settings.

On an eligible turn the manager passes the node CPU budget and 70% of its
memory budget to the mbx scheduler. This leaves 20 percentage points before
the normal Linux reclaim threshold for agents, other tools and file cache.
All administrator conversations in one installation on a machine share
the same scheduler through its cache directory. Cargo may use spare cores
for guarded builds when its job count is still the Cairn default. The
conversation CPU grant caps this increase because build scripts also
use Cargo's jobserver outside compiler reservations. Use an explicit `-j` to
limit a single build. The common scheduler uses compiler memory estimates,
available memory, pressure and admission order. Small work can take spare
capacity while older large requests wait. These are estimates, not hard
memory limits. The workload cgroup remains the final resource boundary.

Keep the installed launcher first on PATH. With the guard installed Cairn
sets `CARGO_BUILD_RUSTC_WRAPPER` unless a compiler wrapper is already set
or a Cargo configuration file exists in the launch directory hierarchy or
Cargo home. The launcher checks again on each invocation, leaving custom
project wrappers in control. It also defers to Cargo for installs with
`--path` and directory overrides. With the guard inactive, a wrapper or
config include may produce no mbx report. Absolute Cargo calls in that
environment have no guard diagnostics. When bypassing the launcher after switching
to a subproject with a different wrapper, unset the Cairn-provided
`CARGO_BUILD_RUSTC_WRAPPER` first.
If a shell changes PATH or removes `CAIRN_BUILD_CACHE`, a plain Cargo
compilation warns and uses `mbx reserve` for one core and up to 4 GiB
instead of looking up or publishing artifacts. For one intentional
diagnostic run use `CAIRN_CARGO_UNCACHED=1 cargo build --locked`.
Probes pass through. The guard cannot intercept a direct rustc call,
a replacement wrapper or a command that clears the environment. It
requires the same writable cache and working mbx binary as normal builds.

Run `cargo cairn-stats` in the conversation to inspect its latest 64
records from mbx 2.5.1. The lookup percentage excludes unconsulted work.
The summary reports compiler bypasses separately from unconsulted work.
Downloads include prefetches. Estimated compiler work avoided overlaps
across parallel workers and differs from wall-clock savings. A warning
identifies a bypass or diagnostic since the conversation home was created.
These local records live under `$HOME/.cache/cairn-builds/<conversation>`.
They disappear with that home. They are advisory and can be changed by
the workload. An explicit `MBX_STATS_REPORT` destination takes precedence.
Protected and VM clients retain private scheduler state and never join the
administrator pool.

## Optional temporary resources on administrator nodes

Install the companion next to the administrator launcher on each participating
Linux host with kernel 5.3 or later and Python 3.9 or later at `/usr/bin/python3`
with `os.pidfd_open` support.

```sh
sudo install -m 0755 scripts/ops/cairn-resource.py /opt/cairn-mbx/bin/cairn-resource
```

New eligible turns get instructions when the helper is present. The agent
registers a disposable foreground process by launching it through the helper.
There is no discovery by PID, name or CPU usage. Already running VMs, protected
native tasks, Firecracker guests and the node's own VM lifecycle are unaffected.

```sh
cairn-resource run --memory-mib 9216 -- \
  qemu-system-x86_64 -enable-kvm -m 8192 -display none -snapshot -drive file=test.img,format=qcow2 \
  ::: ./wait-for-guest-and-test

cairn-resource run --interactive --memory-mib 512 -- python3 -m http.server 8800 --bind 127.0.0.1
```

Declare peak memory including overhead. Admission waits for that much space
in the installation's local mbx compiler pool before either command starts.
This is a fixed estimate. Leave space for concurrent builds and avoid waiting
for nested work that needs the same capacity. The reservation lasts through
service shutdown. No bucket credentials are required.

The helper uses the internal `MBX_RESERVE_WORKER=1` switch in the pinned
mbx 2.5.1 so a queued worker receives the Linux parent death signal directly.
Before upgrading mbx, hold capacity with one reservation, kill the supervisor
of a second queued request and verify its worker and output streams close
while the first reservation is still active.

The command after `:::` owns the service for its entire lifetime, including
silent tests. Wait for readiness inside that command and join any parallel
work before returning. Its failure status propagates. Success requires a
live service when the helper observes test completion. An early service exit or
loss of the reservation fails the run and cancels the consumer. Use one
foreground process per command that handles shutdown of its own children.
Avoid daemonization, external container daemons and persistent databases.
Only the two direct commands receive signals. Use disposable disks or arrange
application-level shutdown before returning if data integrity matters.

For manual sessions use a live terminal or pipe. The helper prints a question
on stderr after 15 minutes without a renewal, or two minutes when the Linux
host memory PSI `some avg10` reaches 10%. Send `keep` or `stop` followed by
a newline. If stderr is full, the helper retries once per second and only
starts the optional expiry timer after writing the question successfully.
An unanswered question keeps the resource by default. Closing stdin
or losing the controlling parent ends the session. A job with no stdin should
use the test form. The helper sends SIGTERM (override with `--signal SIGINT`
before `--`), then SIGKILL after the grace period. Linux also kills direct
children if the supervisor dies unexpectedly.

To tune the policy per installation, provision the same root-owned
`/opt/cairn-mbx/resources/<installation cache UUID>.json` on its participating
hosts. Omitted fields use these defaults. Values are whole seconds from 1 to
86400. Only `expireSeconds` accepts zero. A positive value opts into stopping
an interactive service that many seconds after an unanswered question.
Test runs never expire on this timer. Changes apply on the next invocation.

```json
{
  "idleSeconds": 900,
  "pressureIdleSeconds": 120,
  "expireSeconds": 0,
  "stopGraceSeconds": 30
}
```

## Optional S3 or Cloudflare R2

Use the same bucket, region and HTTPS origin on both machines and in the apps.
For AWS, use an empty endpoint and the bucket's signing region. R2 uses the
account's S3 endpoint and region `auto`. No R2 driver or inbound service is
needed. The manager sends only the policy to the machine. Each machine
connects directly to object storage. Objects are grouped by installation and
selected project under `cairn/<installation cache UUID>/<project UUID>`.
Turns without a selected project use local caching only.

Provision `/opt/cairn-mbx/credentials.json` through the host's secret manager,
owned by root, mode 0640, group restricted to the workload user. Example shape
with placeholders (omit the optional `sessionToken` for long-lived keys):

```json
{
  "endpoint": "https://<account-id>.r2.cloudflarestorage.com",
  "region": "auto",
  "bucket": "private-build-cache",
  "accessKeyId": "<dedicated key id>",
  "secretAccessKey": "<dedicated secret>",
  "sessionToken": "<temporary session token>"
}
```

Use read-only keys for readers. To populate an empty bucket, explicitly enable
publishing and grant writers object reads and writes. The publish switch
controls mbx behavior. Enforce access permissions at the bucket. Missing or
mismatched credentials produce a local-only warning. A remote error may
produce a cache miss. Check build output. Configure expiry in the bucket's
lifecycle rules. Cairn sets no remote size limit.

## Private server for protected native tasks and VMs

Choose a **private mbx-cache server** instead of the direct S3 bucket to let
administrators, protected native tasks and Firecracker VMs reuse the same
project's builds. The installation has independent protected native and VM
switches, both off by default. Only writable, non-planning turns participate
in these environments. Administrators still require unrestricted shell
access. The master sharing switch applies to all three. One installation-wide publication
switch applies to all participating clients, including newly enabled clients.
Use read-only server grants to restrict individual writers.

Every reader may run code supplied by any writer, including a guest.
Administrator tasks may then put it in their shared machine cache. Readers can
also download artifacts containing embedded data. Use this only across
trusted workloads. Disabling publication affects the launcher on new turns.
Revoke write grants at the server to enforce read-only access. Revoke tokens
and purge untrusted artifacts from every participating store if trust changes.

1. Provision [mbx-cache](https://mr-boxington.jdx.dev/cache-server) on a
   private authenticated HTTPS service reachable by eligible tasks. Firecracker
   requires a public IPv4 destination outside the controller. Its firewall
   blocks private address ranges (see [guest networking](MICROVMS.md)).
   Keep anonymous access off.
   Configure persistent PostgreSQL metadata with `MBX_CACHE_DATABASE_URL`.
   For R2 set `MBX_CACHE_STORAGE=s3`, `MBX_CACHE_S3_BUCKET`,
   `MBX_CACHE_S3_ENDPOINT` (the account's HTTPS S3 origin),
   `MBX_CACHE_S3_REGION=auto` and `MBX_CACHE_S3_PATH_STYLE=true`. Keep AWS
   keys exclusively on the server. Use a separate bucket or prefix from
   direct S3. The server owns its object layout and retention. Cairn sets
   no remote size limit.
2. Remove the direct remote in settings, enter the HTTPS origin without a
   trailing slash, choose the clients and save. For administrators, update
   the existing launcher and retire unused direct S3 credentials. In protected
   native machines and inside guest images install only the executables in a
   read-only system location. Starting with the same verified mbx and Node
   binaries as above, run these steps as the operator for that filesystem.

```sh
root=/usr/local/lib/cairn-mbx
sudo install -d -m 0755 "$root" "$root/bin"
sudo install -m 0755 "$work/mbx" "$root/bin/mbx"
sudo install -m 0755 "$(node -p 'process.execPath')" "$root/node"
sed "1c#!$root/node" scripts/ops/cairn-cargo.mjs > "$work/cargo"
sudo install -m 0755 "$work/cargo" "$root/bin/cargo"
```

3. In an eligible new turn, read the installation UUID from `namespace` and
   the project UUID from `remote.project` in `CAIRN_BUILD_CACHE`. Grant a
   dedicated service token exactly that scope using the server's
   `MBX_CACHE_TOKENS_JSON`. Use an empty write list for read-only access.

```json
[{
  "token": "<dedicated workload token>",
  "read": ["cairn/<installation UUID>/<project UUID>"],
  "write": ["cairn/<installation UUID>/<project UUID>"]
}]
```

4. Provision the matching file separately for each workload at
   `$HOME/.config/cairn-mbx/<installation UUID>/<project UUID>.json`
   (mode 0600, workload owner). Keep it out of the repository, guest image
   and shared host directories. Provision it again for a new home. Cargo
   children can access this service token. Use short-lived or rotated grants.

```json
{
  "server": "https://cache.example.org",
  "namespace": "cairn/<installation UUID>/<project UUID>",
  "token": "<dedicated workload token>"
}
```

Isolated clients keep temporary data under their own `/tmp` with a 1 GiB
garbage collection target per workload. They never mount the administrator
store. An absent or mismatched grant falls back to plain Cargo there and to
local caching on administrator machines. A missing launcher leaves normal
Cargo on PATH. The installation does not deploy the server, tools or tokens.

## Verify

In an enabled administrator task, check that `command -v cargo` returns
`/opt/cairn-mbx/bin/cargo`. Build a project with a committed lockfile using
`cargo build --locked` in two clean workspaces with the same compiler, sources,
target and flags. Inspect the mbx summary for hits. For a remote check, run
the second build on a second provisioned machine with an empty local cache
after a successful upload. Check downloaded bytes and cache hits together.
For the private server repeat with a protected writer and a VM reader.
Check for `/usr/local/lib/cairn-mbx/bin/cargo` and verify the second build
downloads results without uploading when given a read-only grant.
A different toolchain, changed inputs or a newly generated lockfile can cause
misses. Disable sharing in the apps to return to regular Cargo on the next turn.
