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
