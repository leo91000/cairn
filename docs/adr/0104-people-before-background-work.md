# Serve people before background work on saturated nodes

Date: 2026-12-24.

This decision extends [ADR-0012](0012-shared-node-budgets.md) (execution slots)
and refines the order of candidate nodes in
[ADR-0073](0073-automatic-agent-placement.md). Exclusive
reservations ([ADR-0040](0040-exclusive-node-reservations.md)), account limits
and delegation limits are unchanged.

## Context

A conversation keeps its environment on one node. When background work fills that
node, a person who writes waits for a slot there even if another node is free. The
queue was ordered by the age of each conversation, without knowing who was waiting,
so a new conversation also waited behind the whole backlog. A single preparation at
a time could reserve a slot, so a person also waited for a background run to prepare
its workspace.

## Decision

### Who waits

A turn has priority when a person wrote its message, or wrote a message that waits
for this turn: queued behind it, or handed to it but not read before an interruption.
A paused queue does not count, except for an answer to a question, which passes the
pause. Cairn already records the writer in the transaction that accepts a message
([ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md)); the scheduler reads that
record and nothing the caller declares. The record covers the web, Android and the
public MCP that a person authorized. A message from a person whom a plugin
connection admits, such as a Discord user, keeps its `unknown` writer, because that
person is not a Cairn account. Cairn records separately, in the same transaction,
that the connection admitted its author. An edit or a withdrawal removes that record.

That second record trusts the plugin package. Cairn checks the author against the
connection's audience, but the package names that author, since a timer may also
accept messages that it polled. An installed package could therefore claim a person
where there is none. It gains an earlier start for work it can already submit, within
the message limits of its connection.

Delegated tasks, hook rules, schedules, agents, continuations after a wait,
compactions and messages without a record are background work. Recovering or resuming
a turn keeps its message, and therefore its class. The class decides scheduling only. It
grants no access.

### Order

People go first, then background work, each by the time its turn was first queued. A
turn that loses its slot before it starts, or that a restart or a failure interrupts,
keeps its place: the backlog does not overtake work under way. Messages that wait
together enter the queue in the order in which they were written. Turns queued in the
same millisecond can start in any order.

When less than five minutes remain before a deadline that ends a queued turn, that turn
goes first. The deadline is the one of its automatic retries, of the environment it
continues, or its time limit when it waits for another account after a quota failure.

A slot can be freed while a pass goes through the queue. Before a background turn takes
a slot, the pass checks again the people it already refused.

People prepare one after another. Background work leaves a slot to the person who
prepares and to each person who comes next, on every node where they may start.

### Slots kept for people

Background work leaves `max(1, slots / 8)` slots of each node free, and none on a node
with fewer than four slots. People can use every free slot. The reserve is part of
the owner's slots and never exceeds them. It lives in the same admission
transaction as the slot count, so concurrent admissions cannot both take it.

A turn that goes first because of its deadline may also use the reserve, without a
limit on how many do: refused, it would end without having run.

A new environment goes to a node with room outside its reserve when there is one, even
for a turn that may use the reserve, because an environment that already exists on a node
has nowhere else to go. An explicit choice of node still comes first.

### Background work is not starved

After waiting ten minutes, a background turn may take a reserved slot while background
work holds fewer than `max(1, slots / 4)` slots of that node. It also passes ahead of
people there, unless a background turn was the last to start on that node. The two
take turns, so that neither keeps a single slot from the other. Admission records the
class of the turn that takes a slot, since its conversation may wait again with a turn of
the other class. A turn that could start on
several nodes passes ahead only if the one it would take now owes it that turn.

Agents that run as processes of the host, as in development, have no reserve and no
record of who started last. There, overdue background work passes ahead of people only
with more than one place, under the same share.

### Preparation

One background run and one person's turn can prepare at the same time. When both could
need the same last slot of a node, the second waits for the first to reserve, as before.
A preparation that cannot use the reserve does not hold up a person's admission. If they
reserve first and only the reserve is left, that background turn returns to its place
and tries again after 30 seconds.

A background turn that goes before a person may find another background turn preparing.
It keeps the slot that it would take now, so the person waits for that preparation if
no other slot is free. Of several overdue turns, one per node does.

## Consequences

- While people occupy no more than the reserve, a message starts without waiting for
  a background turn to end. Beyond it, people wait for the next slot that any turn
  frees, first come first served. A long turn started by a person counts as such.
- Background work can still hold the reserve, and a person who writes then waits as
  beyond it. Turns close to their deadline and overdue turns within their guaranteed
  share may take it. Work that took a slot for a person also keeps it when no person
  waits for it any more, for example while its environment waits for a job and during the
  continuation that follows. Taking the slot back would interrupt that work.
- `list_nodes` counts reserved slots as available, since a conversation may answer a
  person. Its descriptions tell agents that background work normally cannot use them.
- A turn that gives up its slot to change accounts keeps its place, but its wait starts
  at the change. If it returns to the queue, it asks for a slot like any other. If an
  account is available at once, it takes a slot again without passing through the
  queue: the reserve still applies, but not the order.
- A node with fewer than four slots has no reserve. People pass its backlog, except
  for one overdue turn between two of theirs, but wait for a running turn to end. The
  owner bounds that wait by offering four slots.
- When the controller of a node refuses a turn that placement accepted, that turn tries
  again after 30 seconds, as before. On a node without a reserve, background work can
  take a slot that is freed meanwhile.
- A node saturated by background work alone runs one eighth fewer turns at eight
  slots, and one quarter fewer at four.
- The reserve covers slots. Memory or disk pressure, accounts and delegation limits
  can still delay a person. So can the project archive cache
  ([ADR-0103](0103-adaptive-project-archive-cache.md)): it packs one archive at a time, so
  a new environment whose archive is not cached waits for the one being packed, even for
  a background run of another project.
- Nothing is interrupted, moved or replayed. No setting and no database migration is
  added. The queue time is part of the execution payload; an execution without it
  uses its creation time, and an older version ignores it.

## Alternatives

- **Priority without a reserve**: people pass the backlog, but still wait for one of
  the running turns to end. That wait has no bound, since a turn can last for hours.
- **A reserve lent to background work**: a loan can only be recovered when the
  borrower ends, which gives the same unbounded wait to the first message after it.
- **Suspending background work to free a slot**: exclusive suspension exists only for
  virtual machines and with the owner's authorization. A paused process keeps its
  memory, and its provider connection can expire during the pause. Resuming then
  repeats or loses part of a paid turn.
- **Moving the environment to a free node**: it deletes the working files.
