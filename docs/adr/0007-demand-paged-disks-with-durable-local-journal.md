> Status: Superseded. [ADR-0009](0009-s3-backed-disks-required-on-every-node.md) for enablement, [ADR-0023](0023-periodic-journal-capture-without-guest-freeze.md) for periodic freezing, [ADR-0055](0055-ublk-only-vm-storage.md) for transport, and [ADR-0083](0083-local-conversation-disks-without-s3.md) for on-demand reads from S3 and publication. The durable local journal, the last applicable part, is superseded by the direct VM images and native directories of [ADR-0088](0088-native-directories-and-direct-vm-images.md); the last journals were removed by [#913](https://github.com/leo91000/cairn/pull/913) (`64c824567`).

# Demand-paged disks and durable local journal

> [ADR-0009](0009-s3-backed-disks-required-on-every-node.md) makes this mode mandatory on every node and removes the local dm-era path.

Resuming before a full download requires tracking local and remote bytes exactly: the new disk adapter uses an immutable remote manifest and a durable local journal that intercepts writes, while `dm-era` continues to be used for fully local disks described in ADR-0005.
We choose an initial FUSE adapter with direct I/O, subject to validation with the real Firecracker and its jailer; guest syncs must reach the persistent journal and no unsaved data may be evicted.
Remote publication remains asynchronous as in ADR-0004, with cancellable pauses and automatic resume after an S3 outage, insufficient space, or protection lag exceeding the configured threshold (5 minutes by default).

During a pause forced by the disk reserve, waiting for the filesystem freeze can
create a circular dependency with a write waiting for space. An emergency
capture of the durable journal, with CPUs paused, is then marked "crash" and
requires the usual ext4 recovery after an abrupt stop. Normal captures keep the
filesystem freeze. This exception does not improve the application-level
consistency guarantee of ADR-0004.
