> Status: Abandoned: Firecracker memory snapshots and the two-filesystem layout were never enabled in production and have been removed. VMs boot normally, with the ready-VM pool retained.

# Anonymous templates with shared private memory

Date: 2026-10-02. Status: integrated prototype measured locally; production
enablement and release not qualified. This PR follows the delivery of
freeze-free backups in v0.52.5; it keeps the ublk transport from v0.52.4.

## Decision

Firecracker boots with ublk and Async virtio-blk. Guest memory is no longer the
shared memfd required by vhost-user. Clones restore the same snapshot inode
with the `File` backend, mapped privately: their modifications stay independent
and unchanged pages are shared by the host kernel.

A conversation disk becomes two bounded views of the same durable journal: the
system/overlay and the workspace. Both views keep the same generation boundary
and write/fsync grouping. By default, the system occupies one quarter of the
disk budget. Docker/containerd, toolkit installs (`~/.local/share`), caches
(`~/.cache`), and Android data (`~/.android`) are bind-mounted from the
workspace; `~/.codex` stays on the system view. An existing copy is installed
and synced atomically before deleting the old copy, and incomplete copies from
a crash are cleaned up. The first Android test revealed that a 12 GiB userdata
did not fit in the 8 GiB system view of the default disk; increasing only the
total budget would not have fixed this placement. Both filesystems are grown
offline, without shrinking the existing system partition; crash recovery starts
from the original journal rather than a partially moved image. Existing disks
keep their format. A two-view manifest carries version 2: an older reader
refuses it instead of ignoring the workspace.

