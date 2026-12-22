> Status: Superseded by [ADR-0055](0055-ublk-only-vm-storage.md) for the vhost-user transport and Firecracker shared-memory patch; durable grouping and the other I/O rules remain applicable.

# Direct block transport and returning shared RAM

Date: 2026-10-01.

Status: shipped and measured in production in v0.50.6.

## Problem and decision

On the Linux 6.8 server, disk writes going through FUSE are serialized before
reaching the journal. Durable grouping alone therefore does not reduce the
number of syncs. The working disk now uses a private vhost-user socket inside
the jail, with a single virtqueue. The root disk remains a read-only image.

The backend captures metadata for at most 128 requests, then copies write bytes
into owned buffers before persistence: guest RAM contents may change
concurrently. Groups are capped at 8 MiB and cross neither a read nor a FLUSH
request. No delay is added to fill a group. Each positive acknowledgment waits
for the journal's durable barrier; Writeback preserves guest FLUSH requests.

Descriptor addresses, directions, sizes, and alignments are verified.
Persistence errors produce an error disk response. A protocol error, dropped
connection, or panic in the callback becomes visible to the controller, which
preserves the disk when stopping the VM. The socket is accessible only to that
jail's user. Shutdown stops workers and removes the socket, even before the
frontend connects.

## Shared RAM and Firecracker patch

The frontend creates a memfd shared with the backend. Firecracker 1.17.0 handles
pages returned by the balloon and free-page reporting with MADV_DONTNEED, which
does not free their physical pages in this configuration. Our reproduction frees
a 512 MiB allocation inside the guest and inflates the balloon: roughly 819 MiB
remains charged to the node until the VM stops.

The image builds Firecracker from upstream commit
`95f868c8e345b1cc8faccd1a3c910b4989dc3f58`, archive verified by SHA-256, with a
patch restricted to discard_range on a MAP_SHARED file. It checks the full range
and offset conversions before removing only pages abandoned by the guest with
PUNCH_HOLE | KEEP_SIZE. Anonymous mappings and MAP_PRIVATE snapshots keep their
existing handling. The upstream seccomp filter already allows these exact flags;
it is not widened.

The regression test measures physical blocks of the memfd and verifies bytes in
both mappings, neighboring regions, offsets of non-contiguous regions, file
size, and rejection of invalid ranges. It fails on upstream code and passes
with the patch. The image runs this test plus anonymous and private mapping
tests before building the static musl binary. The jailer remains the verified
upstream 1.17.0 binary. Any Firecracker update must re-evaluate this patch and
remove it once upstream provides the guarantee.

The jailer's file-size limit covers the maximum of disk and RAM, since the memfd
may be larger than the conversation disk. The patch and backend must be
distributed together in the node image; replacing only the Leo binary on an old
image is not sufficient.

## Prototype measurements and limits

ABBA comparison on the server, 2 CPU / 4 GiB VM, real Codex with a simulated
local model: warm runs drop from 11.9–13.5 s to 7.4–7.8 s. Final sync drops from
1.4–2.0 s to 0.12–0.24 s. The 759–796 writes require 195–206 barriers, roughly
74% fewer. Initial startups remain variable; no guaranteed cold-start gain or
production gain is inferred from this benchmark.

The first prototype passes 303.8 s of load, 47 backups, and 23,553 writes with
no disk error or unexpected restart. Resuming in another VM preserves context.
This result predates the memory patch and does not replace qualification of the
final image.

With the memory patch, the same test on a real VM returns 513.5 MiB while the
VM stays active: memfd charge drops from 818.5 to 305.0 MiB. These measurements
use disposable fixtures and exclude the external model and S3.

## Qualification and production

The final image passes 303.4 s of load, 47 backups, and 23,359 writes: disk
p99 26.1 ms, maximum 178.9 ms, no disk error or unexpected restart. Context is
resumed in another VM; the memory test returns 512.3 MiB. Intel Android tests
pass on first boot and resume. Evidence is in the
[v0.50.6 qualification manifest](https://github.com/leo91000/leo-agent-manager/releases/download/v0.50.6/final-qualification-manifest.json).

On real conversations without a project, finalization measured after the turn
drops from 13.78 s on the v0.50.5 control to 1.48–1.53 s on the two new v0.50.6
conversations. Startup before the model remains 8.75–10.05 s; resuming an old
conversation takes 14.62 s. These small samples are observational, with
different load between series: they do not prove startup in a few seconds. The
[production measurements](https://github.com/leo91000/leo-agent-manager/releases/download/v0.50.6/v0506-production-summary.json)
identify the exact commit, image, and phases.
