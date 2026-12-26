# Automatic working environment expiration

The installation owner sets **Days of inactivity** under web **Settings →
Installation → Automatic environment cleanup**, or **Inactive days** in
Android **Réglages → Stockage et nettoyage**. The setting
applies to every conversation, including existing conversations, and is saved
server-side. The default remains **7 days**; whole numbers from 0 to 36500 are
accepted. **0 disables future automatic expiration**. Both apps confirm the
irreversible loss of working files before saving.

Cairn also removes old disks left by deleted conversations and confirmed
moves. This continues with inactivity expiration disabled. Cleanup runs in
the background and before reclaiming a usable environment for admission or
the native disk reserve. Offline nodes catch up after reconnecting.
With **Free old disks** on web or **Free** on Android, one confirmation
queues the whole batch. Closing the dialog or disconnecting does not cancel
cleanup. The dialog shows progress, released MiB, refusals and any disks queued
for retry, then closes. The node measures physical free space independently.

If a new task cannot fit on its preferred eligible native node, Cairn can
expire inactive environments there before the configured delay. Only measured
exclusive physical allocation counts towards the disk shortfall. Cairn selects
the oldest eligible environment, waits for the node's deletion receipt and a
subsequent capacity measurement, then checks placement again. The usual
protections for active and pending work still apply. Setting the delay to 0
also disables early expiration under disk pressure.
Cairn checks staging headroom and free file entries on both filesystems before expiring a
workspace. It requires a sample taken without overlapping independent writes
and after the node has acknowledged the latest released disk allowance. It also uses those checks
when deciding whether a report confirms the space from a deletion is usable.
If no eligible runner is ready and the controller confirms reflink support, Cairn
also checks whether active disk reservations and the queued run's mandatory
preparation fit the observed free space and configured disk budget. With a ready
fallback, the preferred node checks for a shortfall with the active allowances
treated as already backed.
The oldest environments needed for ordinary admission must also
cover the peak shared budget while the staged source and its workspace copy
coexist. Cairn measures an already prepared source when its size can change
that decision and verifies the conversation's own disk and inode allowances.
When the source is still being prepared, it uses the transfer limits. A shortfall on a separate staging filesystem cannot be covered by
reclaiming the work volume.

Set **Free space target per native machine (GiB)** on web or **Espace libre visé
par machine native (Gio)** on Android. The default is **64 GiB**. Enter a whole
number from 0 to 65535. Zero turns off preventive cleanup. The target is
available disk space after active reservations and a minimum preparation.
It is independent of the number of free execution slots and never blocks
work that can already fit. Cairn can expire inactive workspaces in the
background, even without queued work, on nodes where a currently authorized
account has an eligible agent. If eligible measured disks cannot cover the
shortfall, the target alone does not justify deleting them. The storage panel
still estimates how many standard 8 GiB starts fit before project staging.

A blocked resume keeps its own workspace in the focused scan while waiting
for disk capacity. Each reuse credit still needs fresh proof of the same
generation. That refresh takes priority over preventive scans. If XFS counters
change during inventory, the controller retries the dedicated pool reading
up to twice without walking unrelated control files again. Reservation-based
expiration still requires a single consistent measurement.

Measured fresh native workspaces use the smallest of 4, 8 or 16 GiB that
leaves at least half the byte and inode allowances free, falling back to
the previous 32 GiB ceiling. Existing grants are preserved. At 4 or 8 GiB
the node requests growth with 2 GiB remaining. Growth still requires shared
capacity and a manager grant. At 75% of the inode limit, the node also requests
growth for builds with many small files. Below 32 GiB a partial grant in 4 MiB
increments is possible when a whole step would exceed capacity. The 80% byte
warning threshold is unchanged. The free-space display uses the filesystem
reading before reserves and pending staging are deducted.

On verified reflink pools a low priority pass runs at most every 30 minutes
for up to ten minutes. It compares retained build outputs and dependency caches
between conversations on the same node. It skips links, sparse or unwritten ranges and files
outside 64 KiB to 512 MiB. Names and lengths select candidates. Only the kernel
can share identical ranges, with private writes afterwards. The pass yields to
foreground work and cancels for focused reclamation measurements. During the
pass the node withholds exclusive reclamation proofs and lets old proofs age
out before sharing blocks.

