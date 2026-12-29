# Prepared project archives

Native conversations can initialize their private ext4 filesystem from a cached
ZIP.
The manager checks remote project branches every minute, most recently used
projects first, and a GitHub push
[prepares its project sooner](#preparing-a-pushed-revision). Background builds
can replace obsolete versions but never evict a current project ZIP to warm a
different project. When a complete archive cannot fit, the manager retains its
descriptor as a size estimate. It retries when space opens up. A new revision is
expected to be as large as the previous one, so a project that has shrunk is only
prepared again after a start has built its archive. If encoding hits a hard limit, the worker
remembers that version until the remote changes or the worker restarts.
Only resident ZIPs enter the catalog. Foreground
requests can still evict other projects to meet demand, within
[the retention rules](#cache-budget-and-retention). Nodes read the complete
versions they are authorized to hold every 30 seconds, and as soon as a heartbeat
reply shows a new `projectCatalogGeneration`. The manager changes it when a check
finds that a project offers another archive, or none. They preload them over their
authenticated outbound connection. This is background distribution,
not a new inbound port or an agent-visible filesystem share.

Each version identifies the registered project configuration, source commit,
BLAKE3 archive checksum, encoded bytes and logical bytes. New foreground checkouts
still resolve the remote branch with the current granted Git credentials; a
network/authentication failure never falls back to an older commit. Local project
snapshots keep their existing behavior.

## Remote project history

A new remote project import or checkout starts with the configured branch at
depth one, including its whole current tree. Initial checkouts omit tags.
Ordinary subsequent fetches keep Git’s default tag-following behavior. This also applies to on-demand
opens, nonisolated clones and background refreshes. Existing checkouts, pinned
seeds and exact archive hits keep the history they already have. A local
project or an originless repository keeps its previous copy or worktree policy.

Check the remote and branch before using the following commands in an authorized
writable private checkout. Replace BASE with the comparison branch and SOURCE
with the remote branch containing the shallow boundary on the work side. For
a local-only branch use the remote branch it started from. Omit duplicate refs.
Use full ref names so that a same-named tag cannot select a different commit.

```sh
git rev-parse --is-shallow-repository
git fetch origin refs/heads/BASE:refs/remotes/origin/BASE
git merge-base HEAD refs/remotes/origin/BASE
git fetch --deepen=64 origin refs/heads/SOURCE refs/heads/BASE
git merge-base HEAD refs/remotes/origin/BASE
```

A missing merge base can be a shallow boundary. For reviews, fetch both sides
and verify the common ancestor before using a three-dot diff. Fetch more history
when a boundary can affect the comparison. Before claiming a complete search,
use `git fetch --unshallow origin refs/heads/SOURCE refs/heads/BASE` if shallow, check again, fetch any other
required branches explicitly and use `git fetch origin --tags` for tag history.
A single-branch refspec stays single-branch after deepening. If another task
pushes first, fetch the upstream branch, verify the base, rebase local work and
retry a normal push. Report missing access or incomplete history.

Cairn itself does no merge, rebase or history search on project seeds. Its
managed refresh requests the new tip by branch at depth one, fetching missing
objects even across multiple skipped revisions. Private delegation carries
reachable shallow boundaries offline (see [MCP](MCP.md)). No history operation
runs against a user's registered source or an agent-supplied remote.

## Reusing a previous revision on the manager

For a changed tip, the manager can reuse a previous resident ZIP of at least
16 MiB under the same project key (including branch) and resolved origin hash.
Small archives go straight to clone to avoid fixed extraction and Git costs.
The manager verifies length and BLAKE3, then copies only a single Git pack and
its matching index from a depth-one seed into a fresh staging repository. It
advertises the old tip during an authorized fetch, checks the exact new SHA,
drops the temporary ref, marks the new shallow boundary and repacks before
checkout. The old pack must disappear. No working tree, credentials, hooks,
config, alternates or reflogs are inherited. A missing, incompatible or damaged
base falls back to a fresh shallow clone. Revocation or inability to fetch the
current branch cannot select an older version.

This costs a local ZIP read and space for repacking. Large replacements may
save little. No predecessor is pinned against a start for a future refresh.
On a reserved miss of at least 16 MiB, the node looks for another cached
ZIP of the same project in its catalogue or its last 256 foreground hints.
The connector keeps these hints in memory until restart, independently of
eviction. It can offer up to 2,048 BLAKE3 hashes of content-defined blocks
(2–8 MiB except the last). An authorized manager sends matching block
indices and the remaining bytes. The node still reserves and writes a full ZIP.
Losing the predecessor during a start triggers one request for the plain ZIP
from the current offset. A preload can retry later. A saved partial takes
priority and resumes by byte offset. Serialized transfers, missing predecessors
and older managers use the full ZIP. An exact hit skips the block scan.

Only repository seeds are shared. Credentials, generated homes, installed skills
and files edited in a conversation are excluded. The seed retains the available Git history,
file modes and symlinks. Extraction rejects traversal, duplicate paths, symlink
ancestors, unsupported entries and entries exceeding the remaining disk budget.
Downloads verify both encoded length and BLAKE3 before atomic publication. A
foreground cache hit on either the master or node is rehashed before it becomes
a conversation seed, including ZIP names and Unix permissions outside payload CRCs.

The encoded limit for a single ZIP and for all archives of one start is
4 GiB minus one byte. Older nodes without `largeArchives` retain the 2 GiB
limit. Projects exceeding these bounds use file transfer when allowed. The node
also reclaims unpinned old objects against actual pool pressure, reserving room
for missing downloads and the final extracted filesystem before admission. Initial
home/configuration, project and inbox transfers can reclaim unused archives
as file headers exceed their initial space budget; protected current project
archives remain available. Native admission also reclaims cache during disk
initialization. Native
pool accounting counts shared archive inodes once, including temporary run pins.
Pins protect extraction against concurrent eviction and are removed after the
private filesystem is durably initialized. Cache files are private to Cairn;
repository code receives only its independent writable filesystem.

On nodes that negotiate active allowances, a background download reserves its
whole archive in at most a quarter of the remaining room. It holds the storage
mutation lock only to reserve and to publish. It stops within the 10 ms polling
interval when a conversation downloads an archive (`archive-download.lock`) or
when a start, seed or grant needs its space (`archive-prefetch-stop.lock`). The
caller waits until `archive-prefetch.lock` shows that the space is free.

On other nodes, background downloads hold the storage mutation lock to preserve
budget admission, but yield within the same interval when any foreground waiter
appears. The priority locks are visible across the connector and controller
processes. Cancellation discards the incomplete download before releasing its
locks. Heartbeat and lease renewal do not await downloads.

### Interrupted transfers

A start has 280 seconds to prepare on its node. A large archive on a slow link can
need longer, and starts that need the same archive take turns. When a start that
could reserve the whole transfer ends before it does, the node keeps the bytes it
received as `project-archives/.tmp.partial-<hash>`. The next start that needs this
archive moves them into its own staging directory, hashes them and asks the manager for
the rest with an `offset`. The manager repeats this offset in
`x-cairn-archive-offset`. Without this header, as from an earlier manager, the node
receives the complete archive again.

Several starts can thus complete a transfer that none of them had time for. A start
that runs out of time still fails, and is not retried for the user. Background
downloads neither keep nor continue a part. A start that cannot reserve the transfer
discards it and receives the complete archive.

A part is never read as an archive: only the checksum of the complete ZIP publishes it.
A part that leads to another checksum or length is discarded. After any other failure,
such as a stall or a refused request, it is kept. For an hour after its last transfer, a
part has the place of an archive that was just used: idle archives are evicted before
it, and background downloads never evict it. It is then removed. A start does not evict
the parts it continues, unless it falls back to the complete seed and this seed needs
their space. It loses them when the connector is killed, or when it cannot get the
storage locks within twenty seconds after its transfer stopped. Earlier runtimes remove
parts like any other temporary file.

## Preparing a pushed revision

A signed `push` accepted from [a watched GitHub repository](PLUGINS.md) asks the
manager to look at the registered projects whose origin and base branch it names.
Other branches, tags, repositories, local projects, stale webhook configurations
and repeated delivery IDs ask nothing.

The event only says that a remote may have moved. Its commit IDs are not used. The
manager resolves the branch itself, with the credentials the project's agents have
at that time, so a late or reordered delivery cannot bring back an older commit.
This also applies to the archive built: the manager asks the remote and checks its
own access again before publishing. If the branch or origin moved during the build,
the build is discarded and the project is looked at again. If the project, the agent
or its access changed, the build is discarded and the next pass starts over. A
conversation that resolved the branch before the push can publish its older revision
later, so the manager also looks again after it prepares a request. Capacity,
eviction and node authorization are those of every background build.

One worker serves these requests and the minute's pass, one project at a time.
Requests go first, but a running pass keeps every other turn. Pushes that arrive
while a project waits join its request. After each answer the project rests for
three times what the work took, from 5 seconds to 1 minute, and for 1 minute when
the archive was too large or had no room. A branch that moves faster than its
archive can be built has no prepared version until it settles.

Requests stay in memory. A restart, a lost delivery or an installation without
webhooks waits for the next pass. The `project_archive_refresh` event of the
`cairn_performance` target reports each publication, whether a request or a pass
caused it, the time it waited and the time it took.

`crates/installation/tests/project_archive_push.rs` holds the measurements, which
run signed deliveries through the production route, worker and Git commands against
a local remote: `measure_push_to_ready`, `measure_push_burst` and
`measure_start_after_push`.

## Cache budget and retention

The manager and each node size their cache from the space that is really free
([ADR-0103](adr/0103-adaptive-project-archive-cache.md)). With `room` as the usable
space plus what evicting cached archives could give back:

```text
budget = min(18 GiB, max(room / 4, min(2.25 GiB, room / 2)))
```

A node also applies this rule to its storage budget, with `(room - target) / 4` in place
of `room / 4`, and keeps the smaller result.

- **Usable space.** The manager first leaves the default storage reserve, 10 GiB or 5%
  of a larger disk, to running work, but at most 10% of the disk. A node uses what the
  disk of its archives and its storage budget can still give, after existing
  reservations. Like the manager, it does not credit a reservation with blocks shared
  between copies.
- **Free-space target.** The manager expires idle environments when the storage budget
  of a native node has less than its configured target left, 64 GiB by default
  ([retention](CONVERSATION-RETENTION.md)). `target` is that value, but at least 64 GiB.
  Only 2.25 GiB of archives may use space below it. The manager sends it with each
  heartbeat reply, and the node records it in `free-space-target` beside its archives.
  Without a record, a node uses 64 GiB. Little space on a disk without the native pool
  does not expire anything, so the target does not apply to the manager.
- **Small projects.** One ninth of the budget is out of reach of archives above
  128 MiB, so a large project cannot push out all the small ones.
- **Starts.** A start may always use 2.25 GiB, enough for a 2 GiB archive and
  the small share. When a larger verified ZIP fits its staging reservation
  but exceeds cache capacity, the node links it only into the run. Beyond its budget it evicts superseded archives, the previous
  revision of its own project included, then the least recently used ones, and only
  when that makes the new archive fit.
- **Background work.** Builds, refreshes and preloads replace superseded archives
  only. When current archives do not all fit, those of the least recently used
  projects stay out instead of taking turns. A project whose new revision is being
  built keeps its place for an hour, even if the first build fails. When nothing is
  free beyond the reserve, only such a replacement is built. It may use 2.25 GiB, and
  half of the free space for its checkout.
- **Pins.** An archive that a run still links is never evicted. A start is not
  charged for it either, since evicting it would free nothing. Background work is
  charged for it only while it is current, because it then stays after the run.
- **New revisions.** An archive that replaces one of its own project may exceed the
  budget by half, up to where trimming starts, or use 2.25 GiB. On a node with less than
  the larger of 2 GiB and the incoming ZIP size left beyond the target, only the latter. Otherwise a push would cost a
  project in use its place after a small loss of free space, while idle projects keep
  theirs. A build and its archive are judged by the space free before the build, because
  its checkout goes away when it ends.
- **Disk pressure.** Archives beyond 2.25 GiB are trimmed back to the budget once they
  exceed it by half, or at once when less than the target is left, superseded archives
  and projects idle for 24 hours first. Archives of projects used since then may keep
  2.25 GiB. The manager checks before each full pass. A node checks each measurement of
  its disk, every three seconds, and measures again after a trim before it reports to
  the manager. Growth that active work asks for counts as reserved, because the manager
  can grant it at once. After a trim, preloads keep to 2.25 GiB for ten minutes, so
  archives do not come and go with the space that active work reserves. While other work
  holds its storage lock, the node reports the measurement without the proof that
  expiring an environment requires. On a node, a start waiting for space takes archives back to that floor at
  once, with the same pause. Work that still lacks space can take the remaining
  archives. Its admission leaves them if they could not cover what is missing. Archives always count towards
  the node's disk budget, but usually lie on another filesystem than the native pool.
  They then stay when the pool is what lacks the most space, which evicting them would
  not free.

A project's last use is the last start that needed it, not the last build. The
manager keeps it in `<key>.used` beside the index, so it survives eviction, new
revisions and restarts. The project catalogue sends it with each archive, and a node dates its
own copies with it or with a later local use.

On the manager, an archive that no index names is superseded. A node records the
catalogue in `node-catalog`, which its connector writes and its controller reads. There,
an archive is superseded once the catalogue offers another one for the same project, or
when it is not current and nothing has used it for a day. Being absent from the
catalogue proves nothing: a project is absent while its archive is rebuilt, and all of
them are while the node is paused. A node removes a replaced archive after an hour in
which no run used it. Other superseded archives stay until their space is needed.

Markers and indexes of projects that no longer exist, or now use local mode, go after a
day without use. Those of a project whose base branch, source or location changed go at
the next pass, since it needs another archive. Losing a marker or `node-catalog` changes
eviction order, preload choices and the availability of block reuse. Without its index, an archive on the manager is deleted, and the
project is cloned again.

Each manager checkout logs `project_archive_checkout` and each eviction logs
`project_archive_eviction` under the `cairn_performance` target, with bytes and
result or reason, but no project path or URL. An interrupted transfer logs
`project_archive_part` with its bytes, and `kept`, `resumed` or `repeated` as outcome.

## Starting without a manager checkout

A native node extracts the archive itself, so the manager does not. When the
resolved revision is cached and the run can start on a native node (`native`, or
an unplaced `auto`), the manager verifies the ZIP and hard-links it into the run's
workspace generation:

```text
runs/<conversation>/workspace[-<generation>]/.cairn-seeds/<project>/
  project.zip   the cached ZIP, linked
  seed.json     its descriptor and content facts; written last, commits the pin
```

The project directory stays absent. The link holds the exact bytes through cache
eviction and restarts, so later steps need neither the shared cache nor the remote.
It never travels to a node with the home, configuration or project files.

The descriptor also records what preparation used to read from the tree: the entry
count for placement and any provider state (`.codex`, `.agents/skills`) that needs
an empty mount over it. Both come from the ZIP's central directory when it is
packed. Descriptors written by earlier versions have no such facts; the first run
reads them from its verified ZIP.

Anything that reads project files expands the pin first, once per run and project,
from the verified link. The expansion is private until its final rename, then the
pin is removed; an existing tree always wins over a pin. These readers expand it:

- a node requesting the full seed because it cannot stage archives, or the project
  seed;
- `open_project` for the task's own project;
- a launch on Firecracker, or on the manager's own local runner.

Preparation still produces a tree directly for a cache miss, an evicted or damaged
ZIP, an archive holding provider state, a delegated seed, local or originless
sources, Firecracker and shared-process execution.

The remote revision lookup and its authorization checks remain on every start. The
run's private home, which needs no project files, is prepared during that lookup.
A lookup result is not reused between starts: only the remote can confirm that the
current Git credentials still have access.

## Plans of resumed conversations

The cache keeps one revision per project: the latest one. A conversation that
kept its tree while the branch moved on needs an older revision, which the manager
would have to pack again. A node whose private disk finished its initialization
never reads that archive.

A native node therefore sends `deferArchives: true` with its plan request. The
manager offers pinned and published archives as usual. When one is missing, it
answers `archivesDeferred: true` without packing anything or waiting for the cache
mutation lock:

- a node with an initialized disk requests its seed with `projectsRetained: true`.
  It gets the home and configuration but no project files, and the manager neither
  packs nor expands the project;
- any other node, including one interrupted while extracting, requests the complete
  plan and gets the archives, files or error it would have had at once.

A node with an initialized disk also sends `projectsRetained: true` when archives
were offered, so the manager does not pack again if the branch moves between the
two requests.

The node checks its disk again while it owns the staging fence. If the disk is
gone by the time the controller starts an attempt staged without archives, the
controller refuses the plan instead of starting from empty project directories.

Every request passes the same authorization checks. A node that sends no
`deferArchives`, or a manager that ignores it, keeps the earlier behavior.

### Finding where a plan request spent its time

Both sides emit one `cairn_performance` report per launch plan request. `outcome` is
`served`, `refused` or `abandoned` on the manager and `received`, `failed` or
`abandoned` on the node; `phase` names the last step. `status` is the HTTP status, so
a node report that `failed` without one got no answer: the connection failed, or the
request timed out, which `elapsed_ms` shows. Reports share the attempt ID. A start on
a new disk whose archive is not ready makes two requests: `defer_archives` is true
for the first and false for the second. Reports are best effort, and
`dropped_reports_total` counts the lost ones. They hold durations, sizes and fixed
names, never paths, URLs, tokens or plan contents.

The manager reports nothing for credential refreshes during a run, nor before it has
read the request and confirmed the node's identity. A node that gives up during that
time leaves only its own report, abandoned in `response_headers`.

| Report | Fields | Tells apart |
| --- | --- | --- |
| `node_plan_manager` | `request_body`, `encode` | reading the request, building the answer |
| | `authentication`, `authorization`, `wait_authorization` | database and its queue |
| | `runner_plan`, `credential_files` | the manager's disk |
| | `archive_lookup` | archive index, Git origin |
| | `archive_queue` | waiting for another archive |
| | `archive_space`, `archive_pack`, `archive_verify`, `archive_publish` | building this archive |
| | `archives` | `offered`, `deferred`, `files` (sent instead), `unavailable` (but required), `pending` (still being looked up or built) or `none` (not considered) |
| `node_plan_request` | `manager_ms`, `outside_manager_ms` | manager work, or connection and transport |
| | `response_body`, `decode`, `received_bytes` | download and parsing |

The manager returns its own time in `x-cairn-plan-manager-ms`, with refusals too
once it has confirmed the node's identity. Without that header, as from an older
manager, the node omits `manager_ms` and `outside_manager_ms`.

## Storage and recovery

Conversation filesystems, journals,
database records, published manifests and storage grants retain their format.
The new ZIPs and JSON descriptors are disposable caches, not a new backup format;
this does not reopen the historical conversation-archive behavior in ADR-0008.

The manager adds archive descriptors to the prepare response when a seed is
available. The connector stages those archives for the current controller and
omits their project files from the initial file transfer. Archive fields exist
only in the node's local, attempt-scoped runner plan, not the manager's
authoritative plan.

Controller startup fences interrupted attempts rather than replaying their local
plans. After interruption, the connector regenerates staging from the manager's
plan. Before the first successful
initialization, an incomplete `.cairn-initial-seed` is discarded and rebuilt; no
workload has been admitted at this point. After initialization, the existing disk
is authoritative and its completion marker bypasses extraction. Neither a new
commit nor a cache eviction overwrites an existing conversation's work.

Cache failure or an oversized archive falls back to complete file staging. A damaged
master cache is discarded and rebuilt from the currently authorized remote. Node
archive staging errors remove partial pins and request a complete file seed;
authorization failures remain failures. An unavailable archive catalogue never
invalidates node leases. Invalid or interrupted downloads never become cache hits.
Archive distribution checks
current agent project/node grants, backend, node admission and trusted native
people; run-scoped downloads also retain the existing attempt/provenance checks.

Run-scoped archives and project transfers resolve the immutable manager seed from
the current execution plan's `projectRoot`, including `workspace-<generation>`
directories. The source must remain inside that run's managed workspace and cannot
redirect through a symlink. Retained guest files remain authoritative on resume.

A manager restart can land on any step of a pin. Before `seed.json` exists,
preparation has not been checkpointed and starts over. After that the saved
workspace is valid with only its pin. An interrupted expansion is discarded and
repeated from the link. A tree published before its pin was removed is complete and
is used as is. The pin shares its bytes with the cached ZIP, so the complete file seed is
not an independent copy: if the disk damages them after preparation, a start that has
not reached its node fails with a checksum error instead of using them or a newer
commit. New conversations discard the damaged cache entry and clone again. A manager version older than pins cannot restore a conversation
prepared with one; its node files are unaffected, but do not roll back past this
change without expanding or expiring those environments. The same precaution
applies to pins larger than 2 GiB before rolling back to a manager enforcing
the previous 2 GiB limit, even if it understands pins.

An interrupted seed HTTP body returns a transport error before replacing host
staging. Its partial temporary tree is discarded and the previous tree is retained.
Source and receive failures log the attempt and closed status/transport fields;
receive diagnostics also count the bytes received. They contain no source paths,
URLs, tokens or file contents. This does not add automatic execution retries.

## Reproducible local measurements

Run the production archive/file-frame implementations through the isolated
backend launcher:

```sh
mkdir -p "$HOME/.cache/cairn-archive-measurement"
TMPDIR="$HOME/.cache/cairn-archive-measurement" pnpm test:backend \
  -p cairn-installation --lib measure_project_archive_transfer -- --ignored --nocapture
```

Workload: 4,096 files of 4 KiB repeated text plus 8 MiB pseudorandom bytes
(StdRng seed 42), 24 MiB total, three alternating old/new installations. The old
path receives existing JSON/base64 file frames with per-file `sync_all`; the new
path extracts ZIP and finishes with filesystem synchronization. Archive encoding
and frame encoding are timed separately. The command prints process CPU time,
encoded bytes, installation latency, cold/warm reads of both representations and
host load. Cold reads request eviction of only the synthetic file with
`POSIX_FADV_DONTNEED` after synchronization; this is advisory and does not control
other host or device caches. These local costs do not measure production network latency.

Manager preparation is measured separately, through the production preparation,
placement inspection and archive offer, with about 5,000 and 48,000 project entries:

```sh
mkdir -p "$HOME/.cache/cairn-archive-measurement"
TMPDIR="$HOME/.cache/cairn-archive-measurement" pnpm test:backend --release \
  -p cairn-installation --lib measure_native_manager_preparation -- --ignored --nocapture
```

It reports a miss, hits, four concurrent hits and an on-demand expansion with their
elapsed time, process CPU and bytes written. The Git remote is a local directory, so
the network part of the revision lookup is not included.

Cache retention is measured with two projects of the sizes that evicted each other
in production, 2,109 MB and 88 MB: A, B, A, a new revision of A, then B. One
command covers the manager, the other the staging path of a node:

```sh
mkdir -p "$HOME/.cache/cairn-archive-measurement"
TMPDIR="$HOME/.cache/cairn-archive-measurement" pnpm test:backend --release \
  -p cairn-installation --lib measure_project_archive_retention -- --ignored --nocapture
TMPDIR="$HOME/.cache/cairn-archive-measurement" pnpm test:backend --release \
  -p cairn-installation --lib measure_node_archive_retention -- --ignored --nocapture
```

Each run is one trial and needs about 15 GB of free disk. It reports hits, archive
bytes reused, elapsed time, process CPU, bytes written, peak memory and cache size.

Plan retrieval is measured over loopback HTTP through the production routes, with
four projects of 4,700 files:

```sh
mkdir -p "$HOME/.cache/cairn-archive-measurement"
TMPDIR="$HOME/.cache/cairn-archive-measurement" pnpm test:backend --release \
  -p cairn-installation --lib measure_plan_retrieval -- --ignored --nocapture
```

`CAIRN_PLAN_SAMPLES` (30) and `CAIRN_PLAN_FILES` (4,700) change its size. It reports
the plan and seed latency distribution, process CPU including Git, bytes written,
peak memory and response bytes for pinned, cached and superseded archives, a busy
host, a new disk and four conversations resuming at once. CPU and writes are omitted
for the busy host, whose load runs in the same process. The requests follow the
node's protocol without its staging. To compare with an earlier revision, copy
`nodes/plan_measurements.rs` and its `mod` line there.

Native nodes can also prepare [local disk bases](NATIVE-BASES.md) from verified
ZIPs to avoid expanding the same project for each new conversation.
