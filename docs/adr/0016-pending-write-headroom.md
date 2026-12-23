# Reserve write space without serializing I/O

Date: 2026-10-01.

Status: implementation under validation; local measurements, not yet deployed.

## Problem

Admission shared a lock across all disks on a node and cache fills. It held
that lock until the durable append completed. A segment sync therefore made
other conversations wait. Internal journal counters did not show this upstream
wait.

On the real VM, an asynchronous transport test exposes four requests entering
the volume but only one reaching the journal. Simply removing the lock would
open a race on the physical reserve and the shared quota.

## Decision

Keep admission serialized to check available space, reserve a conservative
margin, and debit the in-memory quota. Then release that lock before appending.
Each write holds its reservation until its I/O completes, including on error.
The append is still synced before its response. The journal format, sealing,
and publication receipts remain identical.

The in-flight reservation counter is bounded by admitted requests, with no extra
queue or thread. Its addition checks for overflow; its guard frees the bytes on
drop, without reacquiring a maintenance lock. The margin keeps the one from
previous admission: four times the request size, plus 1 MiB for metadata.

All space probes use this counter, especially cache fills. They read it
**before** consulting the filesystem and quota. If a write finishes during that
query, its reservation therefore remains conservatively counted in that
response. Admissions and fills keep their shared lock during this calculation;
no new reservation can appear between that read and their decision.

The in-memory quota may already count an in-flight write. Subtracting its
reservation as well can temporarily overestimate required space; this choice
preserves protection when a quota reconciliation precedes actual allocation.
Health probes do not admit writes and remain indicative.

The counter is shared per controller. Multiple paths on distinct filesystems
would be handled conservatively; the deployment uses one storage state directory
per controller.

## Validation and limits

Tests cover concurrent reservations, release after failure, overflow, and
preventing the cache from using reserved space. The last test uses an isolated
process so it does not alter global counters for other tests. Existing
controller storage and transition tests pass.

The Firecracker testbed proves serialization before the journal is removed. By
itself, it does not demonstrate reduced startup time: the journal still syncs
every append. Comparing multiple VMs, prolonged load with backups, and
validating the delivered image remain necessary. The asynchronous
FUSE/Firecracker options used to isolate the problem are not part of this
decision.
