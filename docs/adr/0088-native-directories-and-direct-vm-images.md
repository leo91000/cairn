# Native directories and local VM images without application-level transport

[ADR-0106 on disk throughput](0106-unlimited-native-disk-throughput.md) supersedes only the fixed IO caps of native executions.

Decision requested by Léo on November 14, 2026. This decision supersedes the
format/transport part of [ADR-0083](0083-local-conversation-disks-without-s3.md),
the journals and prepared bases of
[ADR-0052](0052-native-ublk-workspaces-and-idle-eviction.md), and the ublk
requirement of [ADR-0055](0055-ublk-only-vm-storage.md). The environment remains
local to its node. Configurable expiration, node-move and revocation confirmations,
the trash, history, and artifacts retain their contracts. Removing S3 does not
disable retention.

A native execution uses a retained private directory for its files, home, Docker
data, and managed temporary storage. The controller keeps its control metadata on
a filesystem separate from the data pool: a full environment must still be able to
resume, apply a granted capacity, and free its files. The first implementation
targets a dedicated ext4 filesystem, with actively enforced project quotas,
mounted under `state/native-data`. Conversation directories there are ordinary; no
mount or device is created for a new environment. The project counter, receipts,
and cleanup intents remain on the control filesystem. Inode limits use the pool's
real geometry, and exhausting it cannot prevent the controller from recording an
expiration. Block and inode limits are enforced by the kernel; cgroups do not
bound occupied space. Shared accounting uses allocated bytes and verified
ownership credits, without billing sparse-file holes as physical blocks.

The VM directly receives a local ext4 file on its Firecracker block interface.
Its size bounds its capacity. While the VMM can write, a local reservation bills
this entire capacity to the shared budget, even if the file remains sparse or the
guest performs a discard. The budget distinguishes these promises from physically
allocated bytes. An admission epoch freezes the physical envelope outside VM
writes. It records the initial reserve so that the current reserve is enforced for
every new admission and observation, without lending out holes in active images.
An old epoch without this datum refuses new writes until its owners are retired;
no retained content is deleted. A separate monitor suspends or stops writes if the
physical reserve becomes unavailable. Startup monitors this same reserve before
launching the VMM and every 250 ms while waiting for the guest, then until the
link to the execution is published. An invalid observation or one older than five
seconds fails closed; the VMM is stopped, reaped, and its image synced before
release. Execution monitoring then takes over. A monitor tied to the VMM's pidfd
stays active during its warmup, anonymous wait, and executions: an invalid or
stale observation stops that specific process. A still-anonymous VM is also
stopped if the reserve becomes insufficient, without waiting for another VM in the
pool to be cleaned up. After assignment, execution suspension handles this
recoverable pressure. Its owner holds the locks until its confirmed exit and image
sync. Admission may wait despite low image occupancy. Before refusing a write
promise requested by an execution, it reclaims promises from eligible idle VMs,
including the prepared anonymous VM and retained conversations. Each VMM is
stopped and its image synced before this release; conversation images stay
retained. Promises of active executions are never reclaimed. After confirmed stop
and completed flush, it releases the unused promise; the retained image is then
billed at its real allocation. The image is retained after stop, and the same node
reopens it on the next turn. No application journal, ublk transport, remote copy,
or periodic consolidation sits between these new environments and their
filesystem. Native project caches are verified directory trees; their private copy
does not borrow another conversation's authority.

CPU, RAM, and process limits remain systemd cgroups. The controller also requires
the IO controller and applies a 64 MiB/s read and write limit per execution on the
work filesystem, under a shared cap of 256 MiB/s. These caps are distinct from
relative IO priority and the storage quota. Their qualification must verify the
actually applied values.

Stopping an execution closes its processes, assigned containers, and temporary
resources, while retaining the files needed for resumption. An empty main cgroup
does not prove that consumers managed by another service, notably administrator
Docker, have stopped. Ownership must be preserved and re-verified before any
action; a historical PID or device number is never such proof. An uncertain
closure retains ownership and an observable error, with cleanup retried.

Environment expiration or deletion then erases its directories, images, volumes,
and private Docker data along with assigned technical leftovers. The durable
queue and its retirement receipts remain idempotent across crashes, restarts, or
an offline node returning. A receipt from an old environment cannot erase the
next one. Small idempotency receipts and lock inodes are deliberately retained:
removing them would allow destructive repetition or two concurrent owners. Shared
project caches remain subject to their own budget; they do not belong to a
conversation's private work.

Existing local journals are not declared empty. Their conversion keeps the source
until full verification and durable publication of the replacement format. For a
VM, the exported bytes are compared against the source before ext4 verification
and switching to the image. While the source may remain, the conversion marker
binds the filesystem, inode, and full digest of the verified image. Resumption
validates this proof before any fsck, growth, or source deletion. Deletion becomes
durable before removing the proof and before handing the mutable image to the VMM.
A missing proof in a mixed state or a modified replacement is refused while
keeping the source; these development formats are not repaired through silent loss.
For native, the compatibility path is used only to copy and verify retained files
before removing the old transport. Any interrupted phase must be replayable; old
files are deleted only after the durable switch. An unknown format or missing
source is explicitly refused, without silently initializing an empty environment.
Rolling back to the old format requires a backup; no production deployment of
this migration is authorized by this implementation.

