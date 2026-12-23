> Status: The native paired layout has been removed. Automatic growth remains
> applicable. Environment reclamation under pressure and capacity reservations
> follow [ADR-0083](0083-local-conversation-disks-without-s3.md).

# Automatic bounded native disk growth

Date: 2026-10-24.

A native conversation has an ext4 workspace and a separate managed `/tmp`. Both
count toward its combined allowance. A large build followed by a temporary archive
or SDK clone can exceed the initial 32 GiB while the node still has shared space.
The agent must see this pressure before the controller's existing protective stop.

Native nodes that advertise `diskGrowth.protocol = 1` can request growth internally
through their authenticated heartbeat. The coding agent needs no new tool and gains
no permission to allocate storage. At 80% combined usage (or workspace capacity),
the controller asks the manager for another 8 GiB. It waits until the previous
allowance has reached ext4 before asking again. At 90% it emits another notice.
Recovery notices wait at least one minute to avoid threshold oscillation; increases
in pressure, grants and capacity decisions are delivered immediately. Notices also
describe denied capacity, successful grants, and installations that
cannot negotiate growth. They enter each coding agent's steering channel as runtime
information, never as user authorization or a delivered user message. Generic status
events and `run.diskCapacity` carry the same information to existing clients.

The manager grants space in the same serialized database transaction used for
admission. It counts measured local usage plus every unreleased attempt's unused
allowance. Only exclusively owned local payloads, on the node's accounting basis,
reduce that attempt's unused promise. Workspace credit includes only decoded cached
objects referenced by the current published base, bounded by live workspace usage.
Journal frames and metadata receive no credit because retained append history is
not necessarily current backing. Temporary-file credit excludes unallocated sparse holes. These conservative credits also protect
future host allocations. Shared prepared-base segments get no duplicate credit.
A fenced native mount records its logical usage beside its journal. Fresh health
observations measure that stopped journal's current exclusive cache backing, bounded by the
recorded usage and directory identity. Same-node admission reuses this credit;
restored/rebuilt journals invalidate it. Missing observations remain conservative.
Only the unused promises of active executions count towards admission on a
negotiated native work volume. Missing or older-than-30-second measurements
block further admission and growth. Negotiation is sticky so a missing report cannot
silently discard existing promises. A lost grant reply returns the already recorded
allowance rather than adding another increment. The grant is persisted on the
attempt and run before the reply; an expired lease alone never frees the promise.

Measured initial native grants use 4, 8, 16 or 32 GiB depending on payload and
inode demand. Unmeasured starts retain the previous 32 GiB default. Smaller
pools still leave a 128 MiB preparation margin. At 4 or 8 GiB the node requests
growth with 2 GiB left. Inode usage at 75% also triggers growth. Below 32 GiB
the manager can grant a smaller increment, and the controller can apply it in
4 MiB increments if local writes temporarily prevent full reconciliation. This
partially supersedes [shared node budgets](0012-shared-node-budgets.md): CPU and RAM
remain pooled; negotiated native disk admission now protects unused allowances.
It reduces overcommit in exchange for fewer admitted simultaneous conversations.
There is no per-conversation sizing control or billing reservation.

## Held background work (2026-12-11)

A turn can end with `wait_for` on a background job while the job keeps writing
to the retained environment. The run is then no longer `running`, but its attempt
still owns that work. The manager grants ordinary 80% growth to such an attempt
as it would during a turn, so the job gets space before the disk fills instead of
only reactive recovery after a disk failure. The attempt must own a current,
unexpired held environment that is not closing, without a pending environment
expiration, and must still have an unfinished job or a recent foreground disk
failure. Because the turn that authorized the work has ended, the grant also
rechecks, as reactive recovery does, that the agent's current grant still covers
the run's snapshot and, for a delegated task, that the requesting agent still
allows delegation and covers it. The conversation must still be active.
Cancellation, a released or replaced attempt and the other admission checks
still refuse it.

## Installation-wide task limit (2026-11-04)

Automatic growth is bounded by an installation setting, initially **150 GiB per
conversation or mission run**, including its workspace and managed temporary files.
The owner edits it in Settings → Installation on web and Android, from 32 to
1,024 GiB. The policy is stored on that installation with a revision; stale saves
are refused. HTTP, public MCP and `cairn_installation` use the same authorized read
and save operations. Task agents may read or reduce the policy, but cannot increase
their own installation's limit. Owner-authorized public management can change it.

