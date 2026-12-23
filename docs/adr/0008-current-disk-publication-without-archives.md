> Status: Superseded by [ADR-0041](0041-immediate-conversation-deletion.md) for the recovery window of new deletions and by [ADR-0083](0083-local-conversation-disks-without-s3.md) for disk publication, which was removed; the absence of archives remains applicable.

# Publish the current disk without archives

The owner wants neither conversation archiving nor restore history. The durable local journal remains synchronized asynchronously to S3; a publication replaces the current state after verifying all of its blocks. Earlier versions only remain as long as a disk or an in-progress operation references them, and are then garbage-collected, including for inactive conversations.

Old archives must be deleted before deployment: their creation, restoration, and cold transitions are removed. The trash remains a deletion mechanism with 30-day recovery. This decision supersedes the archiving and retention aspects of ADR-0001, ADR-0004, and ADR-0006; it does not turn local writes into synchronous S3 writes and does not cover backing up the application database or the encryption key.
