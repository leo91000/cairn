> Status: Superseded for VM creation by snapshot with normal boot; the bounded pool of ready VMs and its configurable size remain applicable. [ADR-0083](0083-local-conversation-disks-without-s3.md) removes the publication condition: a retained VM may be stopped without prior publication; its disk stays on the node.

# Bounded pool for simultaneous arrivals

Date: 2026-10-03. Status: pool qualified across two production bursts; the
three-second target remains to be reached.

## Problem and decision

Snapshots in v0.52.6 share RAM and avoid ordinary boot. Yet only one anonymous
VM is ready: three conversations in a burst of four still copy their journal
and renew Codex on their critical path. Restores already overlap; serializing
them further solves nothing.

The pool accepts an explicit target of one to four VMs, defaulting to one.
`LEO_READY_VM_POOL_SIZE` is preserved by Compose deployment; the supervisor
uses `readyVmPoolSize`. Preparation remains sequential in the background. Each
VM is anonymous, without access, assigned once, and reuses the snapshot's
identity-renewal guarantees.

Prepared VMs occupy real slots and their RAM counts toward the cgroup. To add a
spare, their measured resident cost plus 2 GiB of headroom must fit within one
quarter of the node's memory budget, clamped between 2 and 8 GiB. The pool also
re-evaluates its cost after preparation and removes the oldest excess VMs. The
first spare keeps the existing policy on small nodes. Pressure thresholds and
the shared memory ceiling remain applicable to the entire pool.

Active work first evicts the oldest retained conversations whose publication is
acknowledged, then the oldest spares. It never evicts an unpublished
conversation to enlarge the pool. A cancelled preparation releases its slot
only after stopping its VMM and backend. The pool does not promise four hits
when resources or slots are lacking.

## Production diagnosis before change

Four new conversations, same agent/account/model, after v0.52.6 deployment.
The delay ends at the first actual model call, after the `generate=false`
prewarm, not at the first displayed activity.

| Phase | Outside pool, three conversations | Pool hit |
| --- | ---: | ---: |
| Manager admission | 1.32–4.67 s | 0.17 s |
| Disk and VM preparation on the node | 3.30–3.56 s | 0.025 s |
| Journal copy, included in the previous row | 1.22–1.42 s | none |
| Identity/Codex and workspace mount, included in preparation | 1.22–1.41 s | already done |
| Guest request to first model call | 3.90–4.53 s | 2.98 s |
| WebSocket prewarm, included in the previous row | 1.69–1.83 s | 1.55 s |
| Total delay before model | 10.54–13.29 s | 3.65 s |

These phases include sub-phases: do not sum every row. The copy is correlated
with boot start by their adjacent timestamps; physical environment identifiers
tie the three boot traces to the conversations. This sample had no CPU capture:
it proves neither CPU saturation nor a network cause for the remaining time in
Codex.

A second burst, with sampling started before sends, confirms 4.26 s for the
hit and 11.27–12.78 s for the other three. Over the 13.03 s window covering the
first four calls, the cgroup uses an average of 2.28 cores out of seven; none
of the 131 CPU intervals is throttled. The PSI `io.some` counter increases by
9.34 s, the host's by 8.78 s: at least one task waits on I/O for a large
portion of the window. This is not a delay attributable to each conversation
nor an isolated causal proof. Admission of the three misses stays spaced at
1.35, 2.86, and 4.36 s after their sends.

## First native comparison

Same prototype image, Firecracker 1.17, Async ublk, real Codex, 7 CPU / 36 GiB
envelope, and eight slots. Synthetic account and model; local HTTP storage.
Four simultaneous requests, pool filled before each trial.

| Pool target | Pre-model delays of the four arrivals |
| --- | --- |
| 1 | 3.404; 3.691; 3.585; 3.409 s |
| 4 | 1.891; 1.895; 2.009; 1.893 s |

The median drops by 45.8%. All eight conversations execute their tool, publish
their verified blocks, and resume the same thread after controller SIGKILL.
This testbed measures neither manager admission nor S3/WAN. It therefore does
not yet validate the sub-three-second target in production.

A second trial with additional timings gives 2.173–2.175 s for all four
arrivals. It verifies that their identifiers match the four already-prepared
VMs. The full pool, template and caches included, occupies 2.93 GiB in the
cgroup before the sends. All four publications and crash recoveries also pass,
with 194 verified blocks across the four disks.

