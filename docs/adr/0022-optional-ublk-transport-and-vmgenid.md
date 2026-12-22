> Status: The ublk transport, made mandatory by [ADR-0055](0055-ublk-only-vm-storage.md), is superseded by the direct VM images of [ADR-0088](0088-native-directories-and-direct-vm-images.md) and was removed by [#913](https://github.com/leo91000/cairn/pull/913) (`64c824567`). The VMGenID choice (guest kernel built with `CONFIG_VMGENID=y`) remains applicable.

# Optional ublk transport and VMGenID

Date: 2026-10-02. Status: shipped and verified in v0.52.4 (`fa4052b`). After
the writeback fix, the final production comparison confirms −32.5% on median
fsync (9.29 → 6.27 ms). The measurements below describe earlier qualification
steps; final results and their assets are in the
[release notes](https://github.com/leo91000/leo-agent-manager/releases/tag/v0.52.4).
Backup pauses are addressed in
[ADR 0023](0023-periodic-journal-capture-without-guest-freeze.md). Snapshots
remain separate.

## Question and measurements

Does replacing vhost-user with ublk and Async virtio-blk reduce disk cost
without losing durable grouping? The prototype uses the LazyDisk journal from
`cf7cb87`, Firecracker 1.17, and Codex 0.160.0. No vhost-user snapshot patch is
added. `ublk_drv` is loaded on both nodes; their kernels are Linux 7.2.6 and
6.8.0, with io_uring allowed.

Local comparison direct/vhost/ublk/ublk/vhost/direct: two fresh VMs per
transport, three repetitions per VM, same Leo repository of 846 tracked files
and 650 npm lock packages. Each column gives the median of the six repetition
medians. Offline installation with dev dependencies, without lifecycle scripts;
boot, import, and preparation excluded.

| Operation, ms | Direct disk | vhost-user | ublk + Async |
| --- | ---: | ---: | ---: |
| fsync | 7.35 | 10.64 | 7.40 |
| fdatasync | 3.55 | 3.60 | 3.62 |
| Small durable file | 14.47 | 18.07 | 15.23 |
| git status after install | 2.01 | 2.04 | 1.98 |
| npm ci | 2,740 | 2,765 | 2,822 |

Durable groups remain present: maximum of 63 frames with ublk and 85 with
vhost, no read/write error. Queue depths differ: 64 for this ublk prototype,
128 for vhost. The local fsync gain is 30.5%, small files 15.7%; npm does not
improve.

## Managed transport and runner qualification

The runner can now select `LEO_BLOCK_TRANSPORT=ublk`; vhost-user remains the
default. The Async engine uses the same `Volume`, journal, durable write
grouping, and publication boundary. Docker build and CI compile this option and
its tests; enabling it on nodes and enabling snapshots remain separate.

The kernel chooses device numbers. An fsynced intent precedes ADD, then a
receipt binds the number to an immutable kernel nonce, the boot, the VM, and
the backend process identity. This covers a crash before recording the number.
A reused old number does not allow removing the new occupant. Cleanup waits for
both the backend and the VM to exit; STOP precedes DEL, with confirmation.
Normal shutdown uses the already-awaited processes, without inspecting
neighboring jails. The eventfd wakeup is acknowledged after the last I/O slot,
before exiting the libublk runtime.

Local qualification uses the candidate Debian binary inside the v0.52.3 guest
image, with the runner's limited capabilities and added ublk device
permissions. Turns, resumes, captures during new writes, crash/recovery,
resizing, entrypoint renewal, sandboxes, and pool cancellation/refill pass. The
304-second load runs 27,431 durable writes and 46 publications: final p99
25.7 ms, maximum 239 ms, no restart or read/write error. Durable groups remain
present (maximum of 7 frames on this sequential load). Median capture pause is
59 ms, maximum 96 ms.

After graceful controller shutdown, no receipt or benchmark device remains.
Logs no longer contain shutdown refusals or abandoned libublk slabs. Both
defects were observed on an initial run, fixed, and then the full scenario was
repeated. The ownership test also verifies refusing cleanup while a VM is still
alive, recovering an intent without a number, and journal integrity after
SIGKILL.

The origin in this qualification is local HTTP, not S3/WAN; it is not a
measurement of the first model call in production, nor an enablement of
snapshots.

## VMGenID

The shipped kernel disables `VIRT_DRIVERS` and does not include VMGenID: a
private test fails due to the missing attached driver. The candidate enables
both options built-in; the build verifies `CONFIG_VMGENID=y` after
`olddefconfig`. With this 6.12.109 kernel, four restores share the same memory
inode, keep Codex ready, and each receives exactly one fork notification that
triggers kernel reseeding, confirmed by dmesg. The four `getrandom` samples are
distinct. Between the load request and observing the reseed over vsock, times
are 18.94 / 19.26 / 20.21 / 12.06 ms; they measure neither the interrupt alone
nor full production startup. Prebuilding this testbed takes 8.62 s and the VMs
are deleted at the end.

This result does not qualify userspace RNG caches or a first-turn admission
barrier. Integration must still renew network identity and qualify entropy
before conversation work; the distinct threads in the testbed do not prove this
point on their own. See the
[Firecracker 1.17 recommendations](https://github.com/firecracker-microvm/firecracker/blob/v1.17.0/docs/snapshotting/random-for-clones.md).

Detailed results and scripts stay outside Git for release assets.

## Production qualification

PR #34 is merged as `894ed3f`. Measurements use its exact immutable image
`sha256:38dd9dcf11bb22e53f7db944d05ab43d38991fafc279257d5f6f97428aa8aa93`, on
the same VPS, repository, and attached script. The vhost/ublk/ublk/vhost order
yields six repetitions per transport, with periodic S3 backups enabled. Each
value is the median of the six repetition medians; boot, import, and
preparation are excluded. Transport is the only modified parameter.

| Operation, ms | vhost-user | ublk + Async | Change |
| --- | ---: | ---: | ---: |
| fsync | 10.31 | 7.47 | −27.6% |
| fdatasync | 2.84 | 2.92 | +2.9% |
| Small durable file | 19.66 | 17.35 | −11.7% |
| git status after install | 12.19 | 13.57 | +11.3% |
| npm ci offline | 17,876 | 17,464 | −2.3% |

The fsync gain is confirmed; no npm or startup gain is established. All four
turns succeed with their final backup acknowledged. A fifth ublk turn, excluded
from the comparison, provides counters before unloading the disk: 24,308
writes, 3,644 reads, no errors, maximum of 63 frames per durable group, and
zero bytes read from S3. Its final backup is acknowledged. Capture preparation
still takes 1.36 to 4.51 s under load, while seal/resume takes 4 to 7 ms; one
fsync reaches 4.54 s. This latency limit remains visible and is not presented
as solved by changing transports.

The full runner scenario passes with this same image and ublk: resume, resize,
cancellation, capture during writes, crash/recovery, and safety pause during a
storage outage. After graceful shutdown, no receipt or benchmark device
remains. On the VPS kernel, the isolated testbed also verifies number reuse,
refusing to remove a live owner, recovering intents after SIGKILL, and journal
integrity. These tests do not qualify snapshot startup in production.

## Delivery scope

### Host writeback progress

Android qualification revealed a worker blocked in `balance_dirty_pages`. Disk
cleanup run on the host between 14:45 and 15:05 UTC increased contention on
that first run; it is not enough to explain the defect. After that cleanup, a
testbed with no VM, no memory filling, and no added external load reproduces
the hang with 512 MiB of buffered writes on a real ublk device, inside a
container limited to 1,280 MiB. The control times out after 20 s, without OOM.
Adding only `CAP_SYS_RESOURCE` does not fix it: libublk marks its queue, but
the worker writing the journal remains ordinary.

The backend serves writeback for one device while writing through the page
cache of another: throttling can wait on the very requests it must complete.
The ublk runner enables and verifies `PR_SET_IO_FLUSHER` before creating its
runtime; its journal, capture, and maintenance threads inherit this protection.
The journal worker also checks it explicitly. Without the capability, startup
fails before creating a device. Only containers configured for ublk receive
`CAP_SYS_RESOURCE`; container memory ceilings and the durable boundary remain
in place.

The retired standalone kernel test covered 1 GiB progress, durable grouping, no
OOM, a SIGKILL, full read-back after reopening the journal, and refusal without
the capability. `PROBE` is built as a standalone probe (since retired) for the
libc of the tested image. Details and host pressure are kept outside Git in
`/var/tmp/leo-ublk-evidence-*`. The old binary fails on progress after 20 s;
the candidate passes three consecutive repetitions with no added parallel
load: write and fsync in 2.61 / 3.51 / 3.41 s, 2,052 durable frames, groups of
at most 16 frames, no OOM, and 1 GiB verified after each crash. These times
cover the testbed, not a conversation. Android qualification and the final
image remain required steps before release; the measurements above do not
replace them.

This decision ships only the optional transport and VMGenID driver.
System/workspace separation, disk views, prebuild, and snapshot startup are
kept on a separate branch for a future PR. The fix for rejected artifacts ships
separately in PR #35. The default remains vhost-user. Releasing the transport
requires a measured gain in production, compared against vhost-user on the
same repository and workload.

The supervisor accepts `blockTransport: "ublk"` in its local configuration.
Before replacing a container, it loads `ublk_drv`, checks control and
io_uring, then detects device classes in `/proc/devices`. It exposes only ublk
control and allows dynamic minors of these classes, without privileged mode or
global device access. The `blkext` block major may be shared with other
drivers: this permission stays reserved for the trusted backend, never exposed
to guests. The default configuration does not load this module and adds no ublk
permission.

For the local runner managed by Coolify, the explicit choice
`LEO_BLOCK_TRANSPORT=ublk`, the `/dev/ublk-control` mount, and both detected
classes must appear in the service configuration. Deployment preserves these
parameters and refuses an incomplete ublk configuration before modifying or
restarting the service. Values are specific to each host.
