# Pursue a goal over several turns

Date: 2026-12-25. The
[ADR-0089: Background jobs and live environment waits, addendum of 2026-12-25](0089-background-jobs-and-live-environment-waits.md#addendum-2026-12-25-containers-no-longer-keep-an-environment)
replaces "unless a job or container still runs in it" below: a running job or
the agent's `keep_environment` keeps the previous environment, running
containers alone do not.

## Context

An agent often ends its turn with useful work left, and a person has to write
"continue". Codex and Claude Code each have a `/goal` command, but they live in
one engine's process and session. They do not survive a switch of coding agent,
and their extra turns would bypass Cairn's queue, capacity and stop controls.

## Decision

A goal belongs to the Cairn conversation and works with every coding agent. A
person sets it with a message, written `/goal <objective>` in the apps. There is
at most one per conversation, stored in `conversation_goals`.

When a turn succeeds and the goal is still active, the transaction that settles
the turn also saves a wakeup that is due at once. Its ID starts with `goal:`. The
next turn is therefore scheduled like a wait: it survives a
restart, exists once, starts under normal capacity rules as background work and
gives way to a person's message. A periodic check repairs a missing continuation.

Once started, that turn follows the rules of a turn started by a message. It has
the agent's whole time limit, switches account at a usage limit, retries temporary
errors and recovers from its saved session. A wait continuation cannot do so, to
protect its single observation; a goal's turn has none. The previous environment
therefore closes first, unless a job or container still runs in it. The turn then
shares that environment and its deadline.

The agent ends the goal with the workspace tool `update_goal`, as `complete` or
`blocked`, with a reason and evidence. Cairn does not judge the evidence. Like a
blocked `report_outcome`, `blocked` takes effect when the turn ends, unless a
question or a person's message can still move the goal forward.

The goal does not continue while:

- the conversation is paused, or a person's message is waiting;
- a question is open, or a plan awaits approval;
- the agent scheduled its own wait, which resumes first;
- the last turn failed or was stopped. Stopping also pauses the goal.

After 50 automatic turns the goal stops as `limited`. Resuming it grants 50 more.

## Consequences

A goal can use much more quota than one message. The turn limit, the visible
goal bar and Stop bound that use. Only turns that Cairn starts for the goal count:
a turn that follows a message or the agent's own `wait_for` does not. There is no
token or cost budget.

The continuation text says it is neither a new instruction nor additional
authorization, so a goal does not widen what the agent may do.

The native goal commands of Codex and Claude Code are not used.
