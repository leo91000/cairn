> Status: Superseded by [ADR-0088](0088-native-directories-and-direct-vm-images.md): no environment uses a local journal anymore. [ADR-0083](0083-local-conversation-disks-without-s3.md) had replaced acknowledging an S3 publication with local consolidation; the segmented journal and its protection transitions were removed by [#913](https://github.com/leo91000/cairn/pull/913) (`64c824567`).

# Segmented local journal and confirmed protection transitions

Date: 2026-09-29.

## Problem

Deleting several GiB of BLOBs with SQLite `auto_vacuum=FULL` blocked local
confirmation of a backup for nearly a minute in production. Deferring compaction
shortens the commit but retains long pauses and/or free pages that still occupy
the disk reserve. The health check also waited on maintenance locks. Its
one-second timeout could request a suspension, and then a late suspension
response would interrupt the VM.

## Decision

SQLite remains responsible for small metadata: base, sealed generations, segment
descriptors, context, and publication receipt. Writes go into files of at most
64 MiB, belonging to a single generation. Each frame contains sequence,
generation, offset, length, timestamp, and two SHA-256 digests: the header is
verified independently of the payload. A write is confirmed after `sync_data`,
then integrated into an in-memory index rebuilt on open. Reads merge the local
block indexes in sequence order and stop as soon as recent writes cover their
request. Rewriting the same range within the same generation replaces only its
index entry; physical bytes and age continue to be counted until publication.
A sealed generation preserves its own latest version.

A new segment is created and synced along with its directory before the FULL
commit of its descriptor. No frame is confirmed before that commit. Sealing
serializes writes and persists the generation and sequence floor. A failed
append or seal blocks further appends until reopen: an uncertain sync result
cannot be masked.

Publishing a generation drains its readers, then atomically commits the new
base, the receipt, and the removal of descriptors that are no longer needed.
After this commit, the indexes and in-memory base are refreshed. The files are
then deleted without holding read or write locks. A deletion error does not turn
a durable receipt into a publication refusal. Reopening resumes cleanup of
files without descriptors. Data from newer generations always remains owned.
A repeated confirmation also reconciles the in-memory base if the previous
commit lost its local response.

On open, complete frames are verified; an incomplete tail is truncated only in
the last unsealed segment. An incorrect checksum, missing segment, or truncated
tail in a sealed generation causes opening to fail. These tests establish
recovery after a process stop; they do not replace qualification after physical
power loss.

## Controller

The safety check uses short in-memory counters and pressure, remote-source, and
integrity signals. Cache reconciliation stays outside this check; write
admission keeps the reserve under its node lock. An expired probe stays single
and is reaped on the next check.

A lost or expired transition response does not constitute confirmation. The
monitor retains the confirmed state and repeats the currently required target,
even when that target has changed since the lost response. Captures repeat the
transition before sealing and remain cancellable. An explicit refusal or
uncertainty persisting for 30 seconds keeps the protective stop. Leases,
deadlines, disk pressure, and integrity errors keep their fences. A VM that is
protected but has become healthy again is resumed before sending `freeze`, so
that its CPUs can execute that command.

## Validation

Qualification of the real VM runs in a disposable runner, with synchronized
reads/writes and repeated backups:

The standalone measurement probe has been retired.

It checks read integrity after every write, disk latencies, receipts,
progression, preservation of VM identity, and resuming on a new VM after backup.
The immutable origin is local; S3 paths and real conversations also require
their release validation.
