# Instant native environment start

Date: 2026-11-23. Supersedes the storage substrate, base cache placement, ownership
translation and global storage gate of
[ADR-0088](0088-native-directories-and-direct-vm-images.md) and
[ADR-0087](0087-isolated-native-disk-cleanup.md) for native executions. Their
retention, expiration, quarantine, reserve and cleanup contracts are unchanged.

## Context

A fresh native conversation spent about a minute before its workload launched on
a production node (Linux 7.2, NVMe, loop-backed ext4 pool):

| Step | Cost | Cause |
| --- | --- | --- |
| Node seed staging | 23 s | full usage scans, per-file fsync, global lock held over the transfer |
| Base clone | 7 s (118 s before #807) | file-by-file copy, checksum verification, pool `syncfs` |
| Ownership translation | 9 s | 5,222 `lchown`s journaled in 164 batches, one pool `syncfs` each |
| Pool accounting and four other phases | ~20 s | 8–9 full usage scans of ~2.5 s each |
| Storage gate waits | 4–16 s | one node-wide lock over copies, transfers and scans |

Each usage scan walked 1.64 M entries of extracted base caches stored on the
controller filesystem. None of this work is inherent to starting an isolated
environment: a process on a developer machine starts in an existing directory in
one or two seconds.

## Decision

A ready native environment starts with a claim, a mount and a process launch.
An unprepared environment clones its base on demand. Reflink avoids duplicating
the data blocks, with metadata work proportional to the number of files.

### Storage substrate

The native data pool is XFS with `reflink=1` and enforced project quotas, on a
partition, logical volume or direct-I/O loop device. ext4 pools remain supported
with a copying fallback, so existing nodes keep working until migrated.
`native-host.py migrate-pool` converts an ext4 pool offline: it copies every
retained environment with its project ID, limits and ownership, verifies the
copy, then switches the mount. The base cache is rebuilt, not migrated.

### Base cache on the pool

Extracted base contents live on the pool under `native-data/.cairn-bases/<key>`;
their control records (`pin`, `ready.json`, digest) stay on the controller
filesystem so pins keep working as hard links. An environment is created with a
reflink clone of the base: data blocks are shared and only metadata is written.
A base is hashed in full when it is published and verified once per controller
lifetime; later lookups trust the sealed, root-only tree. Its allocated size is
recorded at publication, so cache trimming and usage accounting never walk it.

Revised 2026-12-25. The first start of a revision still expands the archives
into its own directory. Starts that begin meanwhile have one base built and
clone it, instead of each repeating the expansion. A lone start does not wait
for a base: the digest, the flush and the clone would take it longer than the
expansion alone. Expansion and digest run on several threads. A pool that cannot
share blocks keeps the private expansion for every start, and so does a
protected start on a host without idmapped mounts. See [first start of a
revision](../NATIVE-BASES.md#first-start-of-a-revision).

### Ownership through idmapped mounts

On a reflink-capable XFS pool, protected environments store a root ID, a
template engine ID and a subordinate range in their retained ownership marker.
An idmapped source presents those three roles as the conversation's current
host IDs. systemd takes private binds from that source for both launch and
graceful shutdown. The controller detaches the alias after fencing the unit.
Fresh base clones already carry the backing engine owner. Protected moves keep
the stored mapping even when the new node allocates different host IDs.

Existing protected environments reuse their recorded backing IDs. Their
original backing map keeps unrelated host IDs outside the mounted namespace.
The journaled translation handles changes between protected and administrator
ownership. Administrator execution keeps host ownership, including a separate
Docker store. ext4 and hosts without usable idmapped mounts use the existing
host-owner path.

### Accounting

The dedicated pool's allocated bytes come from `statvfs`. Conversation usage
and preparation writes use project quota counters. When the physical reserve
limits admission, the controller can retire unused spares and evict unpinned
bases before checking free space again. Controller-side files still need inventory,
and one admission decision reuses its sample until reclamation changes usage.
A bootstrap counter records process-wide usage scans, including concurrent
activity, so tests and production observations can detect regressions.

### Durability where it buys something

The initial native seed is received in a temporary directory and has a single
writeback barrier before publication. A prepared tree is published after its
verified clone is durable. Identity mapping of an already prepared base updates
only the ownership marker. Retained ownership conversions keep their replay
journal and batch barriers because their contents can include unique work.

### Locking

The connector reserves the initial seed's bounded allocation before releasing
the common storage lock and receiving the body. Older peers that omit the bound
use serialized admission. The controller publishes the base pin before
releasing the storage lock for an on-demand clone. A per-environment owner
fences its preparation and launch. The remaining shared locks cover capacity,
cache mutation and the cold project-archive path.

The background warmer holds the gate only to select, reserve and publish, and
tries it only when no foreground operation waits. Extraction, verification,
cloning and deletion run without the gate, on threads and child processes with
the lowest CPU priority and idle disk priority. A base that a start waits for is
foreground work: it queues for the gate and runs at normal priority. A disk
reservation covers each copy, a hard link pins the base it reads, and a lock
beside the control records says which builder owns a spare. When the gate is
busy the warmer backs off from 250 ms to 30 s; a new request wakes it. It
records nothing while waiting.

### Seed cache

The manager authorizes each request against its attempt. Native nodes can offer
hashes of up to eight previously verified skill bundles. The manager omits the
skill tree only after hashing the authorized source, and the node verifies the
recreated tree before staging it. Configuration, the inbox and credentials
continue to use attempt-scoped transfers.

### Prepared environments

Like the Firecracker ready pool of [ADR-0019](0019-booted-vms-with-ready-codex.md),
the controller keeps anonymous XFS environments, at most one per base. They are
cloned, verified and quota-limited. They contain no account, credentials or
conversation data. The first attempt claims an environment by renaming its
quota-owned root and transferring the ownership record. The intent and the
original project/inode identity allow replay after interruption.

Revised 2026-12-23. The first version kept two environments, replaced the oldest
one on every catalogue refresh and prepared nothing while a conversation was
active. With five projects, none of 46 observed first starts found a spare.

- **One stable spare per project.** Every project in the node's catalogue gets a
  spare while space allows, on nodes with at least a 32 GiB disk budget; smaller
  nodes prepare the size of the last start. A catalogue refresh leaves ready
  spares alone. A claimed spare is replaced after its start was submitted. When a
  project's revision moves, the new base and spare are prepared before the old
  spare goes. Conversations over several projects get a spare after their first
  start; once it left for a moved revision or for space, their next start brings
  it back. One refresh considers 64 projects: recently started ones first, then in
  the order of the catalogue.
- **Bounded by space, not by a count.** Room is what remains of the node's budget
  and of physical space after the reserve, in-flight copies and, once the manager
  negotiated active allowances, the unused part of every active grant. Spares are charged their full logical size, as XFS
  charges their quota. A new one is admitted only while all of them stay within a
  quarter of that room, and only when it needs no more than a quarter of the free inodes itself. Later grants
  can shrink the room: the least used spares go once they hold more than remains.
- **Ranked by use.** The controller remembers when each set of projects last
  started here and at which size, in `native-base-demand.json`, by a digest of
  the project IDs. A spare or base makes way only for a project used more recently,
  or when its revision is outdated or an unused project left the catalogue. Equal
  rank never evicts, nor does eviction start when it could not make enough room.
  Deleted clones and bases may share blocks with others, so only an obsolete base
  goes for lack of free space; others go only to keep the cache within its budget.
- **Prepared beside conversations.** The measured room already excludes every
  active promise, so a copy cannot spend a grant. While conversations run, the
  warmer rests for three times the duration of each step, up to 30 seconds.
- **New revisions arrive beside conversations too.** On negotiated pools the
  connector's archive prefetch reserves the whole archive in at most a quarter
  of the room, downloads it without the gate and takes the gate again to publish.
  It stops as soon as a conversation downloads an archive of its own.
- **First to leave.** An initial seed or a cold archive that does not fit stops
  the running copy or prefetch and pauses preparation for five minutes. A start
  or a grant that the controller cannot fit also removes spares, least used
  first, until they free what is missing. When that is not enough, unused bases
  go with their spares, again least used first. Neither goes when all that could
  be reclaimed would still leave it refused. Only bytes that a spare does not
  share with its base count as freed. While conversations run, a base prepared
  for later starts may take only a quarter of the room. One that a start waits
  for may take all of it. Growth that a running copy or prefetch held up stops
  it first and takes spares or bases only if the manager's next request still
  does not fit. It does not stop a base that starts wait for. When nothing else
  runs, spares and unused bases go at once: that base keeps its space once it is
  published, and the growing conversation runs now. Budget changes and restarts
  also remove the spares. The manager's growth reply tells the node when a
  queued start waits for its disk space, which also stops the copy or prefetch.
  It leaves a base that admitted starts wait for: stopping it would have each of
  them write its own copy.
- **Not charged twice.** The manager admits starts and growth from the pool's quota
  totals, where XFS charges a spare in full. While a spare is ready its base owns
  the same blocks and nothing writes to either. The controller measures the shared
  bytes once after the clone and leaves them out of that total, so ready spares do
  not make active allowances look unbacked. A clone that is still being made or
  deleted is charged in full; on a nearly full node this can delay a grant until
  the refusal has stopped the copy, or until a base that starts wait for is built.
- **One base per project.** Starts of 4 GiB or more use the 32 GiB catalogue base
  when its full copy fits their grant. A plan that already pinned another base
  keeps it. Separate bases per grant size had no spare and competed for the cache.

A start reports whether it claimed a spare and, if not, why; see
[prepared environment outcomes](../NATIVE-BASES.md#prepared-environment-outcomes).

Turning the previous revision's spare into the new one was considered and
rejected. The verified new base must exist first in either case. Once it does,
the clone follows within seconds, while a patched spare would need the same full
comparison against that base and a second writer of verified trees.

## Consequences

- The target is under 2 seconds at the median and under 5 seconds at the
  95th percentile from sending a message to agent launch. The native storage
  qualification measures clone and claim costs and checks that the claim has no
  full usage scan. Production observations include transport, provisioning and
  coding-engine startup.
- The data pool must be migrated once, with the node stopped.
- Reflink clones charge their logical size to the environment quota while sharing
  physical blocks; physical reserve checks use the pool's real free space.
- Migrated projects keep their original inode allowance at the same byte grant.
  Grant changes account for the XFS geometry while preserving that allowance
  and inodes already in use.
- Idmapped mounts require Linux 5.12 or later on the pool filesystem; the node
  already requires 6.11.

## Alternatives considered

- **ZFS or btrfs snapshots** give O(1) clones regardless of file count, but ZFS is
  out of tree and btrfs quota groups are slow and semantically different from the
  project quotas the controller already enforces.
- **Creating conversations speculatively from the clients** needs client and
  manager changes and leaves orphan conversations; a node-side anonymous pool
  reaches the same start time without either.
- **Sharing blocks between private expansions** (`FIDEDUPERANGE` after the fact)
  reclaims space but not time: each start would still decompress, write and flush
  every file.