The template is built with no account, S3 access, project, conversation, or
mounted workspace. Codex is initialized with the current entrypoint. The system
is frozen, the VM paused, and its generation sealed before capture. The first
`Diff` snapshot of a VM booted with dirty-page tracking is standalone according
to
[Firecracker 1.17](https://github.com/firecracker-microvm/firecracker/blob/v1.17.0/docs/snapshotting/snapshot-support.md).
This choice avoids materializing the VM's entire maximum RAM. There is no diff
chain and no snapshot of a conversation. This path must remain qualified
against the pinned Firecracker version; diff support is marked experimental
upstream.

After restore, both drives are replaced while paused with the clone's own
journal views. The system disk reproduces the captured generation exactly; the
workspace remains unmounted until replacement. The guest unfreezes, renews its
network, receives 256 bits of host entropy credited to the kernel and a clone
identifier, then recreates the native Codex process before any access. VMGenID
alone does not guarantee renewal of in-memory application generators, as noted
[upstream](https://github.com/firecracker-microvm/firecracker/blob/v1.17.0/docs/snapshotting/random-for-clones.md).
The clock is resynchronized. The workspace is then mounted and the conversation
durably assigned; its access is renewed through the normal path.

The cache is built per node and configuration: runtime, current binary, guest
kernel, Firecracker, host CPU/kernel, vCPU, RAM, disk geometry, and storage
policy. At most two complete configurations are kept. Clones link immutable
memory/state and copy the journal offline, without linking its mutable files.
Eviction does not delete inodes linked by live clones. Incomplete build
directories are cleaned up after closing the previous controller. The pool
prebuilds the template; a fresh arrival may also restore an already-complete
template without waiting for its build. Restores run in parallel; only
installation/eviction use an exclusive lock. A failed restore removes the clone
and assigns no conversation to it. Existing resumes keep normal retention/boot.

The template boots with `kvm.enable_virt_at_load=0`. The 6.12 guest kernel
normally enables VMX/SVM on load; this hardware nested-virtualization state is
not restored with the template. The first prototype thus fails all four L2
vCPU creations on Intel (`kvm_spurious_fault` and SIGSEGV), while the cold
control passes. With activation deferred until the first L2, all four clones
and their four crash recoveries execute `KVM_RUN` and compute 42. The guest
refuses the template capability if the setting is not effective. Ordinary
boots keep their configuration. This setting is from the
[kernel](https://docs.kernel.org/admin-guide/kernel-parameters.html); no
Firecracker patch is added. The template remains without an active
Android/nested VM.

## First integrated comparison

Same private image derived from v0.52.5 with the new runner/guest, Firecracker
1.17, native Codex, and Async ublk. Four concurrent conversations, 4 CPU /
16 GiB envelope, 15.5 GiB guest ceiling, and 32 GiB disk. One VM is already
ready in the pool; the other three arrivals use boot or the template. Model and
account are synthetic, the publication origin is local HTTP: this testbed
measures neither S3/WAN nor the production UI. The model delays its final
response to measure four actually active VMMs after their first call.

| Measurement | Pool + normal boot | Pool + snapshots |
| --- | ---: | ---: |
| Full cgroup RAM, template/cache included | 4.70 GiB | 3.41 GiB |
| Cumulative PSS of the four VMMs | 3.53 GiB | 1.29 GiB |
| Dirty private memory of VMMs | 3.53 GiB | 0.99 GiB |
| Before model, arrival hitting the pool | 2.66 s | 2.80 s |
| Before model, three other arrivals | 7.73–8.61 s | 3.04–3.28 s |

The cgroup drops by 27.4% and PSS by 63.6%. All four `rw-p` mappings point to
the same inode; their journals remain distinct. A 15.5 GiB virtual template
occupies roughly 723 MiB on disk. No OOM is observed. This is the first
comparison: host I/O pressure is high and the first pool hit does not improve.
Do not extrapolate these latencies to production or announce a gain on resumes.
Durable journal copying takes 1.34–1.41 s under the burst, longer than
restore/mount/renewal at 0.44–0.54 s.

Two full repetitions confirm sharing across twelve conversations per mode:
4.70–4.87 GiB versus 3.41–3.46 GiB for the cgroup, i.e., 27.4–28.9% less; VMM
PSS drops by 63.4–63.9%. No OOM. All restored VMs share their cohort's inode,
and their identifiers remain distinct. I/O pressure is recorded before/after
each repetition; it still limits latency conclusions and must be distinguished
from memory sharing.

Three additional cycles publish the adopted disk, kill the controller with
SIGKILL, restore the published point, and resume the same native thread. Blocks
are verified; tool command, thread, and final response are checked. This
qualifies the resume mechanics, not yet a prolonged load.

Raw measurements and benchmark scripts stay outside Git for release assets. The
standalone native probe has since been retired; the control used
`LEO_VM_SNAPSHOTS=false`. It requires KVM and `ublk_drv`, keeps the synthetic
model outside the guest to verify the renewed network, checks four private
mappings to the same inode, and verifies fsync markers in the system and
workspace of each conversation after SIGKILL. The only test accesses are
synthetic. `SYS_PTRACE` is used for smaps measurement, not in the product. The
same test compiles and runs the small L2 guest from `nested-kvm.c` before each
marker, in the clones and then after resume; it does not replace full Android
qualification on both architectures.

Before adding the L2 check, the native test passes on an image without an added
guest model, still derived from the pinned v0.52.5 runtime and with the new
runner/guest. Four conversations per mode publish and then resume after SIGKILL;
both markers and the same native thread survive in all eight cases. Total RAM:
4.95 GiB without snapshots versus 3.70 GiB with snapshots (−25.3%); cumulative
PSS: 3.66 GiB versus 1.36 GiB (−62.7%). Before model: 2.59 s for the ordinary
pool hit and 7.92–7.94 s for the other arrivals, versus 3.63–3.71 s for the
clones. The pool hit is therefore still not a latency win. Host I/O pressure
remains high; these measurements do not replace production qualification.

After the deferred KVM activation fix, the same test compiles and runs L2 in
all four clones and their four crash recoveries. Every `KVM_RUN` computes 42.
With this extra work, the full cgroup drops from 5.36 GiB to 4.28 GiB (−20.1%)
and cumulative PSS from 3.82 GiB to 1.59 GiB (−58.4%). These are distinct
cohorts from the measurement without compilation above; compiler and kernel
cache are part of the real measured cost. Sharing remains established after
launching user processes, without promising a constant RAM reduction for all
workloads.

The control without burst also gives 1.65–2.91 s with the ordinary pool and
1.39–1.93 s with snapshots across three conversations per mode. The sample is
too small and host load too variable to announce an isolated latency gain.

## Immutable image on both Intel nodes

CI for `a1d89e2` is green. Image `112f0180…29c05` passes the four-VM native
test on i9-14900K and on the Xeon E5-1410 v2 VPS. Each node uses the same image
for the control without snapshots, still with ublk and two views.

| Four VMs with L2 compile/run | Intel PC | Intel VPS |
| --- | ---: | ---: |
| Cgroup without snapshots / with snapshots | 5.24 / 4.03 GiB | 5.26 / 4.21 GiB |
| Full cgroup reduction | 23.1% | 19.9% |
| PSS without snapshots / with snapshots | 3.80 / 1.58 GiB | 3.84 / 1.75 GiB |
| Resumes after publication and SIGKILL, both modes | 8 / 8 | 8 / 8 |

Accounts/models and the HTTP origin are synthetic. These are measurements on
node hardware, without enabling on production conversations. VPS I/O pressure
is high; burst arrivals before the model give 8.20–11.69 s with snapshots
versus 13.64–24.93 s without. This testbed also changes the model
configuration, does not measure UI/S3/WAN, and is not comparable to the usual
pool hit or a retained resume. No OOM; private mappings of all four clones
share an inode. Reducing the budget during capture cancels the source VM in
269 ms, installs no incomplete template, and the next preparation succeeds on
this image.

These figures precede the Android cache placement fix described above: its new
guest remains to be qualified on the final image. AMD and the full production
path are not yet qualified.

## Load on both views

Four VMs per mode continuously write, fsync, and re-read 4 KiB blocks in both
the system **and** the workspace. Each mode undergoes five minutes of
crash-consistent captures and local HTTP publications, then a final publication
and controller SIGKILL. All eight resumes recover their thread, markers, and
complete blocks whose sequence number, offset, and content are verified. All
332 periodic captures keep `pauseMs=0`; no storage wait, read/write error, or
VM substitution is observed.

| 4 KiB fsync | Ordinary boot, same two-view journal | Snapshots |
| --- | ---: | ---: |
| Samples collected | 58,838 | 60,566 |
| Overall p99 / maximum | 53.1 / 928.2 ms | 52.8 / 852.2 ms |
| p99 / maximum during capture | 270.0 / 646.1 ms | 153.8 / 471.8 ms |
| p99 / maximum during publication | 150.3 / 928.2 ms | 73.8 / 852.2 ms |

Overall p99 stays similar. Windows are aligned by synchronized host/guest
clocks, at millisecond resolution. Host I/O pressure is high and varies between
modes: the lower peaks do not constitute proof of a causal gain on writes. This
comparison checks restore against ordinary boot, with the same ublk/journal
transport; it is neither a comparison against a direct disk nor a production S3
measurement.

Admission/cancellation under pressure and production measurement remain
necessary before delivery. Both production nodes are Intel; no AMD hardware
qualification is claimed.

## Enablement and compatibility

Opt-in: `LEO_VM_SNAPSHOTS=true`, `LEO_BLOCK_TRANSPORT=ublk`, and
`LEO_DISK_LAYOUT=paired-ext4-v1`, with the native binary and new guest. The
pool is enabled to prebuild the configuration on controller startup. Without
the snapshots option, the current behavior remains the default. Small disks
under 256 MiB remain flat; the prepared path uses 32 GiB.

The supervisor installed on the host keeps these options in its `config.json`:

```json
{
  "blockTransport": "ublk",
  "diskLayout": "paired-ext4-v1",
  "vmSnapshots": true
}
```

For Coolify, set the three variables above in the runner environment; the
`"true"` and `"false"` values must be YAML strings. The Compose generator and
supervisor preserve this configuration during updates. An incompatible
combination is refused before modifying the service or stopping the node. To
disable new clones, set only `vmSnapshots` / `LEO_VM_SNAPSHOTS` to `false` and
keep the transport and format.

Before creating version 2 disks in production, the manager and every node
authorized to resume them must read this format and use ublk. A vhost-user
node refuses these disks. Disabling snapshots keeps two-view disks usable with
ublk; returning to the vhost-user transport first requires an explicit
migration of those disks. No deletion of existing conversations is required.
