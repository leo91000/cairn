> Status: Format and transport superseded by [ADR-0088](0088-native-directories-and-direct-vm-images.md). The storage migration for existing conversations and its expiration cause, the journal, its consolidation, and its billing were removed by [#913](https://github.com/leo91000/cairn/pull/913) (`64c824567`), and the node memory cache by [#914](https://github.com/leo91000/cairn/pull/914) (`f30a23879`). Retention, authorization, node-move, placement, and revocation rules remain applicable.

# Local conversation disks on their node, without S3

Date: November 12, 2026. Status: accepted by Léo.

This decision supersedes [ADR-0076](0076-direct-node-storage-transfers.md) and
[ADR-0009](0009-s3-backed-disks-required-on-every-node.md) (except the local
journal as the sole disk format), as well as preserving the environment across a
move ([ADR-0002](0002-conversation-movement-by-pause-and-resume.md)), disk
publication
([ADR-0008](0008-current-disk-publication-without-archives.md),
[ADR-0010](0010-shared-block-incarnations.md),
[ADR-0021](0021-final-publication-without-blocking-the-next-turn.md),
[ADR-0023](0023-periodic-journal-capture-without-guest-freeze.md),
[ADR-0027](0027-stopped-disk-publication-reader.md),
[ADR-0036](0036-compressed-immutable-disk-objects.md)), and disk conversion and
reuse across backends
([ADR-0054](0054-explicit-conversation-backend-migration.md),
[ADR-0082](0082-move-vm-disks-between-execution-backends.md)). The statuses of
partially affected ADRs indicate what remains applicable.

## Context

Since [ADR-0009](0009-s3-backed-disks-required-on-every-node.md), a conversation's
working disk has been a durable local journal whose generations are published to
S3. Resuming on another node, cache eviction, recovery after node loss, and
migrating between VM and native rely on these publications. This requires the
manager to have a bucket and its credentials, and Cairn to maintain a publication
pipeline, manifests, shared encrypted and compressed blocks, their garbage
collection, direct transfers, and their qualification. S3 is only used for working
disks: history, attachments, artifacts, and their public links are stored by the
manager without it. Léo judges that this complexity outweighs the benefit of a
lossless move.

## Decision

A conversation's workspace environment is purely local to its execution node. No
remote copy exists: losing or revoking a node causes the working files of the
conversations on it to be lost. Their history, attachments, and artifacts remain
preserved.

The disk keeps its format: the durable local journal
([ADR-0007](0007-demand-paged-disks-with-durable-local-journal.md),
[ADR-0011](0011-segmented-local-journal.md)), exposed over ublk to the VM or the
native controller. Previously, only acknowledging an S3 publication freed journal
segments. The node now consolidates each disk's journal itself, so that its size
remains bounded by the disk's size. No data from a disk is removed from its node
while the environment exists: resuming on the same node reopens the journal.
Stopping a retained VM keeps its disk on the node, and publication no longer
gates that stop. The manager no longer publishes, restores, or garbage-collects
any disk.

### Environment expiration

Moving to another node amounts to expiring the environment and starting an empty
environment on the destination, as after an inactivity expiration
([conversation retention](../CONVERSATION-RETENTION.md)). The conversation keeps
its history, attachments, and artifacts. The next session receives visible
history, and the agent is warned about the file loss and the expiration date. The
conversation history and this warning indicate the cause: inactivity, node move,
node revocation, or storage migration.

Regardless of the cause, including inactivity, expiration immediately removes
the conversation's old environment: the blocking cleanup state disappears,
including for environments already in it. Deletion of the old disk continues in
the background on its node and blocks neither messages nor a node move: the node
deletes it when reachable, and it is forgotten if revoked. A node deletes a
conversation's old disk before admitting its new environment. A new environment
is admitted only after confirmed stop of the conversation's previous execution,
or lease expiry if its node is unreachable. Deleting a conversation keeps the
behavior of [ADR-0041](0041-immediate-conversation-deletion.md), without deleting
any remote object; a disk left on a revoked node is forgotten.

A new environment keeps the conversation's recorded backend. For an
already-expired environment, which has no files left to lose, choosing the next
node or backend goes through the existing placement choices or
`migrate_chat_backend`, without a warning.

### Catch-up of old disks

The manager also looks for materialized disks left without a deletion request.
It processes at most one new disk per reachable node per pass, starting with the
largest recorded allocation. It does this in the background before the native
startup reserve and during placement before considering early expiration of an
idle environment.

The check and insertion into the deletion queue are atomic. The conversation and
its execution must be gone, or the checkpoint must explicitly designate another
node. A still-local placement, an unreleased attempt on the node, an in-progress
expiration, or an ambiguous disk identity forbid creating a new request. Resumption
remains local and old physical names remain the migration's responsibility. The
configured local controller may receive a request even when idle, with no
periodic heartbeat. On a revoked node, only the reference is forgotten, with no
physical space credit.

No extra grace period applies to already-detached files. The loss is permanent as
soon as deletion or the move is confirmed. The queue prevents disk reuse and keeps
the same request across disconnects. The manager logs the removed allocation after
acknowledgment. Only observed capacity counts toward physical gains on a native
node. This catch-up remains active when inactivity expiration is disabled.

If no destination is suitable, placement waits at most one retry interval (60
seconds) for a recent deletion, then the same amount for its measurement, before
expiring a conversation on another node. A failed deletion does not delay this
choice. Another ready destination remains usable immediately.

The cleanup button and both tools record the entire batch and its deletion
requests in a single transaction. Clients choose an identifier before sending. A
lost response only requires reading progress. For seven days, the same identifier
retrieves the same requests without adding new disks. An acknowledged deletion is
counted once per batch, even if the conversation created another disk. Refusals
and automatic retries are distinguished. The lookup window does not limit the
lifetime of the deletion queue.

### Confirmed node move

Before a node move, web and Android display, and public MCP and
`cairn_installation` return, a warning such as: "The working files of this
conversation will be lost. History, attachments, and artifacts are preserved."
Confirming this loss is a new, separate parameter, required by every operation
that changes the node of an existing environment: the `move_to_node` operation of
public MCP and `cairn_installation`, also used by web and Android, an agent's
workspace `move_to_node` tool, and `migrate_chat_backend`. The existing
`confirm: true` of `migrate_chat_backend` is no longer enough while the
environment still exists. A request without the new confirmation is refused with
this warning. `get_chat_backend_migration` remains a read-only preview that
presents it.

The destination and authorizations are checked before expiration, which is
irreversible. The move then interrupts the in-progress turn and closes open
questions. The first admission of the new environment is pinned to the
destination and waits for capacity on that node as long as it remains authorized
and unrevoked; if it ceases to be, automatic placement chooses the node. The
conversation is not pinned to that node. While this first admission is waiting, a
new explicit choice (node move, `migrate_chat_backend`, or placement choice)
replaces the forced destination, without a warning; a placement pinned to another
node is cleared by the node move. Except when the agent moves its own conversation
to another node, the conversation then waits for its next message; queued messages
start on the destination, and scheduled or conditional waits (`wait_for`),
including those of a mission, are preserved there and resume when due or when
their condition is met. An active mission that is not waiting resumes there
automatically.

An agent can also move its own conversation to another node, using its workspace
`move_to_node` tool or `cairn_installation`, provided it explicitly confirms the
loss of its files. Its turn stops, the environment expires, and the conversation
then resumes automatically on the destination in an empty environment, with the
expiration warning described above.

A node runs only one backend: switching a machine from VM to native, or vice
versa, enrolls a second node with its own storage ([operating native
nodes](../NATIVE-NODES.md)). Migrating a conversation between VM and native
execution is therefore a node move: same confirmation, same expiration, empty
environment on the destination backend. Its authorization and native authority
checks remain those of
[ADR-0054](0054-explicit-conversation-backend-migration.md) and
[ADR-0082](0082-move-vm-disks-between-execution-backends.md). Native mounting of a
VM-created disk and physical conversion of a natively created disk no longer have
any source to read; they are removed.

### Placement and revocation

Automatic placement ([ADR-0073](0073-automatic-agent-placement.md)) continues to
choose the node for a new environment when no destination is forced, but never
changes the node of an existing environment. Relocation due to lack of capacity
and automatic failover to another node after an outage are removed. A conversation
whose node is full, in maintenance, or offline waits for that node. A conversation
whose agent no longer has access to its environment's node remains stopped until
that access returns or a confirmed node move takes place.

Revoking a node expires the environments it contains; the environment of a
conversation whose node is simply lost expires when that node is revoked. On web,
Android, public MCP, and `cairn_installation`, revocation warns about the loss of
working files and requires the same separate confirmation; `revoke_node` refuses a
request that lacks it. The next turn of those conversations starts an empty
environment via automatic placement, except for a conversation pinned to that node
when revocation did not release placements (`releasePlacements`): it waits for
that choice to be removed or replaced.

## Existing conversations

At deployment, an idempotent migration expires, with the cause "storage migration",
every environment whose disk depends on an S3 publication or that sits on an
already-revoked node. No blocks are pulled back. The in-progress work of those
conversations is interrupted; their next message, or the resumption of an active
mission, starts an empty environment. An environment that was never published and
whose node is not revoked is already entirely local and remains usable. The
migration also cancels pending node moves, relocations, failovers, and backend
migrations, without replaying them or keeping their destination.

Cairn no longer deletes any remote object, including still-pending deletions:
after the upgrade, deleting a conversation no longer removes its old blocks from
the bucket. Automatically updated installations lose these working files on
upgrade, with no advance notice other than the release note, which asks users to
push commits and back up files to keep. Rolling back to an earlier version
requires a database backup made by the operator before the upgrade, which the
supervisor does not make, and the matching bucket; files only return in the state
of their last published generation. The upgrade deletes neither `storage-s3.json`,
nor `STORAGE_S3_*` environment values, nor Garage's configuration and data. New
installations no longer ship Garage; the already-installed supervisor does not
remove this service, which the operator stops and removes, along with the bucket
and its credentials, once no rollback is planned. As long as these values may
remain, agent and engine processes continue to exclude `AWS_*`, `STORAGE_S3_*`,
and `ARCHIVE_*`.

## Consequences

The manager no longer needs S3 or its credentials. S3 settings on web, Android,
public MCP, and `cairn_installation` disappear, along with the `STORAGE_S3_*`
variables, the installation's sync target and publication cache budget, and, for
nodes, the sync interval, sync lag delay, and own-cache budget. The capacity wait
prior to a node move (`waitSeconds`, its maximum, and its cancellation) also
disappears. What remains are each node's disk reserve and memory cache, the
installation's disconnect and stop timeouts, and the per-task storage limit.
On-demand reads from S3, remote block codec and encryption, published manifests,
the publication pipeline, direct transfers, shared blocks and their garbage
collection, own-cache eviction, restoration on another node, and their tests and
documentation are removed.

An environment's durability is now limited to its node's disk. Backing up the
machine remains the operator's responsibility. On a native node with growth
negotiation, admission counts physical capacity and the remaining promises of
active executions. It does not subtract a fixed reserve from the working volume.

When a priority node's volume runs short of space, the manager may expire an idle
environment earlier than the normal delay. It picks the oldest one on that node
if eligible environments can cover the shortfall. It waits for physical deletion
and a fresh measurement before expiring the next one or admitting the task that
depends on that space. If the priority node cannot free enough space, the manager
uses another ready node. It considers expiration on other nodes in priority order
only if none can start the task. An active conversation, or one with a resumption,
question, or pending message, stays protected. Expiration preserves history and
artifacts and wipes working files. A disabled expiration policy also disables this
expiration under pressure.

The per-task storage cap bills the active base, retained journals, and managed
`/tmp`. Only the transient internal consolidation copy is excluded. Its logical
volume is bounded by the replaced blocks, hence by the existing disk; it never
increases the working capacity granted to the agent. It remains fully counted in
the node budget and each new block admission honors its full current reserve. If
node space runs short, consolidation waits. A failed attempt cannot accumulate new
copies on each retry.

The new base is billed to the task as soon as the swap occurs. The transient
credit then applies only to the old files still waiting to be freed, up to the
limit of the replaced copy; it hides neither the new base, nor new writes, nor
`/tmp`. This same contract applies to VM and native environments.

Operating guides, code, and interfaces are updated by the changes that apply this
decision.
