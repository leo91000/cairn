> Statut : les approbations de bots de plugins disparaissent avec la délégation externe ([ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md)) ; la couverture des droits d’un agent délégué compare désormais les contributions et les ressources accordées, pas seulement les instances, revérifiée à chaque action ; l’accès à l’agent de la conversation demandeuse suffit pour poursuivre ou orienter la tâche ou répondre à ses questions, tant que cette conversation existe ; supprimer la tâche exige l’accès à son propre agent.

# Delegated tasks across coding agents and models

Date: 2026-10-23.

## Context

An agent sometimes wants a second model on part of its work: an independent
review by another vendor, a test sweep on a cheaper model, research in parallel.
Native subagents stay inside one coding agent and one vendor. The installation
access tool can already create a conversation on any coding agent and wait for
its run, but it delegates the whole management catalogue, records no link
between the two conversations and leaves the requester to stitch five calls
together.

## Decision

`access.delegation` is an opt-in agent power, edited with installation management
in Elevated rights and reviewed like it. It gives a conversation turn three
`cairn_workspace` tools, without installation management:

- `delegate_task` creates an ordinary conversation, records
  `requestedBy { runId, chatId, requestId }` on it and queues the task as its
  first message on the chosen coding agent, model and reasoning (defaulting to
  the requester's current coding agent, model, reasoning and Codex speed when
  delegating as the same agent, or the chosen agent's defaults when targeting
  another agent). The engine is validated when the task is delegated, so a bad
  choice fails the call.
- `task_status` reads the requester's tasks: state, outcome, pending questions
  and the final report (bounded; the conversation keeps the whole reply).
- `task_cancel` stops a task as Stop does.

`wait_for` gains the native `task_finished { chatId }` condition. Like
`run_finished`, it is polled without the LLM. It completes once the task is idle,
not merely when its turn ends, or once it is paused or deleted.
Before its first run, a task with queued input shows as queued. Withdrawing that
input leaves an empty idle task: it completes the wait and releases its active
slot, and both clients show it as stopped.
Task status and wait observations include the paused state and any preparation
or execution error, so a failed start does not look like an empty successful
report. Deleted tasks no longer expose these errors.

Delegated work never widens access. A task runs as the requesting agent, or as
another agent whose access the requester's current access covers (`covers`, the
rule that already guards queued work), with an additional ceiling on execution
nodes, plugin instances and exclusive node reservations at creation. Thereafter
each ordinary conversation uses its own agent's current grants; native work also
retains the parent's revocable host authority. Native administrator admission
reviews are part of that ceiling: a reviewed target cannot grant an unreviewed
requester administrator access, and removing the requester's review revokes its
delegated children's admission on that node. Turning delegation off is a reduction:
live grants fail and queued work stops as for other powers. Each conversation can delegate whenever its own agent has the power. Cairn
checks every parent edge through the root, including live plugin resources and
node grants. A missing or cyclic requester chain fails authorization. The
requester's run remains the native-policy origin of what it creates.

There is no depth cap. Only the direct requester can use task status, cancellation
and task waits for a child. Stop and task_cancel stop active descendants across
the branch, including descendants of completed intermediates. Each delegated
turn retains its reporting instructions and can use native subagents.

The root sets maxConcurrentTasks on its first delegation (1–32, default 5).
Its own execution is outside the budget. The worker serializes fresh and retained
provider admissions across the tree. A parked wait releases a slot while the
task still counts as unfinished. A delegated caller may queue a successor for its
own slot and then park. Siblings and their descendants share the same budget.
Existing trees default to five. A root KV entry holds the budget, and each new
child retains a digest of its original task. Repeating an ancestor's task after
case and whitespace normalization is refused, while retries with the same
requestId return the existing child. This catches literal loops, not paraphrases.
Deleting a requester stops the branch and cuts the direct links so a new,
independently authorized turn can continue on each surviving agent. A former
task retains its native provenance and remains ineligible to write rules.
Earlier versions left links to deleted requesters. For these legacy tasks
without a fingerprint, the missing requester ends the authority chain.
A missing link on a fingerprinted task is an error. The records are purged
with their conversations.
Native lineage records `nativeParentAccess: "delegation"` for these parent edges;
management-created and historical edges still require installation access.
The destination and those installation edges count toward the 16-scope limit.
Delegated edges neither consume nor reset that limit. Directing a task with
a management message costs an installation scope even if the task retains
its original parent. A backend migration by that parent records an installation
edge. A VM with unknown native authority still retains its structural parent.
All edges participate in cycle detection. Admission and renewal check the saved
and current parent permissions, caller authority and node ceiling.

Saved plugin bot approvals that predate `access.delegation` read its absence as
`false`. They remain authorized with delegation off; enabling the power still
suspends them until the owner approves the changed access.

The requester's history records a `chat.delegated` event where the task started.
Clients show these as the existing subagent team card, followed through the
delegated conversation for its live state; opening a task opens its conversation.
The delegated conversation names its requester (`requester { chatId, title }`,
while that conversation still exists) in the Fil and in its header. Public MCP and
`cairn_installation` list the same lineage with conversations.

Each task gets its own workspace. By default Cairn uses the selected project's
normal source. For work that exists locally, the requester can select
`workspace: {type: "parent_project", includeUntracked?: [...]}`.
Cairn captures the authorized project from the active parent checkout and seeds
the child from that private snapshot. The child's checkout uses its own Git
metadata and filesystem, and its changes stay with the child. See the [tool
contract and limits](../MCP.md#agents-inside-a-vm).

## Consequences

Owners decide per agent whether it may start conversations on other models. Each
task is a normal conversation: a person can open it, answer its questions,
continue it or delete it. Requesters state self-contained tasks and select a
source the child can read. Agents that need a person's answer route it through the
person: requesters cannot answer their tasks' questions yet.
