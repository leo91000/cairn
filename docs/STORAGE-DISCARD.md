# Durable guest discard

Cairn propagates guest ext4 FITRIM through Firecracker's virtio-blk Async engine
to the conversation's `data.ext4` image file. The guest filesystem decides which
extents are free. The controller never mounts the guest filesystem to infer free
extents or overwrite allocated files.

## Storage and durability

Each VM receives its retained `data.ext4` image directly as a regular file (see
[VM disk format](MICROVMS.md#vm-disk-format)). A discarded range is punched out
of that file and reads as zeros afterwards. Freed extents return to the host
filesystem and reduce the image's actual allocation. They do not reduce the
writable capacity reserved for a live VMM; see
[conversation storage operations](CONVERSATION-STORAGE-OPERATIONS.md).

Firecracker validates each request range before submitting it. Backend failures
complete the request with an I/O error, never as a successful discard. Host
persistence of a punched range follows the image file's normal flush path, like
ordinary writes.

## Transport and latency

The pinned Firecracker 1.17.0 source supports discard only with its Sync engine
upstream. Cairn adds asynchronous `IORING_OP_FALLOCATE` to the existing restricted
ring and registered file descriptors, using mode 3 (`PUNCH_HOLE | KEEP_SIZE`).
The reserved `NO_HIDE_STALE` flag is rejected by
[vfs_fallocate](https://github.com/torvalds/linux/blob/v6.8/fs/open.c#L252)
before it reaches the filesystem. No userspace worker or additional seccomp
syscall is needed. The host must allow io_uring; node and installation
supervisors refuse to start the runner otherwise.

Discard starts after prior completion receipts are consumed and fences subsequent
read/write/flush requests until its own receipt is consumed, including on error.
The VMM control thread never waits for the backing discard: local disk reads
and dirty-page writeback can block the kernel operation
without preventing a storage-pressure pause. The virtio frontend advertises a
maximum 8 MiB request to bound each ordering boundary and advertises only discard.
Disk draining retains its I/O completion barriers.

FITRIM can return success after a backend I/O error, so a rejected range may
wait until the next normal 30-minute pass. The helper retries after 60 seconds
only when it observes a tool failure, timeout or cancellation. Background trim
consumes CPU and I/O and can temporarily increase foreground latency. See
[local measurement guidance](JOURNAL-RECOVERY.md#qualification).

## Guest maintenance

Retained conversation images deliberately keep their existing guest bridge and
tools. Updating only the node backend would not schedule guest FITRIM.
Each boot therefore attaches a small, read-only SquashFS control disk containing
the current init, a standard-library Python maintenance script and static BusyBox.
The bootstrap mounts it before the overlay pivot. The retained guest bridge still
runs from its original root image; maintenance runs from the immutable control
disk. The control disk is local to the node and separate from the conversation disk. The guest kernel already enables SquashFS/XZ; the build asserts it.

The conversation filesystem stays on `/dev/vdb`;
the read-only control disk uses `/dev/vdc`. The root image remains read-only. An interrupted
node asset copy retries its private staging file and installs only synced bytes.

The root helper starts after the mounts and acknowledges readiness before the
bridge starts. Its first pass follows a 10-second startup delay. It checks for
newly mounted targets once per second and trims each mounted ext4 view every
30 minutes, with a 64 KiB minimum free extent. An observed tool failure retries
after a minute. Ext4 may hide backend discard errors from FITRIM, so its successful
exit does not certify that all free extents were reclaimed.
Each child has a 120-second userspace deadline and an owned process group;
shutdown/timeout terminates and reaps it. Kernel I/O stuck in uninterruptible sleep
still requires the existing VM teardown path. Filesystem thaw never waits on the
helper's lock. Logs contain only fixed mount names, `invocationSucceeded` and
elapsed time. This flag records successful tool invocation, not that every
free extent was discarded. Hidden backend failures are retried on the next
normal pass, and do not invalidate previously acknowledged writes.

## Reproduction and evidence

Native Firecracker regression tests require working host io_uring, rather than
silently skipping it in a container build sandbox:

```sh
rustup toolchain install 1.97.0 --profile minimal
scripts/ci/test-firecracker-discard.sh
```

Disposable retained-image boot test on Debian with KVM, Python 3.11,
busybox-static, e2fsprogs and squashfs-tools:

```sh
python3 tests/storage-discard-bootstrap.py \
  --firecracker /path/to/qualified/firecracker --kernel /path/to/pinned/vmlinux \
  --output /path/to/bootstrap-reference.json
```

This boots a deliberately old bridge with a flat disk, compares with
maintenance disabled, deletes controlled files, verifies live files after FITRIM
and checks that the retained root image never changed. It uses the same
file-backed Async drives as production, but does not substitute for the
direct-image node qualification or production-network measurements.
`--no-seccomp` exists only for a local GNU Firecracker build; report that limitation
when used. Production qualification must use the image's musl binary and policy.

The guest helper has unit tests in `scripts/tests/guest_trim_test.py`. The normal
full Quality/container workflow and the native Firecracker discard workflow are
both required for changes to this path. Reproducible measurement JSON and host
conditions belong with the PR/release reference; controlled gains are not a
forecast for production workloads.
