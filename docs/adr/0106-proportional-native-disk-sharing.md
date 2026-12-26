# Share a native node's disk proportionally on request

[ADR-0100](0100-native-io-sharing.md) lends bandwidth above fixed caps by
observing the disk every 100 ms. It protects light services, but it cannot tell
how fast a disk is. One bulk writer beside a light peer stays at 192 MiB/s on
any NVMe, and each new kind of traffic needs another rule.

Linux can already share a disk by weight without idle gaps through `io.cost`. In
disposable VMs with a 900 MB/s disk it let one bulk writer use the capacity we
configured and split it evenly between two, while the light peer stayed as fast
as under the caps. Removing the limits without it, or using BFQ, made the peer
several times slower.

## Choices

The node operator opts in with the measured capacity of the disk. We considered
learning it from ordinary traffic. A disk that is never saturated looks slower
than it is, and a write burst absorbed by its cache looks faster. An
overestimate is the dangerous direction: at 150% of the real capacity the peer's
latency rose about tenfold. An explicit command measures the disk instead, and
Cairn applies three quarters of the result. It keeps the slowest quarter of its
samples, but a short run cannot get past the write cache of a large SSD. The
operator must account for that.

`io.cost` acts on the whole disk, including the desktop and other services. ADR-0100
avoids changing device settings, so this stays off by default. Cairn never
replaces another policy, checks its own on every sample, and restores the caps
before turning the policy off.

The caps rise to 8 GiB/s instead of disappearing, and systemd keeps the
conservative values. The existing recovery paths therefore still apply. The
pool keeps its strict dirty-page bound.

## Consequences

The adaptive policy of ADR-0100 remains the default and the fallback. If
measurements on physical nodes confirm these results, sharing could become the
default and most of that policy could be removed.

A capacity describes one disk. After replacing it, remove the setting and measure
again. A disk that
slows down as it fills or heats up needs a lower value.
