# Deployment and recovery

For routine releases to **https://cairn.build**, follow the
[production release runbook](PRODUCTION-CAIRN.md). For provisioning or changing
the same Coolify/Traefik server, use the
[configuration reference](PRODUCTION-CAIRN-SETUP.md).
Creating an authorized stable release tag starts production preparation and
deployment automatically. Routine releases require no additional approval click;
failed recovery preparation or validation prevents deployment.

For the beacon installation flow (one machine, local conversation disks, no
incoming ports), see [One-command installation](INSTALLATION.md).

## Additional execution nodes

In the beacon app, open the installation’s **Nodes → Add a machine** screen,
name the machine and choose **Create enrollment code**. Copy the command onto a
trusted Linux x86-64 machine and enter the single-use code when asked:

```sh
curl --fail --silent --show-error 'https://cairn.build/install/node.sh' \
  | sudo bash -s -- '<installation-id>' firecracker '<manager-certificate-pin>'
```

No manager address, certificate or open port is needed. The command installs the
**node gateway** (`cairn-node-gateway.service`, `/opt/cairn-gateway`,
`/var/lib/cairn-gateway`), a static binary checksum-verified from Beacon, which
serves `http://127.0.0.1:4319` on the machine. It then downloads and runs the
manager’s usual node installer through that origin
([ADR-0069](adr/0069-nodes-introduced-by-beacon.md)):

- Beacon introduces the gateway to the manager: it forwards one WebRTC offer and
  one answer. The machine and the manager then exchange UDP **directly**, on the
  same LAN or across NATs, without Beacon.
- When the networks prevent that (UDP blocked, symmetric NATs on both sides),
  each connection goes **through Beacon** in a WebSocket, as TLS that Beacon
  cannot read.
- Both paths end on the manager’s node certificate. The last argument of the
  command is its SHA-256 pin, so neither Beacon nor anyone on the way can
  impersonate the manager.

Requests keep their enrollment code or node token, checked by the
manager; only node routes are served to these connections. Firecracker
containers reach the gateway through its socket under
`/var/lib/cairn-gateway/socket`. The installation and Beacon must both support
relay protocol 5; otherwise the command reports that the installation is offline
or must be updated. The gateway logs which path it uses; to keep every
connection on Beacon, for example on a network that drops UDP silently, set
`"direct": false` in `/var/lib/cairn-gateway/config.json` and restart it.

Rerunning the command is safe: it refreshes the gateway and the node supervisor
without re-enrolling, and does not restart a running node. It is also how the
gateway is updated. Restart `cairn-node`
or `cairn-native-node` when idle to load a refreshed supervisor.

Native nodes receive the coding engines as two verified bundles. The first,
`/opt/cairn-native-tools.zip`, holds Codex, Claude Code, OpenCode, Node and GitHub
CLI. It stays within the 1 GiB extraction limit of supervisors that are already
installed. The second, `/opt/cairn-native-extra-tools.zip`, holds only Antigravity
(`agy`), with its own manifest and limits: 512 MiB extracted, 256 MiB downloaded.
Only a refreshed native supervisor fetches the second bundle. It installs `agy`
in the same tool directory as the other engines. A native node whose supervisor
predates it keeps working without Antigravity. Rerun the native installer command
and restart `cairn-native-node` when idle to add Antigravity. The node downloads
the current release again, with both bundles.

```sh
sudo systemctl status cairn-node-gateway
sudo journalctl -u cairn-node-gateway
```

### Direct manager address

Under **Connect directly instead**, supply a **Direct manager address** reachable
from that machine to keep node traffic off Beacon even when a direct connection
is impossible: a LAN address, VPN hostname or
optional public HTTPS origin, including its port. The browser continues to use
the beacon relay; the node connects directly to this address. The manager needs a
listener or reverse proxy reachable from that LAN/VPN. The one-command
installation keeps its manager on the private Docker network; expose only the
manager’s node channel through a TLS proxy on your chosen private interface. For
Compose, keep its loopback binding behind that proxy rather than exposing
plaintext 4310. Use a certificate trusted by the node host and its container.
Self-signed certificates are not silently trusted.

