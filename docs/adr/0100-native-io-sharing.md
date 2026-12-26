# Automatically share native pool throughput

[ADR-0106](0106-proportional-native-disk-sharing.md) replaces this policy where the
kernel can share the disk by itself. It still applies to other nodes.

This decision supersedes only the fixed rates of
[ADR-0088 on native directories](0088-native-directories-and-direct-vm-images.md).
A single execution on a fast pool can use free throughput. Several sustained
transfers can share systemd's collective cap. A small interactive read from
another execution returns the slice to its collective cap unless the controller
has already measured enough throughput for two-way sharing.

## Choices

The controller observes execution services and disk load as well as loop load
under direct access where applicable. It gradually raises requested rate limits
in the cgroups of the service and its slice. A per-service limit covers all of
its descendants, even if an execution spawns dozens of readers. For ordinary
sharing, the slice stays at its protection cap. For two or three executions, the
controller splits that cap equally if each sustainably uses at least 60% of its
protection rate over two consecutive intervals. The share depends on the number
of services, regardless of the number of processes and subgroups. Starting at
four executions, the baseline share no longer exceeds individual protection.

### Sustained groups

Four to eight compilers often read dependencies while writing linker
outputs. A busy NVMe can still complete those requests quickly. For these
groups we use mean service time and queue depth on both devices instead
of requiring less than 45% busy time. The short pressure watch, saturation
cooldown and protection for a light peer remain active.

Each service gets one equal share in its dominant direction. Two samples
must agree on membership and directions, confirm demand in each service
and show matching progress on both layers per direction. Never qualify
a write on the strength of completed reads. Hold a loan at intermediate
uptake to avoid repeatedly falling back and probing again. The sum of
boosted rates defaults to 1 GiB/s. The ordinary limit in the other
direction remains available, subject to the collective limit.

The compiler cache often shares the backing disk with the loop device.
Allow bounded extra backing traffic while still checking both queues
and rejecting unaccounted work on the pool. The node operator controls
the latency threshold, backing margin and aggregate loan limit through
[local native settings](../NATIVE-NODES.md#tune-four-to-eight-concurrent-transfers).
We keep these controls on the host that owns the physical device.
Larger groups retain the conservative limits pending measurement.

### One bulk transfer beside light peers

An idle conversation still reads or writes a few kilobytes several times per
second. Restoring every individual cap on each of those requests kept a lone
compiler at 64 MiB/s on a nearly idle NVMe. One sustained transfer beside one or
two light peers now borrows the rest of the slice, after reserving 64 MiB/s for
each peer: 192 MiB/s with one peer and 128 MiB/s with two. A service that both
reads and writes splits that share between its directions. The collective cap
does not move, so the peers can always reach their protected rate. The loan
starts on a calm queue with matching progress on both layers. It then tolerates
the load it adds, and ends when requests queue up, when the short pressure watch
alerts or when a peer stops being light. Because the peers keep their reserved
rate, a short alert only pauses this loan for up to one second. When pressure of
any kind ends three such loans within ten seconds, the next pause lasts 30 s, so
an unsuitable disk is not probed continuously. A late check that shows a
saturated disk also pauses for 30 s. A solo borrower joined by a light peer moves
straight to this lower loan without waiting for a calm queue.

### Isolated saturation

A short flush, or an unrelated burst on the backing disk, can fill one 100 ms
window. Suspending loans for 30 s after each one wasted most of the available
bandwidth. A first saturated window now suspends loans for one second. Another
within ten seconds suspends them for 30 s, as does a window observed late. An
alert from the short pressure watch on any other loan counts as a first window. A
disk that cannot sustain the transfer therefore gets one additional short
attempt per 30 s pause.

### Two executions on a fast disk

Two active conversations that regularly read a few files can prevent a transfer
from using free throughput. When the pool and its backing device have already
served the requested direction at high throughput, we allow two services to
gradually exceed the collective cap. A small reader keeps its limit and lowers
the big transfer's cap. Two big transfers share throughput equally. A service
that both reads and writes splits its share between those two uses. The number
of processes grants no extra share.

The estimate expires per direction. A substantial share actually consumed on a
calm queue renews it to avoid an arbitrary drop after one minute. Pressure
removes the extra allowance and invalidates the estimate. Without proof,
ordinary sharing remains in place, even if both services start together.
Thresholds and limits are described in the
[native nodes guide](../NATIVE-NODES.md#local-directory-pool).

### Concurrent reads and writes under ordinary sharing

Read and write caps are independent. If one service reads and the other writes,
they may borrow more in their active direction. The controller learns capacity
without running a test. It retains for ten seconds the median of three
consecutive intervals above 256 MiB/s for each direction when solo. After two
calm observations of the same sharing state, each can receive 40% of the lower
rate, capped at 256 MiB/s. The remaining 20% leaves headroom for other uses of
the backing device when the observed rate is representative. Loop and backing
device counters remain necessary. Saturation detected between two decisions may
suspend loans after two short checks spaced about 4 ms apart. A single window
may include a scheduling delay. The reaction remains immediate under pressure
with at least four in-flight requests, or if the interval between two
measurements reaches 25 ms.

A write to `io.max` can restart both kernel windows, even if it only changes one
direction. At maximum sharing, reapplications of the active cap spread out
waiting requests. The shared slice always bounds the active direction. A
per-execution slice, above the service, separately bounds the opposite direction
at 64 MiB/s before any reapplication. The `runner` branch alone does not cover
its sibling Docker containers. The slice name reuses the UUID without hyphens
to create a single systemd level. The controller removes temporary limits still
at their expected value when sharing ends and when returning to protections.
Stopping or recovering the service removes the empty slice. Earlier units remain
identifiable by their unchanged service name.

A batch of buffered writes may wait behind the limit even before `io.stat`
reports progress. `file_writeback` reaching 16 MiB or more lets a single
execution borrow the first step for at most one second on that signal alone.
This counter covers all devices of the service. Raises to the collective cap
always require progress on the pool and its disk. Detection takes at least one
observation and already-queued requests can still delay a peer.

Changing the scheduler alone degraded latency on a slow backing device in a VM.
Lowering the loop's maximum request size can improve measurements, but that
setting can survive detachment and affect the next user of the device. Sharing
therefore modifies no device setting. The independent dirty-page bound stays in
place.

Startup launches no measurement workload. The controller persists no increases
in systemd. If the supervisor is lost, `BindsTo` stops the execution services.
If only the controller process disappears, each lease guardian detects its
disappearance by PID and start time and begins the usual stop of its execution
without waiting for the next Python supervisor check. The next startup reapplies
the collective budget before any admission. Quotas, space reservation, and VMs
retain their contracts.

### Changing the pool's backing device

Systemd records limits by path. The kernel applies them by device number. After
a mount change, reapplying the budget to the same path can leave a second limit
on the disk hosting the loop. The controller then interpreted waiting in the
loop as saturation and suspended loans.

At startup under the controller lock, Cairn verifies that the empty shared
slice declares only its two caps on the pool path. It captures the historical
256 MiB/s pairs with no IOPS limit. After reapplying and verifying the current
budget, it removes only unchanged pairs on the image's backing device identified
by the kernel or on a detached loop. An additional systemd declaration prevents
this operation. Cleanup touches neither device queues nor other cgroups and does
not require destroying the slice. A failure leaves the conservative protection
in place.
