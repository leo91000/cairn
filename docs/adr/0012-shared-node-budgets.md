> Status: Superseded by [ADR-0070](0070-automatic-native-disk-growth.md) for disk admission on compatible native nodes: their unused granted capacity is protected; CPU and RAM remain shared. [ADR-0083](0083-local-conversation-disks-without-s3.md) removes S3 volumes, clean-cache eviction, and the wait timeout of `move_to_node`: the disk budget applies to entirely local environments, and changing nodes no longer reserves or retains the disk.

> Update 2026-12-24: [ADR-0104](0104-people-before-background-work.md) defines which queued turns take a free slot first and how many slots background work leaves to people. One background run and one person's turn can now prepare at the same time.

# Slots and shared budgets per node

Each node has a number of execution slots and a shared CPU, RAM, and local disk
budget. Agents alternate between network waits and bursts of work; reserving
their maximum capacity unnecessarily blocks executions.

An active execution or a reserved move destination occupies a slot. A stopped
conversation retains its data without occupying a slot. The manager reserves
slots in a transaction, preserves leases and access rights, and automatically
chooses the node with the highest proportion of free slots. A preference for or
pinning to a node keeps its existing behavior.

Budgets are not divided per slot. CPU and RAM are limited collectively by the
controller's private cgroup v2, which covers both VMs and the runtime. Each VM
sees a memory ceiling equal to its node's budget minus 512 MiB for the
controller, and at most 32 vCPUs. That margin covers the runtime, caches, and
the VMM; it is not divided or reserved per slot. The minimum budget is 640 MiB,
with at least 128 MiB visible to the guest. These ceilings do not reserve
physical capacity. The number of slots may exceed the number of CPUs. Reducing
the RAM budget below current consumption plus the controller reserve is refused;
reducing the number of slots lets already-active executions finish.

The controller's current kernel is used with the retained filesystems, in order
to have the virtio-balloon driver and free-page reporting. Firecracker returns
these pages to the host. Beyond 85% of the RAM budget, the controller
progressively asks guests to reclaim free memory and caches. The balloon
deflates when the guest is short on memory. This cooperation is a reclamation
mechanism, not a guarantee of available memory: the cgroup keeps the physical
ceiling. Admissions stop when memory or disk lacks headroom. Simultaneous
spikes can still exhaust the budget; the number of slots must be tuned to the
real workload. Pressure measurement covers the entire container: moving the
controller into its delegated cgroup does not move memory charges already
created. It excludes inactive file cache that Linux can reclaim, so that
importing the image does not block admissions. When lowering the RAM budget, the
controller first requests reclamation of file pages, then checks total
consumption before changing the ceiling.

The disk budget covers local conversation bytes, including journals, clean
caches, and old copies. S3 volumes remain private and loaded on demand. Writes
use shared admission and charge a conservative estimate, reconciled with
physical allocation once per second. The host filesystem reserve is preserved
outside the shared quota, even when that quota is smaller than the reserve. No
unpublished journal is evicted. A new ext4 volume has a logical capacity of
32 GiB, capped by its node's disk budget, without reserving that local capacity.
Formatting the node's entire budget for every new conversation multiplied ext4
metadata and preparation work. A retained disk keeps its size across resumes and
moves; the physical budget remains shared across all conversations.

The controller keeps the cache of verified immutable blocks for its entire
lifetime, including when no VM is mounted. Conversations remain authorized by
their manifest before every cache access. The cache keeps its shared cap
(256 MiB by default), without readmitting backup reads. Changing the policy
also immediately shrinks the cache of an inactive node. On controller shutdown,
the bytes are freed; they do not extend the lifetime of remote sources or
conversations.

`list_nodes` exposes shared budgets, available slots, and current pressure.
`move_to_node` takes a destination and optionally a wait timeout. Agents no
longer request CPU, RAM, or disk. Per-conversation controls and per-agent
resource limits disappear from web and Android. Old recorded requests are
ignored by placement; old parameters sent to a move request are refused.

Budgets and slots are persisted on the manager and applied by the controller
through an authenticated interface. Heartbeats verify they are applied before
admitting new executions. An old runtime that does not support shared budgets
ceases to be eligible; existing leases and the update path remain available.
The installation protocol remains compatible with the already-installed
supervisor.

References: [Firecracker ballooning v1.17.0](https://github.com/firecracker-microvm/firecracker/blob/v1.17.0/docs/ballooning.md),
[cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html).

Initial VM preparations are serialized until durable reservation of the slot;
admitted VMs then use all node slots, without a global `CONCURRENCY` cap. The
latter still applies to direct host executions in development. The generated
256-process container cap is removed: it counted Firecracker vCPU threads, not
guest processes. An explicitly customized cap is preserved by the Compose
migrator.

CPU/RAM capacities are detected on every startup from the container envelope,
independently of the shared cgroup budget. A retained budget that exceeds a new
smaller envelope is reduced to the actual ceiling; budgets requested by the
manager remain visible with the refusal reason as long as they cannot be
applied. Heartbeats continue during this refusal.

[Automatic native disk growth](0070-automatic-native-disk-growth.md) complements
this policy: compatible native nodes also reserve the unused portion of disk
capacities granted to active executions. CPU and RAM remain shared.
