# Operating a native node

Native execution is for selected agents used by trusted people. It runs host GPU
APIs under a managed account while the owner continues using the computer. It
provides less isolation than Firecracker. GPU memory exhaustion, desktop slowdown
and driver bugs remain possible; no software boundary can promise a GPU job will
never crash a driver. Review code before testing on a personal workstation.

This page is about Linux. A Mac can also be a native node, with its own requirements and
limits: see [Running agents on a Mac](MACOS-NODES.md).

## Requirements and enrollment

Use Linux x86-64 with systemd 255+, cgroup v2, Python 3, curl, useradd/usermod,
e2fsprogs, rsync and a dedicated XFS or ext4 project-quota data pool. Protected
XFS launch uses idmapped mounts with a compatible kernel and util-linux 2.39
or later. A missing mount capability uses journaled host ownership.
Host libraries must be
compatible with the published coding engines. The installed GPU
driver, render/video device permissions and application libraries must already
work. Cairn does not install GPU drivers, detach a GPU or close a graphical session.
Enrollment verifies the quota pool before starting or draining the controller.
The installation manager must be configured; conversation disks require no S3 storage.

As the installation owner, open **Machines**, add a machine and choose Native process.
Use the generated installer on that node and enter the single-use code when asked.
Without a direct manager address, it first installs the node gateway, which Beacon
introduces to the manager ([additional execution nodes](DEPLOYMENT.md#additional-execution-nodes)).
The installer creates `cairn-workload`, installs a root-owned systemd controller,
and leaves native execution disabled. In Configure, explicitly enable native work,
select trusted people and conservative CPU/RAM/disk limits. Configure a native
agent and select this node. Other agents retain their Firecracker backend.

Approved updates drain the node before selecting the verified candidate. The
selected candidate is retained across failed health checks and service restarts.
A durable update record retries the manager's maintenance-completion
acknowledgement once the candidate is healthy, including after a lost reply.

Start a new conversation as a trusted person. An authorized coordinator can also
start a conversation with that native agent through its installation tools. Each
follow-up, resume, scheduled dispatch and delegated run retains and rechecks its
originating permission. Previously unattributed conversations and external plugin
origins cannot silently gain host access. Explicit node moves may change an
existing conversation’s backend under those same checks; see ADR-0082.

## Switching an existing machine

A node keeps the execution backend it enrolled with; a heartbeat reporting another
backend is refused. To move a Firecracker machine to native execution, or back, use
Switch to native (or Switch to VM) on its node. Cairn pre-fills the machine name
and the other backend. Run the generated installer on the same machine: the new
runtime enrolls as a separate node with its own identity, grants and storage,
alongside the existing one. After its configuration and agent step, Cairn offers to
retire the previous node. The invitation assigns the replacement's identity before
it connects, so another enrollment cannot advance this switch. Every invitation
and enrolling component must carry the current identity and version.
Revoking it from there also returns conversations fixed
to or preferring that node to automatic placement; a plain revocation keeps those
explicit choices waiting. Switch each agent's backend on its page and allow the
new node. Existing conversations show **Migrate this conversation…** under
**Execution machine** on web and « Machine d’exécution » on Android. Confirming discards the working files:
the environment expires and its first empty environment starts on the selected
node. History, attachments and artifacts remain. The current turn stops, questions
close, and queued messages and waits keep their continuations. An agent changing
the node of its own conversation continues there. Other conversations wait for
their next message. There is no
disk transfer or physical conversion. Back up needed files before confirmation.
Finally run the uninstall command shown for the previous runtime.

The public Cairn MCP and the `cairn_installation` agent tool expose the same setup
and retirement controls: `list_nodes`, `list_native_callers`,
`create_node_enrollment`, `update_node`, `delete_stale_disks`, `update_node_storage` and `revoke_node`. Installation management
access is required for mutations; read-only public MCP access cannot enroll,
configure or revoke a node. Agent installation grants are checked again in each
mutation transaction. Enroll the other backend, wait for the returned `nodeId`,
configure its native trust when applicable, and grant agents through `replace_agent`.
Only after the replacement is ready, revoke the old identity with
`discardWorkingFiles: true` and `releasePlacements: true`. Plain revocation also
requires the discard confirmation but preserves existing placement choices.
Revocation expires every environment on the node; the next turn starts empty.
`get_chat_backend_migration` previews the saved/profile backend difference,
authorized destinations and the working-file loss warning. `migrate_chat_backend`
accepts either `chatId` or `runId`, plus `nodeId`, the destination `backend`,
`confirm: true` and, while the environment exists, `discardWorkingFiles: true`.
For an already expired environment the discard confirmation and warning are
unnecessary. These tools neither install nor uninstall a runtime on the host.

## Daily use

An agent can use all nodes, including future ones, or an explicit selection.
New conversations use its selected execution backend. Existing environments keep
their saved backend; after an agent changes backend, migrate its existing
conversations before resuming them. An all-node grant does not replace that
migration. Native execution still requires the node owner's opt-in, trust
in every originating person, and fresh membership and delegation evidence.

Every node supports exclusive reservations. The owner grants “Reserve exclusively” on the agent's machine access page, on web or
Android. An authorized run uses `acquire_exclusive`, `exclusive_status`,
`renew_exclusive` and `release_exclusive` through its workspace tools. The same
agent profiles and node capabilities are exposed through public Cairn MCP and
`cairn_installation`; installation agents cannot grant themselves exclusivity.
Reservations block new Cairn execution and freeze other managed workload cgroups,
including descendants, with confirmed automatic resume after release or expiration.
Storage protection retains its own suspension reason. Confirmed exclusive pauses
extend execution time budgets; security leases keep expiring normally. Native
controller recovery fences the old workloads before clearing reservation ownership.

This reserves Cairn work on that node, not external applications, physical GPUs or
the whole host. Frozen processes keep their memory, in RAM or swap, and their GPU
allocations. Optional RAM headroom is checked against real shared cgroup usage and
host availability; native reservations fail when it is unavailable rather than
reclaiming peer memory.
Administrator enforcement remains cooperative because root can escape cgroups.

The controller defaults to one slot and supports configurable concurrent executions.
All slots share the configured CPU/RAM ceiling through a systemd workload slice,
and the existing disk budget. Per-conversation limits are ceilings, not reservations.
Workloads may also use host swap, up to 1.5 times the RAM ceiling in total, and
each conversation up to 1.5 times its own RAM ceiling before it is killed.
Without host swap, anonymous memory above 90% of the RAM ceiling stalls every
workload instead of being swapped out. The native installer does not configure
swap; enable it as described in
[compressed host swap](DEPLOYMENT.md#compressed-host-swap). Swapped memory,
including credentials, reaches the host's swap devices: prefer compressed or
encrypted swap ([ADR-0030](adr/0030-reclaim-before-the-shared-memory-limit.md)).
It uses low CPU/I/O priority and conservative default budgets.
Keep interactive applications running during qualification. Start with a short,
small GPU workload and inspect memory use and desktop responsiveness before larger
jobs. VRAM has no universal hard per-agent quota. Disabling native execution or
removing a trusted person stops affected work after its remaining lease expires.
Turning off admission prevents new placement without automatically canceling work.
An offline Beacon authority check eventually stops native work too.

The managed filesystem contains system binaries/libraries read-only, a private
HOME, project files, output, temporary files and GPU devices. The personal home,
desktop sockets, host Docker daemon and administrator privileges are unavailable.
Conversations use their own lazy [rootless Docker enclave](NATIVE-DOCKER.md) for
builds, containers and Compose. Published ports are private to that conversation's
network; GPU containers and privileged Docker features are unavailable. Images,
build cache and named volumes follow the durable environment's native storage.
Changing nodes or execution backend expires the environment, including its Docker
images, build cache and named volumes. Push images or export data that must survive.
Graphics tests must use headless/offscreen APIs. Cairn bundles the coding engines,
including Codex's `codex-code-mode-host` companion beside its executable, Node.js
and `gh`; other toolchains use this node's installed binaries/libraries or
user-managed tools under the private home. Respect repository version pins.

Skills are the run's frozen bundle, copied afresh for each attempt. Accounts and
MCP access use the usual scoped brokers. Credentials provided to an engine are
available to that engine. Do not assume the checkpoint exclusions detect secrets
written into arbitrary project files.

### Between two messages

After a successful Claude Code or Codex turn, the conversation keeps its
environment for 120 seconds. A message sent in that time starts the engine there
instead of building the environment again. No engine runs meanwhile. The account
and the turn's MCP access are released. Git and plugin credential files stay in
the environment until it closes. Removing or changing a connection that supplied
them closes it.

The environment occupies a slot but never the last free one of the node. It
closes early when other work needs its place, when the node drains, updates or
comes under pressure, and when the conversation pauses, waits or moves. Changed
instructions, access, projects or preferred placement are compared when the next
message arrives. If they differ, the environment closes and that message starts
normally. Agents with a time limit and delegated tasks always start normally.
A changed node resource limit also applies from the next normal start.

Set `CAIRN_ENVIRONMENT_IDLE_SECONDS` on the manager to a value from 0 to 300 to
change this time. Zero disables it. See [the decision](adr/0105-idle-native-environments.md).

## Storage and recovery

Expiration retirement uses a durable `retirementId`, shared by all retries for
that detached environment. The controller stores completion receipts in
`state/disk-retirements/<run>/<retirementId>` outside the conversation disk and
checks them under its storage lock before deletion. Receipts must survive disk
recreation and controller restarts: delayed requests become no-ops. A manager
requires the matching receipt acknowledgement before admitting a new environment
of the same run on this node. Permanent conversation deletion carries an explicit
permanent-deletion flag. A manager-owned run namespace
is never erased as native node staging, and its marker is excluded from remote
seeds.

Native environments keep ordinary retained directories on the dedicated XFS or ext4
project-quota pool at `state/native-data/<run>/`. Controller receipts and locks are
on the separate host filesystem at `state/native/<run>/`. Stopping execution fences
its consumers, flushes work and removes managed temporary files; retained workspace,
home, Docker images and volumes stay in place for resume. Expiration removes that
environment's directories and kernel quota limits after confirming all consumers
are gone. See [local disk operations](CONVERSATION-STORAGE-OPERATIONS.md) for
capacity, crash-prefix handling, data-pool migration and intentionally retained metadata.

Root-private data is under `/var/lib/cairn-native`. Transfer staging is in `data/`;
new retained files are in `state/native-data/<run>/data/`, with managed temporary
files in `state/native-data/<run>/tmp/`. The controller socket is
`state/controller.sock`. Ownership and active markers fence writers.
Missing retained data fails explicitly rather than recreating the original seed.

CPU/RAM/process limits and read/write IO rates use per-execution and shared cgroups.
Project quotas count allocated storage, including managed tmp and Docker data, and
bound zero-length files with inode limits. The native controller pauses workloads
when physical work-volume space is exhausted. Administrator limits remain cooperative.

### Capacity and admission

The manager checks both the configured disk budget and the work volume's
available blocks. The controller checks again under the storage lock for
starts, growth and independent copies. A live grant can still be spent after
the sample. For each grant, reserve its unwritten part and add the new
allowance. A resume can reuse verified backing for the same retained generation.
Charge work inside a live grant once. Charge staging and uncovered preparation
separately, including pending manager reservations until the controller accounts
for them. Off-pool staging consumes the shared budget and its own filesystem's
operating reserve. Check inode limits independently.

`unusedGrantedBytes` describes logical quota usage. A project can free and
rewrite data between quota and pool reads. On XFS, overwriting a shared extent
can consume another physical block without increasing the quota. Admission
therefore bounds quota credit by an independent project inventory.

- On XFS with reflink, the controller counts every other project in full,
  including project zero, and reserves space for indexes, existing and future
  inode chunks, and higher migrated inode limits. Only the space
  left attributable to active grants in **both** the used and free space
  observations can reduce their outstanding promises. For example, 266 GB of
  grants with 191 GB of verified backing still need 75 GB. A 32 GiB start
  adds about 34 GB before staging. Shared blocks and metadata can reduce the
  credit below 191 GB.
  For a new start or resume, the controller reports the fixed cost of
  other projects, indexes, quota files, allocated inode chunks and exceptional
  migrated limits. The manager bounds new inode chunks using the sum of all
  live grants on the node and the full incoming grant. The controller repeats
  the calculation under its storage lock. A missing breakdown or a combined
  pre-deletion inventory keeps the pool-wide bound. Growth and independent
  copies also retain that bound. Existing workspace quotas never shrink.
  When no authorized node can start a queued conversation, early expiration
  uses the same verified XFS backing as admission. A logical quota charge
  alone cannot prove that shared blocks are already backed. This requires
  consistent pool readings, every live grant acknowledged and matched, and
  a current positive footprint for any nonempty workspace being resumed. Only
  mandatory staging counts toward this pressure. The manager checks that
  eligible inactive environments cover the peak, retires the oldest one
  and waits for a new observation before deciding again. The preventive
  free-space target uses the same verified XFS calculation, with a minimum
  preparation allowance and no credit for a future workspace.
- A reconciled ext4 inventory partitions the pool into other usage and active
  grants. Each grant counts once against usable capacity. The incoming bytes
  must also fit in the currently free blocks.
- Without a complete inventory, including older reports or a mismatched
  attempt, keep the full grants. A standalone quota reading cannot establish
  physical ownership. The optimistic physical pressure check is only used to
  decide whether reclaiming an inactive environment can help. It never grants
  capacity.

The web and Android apps show the manager's waiting reason. Byte deficits are
reported in decimal GB, rounded up to 0.01 GB. A pending measurement or disk
retirement has no reliable byte deficit yet. Slot and memory waits do not
imply a disk shortage.

Generated runtime configuration, account credentials and frozen skills are bound
from per-attempt staging instead of being copied into persisted blocks. Provider
session files, user tools and workspace/output files stay in the retained
directory. This does not detect secrets deliberately written into arbitrary user
files. Native conversations keep a distinct identity and subordinate ID range on
their node. Changing nodes or backends starts an empty environment; existing
container stores are not converted or transferred.

## Startup and build concurrency

The controller sets defaults for Cargo and Gradle in native provider turns and
background jobs. It divides the node CPU budget by the configured slot count,
rounds down, caps the result at the conversation CPU grant and allows at least
one worker. A 32-CPU node with eight slots gives each build up to four workers
by default. [Guarded Cargo builds](BUILD-CACHE.md#native-administrator-scheduling-and-diagnostics)
can use spare cores through the shared compiler scheduler. The node records the default when it
creates the environment. Later turns in that environment keep it.
`CARGO_BUILD_JOBS` and `GRADLE_OPTS=-Dorg.gradle.workers.max=N` cover ordinary
Cargo and Gradle wrapper invocations. Explicit `-j` or `--max-workers` options
can override these defaults. Multiple builds in one conversation still share
the same cgroup limits.

On a base cache miss, a first start expands the project archives into its own
directory. If another start of the same projects does so already and the pool
shares blocks, it waits in phase `filesystem_initialize` until a base is built,
then clones it; see [first start of a
revision](NATIVE-BASES.md#first-start-of-a-revision). When no base can serve it,
or a protected start would have to change the owner of every cloned file, it
expands the archives as well. After an expansion, the controller assigns
workspace ownership while the initial seed is still disposable. The existing
seed writeback barrier covers the assignment. An interruption before publication
discards the staged copy. After a controller crash, recovery fences the workload
and directory consumers, locks the environment and reclaims the unpublished seed
before the next admission counts its replacement. An existing, unfinished
directory still receives the original project archives and extraction allowance
even if a prepared base has since become available. A completed seed stays in
place. Retained files and interrupted ownership transitions still use the
replayable journal with a filesystem sync per 32 changed entries. This avoids
charging each new project the cost of repeatedly flushing a pool shared with
busy builds.

When preparation takes longer than one 20-second turn-start poll, look for
`native_preparation_wait` in the controller performance log. Compare its
attempt, phase, elapsed time, seed entries, visited and applied entries, and
completed syncs across polls. A long `IdentityReconcile` with applied entries
ahead of completed batches can indicate a filesystem writeback wait. A storage lock log appears when its owner releases
the lock, so the gap between `mount` and `release_base` can include this work.

## Updates and removal

The native supervisor checks the authenticated release manifest at startup
and 15 seconds after each successful check or update. The runtime handles
heartbeats separately. A 409 on heartbeat does not trigger a download.
A validated manifest with changed artifact digests or a new `runtimeId`
starts preparation. When only the ID changes, the supervisor checks the
binary and each extracted tool against the installed manifest and approved
release, then hard-links the executables into a new version directory.
Each version keeps its own `release.json`. The running daemon keeps its
original identity through drain. The supervisor switches versions, starts
the daemon with the new `APP_RUNTIME_ID` and checks health before completing
maintenance.

Older protocol 3 (and earlier) supervisors cannot update automatically to a
protocol 4 manager: `/internal/nodes/native-release` rejects pre-v4 requests
with HTTP 422 (`native_supervisor_incompatible`) before serving artifacts.
Refresh every pre-v4 node's supervisor once using steps 1 and 2 below after the
manager serves the protocol 4 release. Check that the runtime ID matches the
manager and the node becomes ready. Do not edit `release.json` or remove the
node identity.

After a transport failure or HTTP 408, 429 or 5xx, the supervisor retries after
3, 6, 12 and then at most 15 seconds between attempts. Other failures, including
protocol refusal and integrity errors, retain the five-minute delay. A successful
cycle resets the backoff. Manager downtime, transfer time, drain and startup
add to these intervals.

**Existing protocol 4 nodes** keep their installed schedule until you refresh
and reload the supervisor using steps 1 and 2 below, once the manager serves
the updated script. A runtime update alone leaves the supervisor unchanged.
**Managed browser runtime prerequisites**: the supervisor qualifies the
extracted Google Chrome binary under `cairn-workload` via
`cairn browser-mcp --check` before activating a release. Native Linux hosts must
provide standard Chrome runtime shared libraries (`libnss3`, `libnspr4`,
`libatk1.0-0`, `libatk-bridge2.0-0`, `libcups2`, `libdrm2`, `libxkbcommon0`,
`libxcomposite1`, `libxdamage1`, `libxfixes3`, `libxrandr2`, `libgbm1`,
`libpango-1.0-0`, `libcairo2`, and `libasound2` or `libasound2t64`). If any
library is missing, enrollment or update fails explicitly during qualification.
Install Xvfb as well (`xvfb` on Debian and Ubuntu, `xorg-server-xvfb` on Arch,
`xorg-x11-server-Xvfb` on Fedora). It gives Chrome a private virtual screen, so no
window appears on the machine. Without it the node still updates, but Chrome runs
headless, sites that block automated browsers may refuse it, and
`browser_navigate` reports `displayWarning`.

Agent browsers use the node's graphics card when it passes a drawing test at startup,
and software rendering otherwise. This needs Xvfb, the card's OpenGL driver (Mesa for
Intel and AMD, NVIDIA's own driver) and access to `/dev/dri/renderD*`, which the
installer gives `cairn-workload` through the `render` and `video` groups. To keep
software rendering on a node, open **Machines → Configure** and turn off **Use the
graphics card for agent browsers**; the next turn applies it.

The combined tool and managed browser bundles require native host protocol 4. If an authenticated
supervisor omits `nativeHostProtocol` or reports an incompatible protocol,
**Machines** shows “The native supervisor on this machine cannot install this Cairn
release” with recovery instructions. The same warning is available in
`list_nodes` as `updateError`.

1. On the affected host, rerun the native installation command shown by the
   manager. If needed, use **Machines → Add a machine → Native process** to display
   the command for the same installation and connection route. The installer
   detects the existing identity and refreshes the supervisor without enrolling
   again. If it asks for a code, stop and check the identity and installation.
2. When the node is idle, run `sudo systemctl restart cairn-native-node`.
   Restarting while it is busy interrupts work.
3. Check **Machines**. The next protocol 4 request clears the supervisor warning.
   The runtime still has to update and pass the normal readiness checks before
   the node can take new work.

For diagnosis, inspect `journalctl -u cairn-native-node`. Protocol 2 sends
`{}` to `/internal/nodes/native-release` and expects both `nativeHostProtocol`
and `executionProtocol` to equal 2. Earlier managers returned a protocol 3
manifest, which these hosts logged as `Native update postponed: ValueError`.
The manager now refuses the release with HTTP 422 and code
`native_supervisor_incompatible`. It logs the node ID and required protocol.
A mismatched runtime gets the same refusal on heartbeat once the manager has
identified the supervisor. Before identification, or after the supervisor is
refreshed, a runtime mismatch alone still returns 409. Old software logs only
`HTTPError` on update and the numeric status on heartbeat. Look for
`Node heartbeat rejected` with status 422. Neither refusal grants work.

The protocol 2 updater only downloads runtime and tool artifacts after validating
the manifest. It has no operation to fetch, verify or replace its own root-owned
`host.py`. Adding a SHA-256 field to a release it rejects cannot change that.
The installer downloads the supervisor from the configured manager, checks
Python syntax and installs it. The SHA-256 checks on runtime artifacts do not
cover that script. Loading the new supervisor therefore requires the manual
restart above.

Revoke the node in Cairn first, then stop/disable `cairn-native-node.service` on its
host. Removing `/opt/cairn-native` and `/var/lib/cairn-native` deletes binaries and
all retained local work; push commits and export files to keep before confirming revocation.
After confirmed consumer shutdown, retire any persistent units installed by
`migrate-pool` before running the Revoke command again. Use the migration
receipt at `/var/lib/cairn-native/native-pool-migration/state.json` to identify the
XFS UUID and, for image targets, the backing file. Inspect the pool unit with
`systemctl cat "$(systemd-escape --path --suffix=mount /var/lib/cairn-native/state/native-data)"`
and confirm that its `What=` references that UUID. For an image target, also
inspect `systemctl cat cairn-native-data-loop.service` and confirm that it
references the recorded image and UUID. Disable and stop the verified mount
unit first, then disable and stop the verified loop service if present. Check
with `findmnt` that the pool was unmounted and with `losetup --associated` and
the recorded image path that no loop still holds it. Remove those verified
unit files, then run `systemctl daemon-reload`. Keep any storage volume or
backing file you need to retain outside the directories slated for removal.
Operator-provisioned mount units are managed by the operator.

After confirmed consumer shutdown, unmount the operator-provisioned native-data
pool before removing its mountpoint. First confirm with `findmnt` that no other
conversation disk is still mounted below
`/var/lib/cairn-native` after a failed stop. If one remains, start
`sudo systemctl start cairn-native-node` so its recovery releases the disks it owns,
then retry. Removal must never walk into a live filesystem. Delete the directories
and `cairn-workload` account before removing the systemd unit and running
`systemctl daemon-reload`. The Revoke dialog shows one command that lists such mounts
and stops before deleting anything, including when mount enumeration fails. It keeps
the unit file until the directories and account are gone, and skips stopping a unit
that no longer exists, so it can be rerun after any failed step. When no Firecracker
node remains on the machine, it also removes the node gateway. The
installer leaves GPU drivers and the personal desktop session untouched.

Claude's broker and CLI use a separate writable transient secure store for
credentials. The full Claude user directory remains retained, including
root-level instructions/settings, arbitrary tool state, projects, sessions and
installed plugins. Cairn-generated account metadata and configuration are bound
from staging; generated Codex configuration and frozen Cairn skills retain read-only
bindings. Other user tools and model caches in the private home remain durable.

## Node privilege mode

Native protected remains the default. Node details on web and Android can switch
to Native administrator, with an informed owner preview and confirmation, then
back to protected without enrollment or loss of conversation files/history.
Administrator is real host access through unrestricted passwordless sudo, for an
already isolated machine/VM. Transitions stop managed executions before restart;
pending or unconfirmed failure blocks new placements. Returning to protected does
not clean/restore the machine, undo changes or establish a new trust boundary.
Root can read local credentials and defeat its own supervisor and cooperative
limits. See [privilege admission, APIs, recovery and limitations](NATIVE-ADMINISTRATOR.md).

VM nodes provide a local image file directly to the VMM's block interface and
use a single flat ext4 filesystem. VM suspension and
live memory reclamation preserve the running VMM; memory snapshots and the paired
filesystem layout are no longer supported.


## Local directory pool

New environments use ordinary directories under
`/var/lib/cairn-native/state/native-data/<conversation UUID>/`. This pool must be
a dedicated XFS or ext4 filesystem mounted with `prjquota`, owned by root and
not writable by other accounts. Its device must differ from the `state`
directory's device: data quotas do not reserve filesystem inodes, and a full
pool must still be able to write its cleanup receipts. History and artifacts
retained by the manager are not moved into this pool. Cgroups bound
CPU/RAM/processes and I/O rates, not occupied bytes. The controller also
verifies that quotas are actually active.

Systemd caps each direction at 64 MiB/s per execution and 256 MiB/s overall.
On a dedicated whole disk or a direct-I/O loop device, with a strict
dirty-page bound and an identified non-rotational backing disk without stacking,
the controller can automatically raise the ceilings for the active directions
of a lone execution. It first tries 256 MiB/s and doubles based on usage, up to
8 GiB/s. Limits remain finite in `io.max`. It samples block counters, `io.stat`
and `memory.stat` roughly every 100 ms. A batch of 16 MiB or more currently
being written can request the first step for one second, even if the device
counters are slow to advance. The controller requires an observed drop below the
threshold before any new loan, including after a loss of measurements. After
one second, the signal alone is no longer enough to count an execution as
active. It can never raise the collective limit.

Two or three executions that each transfer at least 60% of the protection rate
in at least one direction for two consecutive intervals can split the slice's
256 MiB/s equally. Only sustained directions are raised.

When one service reads and the other writes, each can reach 256 MiB/s in its
own direction. The controller uses solo rates observed within the last ten
seconds, after two calm measurements at equal shares. It reserves 20% of the
lower rate and splits the rest between the two services if doing so improves
their share. Without history, each service keeps at most 128 MiB/s during this
sharing. The collective limit remains 256 MiB/s per direction.

Two executions can exceed this split if the controller has observed both the
pool and its backing device transferring solo at least 1,600 MiB/s in each
requested direction for two consecutive intervals. The measurement stays valid
for one minute per direction. On a calm queue, services that use their share
can double it in steps up to 1 GiB/s each, distributed across their sustained
directions. With a single sustained transfer and a peer exchanging less than
1 MiB per direction per interval, the transfer can reach 512 MiB/s. The peer
keeps its 64 MiB/s limits. A pending buffered batch facing that peer can
borrow 192 MiB/s within the ordinary collective limit.

The controller adjusts the shared slice to cover the granted shares. When the
total of raised shares reaches 512 MiB/s and the queue stays calm, the
controller can renew the estimate for the directions in use. It requires at
least 80% utilization per borrower in each raised direction and the same
proportion of completed transfers on the pool and its backing device. A copy
split between read and write must meet both criteria in both directions.
Without recent evidence, including when two transfers start simultaneously,
ordinary sharing applies.

During sharing, a pressure check roughly every 4 ms lets the controller react
before the next allocation decision. The controller confirms pressure across
two consecutive measurements, unless the queue already reaches four requests or
the measurement took at least 25 ms. At 256 MiB/s per service in opposite
directions, the controller reapplies the active direction's limit to smooth
bursts. A per-execution systemd slice keeps protection on the opposite direction
for the service and all its containers. It sits under the shared slice and
disappears after the execution stops. The controller verifies the limits before
each reapplication and skips smoothing if they change.

A single 4 KiB read within the last 300 ms is enough to count an execution as
active. Outside the fast two-execution case, one bulk transfer beside one or two
lightly active peers can use the 256 MiB/s collective limit minus 64 MiB/s per
peer. The protection limits return above eight active executions, when a
group of four to eight fails the sustained demand checks, or with significant
external traffic, a loaded queue or lost observations.
Low-throughput saturation suspends attempts for one second, then for 30 s if it
returns within ten seconds or the measurement arrived late. A bulk transfer
beside light peers pauses for at most one second after a short-check alert, and
for 30 s once pressure has ended three such loans within ten seconds or a late
check shows a saturated disk. For other loans, after a short-check
alert with two executions, an estimate younger than 12 s in each raised
direction allows retrying ordinary sharing after one second if the check arrived
in time.
The alert clears the throughput estimates. If the disk serves many small
requests with low latency, the controller re-evaluates throughput after 300 ms
without shortening an active pause. This reactive mechanism can cause transient
latency spikes. On other topologies, systemd ceilings stay fixed. No manual
tuning or startup throughput test is required.

### Tune four to eight concurrent transfers

On a responsive native work volume, four to eight busy services can now
borrow bandwidth while reading and writing at the same time. Cairn
samples roughly every 100 ms. Each service borrows in its busier
direction only, with the other direction still capped at 64 MiB/s.
Two consecutive samples must agree on every borrower and direction.
Each service must use at least 60% of its fair share. Each direction
must show at least 80% uptake from those services and matching progress
on both devices. A loan doubles the share (initial floor 80 MiB/s,
subject to the configured ceiling). At 65–80% uptake Cairn holds the
current rate. Underuse, a light peer, missed samples or pressure restore
the ordinary limits. Buffered demand alone cannot qualify.

The native node operator can tune this behavior independently on each
machine. Install a root-owned regular file at `/etc/cairn/native-io.json`.
For example, to allow up to 2 GiB/s of raised limits on a fast NVMe,
write the following file and replace it atomically.

```json
{
  "groupMaxMibS": 2048,
  "latencyUs": 1500,
  "backingSlackMibS": 192
}
```

| Key | Default | Range | Meaning |
| --- | ---: | ---: | --- |
| `groupMaxMibS` | 1024 | 256–4096 | Maximum sum of boosted limits in MiB/s. Set 256 to disable group loans. The existing per-direction baseline remains in force. |
| `latencyUs` | 1250 | 100–2000 | Maximum mean request time in microseconds on each layer per sample. |
| `backingSlackMibS` | 160 | 0–512 | Maximum extra throughput on the backing disk over the work volume in MiB/s, including other clients of the same disk. |

The controller checks for changes every two seconds. A change drops
active group loans and restarts observation. Omitted keys and a missing
file use defaults. An invalid file, unknown field or unreadable setting
suspends group loans and logs a warning. Keep the file within 4096 bytes.
These settings leave the single-service and two- or three-service policies
unchanged. Higher limits can increase latency for other disk users.
Check both levels of `io.max`, block latency and memory pressure under
the same workload before raising them further. In particular, increasing
these rates cannot restore a file cache lost to memory pressure.

### Share the whole disk proportionally (experimental)

The limits above are fixed rates, so a lone transfer often leaves a fast disk
mostly idle. On a node whose kernel has `CONFIG_BLK_CGROUP_IOCOST`, Cairn can
instead lift the ceilings of running services and let the kernel's `io.cost`
controller share the disk. An idle disk goes to whoever asks. A busy one is
split by cgroup weight. This is off by default and applies to the entire disk,
including the desktop and other services of the machine.

It depends on the real capacity of the disk. Measure it while the node is idle,
using a directory on the disk that holds the pool image:

```sh
sudo /opt/cairn-native/current/cairn native-disk-measure /var/lib/cairn-native
```

The command loads the disk for about 40 seconds and needs 16 GiB of free space. It
writes at full speed for 20 of them, so up to about 100 GiB on a fast disk. Many
SSDs absorb such a burst in a cache and then slow down. A second argument
extends the bulk write phase to up to 600 seconds to get past that cache, at the
cost of wear. The cache can inflate both `writeMibS` and `writeIops`. Without a
long run, lower both to the rates the disk keeps afterwards.
Remove `diskShare` before measuring again. Merge the printed object into
`/etc/cairn/native-io.json`:

```json
{
  "diskShare": {
    "readMibS": 3000,
    "writeMibS": 1200,
    "readIops": 300000,
    "writeIops": 150000
  }
}
```

Cairn uses three quarters of these values and a 5 ms latency target. When in
doubt, lower them: a low value only wastes throughput, while a value above the
real capacity removes the protection of light services. All four keys are
required. Bandwidth accepts 50–65536 and operations 1000–20000000.

The setting takes effect within two seconds. While it is active the group
settings are unused, and each ceiling stays at 8 GiB/s. Cairn refuses to replace
another `io.cost` policy on the disk. If that happens, if the kernel lacks the
controller or if someone changes the settings, Cairn logs a warning and returns
to the ordinary limits. It tries again when `diskShare` changes, or after five
minutes. Removing the key or stopping
the controller restores the limits first and then disables `io.cost` on the
disk. `/run/cairn-native-io-cost.json` records the policy, so the next startup
disables it after an unclean stop, even if the pool has moved to another disk. It
first restores the limits of any service that survived.

An invalid settings file also ends proportional sharing until it is fixed.
Settings prepared for `io.cost` on this disk with `ctrl=user` count as another
policy even while disabled.

### Migration and updates

After a migration or update, the shared slice can still carry ceilings from an
older backing device, even if systemd shows only the pool path. At startup,
before any admission, Cairn compares `io.max` limits before and after applying
the budget. If the slice is empty and systemd declares only the pool budget,
Cairn removes stale 256 MiB/s pairs with no IOPS limit on the disk hosting the
image or on a detached loop device. It preserves other values and limits on
other disks. A raw limit identical to that pair is indistinguishable from the
old budget. Declare any such administrative rule in systemd with its own device
path. If the slice is busy or the check fails, residual limits can persist
until the next empty startup. A runtime budget change performs no cleanup.

At startup, the controller also strictly bounds the pool device's dirty pages
at 256 MiB (`max_bytes` then `strict_limit` in
`/sys/dev/block/<major:minor>/bdi`, Linux 6.2+). A pool `syncfs` waits for
writes from every conversation, each at its capped rate. With this bound,
buffered writes advance at that rate instead of accumulating gigabytes in
memory. The kernel converts `max_bytes` into a share of the global dirty-page
threshold, so the value read back varies with available memory. A lower
existing strict bound is preserved. On a partition (whose disk shares this
state with its neighbors), on a filesystem without a block device, or without
these tunables, the controller leaves the state unchanged, logs it, and starts.
The controller keeps the validated volume open and restores the initial settings
on normal shutdown if nobody else modified them. After an unclean stop, check
`strict_limit` and `max_ratio_fine` before reassigning the device (for example
`loopN`) to another use.

For a new installation, prepare a dedicated XFS volume with
`mkfs.xfs -m crc=1,reflink=1 -i projid32bit=1` on an empty target, then mount it
persistently with `prjquota` before enrollment. An existing ext4 pool remains
usable by copying project bases. XFS with reflink shares each base's blocks
across private environments.

### Migrating an ext4 node to XFS offline

On the ext4 pool, update the node to a version that includes the
`cairn native-pool-migrate` command. Rerun the native installation command
provided by that release's manager to refresh `/opt/cairn-native/host.py`
without re-enrolling the node. Restart the supervisor when the node is idle and
verify that it is operational on ext4 before preparing the migration. Install
`xfsprogs` and `rsync` on the node, and verify your backup of the pool data
and `/var/lib/cairn-native/state`.

Choose an unused partition or logical volume on the node. Replace
`/dev/mapper/cairn-native-xfs` in the example with that target. The first call
prints the plan. The second formats the target, stops the service if running,
copies and verifies the environments, and configures persistent mounting. Run it
from an administration session that survives the node stopping.

```sh
sudo python3 /opt/cairn-native/host.py migrate-pool --device /dev/mapper/cairn-native-xfs --dry-run
sudo python3 /opt/cairn-native/host.py migrate-pool --device /dev/mapper/cairn-native-xfs --stop
```

If using an image file, replace `--device …` with
`--image /var/lib/cairn-native/native-data.xfs --size 200G`, sized appropriately
for the data and free physical space. The tool allocates the entire requested
size on the host filesystem and verifies that the loop accepts direct I/O
before formatting the pool. It disables discard on that loop to preserve the
file allocation. For a source pool declared in `/etc/fstab`, first install an
equivalent persistent `.mount` unit and verify the ext4 mount. The image must
be allocated across its entire range with private blocks. The tool checks this
allocation and the inode's association with the loop before formatting. The
file and all its parent directories must be owned by root, with no symlinks and
no group or other write permissions. At startup, the loop service verifies the
open file against the migration receipt before attaching it and checks the XFS
UUID before making the pool available. The mount unit uses the verified loop
device through a private link in `/run`. Fold any drop-ins into that unit
before stopping the node. Rolling back to ext4 restores the boot links that
were present before the migration. Migration reserves at least 64 MiB, plus
64 KiB per environment, for recovery receipts on the controller filesystems.
An image file on the same filesystem must leave that reserve available. The
tool preserves the `nosuid`, `nodev`, `noexec` and `nosymfollow` mount
restrictions from the ext4 pool. It refuses inode attributes it cannot
preserve, such as `nodump`, and reports the affected file before switching
over.

After an interruption, rerun `migrate-pool` with the same target to resume. If
formatting a partition or logical volume was interrupted before its XFS UUID
could be verified, run `rollback-pool`, verify the intended volume, and start a
new migration. An interrupted copy is recreated on the target before
verification. The controller refuses switchover until writes of the copy and
quotas to disk have been confirmed. The node remains stopped at the end.
`rollback-pool` restores the previous mount and its receipts. The controller
waits for explicit `activate-pool` authorization, even after a machine reboot.
After that authorization, the first writable open of the XFS pool closes the
ability to roll back to ext4, in order to preserve new writes. Keep the ext4
pool and backup during verification.

```sh
sudo python3 /opt/cairn-native/host.py activate-pool
sudo systemctl start cairn-native-node.service
findmnt --mountpoint /var/lib/cairn-native/state/native-data
```

The runtime can be distributed on ext4 by a supervisor using distribution
protocol 2. Before formatting and before activation authorization, the tool
checks that `/opt/cairn-native/host.py` matches the version of the executed
tool.

### Growing an already migrated XFS image

Use this procedure only after activation and migration completion (`phase` is
`complete`). Disable admissions, wait for executions and copies to finish,
verify the backup, and stop `cairn-native-node.service` from an independent
administration session. Keep `cairn-native-data-loop.service` active and XFS
mounted read-write. Growing XFS is irreversible.

In a root shell, adjust the **final size** and verify the receipt, mount, and
host storage before any write. The example targets 700 GiB. Stop on the first
error.

```sh
set -eu
root=/var/lib/cairn-native
pool=$root/state/native-data
receipt=$root/native-pool-migration/state.json
image=$(jq -er 'select(.phase == "complete") | .target.image' "$receipt")
uuid=$(jq -er '.uuid' "$receipt")
loop=$(readlink -e "/run/cairn-native-pool-$uuid/device")
test "$(findmnt -rn -M "$pool" -o FSTYPE)" = xfs
test "$(findmnt -rn -M "$pool" -o UUID)" = "$uuid"
test "$(findmnt -rn -M "$pool" -o MAJ:MIN)" = "$(lsblk -dnro MAJ:MIN "$loop")"
test "$(stat -c %i "$image")" = "$(jq -er '.imageLoop.inode' "$receipt")"
test "$(losetup -j "$image" -nO NAME)" = "$loop"
test "$(cat "/sys/class/block/${loop##*/}/queue/discard_max_bytes")" = 0
losetup -lO NAME,BACK-FILE,BACK-INO,BACK-MAJ:MIN,DIO,OFFSET,SIZELIMIT "$loop"
findmnt -M "$pool"
df -B1 "$image" "$root" "$root/state" "$pool"
old=$(stat -c %s "$image")
new=$((700 * 1024 * 1024 * 1024))
test "$new" -gt "$old"
test "$(blockdev --getsize64 "$loop")" = "$old"
```

Verify that the single loop matches the receipt file on the same host
filesystem, with DIO enabled, offset and size limit at zero, and project quotas
enforced. The host must be able to fully allocate the difference while keeping
the operating reserve and `receiptReserveBytes` for the controller. Do not
continue if the path, mount, or permissions changed.

```sh
fallocate -o "$old" -l "$((new - old))" "$image"
sync "$image"
test "$(stat -c %s "$image")" = "$new"
test "$(stat -c %i "$image")" = "$(jq -er '.imageLoop.inode' "$receipt")"
filefrag -v "$image"
```

Confirm that the entire range is allocated with private blocks, with no holes
or shared extents. Newly preallocated blocks may be marked `unwritten`. Keep
the file and its inode. Do not copy or truncate the image.

```sh
losetup -c "$loop"
test "$(blockdev --getsize64 "$loop")" = "$new"
test "$(cat "/sys/class/block/${loop##*/}/queue/discard_max_bytes")" = 0
xfs_growfs -d "$pool"
xfs_info "$pool"
df -h "$pool"
xfs_quota -x -c 'state -p' "$pool"
```

Verify capacity and quotas before restarting the node service. Then check the
manager report and configured disk limit before reopening admissions. After an
interruption, check all three sizes (file, loop, XFS) and resume at the missing
step without shrinking the file.

Keep the receipt and systemd units intact. In `deploy/nodes/native-host.py`,
`boot_image_loop` checks the recorded path, the host filesystem and inode
identity in `imageLoop`, and then the XFS UUID. It reattaches the full image
and restores direct I/O and disabled discard. `target.size` describes the
initial migration. The size check in `check_migration_image` applies to
migration preparation. Do not rerun `migrate-pool` to grow an image.

A resume reopens the existing tree. A missing or unknown source is refused
without silent recreation.

Ending a turn closes its producers and managed temporary files, while retaining
its workspace files and private Docker data. Expiration under the configured
policy, or explicit deletion, removes that environment. Permanent idempotency
receipts and lock inodes remain necessary against delayed retries; the project
counter does not reuse IDs. The shared pool, bounded caches, and a driver
already loaded for other resources are not private to a conversation and are
not unmounted when it expires.

System qualification runs only on disposable infrastructure. The targeted
`ci.yaml` check with `ci-diagnostic=storage`, `validation-only=true` and
`backend-only=false` provides development feedback on quotas and images. It
does not replace the full `node-checks`, `native-runtime`, or VM/Firecracker
qualifications, nor validation of the final head before merge.

### I/O sharing qualification

Run the ignored Rust tests
`native::io_sharing::qualification::active_burst_yields_to_a_small_reader_and_survives_reload`
and
`native::io_sharing::qualification::bulk_writer_borrows_beside_a_light_reader_without_starving_it`
one at a time, only in a disposable VM booted with `cairnlab=1`. Use the backend
test launcher to build the library test binary. Prepare the VM with Bash, GNU dd,
Python 3, a kernel with `cgroup.kill`, the `io` and `memory` controllers enabled at the cgroup v2
root, and an XFS pool on a whole disk or direct loop mounted at `/pool` with a
strict 256 MiB dirty-page bound. The non-rotational disk must be able to exceed
256 MiB/s. The first test requires both read ceilings to actually rise, return to
their protection values after budget reapplication and controller shutdown, and
fall back during a concurrent 4 KiB read. Verify the initial 128 MiB/s
per-reader split on the 768 MiB/s profile. On the fast profile (3,584 MiB/s),
add `cairnfast=1` to the guest kernel command line to also require a symmetric
increase above 256 MiB/s per reader and verify the corresponding collective
ceiling. That profile also requires four readers to receive equal loans,
yield on a budget reset, regain capacity and keep borrowing while a writer
is active. It disables and restores group loans through a settings file
while the readers run. The second test runs a direct and then a buffered bulk
writer beside a peer issuing paced 4 KiB direct reads and synchronous writes. It
requires the writer to exceed twice its fixed-limit throughput with at most eight
limit changes, and each peer p99 to stay within 5 ms or twice its fixed-limit
value, whichever is larger.

`native::io_sharing::qualification::proportional_sharing_uses_the_disk_and_protects_a_light_reader`
repeats that comparison under `io.cost`. Throttle the guest's disk to a known
rate and pass it as `cairnshare=<read MiB/s>,<write MiB/s>,<read IOPS>,<write IOPS>`
on the kernel command line. The writer must use more than half of the disk, and
no `io.cost` policy may remain afterwards. The separate systemd qualification verifies recovery
after supervisor loss and preservation of queue settings.