HTTPS remains mandatory outside loopback, even on a private network or VPN.
HTTP on loopback is the existing development/test exception, also used by the
node gateway, which encrypts everything it sends across the network.
Node identities and enrollment codes remain stored as hashes on the manager;
enrollment codes expire and can be consumed only once. The address is connection
configuration, not authorization.

The chosen address is visible as an argument in the generated command:
`curl …/internal/nodes/install.sh | sudo bash -s -- 'https://manager.vpn.example'`.
The installer refuses URL query parameters that could hide a different download
origin, and validates its argument before downloading the supervisor or changing
the host. Without an address argument, a usable configured manager origin is
the default, including for unclaimed installations; a Docker-only
origin requires the explicit address. The address is saved in the node’s
protected identity and supervisor configuration. The node uses this
authenticated connection for enrollment, execution control and agent MCP
requests. Conversation working disks stay on the node; the manager does not
transfer or restore them. The manager’s optional `PUBLIC_URL`
provides the default for enrollment and manager-local calls; it need
not be the browser’s origin. Installers require `CAIRN_NODE_IMAGE` to pin the
manager’s approved image digest. Without it, use the matching `cairn node-enroll`
binary with the address and temporary code shown in the app. Changes of address
after installation require updating the node’s private identity and supervisor
configuration together while its service is stopped; no credential is displayed
by the app.

The node channel accepts the Host preserved by a private TLS proxy independently
of `PUBLIC_URL`. Enrollment still needs its single-use code; node traffic
still requires its bearer credentials. Browser Origin
checks remain active, and other routes retain their Host checks. The proxy must
serve only the node channel, not an installation browser interface.

## Docker on a VPS

