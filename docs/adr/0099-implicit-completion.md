# The end of a turn counts as completion; only blockage is reported

Decision of December 19, 2026.

## Context

Every turn had to end with `report_outcome` with `completed` or `blocked`. The
`completed` outcome added a "Task completed" badge under a reply that already
said the work was done, and cost a tool call on every turn. It was not used for
any sorting: "For you" already treats a successful turn with no scheduled
resumption as complete
([ADR-0094](0094-programmations-as-clock-hook-rules.md)). Execution failure was
never reported by the agent either: Cairn derives it from the run state
(`failed`, `interrupted`, or failed preparation).

The `blocked` outcome remains useful: it surfaces a rule-started or delegated
conversation in "For you", and it tells the requesting agent that its task is
stuck.

## Decision

- A turn that ends without a `blocked` outcome counts as completion. Agents no
  longer report finished work; they call `report_outcome` only when work is
  blocked.
- `report_outcome` still accepts `completed`, to lift a `blocked` reported earlier
  in the same turn. This explicit outcome still withdraws pending questionnaires.
- A turn that ends with no outcome and no scheduled wait withdraws questionnaires
  asked before it started, just as the mandatory `completed` did; those asked
  during the turn itself remain pending. The start is when the turn launched,
  whether from a message or resumption of a wait, not the time a queued message
  was sent. A plan turn, which cannot report a blockage, keeps everything. A
  retried turn keeps its start time, and a blockage reported before the retry
  continues to protect those questionnaires.
- A delegated task finished with no outcome but with a pending question appears
  to the requesting agent as `needs_input`, not as completed.
- The web and Android apps no longer display a `completed` outcome under the
  reply. A blocked outcome keeps its visible reason and collapsible evidence.
- Already-recorded `completed` outcomes remain readable via the tools and API;
  only their presentation disappears.

## Consequences

- Evidence of finished work appears in the agent's reply rather than in a
  separate panel.
- An agent that ends its turn waiting for the answer to a question also reports
  `blocked`, so that the requesting agent of a delegated task sees it as
  blocked. It withdraws a question from the turn that became unnecessary using
  `withdraw_question`.
- An agent that forgets to report a blockage leaves a conversation treated as
  completed: the prompt instruction and the tool description therefore emphasize
  blockage, notably when an authorized push, CI run, or release did not succeed.
