> Status: Superseded by [ADR-0009](0009-s3-backed-disks-required-on-every-node.md): local S3 storage journal instead of dm-era.

# Track written blocks with dm-era inside the guest

Re-reading a conversation's entire disk on every restore point is unrealistic with
frequent captures. Firecracker only tracks memory, not disk writes. The guest
kernel, controlled by Leo, therefore stacks the dm-era target on top of the data
disk. The host then only copies the 4 MiB blocks reported since the last published
point. `data.ext4` remains a raw ext4 image: dm-era metadata is advisory, and
losing it only costs a full copy.

dm-thin with `thin_delta` would have allowed unfreezing the VM before reading.
However, it changes the storage format and requires managing pool exhaustion.
Most importantly, its metadata becomes essential to read the disk. Host-side
options (host dm-era, vhost-user, ublk, NBD, FUSE) require privileges or a
per-VM service, or are still in preview.

Any host write to `data.ext4` invalidates tracking. A full copy is performed at
least every 24 h.