Merging requires native and VM qualifications on disposable infrastructure,
several create/write/stop/resume/expire cycles, quota and ENOSPC cases, forced
stop, crash, surviving Docker consumers, and delayed cleanup. Measurements compare
an exact reference against the new paths: logical and allocated bytes, cold/warm
reads, writes, and CPU, with commands and host conditions. They remain local,
with no inference about production network latency.

Ext4 project hard limits apply to processes without `CAP_SYS_RESOURCE`.
[Linux quota enforcement](https://raw.githubusercontent.com/torvalds/linux/v6.12/fs/quota/dquot.c)
allows that capability to bypass hard limits, including project quotas. Protected
workloads and ordinary containers lack it. Native administrator authority remains
unrestricted: quota accounting and the controller's pressure/stop observations
remain useful, but an administrator can bypass or alter those limits. Migration
drops that capability from the copy child and checks allocated quota usage before
committing the copy, retaining
the legacy source when the copy exceeds its allowance. Disposable quota tests drop
that capability explicitly; they do not claim adversarial root confinement.
The additional ingress qualification keeps it in the parent process and checks
that the dedicated writer cannot bypass byte or inode limits. Cold project
seeding, home targets and live imports use a dedicated thread and runtime whose
filesystem workers lack that capability. Storage and access guards outlive the
runtime's blocking writes, including a disconnected caller. Native installed
`node-daemon` initializes legacy IO state before creating runtime workers.

Every copied payload chunk and new entry checks the current physical reserve
and shared allocated budget. The native data pool and controller-cache filesystem
are sampled separately; unobserved allocation debits survive accounting refreshes.
An admission failure retains existing work and stops further writes. Cache
extraction uses the same checks instead of a fixed free-space allowance.

Prepared native project bases become verified directory templates, replacing the
journal-prefix cloning of [ADR-0058](0058-prepared-native-project-bases.md). Each
environment receives private files; copying and verifying them create inodes and
have a cost to measure against ZIP extraction. A control link naming the cache key
and execution serves as both durable intent and cache pin. It survives cleanup of
temporary execution pins. An interrupted copy resumes its private partial tree; a
completed rename is verified without overwriting. After durable format
publication, cleanup of a residual intent preserves subsequent user
modifications. Temporaries and ephemeral Docker data are also removed during
recovery of an interrupted execution, before its acknowledgment.

After native conversion, the old managed temporary directory
`state/native/<run>/tmp` must not remain outside the new quota. Its retirement
verifies the exact subtree, its identity, and its consumers after the execution
stops. An unknown consumer retains the files and a recoverable error; this check
signals no process. Deletion and parent fsync precede the migration switch, and
recovery of already-published formats replays this cleanup.

Admission of a VM image waits only on real contention of the capacity lock, with
cancellation and a 30-second timeout; an ownership conflict remains a distinct
refusal. Native migration simultaneously bills its retained source and the
additional copy to the shared budget. It also requires the data pool's physical
reserve, observes the remaining cost of the copy under quota, and interrupts its
rsync group if these conditions cease to hold. The source remains retained, the
group is signaled before reusing its identifier, and its consumers are awaited
before deleting the partial copy.

During an interrupted historical resize, the old `data.ext4` remains billed while
exporting the new `image.partial`. Its presence does not reduce the replacement
capacity promise. The reservation receipt distinguishes this historical inode from
the exported inode: the new file's credit follows its rename, with no double
promise and no credit for bytes that must still coexist.

VM preparation monitors the current physical reserve and shared budget before and
during journal export, formatting, fsck, and growth. Export verifies each chunk
before writing; filesystem tools are stopped and awaited on cancellation or loss
of reserve. A refusal removes the unpublished partial copy after closing its
writer, while keeping the retained source and intents needed for resumption.

Mount namespaces pinned by an nsfs mount are traversed even without any process
or open descriptor. Their type and inode are verified before each traversal; an
unknown reference retains the data and its ownership.

The cleanup isolation of [ADR-0087](0087-isolated-native-disk-cleanup.md) also
applies to directories: quarantine retains their owners until writers and flushes
truly finish. New admissions refuse that environment during this time. Copies keep
their reservation until file tasks finish, even if their caller disappears. Copy
checks deduct only their own reservation, without ignoring concurrent copies;
already-allocated files remain billed.

Allocation of quota identifiers has its own dedicated inter-process lock:
concurrent preparation workers cannot share the same project. Artifact snapshots
check the physical reserve of the control filesystem before creating their
temporary file and before every chunk written; their access guard and reservation
last until writes have drained.
