> Status: Superseded by [ADR-0050](0050-trusted-native-execution.md) for GPU access via a trusted native node; direct GPU in Firecracker remains deferred. [ADR-0083](0083-local-conversation-disks-without-s3.md) removes full environment movement and resuming from backup.

# Keep Firecracker and defer GPU

The expected GPU access must be directly visible inside the agent's VM. Given the
absence of published GPU/VFIO support in Firecracker 1.17.0, the user chooses to
keep Firecracker and defer GPU rather than delegating computation to an external
environment or switching VM engines. Sharing a single card across multiple
conversations remains a distinct future goal, whose feasibility will need to be
verified even if Firecracker adds direct GPU access.

CPU nodes, full environment movement, and resuming from backup remain in scope.
See the sources and decisions in [the native nodes guide](../NATIVE-NODES.md).
