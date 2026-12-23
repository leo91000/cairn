> Status: Clarified by [ADR-0099](0099-implicit-completion.md) for outcomes: the end of a turn counts as completion, `completed` is only used to lift a blockage from the same turn, and `needs_input` returns only as a derived state of a delegated task awaiting an answer.

# Schedules are hook rules triggered by the Clock

Date: 2026-11-08.

Status: accepted, implemented. Clarifies
[ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md) and
[ADR-0074](0074-common-agent-question-tool.md), and replaces missions and their
runs.

## Context

Cairn had two ways to put an agent to work: the conversation and the mission. Both
already rested on the `runs` table: a conversation's run carried a pseudo-task
built from a mission's settings. A mission added a brief, a cron, and unattended
execution: the run did not ask questions and did not receive follow-ups, except by
converting it to a conversation (`convert_run_to_chat`).

This duality exacted a price across the codebase. Durable waits existed in two
variants (`MISSION-WAITS.md`,
[ADR-0065](0065-durable-conversation-wakeups.md)). Native authority, execution
mode migration, node moves, and resumption each handled both cases (about 25
checks of `trigger` against `"chat"` in `crates/installation`). Web, Android,
public MCP, and `cairn_installation` each had their own mission screens and tools.
Part of what missions carried had already migrated to conversations anyway:
delegation goes through delegated tasks
([ADR-0059](0059-delegated-tasks.md)), and hook rules start conversations, never
missions ([ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md)).

Two needs specific to missions remained: having an agent work at a fixed time, and
administering it as a durable object, with its author, history, and pause.
ADR-0075 already gives hook rules a creator whose authority is re-verified on
every action, blocks (disabled, emergency pause, exhausted budget, lost access,
membership ended), a trigger history, versions, duplication, and a no-code editor.
Only a time-based trigger was missing.

## Decision

**The conversation is the sole unit of agent work.** The mission disappears.

### The Clock and schedules

- Cairn emits a **Clock** hook, parameterized by the rule that listens to it: a
  five-field cron or a single date, in an IANA timezone. Its payload carries the
  scheduled time and the emission time. The Clock joins the Cairn hooks of
  ADR-0075, but is tied to no key or conversation and requires no agent
  permission: the rule still names an execution agent, which its creator must be
  allowed to use.
- A **schedule** is an ordinary hook rule that listens to the Clock and starts an
  agent with a brief. It is not a separate entity: it has the creator, authority,
  blocks, history, versions, duplication, and budget of any rule. The UI calls it
  "Schedule".
- The quick editor opens **a new conversation** on each trigger, with no shared
  session or workspace with the previous one. The full editor can use keyed start
  from [ADR-0095](0095-start-or-steer-by-key-with-deduplication.md) to split work
  across distinct conversations and resume each one after a change to its data.
- That conversation is **ordinary**: the agent can ask questions, and a person can
  answer, steer, or continue it. It records the schedule as its origin.
- A one-shot mission has no equivalent left: an immediate launch is a chat, and a
  deferred launch is a single-date schedule.
- **Catch-up**: after an outage, missed slots produce a single trigger, with the
  scheduled time in its payload; the next slot is computed from now.
- Before automatic admission, the installation confirms with Beacon that the
  creator is still part of the installation. If Beacon is unavailable, the slot
  waits for that confirmation. When a member uses "Run now", the installation also
  checks their current membership.
- Recurring schedules from migration keep a cap compatible with the cadence of
  their old cron.
- **Overlap**: a new Cairn predicate, "a conversation started by this rule is
  working", is true while a turn is queued, running, or waiting for a wakeup. An
  unanswered question does not count, so a forgotten question cannot block the
  schedule indefinitely. Context compaction alone leaves the slot available. The
  quick editor uses it to skip the trigger and checks the condition inside the
  transaction that admits that launch. The full editor allows removing the
  condition.
- **Quick editor**: "Schedule an agent" asks for the agent, project, brief, cron
  or date, and timezone, then creates an ordinary rule, like a Cairn-provided rule
  template, whose execution agent is the started agent. It is then edited in the
  full editor. "Run now" triggers it without waiting for the Clock.

### What disappears with missions

- `worktree=false`: a conversation always works on an isolated copy of the
  project.
- Explicit skill selection: an agent always receives all of its skills.
- Tags.
- `run_task` and missions launched by missions: an agent starts immediate work
  through delegation ([ADR-0059](0059-delegated-tasks.md)), with its limits, or,
  if it has installation access, through the conversation tools of
  `cairn_installation`, as today.
- The "mission requester" and converting a run into a conversation.

An agent with installation access manages schedules like any rule: only on behalf
of one person, in a conversation that meets the provenance conditions of ADR-0075,
never from a scheduled, delegated, or rule-started conversation.

### Outcomes and "For you"

- `report_outcome` keeps `completed` and `blocked`. `needs_input` disappears: the
  agent asks a question instead. As ADR-0074 provides for `needs_input`, a
  `blocked` outcome keeps pending questionnaires; `completed` withdraws them.
- The `blocked` outcome surfaces any conversation in "For you".
- A conversation started by a rule (including a schedule) appears there only when
  it needs someone: a question, a failure, or a `blocked` outcome. An unread turn
  is not enough: otherwise a daily schedule would add one row per day. As soon as
  a person writes in it, it follows the rules of other conversations.
- Setting aside becomes "snooze until" and applies to any conversation; "dismiss"
  becomes "mark read". An ordinary read acknowledgment keeps an upcoming reminder.
  The "mark read" command on a reminder targets the displayed due time.

### Migration

Everything is migrated; only a conversation reader remains.

- A mission becomes a rule on the Clock, whose creator is the mission's author. A
  mission whose author was removed becomes a "Membership ended" rule, which must
  be duplicated; a mission suspended because its author lost access to the agent
  becomes a "Lost access" rule. A disabled or archived mission becomes a disabled
  rule.
- The native authority recorded on the mission becomes that of the migrated
  version. A mission without recorded native authority cannot reach a native agent
  until its creator re-saves the rule.
- Automatic launches preserve the chain depth of missions written by an agent. A
  direct save by the creator establishes a fresh start for the schedule.
- Each run becomes a conversation whose origin is that rule, with its timeline,
  deliverables, and outcome. The rule's history also opens the conversations
  created by the old mission. Missions that used `worktree=false` or an explicit
  skill list lose them. When resuming a stopped mission depended on the shared
  project, the next message opens a session in an isolated copy using the history.

### Delivery order

Missions are frozen and then replaced. The Clock, quick editor, migration, and
removal of missions (web, Android, public MCP, `cairn_installation`) come after
the rule model, engine, and UI of ADR-0075.

## Rejected alternatives

- **A separate "Schedule" entity**, shippable without waiting for the rule engine:
  it would have duplicated the creator's authority, history, versions, and pause
  that rules already provide, and would have had to be converted later.
- **Continuing the same thread on each trigger**: context grows endlessly, a
  failure pauses the thread, and trigger-by-trigger history is lost.
- **Keeping unattended missions**: that is the cause of run-to-conversation
  conversions and of `needs_input`, which duplicates asking a question.
- **Launching conversations in parallel while the previous one is still working**:
  a frequent schedule would pile up concurrent work on the same topic.

## Consequences

Schedules rest on the rule engine of ADR-0075. A conversation started by a rule,
including a schedule, does not create a schedule. Glossary entries that depended
on missions or skill selection are removed or reworded, notably "Mission
requester", "Outcome set-aside", "Task author", "Per-task storage limit",
"Conversation execution mode migration", and "Skill".
