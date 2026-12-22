> Status: Superseded by [ADR-0083](0083-local-conversation-disks-without-s3.md): periodic backups to S3 no longer exist.

# Periodic backups without guest freeze

Date: 2026-10-02. Status: shipped and verified in production in
[v0.52.5](https://github.com/leo91000/leo-agent-manager/releases/tag/v0.52.5).
Snapshot startup remains separate.

## Problem

Release [v0.52.4](https://github.com/leo91000/leo-agent-manager/releases/tag/v0.52.4)
ships ublk and its protection against writeback deadlock. It reduces median
fsync cost, but a consistent backup can still block an fsync for several
seconds. Manifest reconstruction already happens after unfreezing: moving that
reconstruction therefore does not reduce the `fsfreeze` wait, which must drain
guest writes.

## Decision

A periodic backup of an active conversation captures a crash-consistent journal
boundary, with no freeze command or CPU suspension. The boundary keeps the
write lock, durable journal sync, and generation transaction. It is not a
purely in-memory operation. Once sealed, it remains immutable while new writes
enter the next generation and its manifest is reconstructed.

Writes acknowledged by the disk are preserved; buffers that the application or
guest has not sent to the disk may be missing, as after a power loss. The ext4
journal and application journals must be recovered on mount. The manifest
explicitly records `crash`.

Explicit and move captures keep the consistent path. Turn completion keeps its
guest sync and its durable end-of-turn generation, published without suspending
the next turn. An already-retained VM keeps its current capture path. Owner
rules, S3 acknowledgment, move/eviction prohibition, and the single in-flight
publication rule remain unchanged.

The protocol adds an optional `consistency` field. An older manager keeps
`filesystem` mode; an older node ignores the field and keeps freezing. An
unknown explicit mode is refused. Rollout can therefore be progressive.

## First local testbed

Two concurrent Firecracker VMs with ublk/Async, one CPU and 1 GiB each: the
first writes 4 MiB buffered every 100 ms and measures 4 KiB writes followed
by fsync; the second independently measures the same fsyncs. Four captures,
block publication to a local immutable HTTP origin. The control uses the exact
v0.52.4 image; the candidate replaces only the controller binary. This testbed
does not measure S3/WAN.

| Fsync during capture + publication, ms | Filesystem freeze | Journal boundary |
| --- | ---: | ---: |
| Captured VM, p99 | 794.08 | 56.28 |
| Captured VM, maximum | 955.64 | 56.28 |
| Neighbor VM, p99 | 40.75 | 61.08 |
| Neighbor VM, maximum | 55.43 | 61.08 |

Explicit capture pauses drop from 765–926 ms to zero. Outside backups, one
candidate fsync still reaches 948 ms: this result proves neither the
disappearance of all writeback stalls nor a gain for the neighbor VM. Backup
samples are few (155 and 73 fsyncs for the captured VM); prolonged
qualification must confirm these initial results.

A second testbed adds SQLite in WAL mode with `synchronous=FULL`. After SIGKILL
of the controller, the local journal keeps at least the 662 commits observed
before termination (667 recovered). Three independent restores of periodic
backups recover at least 266, 467, and 555 commits acknowledged before their
respective captures; `integrity_check` is `ok`, rows and the fsync marker are
verified. No unexpected restart or disk error. This short test is not enough to
qualify prolonged latencies: its maximum during backup reaches 369 ms.

Tests also verify that reconstruction, blocked on a remote block, lets writes
continue without altering the captured prefix or releasing its owner.
Consistent captures, sync barriers, and crash recovery of the journal keep
their existing tests.

Raw measurements and the testbed script remain outside Git, for release assets.
No release is decided on these four samples alone.

## Prolonged local qualification

Sequential comparison with no compilation or added external load: same two
VMs, same buffered writes, SQLite in WAL/FULL, and 40 captures per mode. An
initial run perturbed by the Git hook is excluded from metrics and kept only as
an integrity check under additional load.

| Fsync, ms | Filesystem freeze | Journal boundary |
| --- | ---: | ---: |
| Captured VM, p99 during capture + publication | 996.86 | 136.36 |
| Captured VM, maximum during capture + publication | 1,357.80 | 1,149.41 |
| Captured VM, p99 over the full run | 97.71 | 76.85 |
| Neighbor VM, p99 during capture + publication | 66.22 | 61.77 |
| Neighbor VM, maximum during capture + publication | 229.37 | 139.51 |

p99 during backup drops by 86.3%, maximum by 15.3%. The candidate keeps zero
explicit pauses across all 40 captures. Spikes near one second also recur
outside backups, spaced roughly 30.7 s apart: their presence is not presented
as solved. p99 covers 1,073 and 548 fsyncs during backup; windows include
capture and local HTTP publication. Captures are followed by a five-second
wait: total duration therefore differs between modes. This is not a fixed-duration
throughput comparison.

Both runs preserve each VM's identity across all 40 captures, have no disk
error, OOM, or unexpected restart, then pass a SIGKILL and three restores of
remote points. The candidate recovers 4,629 SQLite commits in the local journal
for 4,622 observed before the crash; its initial, intermediate, and final
remote points recover at least the 287, 2,431, and 4,525 commits acknowledged
before capture. All integrity, row, and durable marker checks pass. Final
controller shutdown is graceful and leaves no benchmark ublk device behind.

The same short test with vhost-user and without `CAP_SYS_RESOURCE` also passes
the crash and all three restores in both modes. Across its four backups,
captured-VM p99/max drops from 957 to 121 ms; overall maximum still reaches
1,181 ms outside backups. This check qualifies the fallback path; it replaces
neither prolonged comparison nor S3 measurement.

## Production control

The ublk VPS on v0.52.4 runs 300 seconds of buffered writes, fsyncs sampled
every 100 ms, and SQLite WAL/FULL transactions. Five real periodic S3 backups
run during the script. Freeze/suspension takes 2,084–2,586 ms; the seal/resume
boundary is only 2–6 ms, then the manifest is reconstructed in 827–1,094 ms
after unfreezing.

Across 2,500 fsyncs, overall p99 is 58.04 ms and maximum 2,829.55 ms. During
capture alone, p99/max is 2,579.60 ms (38 fsyncs). Across capture and S3
publication combined, it is 68.04/2,579.60 ms (512 fsyncs). S3 upload time
widens the windows: these two p99 values must remain distinct so pauses are not
masked. The overall maximum comes from another interval, outside publication;
it will also be compared. All 5,502 SQLite rows are verified, `integrity_check`
is `ok`, and the final backup is acknowledged.

## Production comparison and delivery

The same 300-second script is replayed on the same conversation, with the same
resources (7 CPU, 35.5 GiB RAM, and 32 GiB disk), after deploying the exact
v0.52.5 image. Five S3 publications are again observed.

| Fsync, ms | v0.52.4 | v0.52.5 |
| --- | ---: | ---: |
| p99 / maximum during capture | 2,579.60 | 59.48 |
| p99 during capture + publication | 68.04 | 70.45 |
| maximum during capture + publication | 2,579.60 | 96.25 |
| maximum outside publication | 2,829.55 | 2,528.07 |

Maximum during capture drops by 97.7%, maximum during publication by 96.3%.
Explicit pauses are zero across all five captures; the durable boundary takes
4–8 ms and reconstruction 890–1,307 ms while the guest continues. Capture p99
is based on only 38 then 50 fsyncs and therefore equals the maximum; p99 over
the entire publication does not improve. This result does not prove spikes
outside backups are gone.

All 5,475 SQLite rows, their content, and `integrity_check=ok` are verified.
The VM stays identical during the run, all 14 observed acknowledgments succeed,
with no disk error or unexpected restart. The exact image also passes 40 local
captures, a controller SIGKILL, and three restores of published points. Both
production nodes run the published image; a new conversation and its resume
verify an fsync marker and succeed in the UI. Evidence and raw measurements are
v0.52.5 assets, outside Git.
