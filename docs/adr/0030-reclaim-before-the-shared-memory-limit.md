# Reclaiming before the shared RAM limit, and resuming killed VMs

Date: 2026-10-03.

## Finding

On 2026-10-03, the production node hit OOM kills in the shared `leo-shared`
cgroup (`CONSTRAINT_MEMCG`) at 11:39, 11:47, and 13:13 UTC. The VMs were not
the cause: at the last incident, anonymous memory was only 5.5 GB, versus
31.5 GB of active file cache (including 1.6 GB dirty) out of a 37.2 GB limit.
The triggering allocation came from the ublk journal thread
(`GFP_NOFS | __GFP_NOFAIL`), which cannot reclaim that cache. The kernel killed
Firecracker processes, then the `leo` controller process, which restarted the
runner and stopped all VMs.

Conversations resumed on their own, but task runs failed: the broker recorded
exit code 1 for every error, including "Guest disconnected", whereas the
manager resumes an attempt only on `CONTROLLER_INTERRUPTED`.

## Decision

The controller sets `memory.high` one tenth below `memory.max` whenever it
applies the budget. Above that threshold, the kernel reclaims cache and
throttles allocations instead of killing a process. `memory.max` remains the
hard limit from the [shared node budgets decision](0012-shared-node-budgets.md).
During the incident, applying this setting manually brought usage from 38.1 to
31.6 GB with no measurable pressure (PSI `some` at 0.06% over 5 minutes).

An "unavailable" attempt error (guest disconnected, VM killed) is recorded as
`CONTROLLER_INTERRUPTED`, like a lost lease. The manager then resumes the run
from its retained disk within the existing limit of three controller retries,
with no cap on a remote node. Validation errors and guest image mismatches
(protocol, paired disks) are not "unavailable" and remain permanent failures,
so as not to loop on a remote node.

## Consequences

Spikes near the limit cost latency instead of losing the run. Without swap, a
guest's anonymous memory above the threshold cannot be reclaimed: that guest,
and the controller in the same cgroup, are throttled while it stays there. The
balloon already starts at 85% of the budget.

The journal cache is not explicitly dropped after syncs: it is re-read by VMs,
and reclamation via `memory.high` is enough to keep it bounded. This option
should be revisited if memory pressure in the cgroup becomes sustained.

## Addendum (2026-10-04): internal failure during resume

On 2026-10-04 around 19:03 UTC, two task runs were interrupted four seconds
apart on the local node, after about 2 min 30 without activity. Their
automatic resume failed within one to two seconds with the controller's generic
internal error. The broker recorded exit code 1, and the manager displayed
"Process exited with status 1" as a permanent failure, even though the agent
had not started.

An internal error (500) on an attempt is now recorded with exit code
`CONTROLLER_FAILED` (70). The manager resumes it like an interruption, but
still counts these retries toward the limit of three, including on a remote
node: an internal error can be deterministic. Beyond that limit, the failure
states that the controller failed rather than showing an agent exit code. Other
errors (validation, conflict, incompatible guest image) keep code 1.

## Addendum (2026-10-05): dual-threshold pressure balloon

The pressure balloon from the [shared node budgets decision](0012-shared-node-budgets.md)
only ever inflated. Above 85% of the budget, every running guest gave memory
back until only 256 MiB remained available, and nothing returned that memory
once the pressure subsided. A 34 GiB VM thus stayed for several hours with
about 2 GiB usable and no file cache: a Rust build inside it took over two
hours. Squeezing a guest that far also shifts its reads to the host journal,
whose cache counts against the same cgroup.

The balloon remains driven by pool monitoring, with two thresholds. Above 85%,
a running guest gives back at most 256 MiB per tick, keeping 1 GiB available.
Below 75%, the pressure balloon deflates by 256 MiB per tick down to zero.
Between the two, its size does not change, to avoid oscillation. A paused VM,
or one whose balloon is inflating for retention, is never deflated.

During the v0.52.12 rollout, two retries timed out at startup (30 s), then the
next attempt arrived one second later while the previous attempt's VM still
held the disk: "Conversation disk is in use" (conflict, code 1) failed both
runs. An attempt now waits up to 60 s for its conversation's disk lock to be
released before failing. Other ownership conflicts remain immediate.