The heartbeat transaction reads the current policy before every new grant. Its
last increment can be smaller than 8 GiB: 144 GiB grows to 150 GiB. The configured node budget and measured physical capacity still apply to the increment. Reaching this task limit does
not request eviction of other conversations' caches. The configured maximum is
included in the authenticated growth reply so the native controller stops further
requests and gives the agent a specific cleanup notice. Owner changes update the
notice and the future growth ceiling without restarting an active turn.

Each grant also includes `previousAllowanceMiB`, the manager's durable allowance
before handling that request. A replay whose allowance equals that recorded value
can reconcile a lost reply even after the owner lowers the cap. A new grant above
the current cap is refused; node-budget and no-shrink checks still apply to replays.

Already issued allowances, including workspaces larger than the new setting, keep
their recorded size and conservative admission accounting. They receive no further
growth while at or above the current setting. Changing the policy never shrinks an
ext4 filesystem, deletes files, or silently makes an oversized saved workspace fit
the new limit. Such workspaces still require deliberate cleanup and recovery.

A native flat journal appends zero extents without downloading or rewriting its
base. Growth takes the existing write/publication locks and waits for sealed older
generations to be acknowledged. It commits the new manifest geometry durably, then
updates its owned live ublk device and runs online `resize2fs`. The committed journal
size is the recovery intent: an incomplete device/filesystem resize retries, including
on the next owned mount. No shrink is supported. Existing journal and publication
formats remain unchanged. The format maximum remains 1 TiB; the installation's
task limit and shared capacity can stop increments earlier. Resize runs outside the supervision loop;
lease, cancellation, node-budget and combined-allowance enforcement continue.

This supersedes the temporary-image growth restriction in
[mandatory S3 disks](0009-s3-backed-disks-required-on-every-node.md) **only for native flat disks** on
kernels advertising `UBLK_F_UPDATE_SIZE`. Firecracker paired disks retain their
existing behavior. Old managers/controllers and unsupported kernels keep their
existing allowance and hard stop. Already negotiated nodes with missing measurements
wait for current observations rather than reverting to legacy admission.
The original disk-growth report remains decodable by older managers. The
controller's bounded native inventory travels in a heartbeat extension after
the manager advertises that it can receive it.

