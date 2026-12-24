# Share Rust compilations on trusted native machines

This optional integration uses [Mr Boxington 2.5.1](https://github.com/jdx/mr-boxington/releases/tag/v2.5.1).
It starts disabled. In **Settings → Installation → Cargo build cache** (Android
Storage and cleanup), enable sharing for new native administrator turns with unrestricted provider
shell access (`yolo`). Workspace-only, read-only and planning turns cannot
write the shared host cache and keep their regular Cargo environment. Management
grants can also change the policy. Each machine must be provisioned separately.
Protected conversations and VMs keep their current Cargo setup.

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

## Verify

In an enabled administrator task, check that `command -v cargo` returns
`/opt/cairn-mbx/bin/cargo`. Build a project with a committed lockfile using
`cargo build --locked` in two clean workspaces with the same compiler, sources,
target and flags. Inspect the mbx summary for hits. For a remote check, run
the second build on a second provisioned machine with an empty local cache
after a successful upload. Check downloaded bytes and cache hits together.
A different toolchain, changed inputs or a newly generated lockfile can cause
misses. Disable sharing in the apps to return to regular Cargo on the next turn.
