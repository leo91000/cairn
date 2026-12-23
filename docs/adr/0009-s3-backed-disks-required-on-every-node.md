> Status: Superseded. [ADR-0055](0055-ublk-only-vm-storage.md) for the FUSE transport, [ADR-0019](0019-booted-vms-with-ready-codex.md) for the removal of anonymous prewarming, [ADR-0070](0070-automatic-native-disk-growth.md) for growing flat native disks, and [ADR-0083](0083-local-conversation-disks-without-s3.md): working disks remain local to their node, without S3. The local journal as the sole disk format, the last applicable part, is superseded by [ADR-0088](0088-native-directories-and-direct-vm-images.md) and removed by [#913](https://github.com/leo91000/cairn/pull/913) (`64c824567`).

# S3-backed disks required on every node

On-demand storage becomes the only execution mode for isolated conversations. Every new VM boots with a durable local journal and a block manifest published on S3. The manager must have the S3 configuration; every execution node must have FUSE and be able to read blocks through the manager. Cache limits, the disk reserve, and the synchronization cadence remain configurable per node, but per-node enablement no longer exists.

Moving a conversation publishes the latest writes from the source, closes its execution grant, and then mounts the published disk on the destination. A source failure before publication only allows resuming from the last published state. The destination does not download the entire disk before starting. Full restore to a local image and automatic migration of old local images are removed.

Each reservation boots a VM with its conversation's journal and read grant. Anonymous prewarming of a local image is removed. Resuming avoids downloading the entire disk, but keeps the cost of booting Firecracker and the coding agent.

ext4 growth remains an exceptional operation: current tools require a temporary local image, then converted back to a journal before any boot. It can therefore require a full download and sufficient free disk space. The original journal is kept until the new one is durably installed. Growth preserves its read grant and generation progression so that the next publication releases the old S3 references. This limitation applies neither to same-size resumes nor to moves between nodes.

This choice reduces disk code paths and prevents a node from silently starting in unsynchronized local mode. It requires S3 on the manager and FUSE on every node before any new execution. Old conversations that still have a local image must be deleted before deploying this version; their disk is neither converted nor automatically erased by the new code. The owner accepted this deletion. Writes remain synchronized asynchronously according to ADR-0008.

This decision supersedes the per-node enablement and progressive migration of ADR-0006 and ADR-0007, as well as dm-era tracking for local disks in ADR-0005.

[Automatic native disk growth](0070-automatic-native-disk-growth.md) supersedes the temporary-image restriction for flat native disks on a compatible kernel. Firecracker disks keep their existing path.