On a preferred eligible native node, an admission shortfall can trigger early
expiration of the oldest inactive environment with measured reclaimable
capacity. When admission needs a fresh seed, the manager can prepare it before
choosing a backend or rebuilding an expired environment. It uses the measured seed
to check the task quota and the temporary preparation peak before claiming a
victim. The manager waits for the node's deletion receipt and a later capacity
measurement before continuing. It rechecks the current seed and measured peak
before claiming another victim or placing the waiting work. An outstanding
retirement still prevents another expiry when its node disconnects.
A routine disk retirement or an explicit purge already in progress also
defers early expiry until the controller acknowledges deletion and reports
fresh capacity. While the controller is deleting files, ordinary admission
and growth can use the fresh pre-delete budget with current commitments and
tighter observed limits applied. Independent cache, export, live staging and output log
writes invalidate that budget because an unlink can mask the new allocation.
Admission and growth can count reclaimed space after acknowledgment and a
newer sample. A ready fallback can proceed after the reclaim wait expires,
including when an already scheduled deletion stalls.
The wait keeps its original deadline when a newer report is fenced or a
physical receipt arrives before its confirming report.
A permanent revocation clears the placement barrier, with no credit for
unconfirmed disk erasure.
[ADR-0083](0083-local-conversation-disks-without-s3.md) defines the expiration
contract. Queued work takes no reservation. An active conversation's existing
allowance is never reduced. Early expiry also preserves stopped turns that
offer a retry or resume from their saved environment. Retained backing
measurements age from the start of each individual scan, and the installation
checks the age of their heartbeat before using them.
When a placement needs more measurements, the manager sends the shortest
plausible oldest-first prefix to the controller. The controller measures that
list before scanning other workspaces. The manager keeps an expanded prefix
when earlier proofs age out, and keeps a resume's own measurement alongside
its victim plan. First measurements take priority over refreshing expired
proofs. Under a focused scan, the controller queues refreshes before their
proofs age out. It wakes its telemetry sampler when the scan finishes or new
results overlap with proofs nearing expiry. A report selects one simultaneous
proof set and checks its generations against the retained inventory. A small
buffer lets the connector deliver a collected proof set when capacity and
retained generations still match the latest health report. The controller
measures one workspace at a time. If the required walks take longer than the
proof window or their overlap passes during a telemetry observation, placement
follows its bounded fallback policy.
An aged footprint from the same retained generation can help plan a wider
scan. Only fresh measurements count toward an expiration decision.
After preparing a seed, a placement waiting on those measurements retries at
the worker scheduling interval. Each admission keeps its original measurement
deadline across retries, including when placement tries another node. An
explicit Resume starts a new measurement window for the saved turn.
Independent admissions can share scan results and have separate deadlines.
Changing a destination or waiting for a coding account withdraws obsolete
measurement priorities. A retirement justified by fresh measurements starts
its existing wait for the deletion receipt and a later capacity report.
The manager can request a reclamation measurement when its pending startup
reservations are not yet visible to the controller. The quota and aggregate
pool counters can change independently during a heartbeat. Without coherent
attribution, admission keeps the full active allowance in its upper bound.
Early expiry for placement preference requires a lower bound that assumes those
allowances are already backed. It uses observed free blocks and excludes
unmaterialized controller and manager preparation commitments. If no eligible
runner is ready, a verified reflink pool can also use its live allowance promises and
the queued run's mandatory staging against observed free blocks and the
configured budget. In either case, the full measured oldest prefix must cover
the admission peak. When the ext4 controller's distinct project-quota sample
reconciles with aggregate usage, the manager charges matching live allowances
against the rest of the pool, without charging their existing data twice.
On reflink-enabled XFS, rewriting shared extents can allocate
additional blocks without increasing the quota charge.
Same-node resumes can reuse recently measured exclusive extents of the retained
generation.
Legacy journals stored on the controller filesystem are accounted separately
until they have been copied into the work pool.
Background template and spare preparation runs beside active grants within the
room they leave ([ADR-0092](0092-instant-native-environment-start.md#prepared-environments)).
A startup copy already covered by an active grant consumes
that grant once. An attempt's temporary seed bytes and inodes are reserved
alongside its workload allowance. The reservation remains through transfer
until an authenticated acknowledgement and a later controller sample, or until
the attempt is fenced. A full seed can use the preferred node when its
optional archive path would exceed the preparation headroom. Opportunistic
archive prefetch reserves its whole transfer within the same staging budget. Work-copy inodes remain
reserved until a controller sample observes
that attempt after setup. Legacy journals can enter the existing conversion path
with a full allowance. An unverified retained quota cannot justify expiry of
another environment. Unrelated staging still reduces physical headroom.
Early expiry requires a seed that can pass the transfer limit on a cache miss.
Measured preparation reserves cache publication space when the frozen skills
produce a cache key.
When a full seed cannot fit, a measured archive-only transfer can try the
preferred node. The controller checks the encoded bytes missing from its cache
before downloading. This route cannot justify early expiry.

Node inventory exposes fresh local usage, unused grants, host free space and
reserves, and last-reported unpublished journal bytes through the existing UI
and agent interfaces. The scheduler uses a conservative lower bound of
reclaimable acknowledged backing to decide whether it can retire environments.
Host free space is the physical reading. Admission separately deducts
in-flight preparation writes and the filesystem's 1 MiB preparation margin.
See [conversation retention](../CONVERSATION-RETENTION.md) for start estimates
and the cumulative counter for bytes deduplicated during this controller run.
Web and Android explain that these measurements overlap. Stale
capacity observations omit the breakdown rather than presenting old headroom as current.

Qualification extends the disposable native runtime fixture with live growth,
unchanged workload PID, writes beyond the former device boundary, and rejected
shrink replies. Existing reference/native read/write/CPU and encoded S3 measurements
are retained. These are synthetic loopback-S3 measurements, not production network
latency. See [local storage measurements](../JOURNAL-RECOVERY.md#qualification).