The deduplication figure counts newly shared bytes since controller startup.
It is cumulative and may include blocks subsequently rewritten or deleted.
Only measured free space affects admission. Quotas still charge each copy.
Expiration still removes local changes. Sharing blocks does not back them up.

Cached project archives count as used space. Beyond 2.25 GiB they only occupy space
above the disk reserve. A node removes them before a measurement below that reserve can
expire an environment ([project archives](PROJECT-ARCHIVES.md#cache-budget-and-retention)).
A start that needs more than the reserve can still expire one first, and so can a reserve
that was raised within the last few seconds.

The cleanup pass alternates which policy gets first priority every 15 seconds.
Each pass processes at most one conversation. The reserve uses the same
oldest-first eligibility checks and measured exclusive backing as admission.
It accounts for the minimum startup metadata, waits for admitted executions to
start, and waits for each disk retirement and a fresh observation before
expiring another environment on that node. A new conversation can use a ready
fallback during disk deletion or while the outcome of an interrupted request
is unknown. A start can proceed between deletion requests when it fits a
verified pre-delete budget and no ready fallback is available.
The inactivity setting of zero also disables the reserve.

Expiration removes the conversation's working environment: local run files,
managed worktrees (including unpushed changes), tools stored in the environment, native provider
session, node disks and local base blocks. It retains the conversation,
messages, activity, uploaded attachments, all published artifact versions and
public artifact links. These remain readable without starting an environment.
Explicit conversation deletion still removes all of them and revokes shared links.
Previously deleted conversations cannot be recovered by this policy change.

Inactivity starts at `lastActivityAt` or the last run's `finishedAt`, whichever is
later. Reading does not extend the delay. New conversations initialize their
activity at creation. Queued/running agents, pending input,
open questions (including nonblocking questions), scheduled wakeups, recovery,
node movement, backend migration, coding-agent switches, run preparation and
worker finalization protect the environment. Pausing alone does not protect it.

The worker checks every 15 seconds and processes at most one eligible conversation
per pass. It rechecks policy, activity and pending work atomically before claiming
expiration, under the existing process, storage, preparation and worker locks.
Once claimed, expiration is irreversible. The conversation immediately reports
`environmentExpired: true` and detaches its old environment in the writer
transaction.
After the old execution stops (or its unreachable node's lease lapses), the
manager moves its run files and local publication files into
`retired-environments/<retirementId>/`. A writer transaction detaches the old
account lease and exact recovery references. This opens admission before physical
erasure: failed worktree deletion, provider-home erasure or remote publication
retirement never blocks a fresh turn. Fencing and namespace detachment have their
own worker loop, independent of slow physical cleanup.

Physical retirement continues from a durable queue and retries failures after one
minute, even if future automatic expiration is disabled. A node must delete the
retired disk before admitting this run's next environment there; other nodes need
not wait for that deletion. A revoked node's disk is forgotten. Each disk
retirement sends its durable queue identity as `retirementId`. Native and VM
controllers serialize retries and persist a completion receipt outside the disk
before acknowledging it. Receipts survive subsequent environments and controller
restarts, so delayed duplicates are harmless. They remain permanently (one small
receipt per retired environment on that node).

The manager requires the acknowledgement that matches the retirement identity.
Controller deletion without an identity requires `permanentlyDeleted: true` and is
reserved for irreversible conversation purge. Manual whole stale-disk cleanup uses
the same durable queue and rechecks current ownership in its writer transaction.
Revocation also expires the environment of a deleted conversation that cleanup
has not yet claimed, and keeps it deleted and paused. Deletion follows ADR-0041:
it is immediate and irreversible.

After expiration, send a new message to recreate the environment, and resume the
queue if it is still paused after a successful turn. The same conversation and run retain their history and artifacts;
the old checkpoint, session and disk pointers are not reused. The fresh native
session receives the bounded visible transcript, and uploaded attachments are
copied back into its input directory. Every subsequent agent turn carries the
expiration date and cause (inactivity, node change or node revocation), and warns that older files and unpushed changes were removed.
The agent must inspect current files and verify external effects before repeating
actions; environment expiration does not undo commits, messages or deployments.
Web and Android show the expiration in the conversation.

An explicit node change uses the same expiration, including VM ↔ native changes.
The destination and current grants are checked before files are discarded. Every
surface requires `discardWorkingFiles: true` for an existing environment, separately
from migration's `confirm: true`. The current turn stops and open questions close.
The first admission waits on the destination while it remains authorized and not
revoked; otherwise placement becomes automatic. It does not permanently pin the
conversation. Reserving capacity leaves the environment expired and keeps that
first destination. The checkpoint publication that transfers durable execution
ownership consumes them, under revision and attempt checks. A failed preparation
releases its capacity without requiring another discard confirmation. A new
explicit choice replaces the destination while the environment is expired. Queued messages and scheduled or
conditional waits retain their continuations. An agent moving its own
conversation automatically continues there with the expiration warning.
Other conversations wait for their next message.

For an already expired environment, placement or `migrate_chat_backend` selects the
next node/backend without a loss warning or `discardWorkingFiles`. The migration
preview reports `environmentExpired`. Current management, destination and native
provenance grants still apply. No old disk is read, transferred or converted.

`GET /api/settings/conversations` returns
`{ "inactivityDays": 7, "nativeReserveGiB": 64 }` by default.
`PUT` accepts the same shape and records an audit entry. A request that omits
`nativeReserveGiB` keeps the saved reserve. Previously saved counts and legacy
`nativeStartReserve` writes convert at 8 GiB per start, including zero. Supplying
both fields is rejected. Existing owner-only HTTP
authorization is unchanged. Public MCP and `cairn_installation` expose
`get_conversation_retention` (`read`) and `set_conversation_retention` (`manage`),
with revocable installation grants rechecked at the database boundary.
`list_chats` / `get_chat` expose `environmentExpired`, `environmentExpiredAt`,
`environmentExpirationCause` and `environmentError`; normal chat and artifact tools keep their authorization.

Working disks have no remote copy. Expiration and conversation deletion remove no
S3 object, including objects whose deletion was queued before the local-disk
upgrade. Only environment expiration and explicit deletion release environment
backing. See [local disk operations](CONVERSATION-STORAGE-OPERATIONS.md).

Expiration metadata uses the existing `records` store: `environment-expirations`
holds the detached environment while its interrupted worker finishes stopping;
`environment-retirements` holds captured attempt/process/node identities, worktrees,
projects and retry/erasure progress. Schema 38 retires the historical
publication-acknowledgement tables during the
[installation upgrade](PRODUCTION-CAIRN.md#data-preserving-upgrades). The run
boundary records an `environmentAdmissionRevision` to reject stale preparations
when the first destination/backend is replaced, `environmentRetirementId` to scope
cleanup notices, and `environmentExpirationCause` alongside `environmentExpiredAt`.
An interrupted worker's checkpoint is retained only for fencing until it stops;
then it is replaced by a fresh checkpoint. Logical detachment moves the old
manager/provider namespace and captures its exact old references before admission.
A durable phase makes interrupted replacement-directory creation replayable.
Physical erasure of the detached local namespace keeps retrying independently afterward;
identity-qualified cleanup cannot erase a new environment. A destination that
still holds the old disk waits for its durable deletion acknowledgement.

## Validation

Backend lifecycle tests cover policy validation and persistence, protected work,
atomic rechecks, bounded passes, retry after interruption, preserved history,
uploads/artifacts, explicit deletion and fresh-session continuation. MCP tests
exercise equivalent retention settings and artifact access through both interfaces.
Browser and shared Android Compose tests cover settings and expiration notices.

Local storage measurements can be reproduced with the isolated backend launcher:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 \
  pnpm test:backend -p cairn-installation --test conversation_lifecycle \
  measure_retention_storage -- --ignored --nocapture --test-threads=1
```

The synthetic workload measures 100 inactive chats, 50 warm/fresh-connection reads
and writes, and 20 cleanup passes. A fresh connection still has a warm OS page
cache. Record reference/candidate SHAs, encoded bytes, median latency, CPU and host
conditions in the PR; commit no measurement artifacts. These are local SQLite and
filesystem measurements, not production network latency.
