# Let native executions use the whole disk

Léo asked that native nodes use their SSD fully, with nothing to configure. This
decision supersedes [ADR-0100](0100-native-io-sharing.md) and the fixed caps of
[ADR-0088](0088-native-directories-and-direct-vm-images.md).

Those caps gave each execution 64 MiB/s and all of them 256 MiB/s. ADR-0100 then
lent more bandwidth by observing the disk every 100 ms. Each kind of traffic
needed its own rule, and one bulk writer beside a light execution still stayed
near 200 MiB/s on any NVMe. A build that waits for a mostly idle disk is a defect.

## Choices

**Executions have no bandwidth cap.** The kernel and the SSD already share the
disk between requests. Two direct writers each got half of it in every test.

**The pool keeps at most 64 MiB of dirty pages**, instead of 256 MiB. This strict
bound throttles buffered writers at the speed of the disk. On disks limited to
900 and 3,000 MB/s, 64 MiB gave the same throughput as larger bounds and shorter
waits for the synchronous writes of other executions.

**We do not use another regulator.** We compared them in random rounds on a busy
Crucial T700, beside a light execution. Total throughput is the median of six
rounds, in MiB/s:

| Regulator | One buffered writer | Two buffered writers |
| --- | ---: | ---: |
| None, 128 MiB of dirty pages | 556 | 743 |
| None, 64 MiB of dirty pages | 563 | 666 |
| BFQ | 402 | 655 |
| `io.cost`, 2 ms target | 261 | 438 |

`io.cost` lowers its rate when requests take longer than its target. Synchronous
writes on a consumer SSD often do, even when the disk has capacity left. It then
settled at its lowest allowed rate, and would have slowed the whole machine down.
A measured capacity avoids this, but needs an operator and goes stale.

## Consequences

Light executions lose the protection of the caps. Beside one buffered writer on
the T700, the median synchronous write took 49 ms and the 99th percentile 110 ms.
Under the caps it took a few milliseconds in our virtual machines. Buffered
writers do not always get equal shares: the slower of two got between a quarter
and three quarters of the faster one's rate. The desktop also competes
with executions for the disk.

If this becomes a problem in practice, first reduce what the executions write.
