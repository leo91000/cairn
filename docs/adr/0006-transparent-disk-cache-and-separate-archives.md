> Status: Superseded by [ADR-0008](0008-current-disk-publication-without-archives.md) for archiving and [ADR-0009](0009-s3-backed-disks-required-on-every-node.md) for per-node enablement and migration; [ADR-0083](0083-local-conversation-disks-without-s3.md) removes the evictable cache and on-demand resume.

# Transparent disk cache and separate archiving

To free disk space without requiring a full restore before every resume, the local copy of the environment becomes a cache whose eviction leaves the conversation active and resumable on demand.
Archiving remains a separate action that can lead to cold storage, in order to retain that option without imposing its latency on active conversations.
Enablement is done per node with progressive migration of stopped environments and verification of the remote copy before freeing local space.
