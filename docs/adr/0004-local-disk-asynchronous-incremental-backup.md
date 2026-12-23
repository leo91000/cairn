> Status: Superseded by [ADR-0008](0008-current-disk-publication-without-archives.md) for restore points and by [ADR-0083](0083-local-conversation-disks-without-s3.md) for remote backup; local write durability remains applicable.

# Local disk and asynchronous incremental backup

The user wants to protect VMs with a small lag, without re-transferring their
entire disk after every change. Writes stay local and changes are backed up in
the background to the master or S3, with consistent restore points and a
displayed lag. This choice accepts losing the latest unsaved modifications to
avoid making write acknowledgments depend on remote storage latency and
availability.

The format and capture mechanism must make it possible to reuse already-received
data and preserve all dependencies of retained points. This choice does not
promise a specific delay target before measurement, application-level consistency
without coordination, or RAM copying.
