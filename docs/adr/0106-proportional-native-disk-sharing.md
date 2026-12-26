# Share a native node's disk proportionally

[ADR-0100](0100-native-io-sharing.md) lends bandwidth above fixed caps by
observing the disk every 100 ms. It protects light services, but it cannot tell
how fast a disk is. One bulk writer beside a light peer stays at 192 MiB/s on
any NVMe, and each new kind of traffic needs another rule. An SSD that sits
mostly idle while an execution waits for it is a defect.

Linux can share a disk by cgroup weight without idle gaps through `io.cost`.
Cairn now uses it by default and lifts the caps. The policy of ADR-0100 remains
for kernels without the controller, rotating disks, and disks on which someone
else configured `io.cost`.

## Choices

**The kernel finds the speed of the disk.** `io.cost` needs a model of the disk.
We first planned to have the operator measure it. An overestimate removes the
protection of light services, a short measurement only sees the write cache of
the SSD, and a node without a measurement would gain nothing. Instead, we keep
the kernel's own model for the device type and let the kernel move its rate
between 1% and 10,000% of that model. It speeds up while services wait for a disk
that answers 95% of requests within 2 ms, and slows down otherwise. In disposable
VMs, one writer beside a light peer obtained at least 98% of disks limited to
150, 900 and 3,000 MB/s with direct writes, from the same initial settings. Two
writers shared them evenly.

**A full disk costs some latency.** The median wait of the light peer stayed below
1 ms on the 900 and 3,000 MB/s disks beside a buffered writer. Its slowest
synchronous writes wait longer than under the caps: tens of milliseconds at the
99th percentile on the 900 MB/s disk. Without any control, the median itself
reached that range. Halving the pool's dirty-page bound to 128 MiB more than
halved this tail at the same throughput. The loans of ADR-0100 need the larger
bound to detect a buffered writer, so kernels without `io.cost` keep it. A lower latency target, another
scheduler or smaller requests on the loop device did not do better.

**The policy covers the whole disk**, including the desktop and other services,
because `io.cost` works per disk. ADR-0100 avoided device-level settings for that
reason. Cairn never replaces another policy and records its own, so that it only
turns off what it configured. It checks the policy on every sample, and restores
the caps before turning it off.

**The caps rise to 64 GiB/s instead of disappearing**, and systemd keeps the
conservative values. The existing recovery paths therefore still apply.

## Consequences

There is nothing to configure or measure. The settings file of ADR-0100 only
affects nodes that use its policy. If nodes no longer need that policy, most of it
can be removed.