Install Docker Engine and the Compose plugin. Clone this repository on the server,
copy `.env.example` to `.env`, and configure `CAIRN_BEACON_ORIGIN`.
Keep one manager replica per SQLite data volume. If using a prefilled claim code,
set `CAIRN_INSTALLATION_CLAIM_CODE` and `CAIRN_INSTALLATION_NAME` before first startup;
otherwise follow [Manual Compose claim](#manual-compose-claim) after startup.

For a source build, use a committed checkout and pass its revision as `VCS_REF`.
This selects the VM image cache for that revision and lets the runner boot the
packaged kernel while preserving conversation volumes. Resolve the agent tool
versions CI would choose and pass them to Docker (see [tool versions](CLI-UPDATES.md)).
Antigravity also needs the archive URL and SHA-512 that were resolved with its
version (`ANTIGRAVITY_URL`, `ANTIGRAVITY_SHA512`). The image is built for
linux/amd64 only.

```sh
revision=$(git rev-parse --verify HEAD) \
  && versions=$(node scripts/release/cli-updates.mjs build-versions) \
  && node -e 'for (const [key, value] of Object.entries(JSON.parse(process.argv[1]))) console.log(`--build-arg=${key.includes("-") ? key.replace("-", "_").toUpperCase() : `${key.toUpperCase()}_VERSION`}=${value}`)' "$versions" \
  | xargs docker compose build --build-arg "VCS_REF=$revision" \
  && docker compose up -d
```

For published images, use
`docker compose pull && docker compose up -d` and pin `CAIRN_IMAGE` to a verified
`ghcr.io/leo91000/cairn:sha-<full-commit>` tag for controlled upgrades.
Port 4310 is private machine traffic. Beacon terminates browser
access and receives the installation's outbound relay connection.

The Compose file persists:

| Volume | Container path | Contents |
| --- | --- | --- |
| `data` | `/data` | SQLite, private relay identity, run results and worktrees |
| `agent-home` | `/home/node` | Codex/GitHub authentication, Git configuration, global skills |
| `workspaces` | `/workspaces` | Project clones and project skills |
| `runner-state` | `/runner-state` | Persistent container stop markers in the runner |

The image runs as UID/GID 1000. Bind mounts need matching ownership. Do not run
`docker compose down -v` on a live installation: it deletes persistent volumes.
The Compose defaults give the application two CPUs and 4 GB of memory; adjust these
for the projects your agents build. Container logs rotate independently of run logs.

## Manual Compose claim

After starting the manager without a prefilled claim code, request a device code:

```sh
docker compose exec manager cairn claim
```

Approve the printed code while signed in to your Cairn account on Beacon, then
restart the manager so it loads the new identity:

```sh
docker compose restart manager
```

See [fallback claim and credential recovery](INSTALLATION-RELAY.md#fallback-claim-and-detachment)
for expired codes or a lost credential. The manager port stays private.

## Cairn account and CLI accounts

Complete the [claim](#manual-compose-claim), then open the installation from your Cairn account on the
Beacon site. Agent CLI accounts remain separate from your Cairn account. Keep
tokens and account files out of Git, images, screenshots and support logs.

The **Connections** screen provides official CLI device sign-in. If a provider
requires terminal interaction instead, run:

```sh
docker compose exec manager codex login --device-auth
docker compose exec manager gh auth login --hostname github.com --git-protocol https --web
docker compose exec manager gh auth setup-git
```

Refresh Connections afterward. Codex must report a ChatGPT subscription login.
The worker removes API-key overrides and sets `forced_login_method="chatgpt"` for
runs. Your VPS gets its own persistent login; it does not depend on your laptop.
Provider session expiry or usage limits can still cause a run to fail; inspect the
run result and reconnect when necessary. A schedule cannot guarantee that every
external task succeeds.

Set the Git identity you want agents to use before tasks create commits:

```sh
docker compose exec manager git config --global user.name 'Your name'
docker compose exec manager git config --global user.email 'your-address@example.com'
docker compose exec manager gh repo clone OWNER/REPOSITORY /workspaces/REPOSITORY
```

Register `/workspaces/REPOSITORY` in Projects. Its base branch must already exist
locally. Isolated runs branch from that local ref; tasks that need current remote
state should fetch and update their isolated branch according to their instructions.
The manager does not reset or update your primary checkout automatically.
For a partial clone, workspace preparation downloads missing Git objects from its
configured promisor remote before completing the independent run clone. That remote
must be reachable using the manager's Git credentials. Register only trusted source
checkouts: Git's lazy fetch uses the source repository's configuration and hooks.
This exception is scoped to workspace cloning; it does not enable lazy fetching
globally or run Git commands against a completed agent's clone during cleanup.

The image includes Node 24, pnpm 12, Git, GitHub CLI, Codex CLI, Python, and native
build tools. It also includes the OS libraries required by Chromium, Firefox, and
WebKit. Projects install browser binaries using their own pinned Playwright version
in the persistent worker home. Container CI launches and renders with all three
engines as the normal worker user, without custom library paths. This dependency
layer is cached independently of application code; validated tags reuse the image.
Install project-specific toolchains such as Rust in a derived image
or in the persistent worker home before scheduling projects that require them.
YOLO is the default inside each private Firecracker microVM. All production agents,
including Main, use the VM runner. It requires a Linux x86-64 host with KVM and
TUN; it does not mount the host Docker socket. See [agent scope](AGENT-ACCESS.md)
and [microVM deployment](MICROVMS.md) for privileges, storage and network rules.

## Compressed host swap

VMs share one RAM limit. Without swap, a peak above it stalls every VM for minutes
instead of slowing them down, and their attempts are then interrupted. The node and
installation installers enable zram on apt-based hosts (zstd, a quarter of RAM,
priority 100, `vm.swappiness=100`) and leave an existing zram swap unchanged. On
hosts deployed by hand, such as Docker on a VPS or Coolify, enable it once as root:

```sh
apt-get install -y zram-tools
printf 'ALGO=zstd\nPERCENT=25\nPRIORITY=100\n' > /etc/default/zramswap
echo 'vm.swappiness=100' > /etc/sysctl.d/99-cairn-zram.conf
sysctl -p /etc/sysctl.d/99-cairn-zram.conf
systemctl enable zramswap && systemctl restart zramswap
swapon --show
```

`swapon --show` must list `/dev/zram0`. The runner container must allow swap: keep
the default `memswap_limit` rather than setting it equal to `mem_limit`.

## Coolify

Create a Compose service from `compose.yaml`, using the published GHCR image for
both manager and runner. Configure the beacon origin and
[claim the manager](#manual-compose-claim). Preserve the persistent mounts, one replica and a 60-second shutdown grace
period. Use `/health` only for the private readiness check. Do not configure a
public browser domain for the installation; serve the beacon application on its
own HTTPS origin. Additional nodes connect through Beacon, or through a direct
private route to port 4310.

### Deploy version tags through GitHub Actions

The production workflow targets the **beacon Compose service**, never the old
public installation manager. The [release runbook](PRODUCTION-CAIRN.md) covers
release checks and failure recovery. The [configuration reference](PRODUCTION-CAIRN-SETUP.md)
covers environment setup, DNS, Resend, OAuth and co-location.

Nightly, manual and version-tag qualification builds both installation and Beacon
images. PRs and main pushes run the short checks described in
[PR validation](agents/pr-validation.md). All quality, browser, network and installation/VM smoke checks remain
publication prerequisites, alongside the exact beacon-image smoke with
Postgres, bundled SPA, sign-in, persistence and readiness checks. Both images
carry SBOM/provenance and share schema-3 evidence for one validated Git tree.
Older single-image evidence cannot be reused. Manual runs provide test results
but cannot supply reusable release provenance.

A `v*` tag promotes both immutable digests without rebuilding if a trusted run
validated that exact tree and current installation CLI versions, and production
still serves the engine releases its rollback checks used. Otherwise the full
pipeline runs. A tag waits for concurrent nightly validation for up to 40
minutes; if validation is still pending, retry after it completes. No second
build starts at that deadline. Production deployment jobs remain serialized.
Main, PR and manual workflows never deploy.

The GitHub `production` environment uses `CAIRN_RELEASE_COOLIFY_TOKEN`, a
restricted release SSH identity and pinned host key, and the Coolify/Beacon
variables listed in the [production setup](PRODUCTION-CAIRN-SETUP.md#read-only-release-verification-host).
Follow that setup's credential transition before removing required reviewers;
the legacy `COOLIFY_TOKEN` environment secret must be deleted so historical
workflows cannot bypass current checks. Routine stable releases deploy automatically
after release validation; they create no backups.
The obsolete `CAIRN_PUBLIC_URL` and standalone-manager deployment target are no
longer used by the CLI. The script refuses a manager/runner Compose target.

The deployment sends `CAIRN_BEACON_IMAGE` and `CAIRN_INSTALLATION_IMAGE` together
to Coolify’s bulk environment endpoint, re-reads both literal values, and repairs
a partial write before restarting. If repair fails, it restores the previous
pair and fails without restart; an unrecoverable API failure requires freezing
manual restarts and repairing both values. The token needs `read:sensitive` to
verify the pair. Only beacon is restarted. It waits up to ten minutes for
`/health` to report the tested image's commit/runtime identity and
`/install/release` to approve the paired installation image. Reused PR images
report the tested merge commit with the released tree. Existing installations
update through their host timer; the release job also verifies the configured host has both approved images and
execution readiness. See [failed releases](PRODUCTION-CAIRN.md#failed-releases)
for operator intervention.

Resumed VM disks boot the current guest OS and tools. Manager, runner, nodes and
guests deploy at the same version.

## Persisted data

The release system does not create or retain backups. Version-11 installations
support the [data-preserving upgrade](PRODUCTION-CAIRN.md#data-preserving-upgrades);
retain a consistent database/WAL backup and all installation state before rollout.
Subsequent update failures retain the pending candidate for repair and retry;
recover with a reviewed forward fix.

Finished-run events expire after 30 days and audit entries after 90 days. Expired
OAuth/session records are removed hourly. Run summaries and preserved worktrees
are not automatically deleted. Review worktree storage in the run's Task brief;
cleanup refuses changes, including ignored/untracked files, and keeps Git branches.

## Direct connection

Browsers and the Android app connect to the installation directly (WebRTC)
when the network allows it, and through the beacon relay otherwise. The relay
is always available; direct is an optimisation, never a requirement. The
header of the web workspace shows the current route (**direct** or **relay**).
Design and security model: [DIRECT-CONNECTION.md](DIRECT-CONNECTION.md).

**Network requirements**

- The installation host needs **outbound UDP**: to the beacon STUN server
  (`stun:<beacon host>:3478`, UDP 3478) and to the clients' ephemeral ports.
  Replies return through the host's NAT/conntrack state.
- **No inbound port** is opened or forwarded on the installation. Nothing listens
  for anonymous local access; every direct peer is authorised by the beacon for
  one signed-in session and closes when that session's access ends.
- The beacon publishes UDP 3478 for its built-in STUN responder (Binding only,
  no TURN). No third-party STUN server is contacted by default.
- Clients also need outbound UDP. Strict UDP filtering or symmetric NAT on both
  sides (common on mobile networks) falls back to the relay.

**Settings** (installation manager environment)

| Variable | Default | Effect |
|---|---|---|
| `CAIRN_DIRECT_ENABLED` | `true` | `false` disables direct authorisation and peers; everything uses the relay. |
| `CAIRN_DIRECT_STUN_URLS` | beacon STUN | Up to four `stun:host:port` URLs replacing the beacon source. TURN URLs are rejected. |
| `CAIRN_DIRECT_PUBLIC_IP` | unset | Public address of the host, only when the installation runs **on the same server as the beacon** behind a verified port-preserving NAT (avoids the STUN hairpin trap). |

Direct is **enabled by default**: it needs no inbound exposure, every session
keeps the relay as a fallback, and revoking a session closes its direct peer
immediately (about 20 ms in production qualification, #105). Disable it only
when outbound UDP is forbidden by policy or to rule it out while troubleshooting.

After changing a setting, recreate the manager container. Invalid values disable
direct and log the name of the faulty setting; the relay keeps working.

**Checks**

- Beacon `/health` reports `stun.status` (`running`, `retrying` or `stopped`)
  and STUN error counters.
- Sign in, open an installation and check that the header shows **direct**
  after a few seconds. If it stays on **relay**, first verify outbound UDP from
  the installation host and from the client network; a mobile network staying
  on relay is expected.

## Troubleshooting

- **Unexpected host/origin:** check the internal manager origin for node traffic, and the beacon origin for browser access.
- **Project outside workspace root:** use a directory under `WORKSPACE_ROOTS` (colon-separated on Linux), then register its canonical path.
- **Worktree preparation failed:** check that the project is a Git repository and the configured local base branch exists.
- **Recovering:** active conversations resume after the previous process/container stops. If the runner is unavailable, recovery waits and retains project/account locks. **Interrupted:** a run without its required checkpoint needs review and an explicit retry. See [restart recovery](RESTART-RECOVERY.md).
- **No CLI installed/signed in:** use Connections and the commands above; provider account credentials are separate from the manager password.
- **MCP rejects initialization:** verify the client uses Streamable HTTP and the deployed image includes stateless compatibility. Both 2026-07-28 and older 2025 clients are supported; standalone HTTP+SSE and stateful sessions are not.
- **Always on relay:** see [Direct connection](#direct-connection) checks. Outbound UDP must be allowed from the installation host and the client network.
- **Installation detached or owner account deleted:** run `cairn claim` on the machine, approve its device code on the beacon site, then restart the manager. Old local passwords and sessions cannot restore access.

See [Docker's volume documentation](https://docs.docker.com/engine/storage/volumes/)
and [Codex authentication](https://learn.chatgpt.com/docs/auth) for the underlying tools.

## Automatic CLI updates

Installations update tools through fully validated paired image releases and
their host timer, with runtime verification and candidate retry. CI resolves the current
Codex, GitHub CLI, Claude Code, OpenCode and Antigravity releases before building and
validating images; see [tool versions](CLI-UPDATES.md).

Codex `initialize` and retained-session `thread/resume` get separate, bounded
two-minute deadlines for cold executable loading and native context recovery.
Other Codex and MCP requests retain
their 20-second deadline. Closing the session or canceling the conversation
interrupts this wait immediately. Slow and failed RPC calls log the method,
elapsed time and deadline, without request parameters or response contents.
This does not change disk validation or VM suspension deadlines.

### Local Intel qualification

The main pipeline builds an immutable image and runs the normal backend, browser,
Android and Firecracker checks on GitHub; those checks alone gate publication and
deployment. The nested Android test needs an Intel Linux host with nested KVM, which
GitHub does not provide, so it is not part of CI. Run it locally before a release
that changes Android or the runner. The GitHub-hosted AMD diagnostic
remains available through **Nested Android probe**; it is not release evidence for
Intel. No persistent GitHub runner or GitHub credential is installed on the Intel
host.

Run the checked-out candidate's probe against the **exact digest** printed by the
image job, using a disposable directory and the existing bounded runner container:

```sh
ANDROID_TEST_COMMIT=<full-commit-sha> \
ANDROID_TEST_SYSTEM=aosp \
ANDROID_EVIDENCE=/absolute/private/path/intel.json \
ANDROID_SCREENSHOTS=/absolute/private/path/screenshots \
node tests/android-runner-smoke.mjs ghcr.io/leo91000/cairn@sha256:<digest>
```

This command requires Node and Docker on the test controller; the controller may
itself run in a disposable container. It checks the Intel CPU and the image's
revision label, requires KVM inside Firecracker, and writes evidence only after
both the first interaction and the persistent-device restart pass and cleanup
succeeds. It limits the broker to 7 GiB and three CPUs. Do not expose production
volumes to the test or leave the temporary controller running.

Publish the JSON, logs and screenshots to durable private artifact storage. Then,
from the trusted operator environment (not the Intel host), record the result:

```sh
node scripts/android/nested-android-validation.mjs record /path/to/intel.json https://<durable-report-url>
```

The recorded commit status documents the result; CI does not wait for it.

Image promotion requires the ordinary CI checks. Tag releases reuse a successful nightly
qualification's exact image, or run the complete qualification themselves.

### Task-author security and coordinated upgrades (#59)

Deploy matching current Beacon and installation binaries. Follow the
[Beacon database compatibility runbook](BEACON.md#next-release-recreate-the-beacon-database)
before promotion. Historical incompatible migration ledgers need a separately
prepared data-preserving migration; routine releases do not reset Beacon or
installation data. For older installation databases, follow the
[data-preserving installation upgrade](PRODUCTION-CAIRN.md#data-preserving-upgrades).
A protocol mismatch requires an update and prevents reconnection. Rollback also
requires a matching binary set and a database created by that Beacon version;
keep access closed until the set is consistent.

Installations require the Beacon task-author endpoint before reconnecting and
before admitting scheduled work. During a Beacon outage, new scheduled admissions
wait and already admitted work continues. Removed members' tasks and admitted
runs remain available; re-invitation does not resume old schedules. Public links
remain owner-managed until explicitly revoked.

VM runners give Firecracker each conversation's flat ext4 image file directly. No block-transport,
disk-layout or RAM-snapshot selector is required. The ready VM pool remains
configurable with `CAIRN_READY_VM_POOL` and `CAIRN_READY_VM_POOL_SIZE` on the runner.
