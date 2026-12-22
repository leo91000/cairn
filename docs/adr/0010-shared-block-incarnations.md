> Status: Superseded by [ADR-0083](0083-local-conversation-disks-without-s3.md): disk blocks are no longer published to S3.

# Shared S3 blocks and immutable objects

Published states share identical blocks within the same manager storage. SQLite retains durable references for publications, including in-progress ones, and authenticated manifests carry the identifiers needed for reads without consulting this inventory. Each new copy has a distinct object identifier: a delayed S3 deletion can therefore never erase a replacement copy of the same content. Remote garbage collection runs separately from synchronization, after references are removed and a five-minute delay expires.

Independent disks remain synchronized in parallel. If two initial publications upload the same block simultaneously, a transaction converges their references onto the first verified object and makes the other copy collectible before publishing the manifests.

Existing publications remain readable and transition to the shared format on their next capture. The database version moves to 5 to prevent an older executable from opening these references. Rolling back to an older version requires a consistent restore of both the database and the corresponding objects.