On 2026-10-05, the production node stayed at the shared cgroup's `memory.high`
threshold (1.78 million `high` events, no OOM) with 1 GiB of disk swap full:
VMs froze for 70 to 280 s and were then interrupted. Zram swap (zstd, one
quarter of RAM) was enabled there and brought usage back below the threshold.
The node and installation installers now enable it on apt hosts; other hosts
follow the procedure in DEPLOYMENT.md.

## Addendum (2026-10-09): retention owns the balloon until pause

The previous guarantee relied on statistics read before acting. As soon as
the guest reaches the retention target, the balloon is no longer "inflating",
even though the VM is still running until the next retention poll. A
monitoring tick landing in that window deflated it by 256 MiB, and then down to
zero: retention failed for lack of acknowledgement and the VM was destroyed
(#152).

Retention now locks the VM directory (`flock`) from its statistics read until
the CPUs are paused. Monitoring skips a VM whose balloon is owned this way and
holds that lock during its own API exchange, bounded by its request timeouts.
Locking the directory itself creates no entry inside it that could otherwise
prevent its removal on teardown. The 3 s acknowledgement timeout and the
pressure thresholds are unchanged.

## Addendum (2026-12-25): native workloads may swap

Native execution applied the same `memory.high` threshold to its shared
workload slice, but also set `MemorySwapMax=0` on the slice and on every
attempt's unit. On 2026-12-25 a native node with 132 GB of host swap (zram and a
swap file) reached the slice's threshold with 54.5 GB of anonymous memory:
about 2 billion `high` events, memory PSI `full` around 74%, no OOM. The six
conversations running there stalled for 1.5 to 2.5 hours, including provider
processes that had just started. Reclaim could only drop file cache, exactly
the state this decision describes for hosts without swap.

The shared slice now allows swap up to one and a half times its RAM budget
(`MemorySwapMax` = 1.5 × `MemoryMax`): a 64 GiB budget allows up to 96 GiB of
swap. The value is only a ceiling. A host with less swap provides less, a host
without swap keeps the previous behavior, and swap added later takes effect at
once. Each attempt's unit likewise allows one and a half times its own
`MemoryMax` instead of zero, so its ceiling stays an OOM boundary: an attempt is
killed past its RAM plus that swap rather than swapping without limit. Placement
gives an attempt the node's whole RAM budget, so the two bounds usually match;
they differ for smaller plans and for attempts admitted before a budget change.

Consequences:

- Peaks above `memory.high` move to swap and slow down instead of freezing
  every attempt. Host-wide memory pressure can also move workload memory to
  swap while the slice is below `memory.high`. Once the slice has used its
  whole swap allowance, or the host has no free swap left, reclaim is again
  limited to file cache and the stall described above can return. One runaway
  attempt can use the whole allowance; sustained pressure at that point needs a
  larger budget or fewer slots.
- The allowance is relative to the RAM budget, not reserved. The host's swap is
  shared with the owner's other processes, and workloads can exhaust it on a
  host whose swap is smaller than the allowance.
- The RAM budget bounds the slice's resident memory, not all host RAM it can
  cause to be used: compressed swap (zram) stores swapped pages in host RAM that
  is not charged to the slice, as it already is not for VMs.
- Confidentiality: native attempts' memory, including credentials of the
  trusted people who run them, can now be written to the host's swap, both by
  the slice's own reclaim above `memory.high` and by host-wide reclaim when the
  owner's other processes need memory. With a plain swap file or partition it
  can persist on disk after the attempt ends. The same applies to peers frozen
  by a native exclusive reservation: Cairn still does not reclaim their memory
  itself, but the kernel can move it to unqualified host swap. This follows the
  trust model of [ADR-0050](0050-trusted-native-execution.md): native nodes are
  hosts their owner trusts with that work, and the owner's choice of swap
  applies to it as it does to the owner's own processes. Owners who need memory
  to stay off persistent storage should use compressed swap without writeback
  or encrypted swap, as already required for VM pageout in
  [ADR-0040](0040-exclusive-node-reservations.md), or no swap, which restores
  the previous behavior. The native node installer does not configure swap;
  [DEPLOYMENT.md](../DEPLOYMENT.md#compressed-host-swap) describes compressed
  swap.
- Hosts running systemd-oomd with swap-based killing (the default on some
  desktop distributions) may now pick a native attempt that uses much swap
  once host swap is nearly full. Such a kill is an ordinary attempt failure.