Measurements distinguish the four conversation VMMs from spares replenished
during their execution. The cgroup includes all VMMs, backends, and the cache.
Additional traces separate manager preparation-lock wait, pool-fill
preemption, network/entropy renewal, and native restart. The clone trace now
carries its environment's identifier, to avoid ambiguous attribution to the
shared template.

## Image qualification and production comparison

The image from revision `4c336c740451ea677c617ad648dd193c8ba6da70`, published
after all its CI checks, passes the four-VM prepared test: 2.332–2.334 s before
the model, four publications with block verification, then four resumes of the
same thread after SIGKILL and access renewal. PR CI also passes after a retry
of the storage test: its first run had timed out waiting for guest metrics,
whereas the same test passed on the published image. No product timeout was
modified.

The pilot uses this immutable image on both nodes; only the VPS switches to
four spares. Old containers are replaced, the pool is filled, and no turn is
active before sending. The same dedicated agent, account, and model are used
for two bursts of four simultaneous messages. CPU sampling starts before the
messages. The eight claimed VMs are exactly the VMs already present before
their bursts; no restore or native restart of the snapshot takes place on their
critical path.

| Burst | One-VM pool, v0.52.6 | Four-VM pool, pilot |
| --- | ---: | ---: |
| First | 10.537; 3.649; 13.285; 12.405 s | 10.590; 11.550; 8.793; 7.464 s |
| Second | 12.776; 4.257; 11.863; 11.267 s | 8.998; 7.918; 7.875; 4.754 s |

Across these eight arrivals per configuration, the median drops from 11.565 to
8.356 s (−27.8%), the mean from 10.005 to 8.493 s (−15.1%), and the maximum
from 13.285 to 11.550 s. These are two small bursts per configuration, not a
p99 estimate or a simultaneous A/B with controlled external load. The best hit
of the one-VM pool remains faster than the best of these four-spare bursts:
improving misses does not guarantee a gain on every arrival. A release must not
announce the three-second target as reached.

The second pilot burst breaks down as follows, per message:

| Phase | A | B | C | D |
| --- | ---: | ---: | ---: | ---: |
| UI send → start of manager run | 4.377 s | 3.011 s | 0.792 s | 0.172 s |
| Manager preparation → placement committed | 0.247 s | 0.293 s | 1.048 s | 0.256 s |
| Placement → request to node | 0.068 s | 0.060 s | 0.258 s | 0.043 s |
| Assignment of prepared VM/disk | 0.039 s | 0.049 s | 0.071 s | 0.023 s |
| Clock, access, and guest imports | 0.309 s | 0.413 s | 0.426 s | 0.330 s |
| Guest request → first model call | 3.958 s | 4.092 s | 5.280 s | 3.930 s |
| Total before model | 8.998 s | 7.918 s | 7.875 s | 4.754 s |

In the last phase, per-attempt process traces separately measure toolkit
preparation (0.632–1.078 s), access acquisition (19–28 ms), native login
(46–73 ms), `thread/start` (446–703 ms), and Codex prewarm (1.650–3.413 s).
These sub-phases overlap partially; do not add them to the previous table. The
toolkit redoes toolchain links and calls `mise reshim` then `mise env` on every
entry. VM console logs alone do not contain turn-process RPCs: the breakdown
reads them from the attempt's own journal as well, with a strict list of
operation names and counters.

Both windows average 1.79 then 2.21 cores out of seven, with no quota-throttled
period. PSI I/O `some` increases by 10.89 and 7.88 s respectively: this
signals an I/O wait for at least one task, not a slowdown of that length for
every conversation. The first burst follows deployment closely; the second
waits for publications to finish and the pool to refill. Causality of the
concurrent anonymous refill is not isolated by these measurements.

All eight turns succeed, with all eight backup revisions acknowledged. Only
these synthetic conversations are then trashed, after verifying owner, message,
no pending work, and acknowledgment. The next limit is manager admission:
several trials defer launch during the preparation lock, but UI → manager
delays also include durable run creation and scheduler passes. Instrumenting
and shortening this window in a separate PR is necessary before attributing
all of that time to the lock. The toolkit and native prewarm remain the other
items to address.

Raw results and qualification scripts remain outside Git and will be attached
to release assets. No benchmark dump is added here.
