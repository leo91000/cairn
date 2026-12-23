> Status: Superseded by [ADR-0055](0055-ublk-only-vm-storage.md) for keeping the vhost-user transport; VM preparation and retention remain applicable. [ADR-0083](0083-local-conversation-disks-without-s3.md) removes the S3 grant, publication receipts, and remote disk reads.

# Pre-booted VMs with ready Codex

Date: 2026-10-01.

Status: pool and cache implemented; authenticated comparisons completed in production.
Final qualification includes keeping the anonymous VM alive and WebSocket timings.

## Question and method

Real startup in v0.50.6 still takes 8.75–10.05 s before the model for two new
conversations without a project. Before any further block optimization, compare
a pool of already-booted VMs and a Firecracker snapshot containing an
already-initialized Codex, without restarting Codex for each measurement.

The prototypes use the immutable v0.50.6 image and its Firecracker 1.17.0, real
Codex 0.159.3, and a simulated local HTTP model. Each pool VM boots anonymously
on its own disk; its first thread is created on assignment. Subsequent resumes
stay in that conversation. Anonymous snapshots each create a distinct thread;
snapshots of an existing conversation must recover its previous response. The
native PID remains identical inside the guest after assignment, pause, and
restore.

Observed times include request import, control calls, clock synchronization
after restore, and polling. They run until the synthetic turn finishes: they
therefore bound the departure toward this model. They exclude real
authentication, business MCPs, S3, projects, and the manager queue. They do not
constitute a new production latency figure.

## Results

| Path | Observed time | Actual resources and scope |
| --- | ---: | --- |
| Production v0.50.6, two new conversations | 8.75–10.05 s | Message → model departure, 7 CPU / 35 GiB |
| Same vhost testbed, full boot then first turn, n=3 | 2.36–4.41 s | 7 CPU / 35 GiB; no authentication |
| vhost pool with ready Codex, initial assignment, n=3 | 0.25–0.48 s | Same testbed and resources |
| Codex kept in the same VM/conversation, n=6 | 0.14–0.19 s | Same testbed; context recovered |
| Pause then resume, clock and turn, n=1 | 0.33 s | Same Codex and same context |
| Anonymous snapshot, warm memory cache, n=2 | 0.59–0.70 s | Restore + first turn; 3 CPU / 5.5 GiB |
| Anonymous snapshot, evicted memory cache, n=1 | 1.36 s | Zero pages of the memory file in cache, verified via mincore |
| Snapshot with context, warm cache, n=2 | 0.31–0.38 s | Restore + context resume |
| Snapshot with context, evicted cache, n=1 | 1.10 s | Same cache check |

The effective configuration is read from Firecracker: shared limits replace the
resources requested in the plan. The snapshot testbed therefore actually uses
5.5 GiB, not the 4 GiB initially requested.

Creating a full snapshot takes 12.59–14.19 s in the eviction series, versus
7.69–11.50 s in the first series. Each memory file occupies 5.5 GiB. Restoring
the VMM alone takes 23–48 ms in the eviction series; this does not include page
faults and Codex work. The retained vhost VMM uses roughly 1.08 GiB of RSS in
the 35 GiB testbed. Pausing does not free this memory. The cgroup counter also
includes the controller and image cache; it is not the memory of a single VM.

## Decision and integration limits

