> Status: Superseded by [ADR-0083](0083-local-conversation-disks-without-s3.md): changing nodes expires the working environment; not preserving processes and their memory remains applicable.

# Move a conversation by pause and resume

Leo's nodes can be intermittently available. Moving a conversation preserves
its full working environment and session by pausing and then resuming on the
destination; it does not preserve processes or their memory, notably GPU memory.
This trade-off, confirmed during the design interview, accepts having to restart
interrupted commands to avoid requiring live migration of processes and hardware.
