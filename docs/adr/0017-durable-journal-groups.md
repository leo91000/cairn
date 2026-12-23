> Status: Superseded by [ADR-0088](0088-native-directories-and-direct-vm-images.md): no environment uses a local journal anymore. [ADR-0083](0083-local-conversation-disks-without-s3.md) had replaced publication and its receipts with local consolidation; grouping journal syncs was removed along with the journal by [#913](https://github.com/leo91000/cairn/pull/913) (`64c824567`).

# Share journal syncs across pending writes

Date: 2026-10-01.

Status: candidate implemented, not deployed. Grouping takes effect with the
direct transport described in [ADR 0018](0018-direct-block-queues-and-shared-ram.md).

## Problem

The journal syncs a segment for every small write. When the transport allows
multiple concurrent requests, each waits on an independent durable barrier.
Reserving their space allows releasing shared admission, but does not remove
those syncs.

## Decision

Write and index a complete frame under the journal lock, then wait for its
durability under a separate lock. A caller captures the pending prefix, syncs
all of its files outside the journal lock, and marks only that prefix durable.
Writes arriving in the meantime wait for the next group. No artificial delay,
extra thread, or extra queue is added.

A positive response requires the write's sequence to belong to the durable
prefix. An append or sync error invalidates pending acknowledgments and future
writes until reopen. Complete but unacknowledged frames may survive a crash;
recovery verifies them and syncs the segments before folding them into the
durable prefix.

Writes hold a publication guard until their acknowledgment: no file captured by
a sync may be deleted while it is running. Sync and seal barriers take an
exclusive write guard, which waits for all in-flight acknowledgments to finish.
SQLite descriptors, frame format, checksums, and publication receipts remain
unchanged.

Concurrent reads may observe a complete frame before its acknowledgment, like a
read overlapping a normal write. A backup cannot publish that frame before
durable sealing.

## Lock order

Write: shared write guard, shared publication guard, journal for staging and
accounting, then commit lock without holding the journal. Commit: commit lock,
journal for capture, I/O outside journal, journal for acknowledgment. Seal:
exclusive write guard, then journal and SQLite. Publication: exclusive
publication guard, then journal and SQLite. No call may wait on the commit lock
while holding the journal lock.

## Validation and limits

Deterministic tests cover four callers sharing a single barrier, no early
acknowledgment, propagated errors, seal and sync barriers, appends after
capture, and segment rotation. Tests also kill the process before and after
group sync, then after acknowledgment, and verify acknowledged writes after
reopen.

The current synchronous transport may offer no grouping inside a VM.
Asynchronous FUSE and Firecracker options remain experimental: measuring their
effects and qualifying compatibility is necessary before delivery. The real
testbed, repeated backups, and validating the exact image remain to be done.
Barrier and frame counters distinguish effective grouping from mere callback
concurrency.

## Initial measurements

On local ext4, four callers each writing 128 frames of 4 KiB take 1.86–4.53 s
with the previous protocol, versus 0.91–1.16 s with groups. The 512 barriers
become 138–196. Data is verified after reopen. This small benchmark excludes
FUSE, the VM, the model, and S3; it is not a measurement of agent startup.

On the workstation, the Firecracker testbed with asynchronous transport observes
groups of three to four frames and roughly 37% fewer barriers. Latency variance
between comparison baselines prevents attributing an overall gain to grouping
alone.

On the Linux 6.8 server, the same prototype receives one write at a time: the
journal groups nothing. The captured configuration does show Async; the disk
file descriptor does not have O_DIRECT. In Linux 6.8 code, the asynchronous
FUSE path also depends on IOCB_DIRECT, and offloaded io_uring writes are
serialized per inode without O_DIRECT. Recent Linux code allows the
asynchronous FUSE path without this condition. The relevant sources are
[fuse/file.c in 6.8](https://github.com/torvalds/linux/blob/v6.8/fs/fuse/file.c),
[io_uring.c in 6.8](https://github.com/torvalds/linux/blob/v6.8/io_uring/io_uring.c),
and [recent fuse/file.c](https://github.com/torvalds/linux/blob/master/fs/fuse/file.c).

The observations match this transport difference. A change that genuinely
eliminates serialization on the server still needs to be tested before
attributing a causal gain and adopting this architecture in production.