Choose the pool as the next implementation, keeping the durable journal and
vhost-user transport. On our current image, the real `PUT /snapshot/create` call
returns HTTP 400: the vhost-user-block device does not support snapshots. The
snapshot testbed explicitly replaces that disk with a private classic virtio
ext4 file, thereby bypassing our journal. It proves restore potential, not
compatibility with production storage. The
[pinned Firecracker code](https://github.com/firecracker-microvm/firecracker/blob/v1.17.0/src/vmm/src/device_manager/persist.rs)
and the
[snapshot documentation](https://github.com/firecracker-microvm/firecracker/blob/v1.17.0/docs/snapshotting/snapshot-support.md)
describe device, disk, and vsock connection constraints.

Integration must respect the following boundaries:

- An anonymous pool VM is assigned only once; no account or user workspace
  enters a shared template. Authentication begins after reserving the account
  and remains bound to the authorized execution.
- A VM retained after a turn belongs exclusively to its conversation and a
  compatible configuration. Changes to account, permissions, sandbox, runtime,
  or configuration invalidate its reuse.
- Codex keeps SQLite files open. An already-initialized clean VM must not
  receive another conversation's disk under those descriptors. A resume uses
  its retained VM or the cold path on its existing disk.
- Ready and retained VMs count toward slots and physical RAM. Their count and
  retention duration are bounded; active execution takes priority. A slot is
  freed only after stopping the VMM and its backend.
- A pause does not replace a backup. The end of a turn must close its relays
  and confirm durable writes; backup, deletion, and migration remain
  coordinated with the disk owner. Unknown state, cancellation, or a storage
  error triggers the existing safe teardown.

Before enabling: measure the first integrated authenticated call, resumes,
saturation, and pool eviction; verify repeated backups, crash recovery,
isolation between owners, and absence of unexpected restarts. The current
trials validate the startup lever, not this full lifecycle.

## First integration piece: resident Codex process

The candidate adds a private guest service that owns an initialized Codex and
executes one turn at a time through the same Rust adapter as the cold path.
Initialization does not require an account. Each turn connects to the account
broker, then releases that authentication before confirming completion. A lost
client, unknown state, or error retires the process; an interrupted
initialization also waits for its termination. The controller does not yet
enable this service or retain VMs: this section describes the candidate.

MCP configuration is provided on each thread, with the current gateway token.
The retained process environment does not carry a turn token. The service
unsubscribes its thread after success. The
[Codex 0.159.3 code](https://github.com/openai/codex/blob/rust-v0.159.3/codex-rs/app-server/src/request_processors/thread_processor.rs)
may ignore overrides on a loaded, subscribed thread; an idle thread with no
subscriber is rebuilt when the resume supplies overrides. This resume must
therefore be tested with the real binary while changing permissions.

The reproducible test `tests/fixtures/ready-codex.mjs LEO CODEX` uses
temporary homes, the real 0.159.3 binary extracted from the v0.50.6 image, a
simulated HTTP model, and a local MCP. It verifies the same native PID over
three turns, context, changing the MCP token and tools, then removing them.
Stopping the service must reap the native process. The advertised model is
`gpt-5.4`, whose tool capabilities are known from the embedded local catalog;
no real model is queried.

On the i9-14900K / kernel 7.2.6 host, outside a VM and with no other build
running, three series yield the following medians before the model request:
cold adapter startup 151 ms, first ready assignment 57 ms, resume 34 ms. The
Rust binary is a `dev` build; the file cache is not evicted. "Cold" here means
a new process, not a cold disk. Prior prewarming takes 88 ms. These
measurements isolate the adapter; they do not compare directly to the
8.75–10.05 s full production path. The five additional targeted tests also
cover rejecting a concurrent turn, client loss, shutdown during
initialization, and the login/refresh/logout cycle with a synthetic broker.
Integrating the pool, its limits, eviction, and backups of retained VMs remain
to be validated before enabling or releasing.

## Assigning the prewarmed disk

The candidate keeps prewarmed disks in `environments/<UUID>`. Assignment first
reserves a pointer in `disks/<conversation>`, then writes the permanent owner
inside the environment. An interrupted assignment thus prevents claiming a
second disk for the same conversation. Files and their directories are synced
before confirmation; no open journal is moved. The classic
`disks/<conversation>` path remains compatible for existing disks.

An ownership lock protects assignment and resolution during bootstrap,
execution, and teardown. Mutations also take the physical lock. On restart,
after closing old VMMs, the controller finishes an interrupted assignment and
removes only environments with no owner. A conflict with another owner or an
existing disk stops this recovery without deleting data. Deletion retains the
lock inodes and ownership records: the disk never returns to the anonymous pool.

Backups, restores, receipts, quotas, and caches resolve this same disk. Tests
cover both lock-closing orders, crashes between the two writes, conflicts,
aliases, deletion, and backups on an already-open journal. This step prepares
the pool lifecycle; it does not yet enable prewarming and does not represent a
startup gain.

The anonymous disk is created with an entirely local base and no S3 grant. Its
source refuses remote reads and publication before assignment. After durable
assignment, the conversation's authorization is recorded in the journal and
synced before being attached to the open source. User imports cannot begin
before this step. Recovering an interrupted assignment before authorization
also follows this rule. An already-authorized source keeps its grant:
publication receipts and pins for its mounted base remain tied to this identity.

Tests verify creating a real local ext4, refusing anonymous remote bases,
persisting authorization, writes before and after assignment on the same
journal, reopening, and cancelling a remote read. This prepares pool bootstrap,
still disabled.

### Guest service lifecycle

The guest protocol now exposes explicit prewarming and its capability, absent
on older images. Only a VM with no conversation and no imported Codex state may
initialize the service. It installs the SQLite schemas and shared credential
storage policy, without an account, then launches the real adapter under
UID 1000 with a fixed environment. Readiness relies on a bounded message sent
after native initialization, never on the mere presence of a socket. The
controller sets the clock before this prewarming.

Imports preserve open databases and the binary executed by the service. Logs
from the resident adapter attach only to the active turn; detaching them also
cancels a blocked emission and allows the turn to finish while Codex stays
alive. Losing the service invalidates the prepared VM: no second process starts
silently on its open databases. Guest shutdown closes the service and waits for
its processes; an unresponsive adapter triggers stopping its entire process
group.

The native test with no provider in the initial configuration verifies
per-turn model and MCP overrides, their renewal and removal, context
preservation, and stopping the native process. Three real Firecracker trials
with the vhost journal, 7 vCPUs, and 35,840 MiB also kept Codex available after
durable disk assignment and removed the VMM socket after shutdown. These
functional trials ran concurrently with backend tests: their durations are not
a performance comparison. They do not yet exercise pool admission, an
authenticated conversation, or S3 publication. Raw traces stay outside the
repository; integrated qualification and its assets will accompany the release
with measured gain.

## Evidence and delivery policy

### Admission and first local integrated comparison

The controller prepares at most one anonymous VM within its existing slots and
budgets. It is retired after a budget change or resource pressure. The initial
60 s rotation was removed: it created an availability gap while the replacement
started without addressing a security constraint. The VM has no account, user,
or project; native readiness is verified on assignment, and any runtime change
stops its controller. Its count, memory, and slots remain bounded. A resume
uses another free slot and keeps this ready VM; it evicts it only if capacity
or pressure requires. Compatibility and ownership checks remain mandatory
before use. Prewarming requires 2 GiB of headroom. An active request cancels
preparation and waits for actual termination of the VMM and backend before
reclaiming its slot; health probes do not wait on this admission. Controller
shutdown also drains the pool. A partially persisted assignment always keeps
its disk.

Only new Codex chats with the standard managed home and a fresh disk may adopt
this service. Resumes, custom homes, and other executions keep their cold
path. An anonymous VM is never reassigned after use. A journal still being
inspected is kept on retirement. `LEO_READY_VM_POOL=false` allows a cold control
with the same image.

An initial trial of the runner HTTP path, on real Firecracker/vhost and real
Codex 0.159.3, uses synthetic account tokens, a local model, and a command
actually executed by Codex. Same image and image cache, 7 CPU / 35,840 MiB per
guest; three fresh conversations per variant:

| Runner request → first model call | Without prewarming | VM with ready Codex |
| --- | ---: | ---: |
| Median | 2.793 s | 1.673 s |
| Minimum–maximum | 2.718–2.874 s | 1.565–4.525 s |

The observed median gain is 40%. The series keeps its slow 4.525 s trial:
assignment and imports take 127 ms there, the rest is in the native path
before the model. This local check includes neither the manager, nor business
MCPs, nor real authentication, nor S3. Rejected OpenAI catalog calls remain
possible with synthetic auth; this testbed therefore does not fully isolate
WAN. It does not replace the 8.75–10.05 s production baseline and does not
support announcing a new production time. Native tests also verify skills added
after prewarming, per-turn account leases, and context across turns.

The three assigned disks were then published to the local immutable origin:
35–36 distinct blocks per disk, all read back and verified by hash. A new cold
VMM resumed each thread with the same identifier and its context. This verifies
the publication and resume path after assignment, without claiming a test of S3
encryption or WAN latency.

The samples and harness remain outside the repository, awaiting assets of the
qualified release with integrated gain. No extra release is created for this
step alone.

The [vhost measurements](https://github.com/leo91000/leo-agent-manager/releases/download/v0.50.6/ready-vm-vhost-2026-10-01.json),
the [snapshot measurements](https://github.com/leo91000/leo-agent-manager/releases/download/v0.50.6/ready-vm-snapshot-2026-10-01.json),
and the [disposable harness](https://github.com/leo91000/leo-agent-manager/releases/download/v0.50.6/booted-vm-prototype-2026-10-01.tar.gz)
are assets of the existing release. The harness runs from a project checkout
with Node and Docker/KVM; `ready-vm-benchmark.mjs IMAGE vhost|direct` creates
and removes only its fixtures. No guest memory dump, disk, or real
authentication credential is published.

The eight old JSON files in `docs/benchmarks` are also moved into v0.50.6
release assets, bytes unchanged and SHA-256 verified. Their content preserves
their historical dates and scopes. Documentation links point to the assets; no
Git history is rewritten.

## Load validation and priority before release

The candidate's integrated test lasts 308.66 s, with 47 publications and
24,290 durable writes: final p99 27.88 ms, maximum 817.29 ms, no read/write
error or unexpected restart. Reopening, deferred restore, publication under
pressure, and resume checks also pass. This local testbed does not replace S3
and crash qualification of the release image.

A test inside real guest Codex verifies Cargo and Android paths from a shell
without a profile. It fails before the fix and passes after sharing the
toolchain environment between cold and resident launch. Three assigned disks
are published and then resume the same thread after reboot.

Before release, compare new conversations and resumes on the full production
path, with and without the pool. Native `turn_started` is a turn-start bound,
not proof of the first network call to the model. The gap against a simulated
model and account must not be attributed to the manager by subtraction: measure
each boundary, notably guest preparation, broker, MCP, and model call. Also
measure fsync, small writes, git status, and dependency installation on a real
repository against a direct ext4 disk.

For resumes, consider bounded retention of the same conversation's VM and
Codex, under the same exclusive owner. Renew the account and permissions on
every turn; evict before admission under pressure or incompatible configuration.
After eviction, prefer an authorized node that already has the journal and
blocks, without blocking a migration or losing recovery from the published
state. This strategy is not yet implemented.

### First production breakdown without pool

Two successful turns on v0.50.6, on October 1, give the following bounds. One
sample per scenario: these are diagnostic traces, not percentiles or a
qualified pool comparison.

| Phase | New conversation | Resume |
| --- | ---: | ---: |
| UI send → disk start on runner side | ~356 ms | ~444 ms |
| Disk preparation | 1,843 ms | 20 ms |
| VM boot | 2,400 ms | 2,233 ms |
| Guest preparation and imports | 713 ms | 354 ms |
| Guest run → start of Codex initialize, item still to instrument | ~720 ms | ~735 ms |
| initialize Codex | 947 ms | 1,557 ms |
| native login | 54 ms | 66 ms |
| Thread creation/resume | 443 ms | 298 ms |
| UI send → turn_started | 7,659 ms | 5,868 ms |

These intervals are not all contiguous or summable: some logs arrive in
batches, and cross-process timestamps depend on clocks. The first network call
to the model was not instrumented in this image. Attributing ~6 s outside the
VM by subtracting the local testbed is therefore not demonstrated. Disk and
boot already account for 4.24 s cold in this trace. New measurements separate
the guest toolkit, broker token wait, and native transport. Compare the same
image in production, pool disabled then enabled, before choosing the next item
to optimize or releasing.

The resume stays on the same node, thanks to the checkpoint affinity already
present. It nonetheless reads 37.75 MB from the origin, in nine block requests.
Capture keeps recently read blocks in memory; that memory is not a durable
cross-process cache. The published journal is reclaimed and then deleted. The
controller already keeps the RAM cache between two VMs, but files written and
never read during the first turn are not part of that working set. The next
lead is therefore bounded retention of the same owner's VM, or a bounded disk
cache of recently used published versions, rather than adding affinity that
already exists. A cache remains evictable and never replaces a verified remote
publication.

### Authenticated production comparison of the candidate

Image `83c6ff6a1cce`, source `64dea73`, same runner, no project, model
`gpt-6.1-sol` at low reasoning. One new/resume pair per variant: these samples
diagnose phases, they are not percentiles. UI send is timestamped from the
browser at the API call; no click or DOM paint delay is measured. Guest clocks
are synchronized.

| Phase | New without pool | New with pool | Resume without pool | Resume with pool |
| --- | ---: | ---: | ---: | ---: |
| UI API → start of manager preparation | 336 ms | 408 ms | 2,404 ms | 4,411 ms |
| Disk + boot preparation, runner side | 4.239 s | 0.027 s | 2.699 s | 3.889 s |
| Guest preparation | 653 ms | 355 ms | 414 ms | 550 ms |
| Guest toolkit | 565 ms | 610 ms | 495 ms | 761 ms |
| Codex initialization | 913 ms | already ready | 6,297 ms | 2,354 ms |
| Broker token acquisition | 10 ms | 1 ms | 3 ms | 2 ms |
| Native login | 60 ms | 52 ms | 53 ms | 52 ms |
| Thread creation/resume | 464 ms | 452 ms | 632 ms | 2,229 ms |
| UI API → turn started notification | 7.863 s | 3.059 s | 13.474 s | 14.786 s |
| UI API → first WebSocket send | 9.053 s | 3.790 s | 13.705 s | 15.801 s |
| UI API → second WebSocket send | 10.350 s | 4.934 s | 14.941 s | 16.856 s |
| UI API → expected response | 15.397 s | 7.582 s | 17.901 s | 21.460 s |

The first send is the `generate=false` prewarm, the second is inference
according to the
[pinned native path](https://github.com/openai/codex/blob/rust-v0.159.3/codex-rs/core/src/client.rs).
This classification is inferred from these successful tool-less turns and the
two native events; the exporter does not provide a warmup field. Timestamps
come from the native send timer, not from OTLP batch arrival. Generation
therefore starts roughly 5.42 s earlier in this new pair. No pool gain on
resumes is established. Response durations include the provider. The first
three trials use the same account; the resume with pool was placed on another
account by the manager. That change is a variation factor, not an established
effect of the pool.

The manager prepares workspace and runner in 103 + 56 ms on the new without
pool. Observed workspace MCP handlers take 0–18 ms, the native model catalog
333 ms. These phases may overlap; we do not add them to the RPCs. There is no
evidence of six seconds attributable to the manager or broker. Deployment
migration wiped the pool setting: this bug is fixed and tested for Compose
environments formatted as mappings and lists. The first supposedly cold sample
was reclassified as with pool and excluded from the without-pool column; the
effective setting was then verified inside the runner.

The remaining priority item is resume: 40 MiB / 10 S3 requests and 6.80 s
cumulative fetch without pool; 32 MiB / 8 requests and 4.59 s with pool. The
RAM cache remains at 256 MiB, with no eviction, but misses these newly
published versions. The candidate now also keeps reconstructed blocks in the
existing immutable disk cache, subject to node quota and reserve. It does not
promote scans into the RAM cache. A full or unavailable cache does not prevent
a backup; resume verifies hashes and can always re-download. Production
validation of this change remains to be done before release.

For resumes, retaining a VM exclusively for its owner for two minutes next,
with LRU eviction, priority for active runs, and memory limits, seems like the
next lever. The slot remains occupied until teardown. Backup remains active;
logout and access renewal are mandatory on every turn. A change of runtime,
account, permissions, or configuration invalidates the VM. After eviction, keep
the checkpoint affinity already present and this bounded disk cache. This VM
retention is not implemented in the current PR.

An additional wait precedes manager preparation: 4.411 s in the resume with
pool. During the same window, native manager logs show three account/quota
reads, two in parallel then a third, between 16:24:24.219Z and 16:24:28.333Z.
These logs are not attributed to the run; their coincidence and the
`Accounts::acquire → poll` path identify a specific lead. Acquisition
systematically waited for refreshing all due accounts, even with an available
candidate whose quotas were still valid. The candidate now checks existing
criteria before this synchronous poll, then re-runs selection under the lock.
Without a candidate, refresh remains mandatory; no validity window or slot limit
is increased. Background polling stays every fifteen seconds.
`account_admission` phases measure this boundary separately from the guest
broker. The test fails before the fix with an unavailable native binary and
65 s valid quotas; it passes after, and still refuses 100 s expired quotas.
The following measurements exercise this fix on the qualified image.

### Cache and admission: second production series

Source `ba72f13`, image `8c6fa18f8ccc`, same runner, model, and UI protocol.
The pool setting is read inside the container after each replacement. Three new
conversations and two resumes with pool enabled, then one pair without pool:

| Trial | Pool assigned | UI → turn started | UI → second WS send | S3 reads |
| --- | --- | ---: | ---: | ---: |
| New, pool enabled, 1 | yes | 4.850 s | 7.043 s | 0 |
| Resume, pool enabled, 1 | no | 5.914 s | 10.069 s | 0 |
| New, pool enabled, 2 | no, renewal | 8.982 s | 10.968 s | 0 |
| Resume, pool enabled, 2 | no | 5.558 s | 7.518 s | 0 |
| New, pool enabled, 3 | yes | 4.833 s | 7.327 s | 0 |
| New, pool disabled | no | 7.773 s | 15.064 s | 0 |
| Resume, pool disabled | no | 4.353 s | 6.073 s | 0 |

All turns return the expected response. The second pair with pool uses another
account; the other trials use the same account. Keep the pool miss in the
series: the previous VM was ready at 17:26:21.423Z, expired at 17:27:21.423Z,
and the message was sent at 17:27:26.960Z during its replacement. The fix
removes this periodic expiration; its prolonged test remains to finish.

The three resumes hit 9, 11, and 5 blocks in the disk cache, respectively, with
zero S3 downloads. Their Codex initialization takes 760, 750, and 657 ms,
versus 2.354–6.297 s in the first series. The cumulative 4.59–6.80 s remote
read disappears; the disk cache is the verified cause of these local hits. The
samples do not prove a percentile or a constant end-to-end gain. Account
admission takes 19–43 ms in five trials, 309 ms on the first startup, and
1,449 ms in another: its preparation lock can still wait on a refresh for that
account. None of these seven trials performs a global synchronous refresh; this
variation remains distinct from the guest broker.

For the 5.914 s resume, the known sequential phases are: 527 ms to the
manager, 60 ms manager preparation, 64 ms runner preparation, 42 ms transition
to the node, 560 ms disk preparation, 2,330 ms boot, 472 ms guest preparation,
266 ms toolkit, 760 ms native initialization, 3 ms broker, 83 ms login, 435 ms
thread resume, 16 ms history read, and 39 ms `turn/start`. The residual is
257 ms for transitions and the observed notification. Observed workspace MCP
handlers take 0–2 ms, but they are included in native operations; this is not
a measurement of all MCP client startup. The unused pool was also retired there
before boot; the new path avoids that teardown when capacity permits.

After notification, 229 ms separate the first WS send, then 3,926 ms separate
the two sends. The native path waits for the prewarm response before
generation; this delta may also include the model catalog and local work. It
does not measure RTT and must not be attributed entirely to the network. New
instrumentation preserves the handshake timer and native
`websocket.warmup=true/false` spans. Setup spans measure building the stream,
not the full wait for its response. A simulated model with a 150 ms handshake
reports 154–155 ms; it distinguishes explicit phases and keeps MCP tokens,
context, and the same process across three turns. Detailed production
attribution awaits this latest image. The native
`responses_websocket.stream_request` span lasts until the response worker
finishes: it reports 301 ms of prewarm and 1,502 ms of generation with imposed
delays of 300 and 1,500 ms. Native `startup_prewarm_*` phases also report tool
capture, prompt construction, full warmup wait, and turn wait on this
background work. They overlap; they do not sum. This functional validation
keeps context, renewed MCP permissions, and the same process; it is not a
production gain. The host/node clock skew measured on a persistent connection
is roughly 2 ms, with 16–17 ms RTT.

On image `ba72f13`, the load lasts 303.38 s: 47 publications, 25,221 durable
writes, p99 23.27 ms, maximum 128.04 ms, and zero unexpected restarts. Outage,
pressure, reopen, restore, and memory-recovery checks pass. The Intel API 34
AOSP emulator boots and then resumes in two real VMs. These validations are
not presented as WAN backup measurements.

After removing periodic rotation (`dec12b8`), an anonymous VM keeps the same
PID and remains ready across 67 samples over 70.77 s. Load with the active pool
then lasts 303.99 s: 47 publications, 25,017 durable writes, p99 26.70 ms,
maximum 235.56 ms, and zero unexpected restarts. Crash, restore, outage, and
pressure checks pass. The balloon probe is isolated in a single physical slot
so that the shared cgroup counter does not include a new anonymous VM:
521,441,280 bytes reclaimed, with assertions unchanged. Raw results are assets
of the bundled release; the final release image remains to be qualified before
tagging.

### Disk overhead during execution

The real Leo Agent Manager repository (846 tracked files) runs inside four VMs
with the same image: journal, direct, direct, journal; three rounds per VM. The
direct ext4 disk is served by virtio in Writeback with guest flush. The vhost
journal keeps its durable acknowledgments. Boot, imports, repository
preparation, and npm cache are outside measured intervals. The npm cache and
lock are identical: 650 entries, dev dependencies included, offline install
without lifecycle scripts. No account, model, S3, or network is measured.

| Operation | Journal | Direct disk |
| --- | ---: | ---: |
| fsync of 4 KiB writes, median of per-round p50s | 11.09 ms | 7.25 ms |
| fdatasync, same aggregation | 3.53 ms | 3.59 ms |
| Create, file fsync, rename, directory fsync | 18.46 ms | 14.34 ms |
| git status after npm, same aggregation | 2.23 ms | 2.28 ms |
| npm ci, median of six rounds | 2.55 s | 2.58 s |

fsync overhead is 3.84 ms (~53%), and small durable files overhead is 4.11 ms
(~29%). Per-round fsync p99s are 15.97–37.02 ms for the journal and
8.44–14.49 ms for direct. The journal maximum reaches 813.59 ms, versus
39.49 ms for direct; the first journal npm takes 7.11 s. These slow trials stay
in the results. They require separate attribution of host contention and
durability barriers; no absence of general overhead is inferred from the close
git/npm medians. Load and crash tests remain a separate qualification. Large
dumps and harnesses stay outside the repository.

For this performance work, batch changes: a new release requires a measured
gain on the integrated path, with a qualified image. A prototype,
instrumentation, or documentation cleanup alone does not trigger a release.
Keep only summaries and decisions in ADRs, and publish large samples as assets.
