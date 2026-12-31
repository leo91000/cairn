# Exploring `wait_for`

`wait_for` is the single durable wait tool: duration, date, CI completion, task
result, or service response. Cairn can perform the checks while the conversation
releases its execution, then resume the authorized work with a precise result.

## Available conditions

Cairn provides the time conditions `delay` and `at`, plus `job_finished` and
`task_finished`;
plugins granted to the agent add their own,
of type `<plugin>_<name>` (see [plugin conditions](PLUGINS.md#conditions)).
The bundled GitHub plugin adds three.

- `delay`: resume after 1 to 86,400 seconds.
- `at`: resume at an RFC 3339 date with an explicit timezone (`Z` or offset), at
  most 24 hours in the future. A past date returns a result immediately.
  Fractional seconds are rounded up to the next millisecond so a resume is never
  scheduled before the requested time.
- `job_finished`: resumes the conversation when a command launched with
  `start_job` and its descendants have stopped. Use the `jobId` returned at
  start. A non-zero exit code is still a result to inspect.
- `task_finished`: an authorized Cairn conversation (a task delegated by this
  conversation with `delegate_task`, or another authorized agent's conversation
  when the agent has installation access) is no longer working: its turn ended
  with no wakeup or queued messages to process, its first message was withdrawn
  before starting, or it is paused, stopped, or deleted. An unpaused conversation
  whose turn failed or was stopped and that still has messages to process remains
  waiting (ADR-0091). The result also reports its pause state and any error,
  including a preparation failure before its first turn; a deleted conversation
  hides the error. `outcomeStatus` carries the declared outcome (`blocked`, or
  `completed` to clear a block); a successful turn with no outcome but a pending
  question yields `needs_input`, and with no question the task is complete
  ([ADR-0099](adr/0099-implicit-completion.md)). A delegated task's report is
  then read with `task_status` (see [delegated tasks](adr/0059-delegated-tasks.md)).
- `github_workflow`: a GitHub Actions workflow identified by an authorized
  project, a run ID, and the full commit SHA finishes. The result includes its
  conclusion and attempt number. The GitHub account granted to the agent is used;
  its token stays inside the installation.
- `github_follow` observes selected changes to a pull request or issue. See [following linked GitHub items](#following-linked-github-items).
- `github_pr_checks`: a PR's required checks are observed on its exact head.
  Classic branch protections and active branch rulesets provide the requirements,
  including checks that have not yet posted a result. A failure or cancellation
  wakes immediately; success requires all required checks to be satisfied.
  Optional checks remain outside this condition.

## Keeping a command running between two turns

A command launched in the turn's shell stops with that turn, even if it uses
`sudo`, `setsid`, or `&`. To keep a build running while waiting, launch it with
`start_job` and then register `wait_for` with `job_finished`. If the build
depends on PostgreSQL, start the server inside that same job and arrange to stop
it at the end of the build.

The end of the turn preserves other jobs and their waits. If Cairn cannot confirm
that a process has stopped, it closes the environment for safety. Outcomes that
are still uncertain move to `unknown`. The diagnostic reports the process UID or,
if the system hides its identity, the UID of the account that launched the
command. Identify the service involved and explicitly stop it before the command
ends. Verify any files produced before restarting the work.

## Waiting for a duration or date

```json
{
  "conditions": [{ "type": "delay", "seconds": 300 }],
  "reason": "Recheck the deployment after five minutes"
}
```

```json
{
  "conditions": [{ "type": "at", "date": "2026-10-23T09:00:00+02:00" }],
  "reason": "Resume at nine o'clock"
}
```

The `conditions` input replaces the old `condition` field: a list of one
condition, or several grouped external conditions (see
[Waiting for multiple results](#waiting-for-multiple-results)).

Time conditions do not take `timeoutSeconds`. Reaching the time produces
`{ "state": "completed", "type": "time", "wakeAt": … }`, whereas an unresolved
external state at its deadline produces `state: timed_out`. External conditions
keep a mandatory `timeoutSeconds` from 1 to 86,400 seconds.

`sleep` is removed from the tool list and dispatcher. Waits it already
registered continue to work after restart. New time waits keep the historical
timer fields, without `condition`; an optional `timeCondition` field keeps the
canonical request to distinguish repeats from replacements between duration and
date. Older binaries ignore this field and resume at the same `wakeAt`; newer
ones also read older timers. The data compatibility epoch therefore remains
unchanged. Historical `chat.sleep` events remain readable on web and Android.

## Waiting for an external result

Example for a Cairn dependency:

```json
{
  "conditions": [{
    "type": "task_finished",
    "chatId": "11111111-1111-4111-8111-111111111111"
  }],
  "timeoutSeconds": 1800,
  "reason": "Resume after the delegated verification"
}
```

Example for a GitHub workflow; IDs are illustrative:

```json
{
  "conditions": [{
    "type": "github_workflow",
    "projectId": "22222222-2222-4222-8222-222222222222",
    "runId": 123456789,
    "headSha": "1111111111111111111111111111111111111111"
  }],
  "timeoutSeconds": 1800,
  "reason": "Check CI result for the pushed commit"
}
```

If the result is already available, the tool returns `deferred: false` and
`observation`. The agent inspects it and continues its turn. Otherwise it receives
`deferred: true` and a confirmed wakeup, then ends its turn. Cairn resumes the
same conversation, session, and environment after observing the result or when the
deadline expires, once the previous execution is released and as capacity allows.

Example for a PR's required checks:

```json
{
  "conditions": [{
    "type": "github_pr_checks",
    "projectId": "22222222-2222-4222-8222-222222222222",
    "prNumber": 193,
    "headSha": "1111111111111111111111111111111111111111"
  }],
  "timeoutSeconds": 1800,
  "reason": "Resume after required checks for the commit under review"
}
```

A new head produces `state: superseded`, with the current SHA. A closed or merged
PR produces `state: closed`, with its GitHub state. These observations stop the
wait on the old commit. Having no required checks produces
`conclusion: no_required_checks`; it does not prove that CI passed. A PR may have
many optional jobs, such as Cairn without checks enforced by branch protections.
Checking them remains necessary before a requested merge.

Results list at most 100 required checks, both present and missing combined, and
indicate truncation; counts and decisions use the full observed set. Failures
take priority in the details. GitHub conclusions `SUCCESS`, `NEUTRAL`, and
`SKIPPED` satisfy a required check. Missing, `EXPECTED`, and in-progress checks
keep the wait active. Mandatory workflow rules that are not status checks are not
supported: they yield an unavailability observation rather than an assumed pass.
A legacy status does not supply its application identity. If its name matches
multiple app requirements, its attribution is ambiguous: the condition also
reports unavailability and asks for direct verification of the PR.

A `failure`, `cancelled`, or `timed_out` conclusion is also a useful result: it
wakes the agent so it can diagnose the problem. Waiting only for success would
hide failures until the timeout expires.

## Following linked GitHub items

On web and Android, open GitHub in the conversation. Choose an authorized
project, a pull request or issue, and its number. Open the repository link
to inspect GitHub directly. The GitHub view in the Feed also looks up
conversations by repository and number. Both [management tools](MCP.md)
expose the same operations.

### How items become linked

- Agents with GitHub instructions and follow access are asked to call
  `cairn_workspace.link_github_item` when they file or take on an issue and
  immediately after creating, taking over or pushing to a PR, including
  through `gh`. The tool accepts `projectId`, `repository` (owner/name),
  `kind` (pull or issue) and `number` for the current conversation only.
  It never edits GitHub or starts a watch. Reading, reviewing or mentioning
  an item alone is no reason to link it.
- After a successful work turn, Cairn also checks for a matching open PR
  when the final Git comparison shows edits on a non-base branch.
  Uncommitted edits count only from a clean checkout with no HEAD movement.
  Otherwise the tip must record a local commit made during the turn.
  The GitHub account needs both follow and repository-scoped open PR reads.
  The manager compares the registered repository, a local branch fingerprint
  and the exact commit against up to 50 recently updated open PRs.
  It skips incomplete comparisons, truncated or partially unreadable lists,
  forks, ambiguous accounts or matches and detached checkouts. It never sends
  local branch names or commits to GitHub for discovery. This fallback checks
  up to eight changed projects, two at a time, with three seconds total.
  It can miss a PR on a busy repository, during an outage, near a deadline,
  or when the agent switches away from the branch. Use Link to add it.
- A registered `github_pr_checks` or `github_follow` condition also links
  the item when the agent has follow access. Removing a link suppresses
  automatic linking until someone explicitly adds it again. This choice
  belongs to the repository. If a project changes origin, the same number
  at the new origin is a different item.

Cairn includes up to 32 authorized references in the GitHub instructions
on subsequent turns, including resumes. Each gives the kind, repository
and number. Titles, comments, personal reminders and approvals stay out of
this context. Check the current state before acting. Model comparison trials
have no plugin access. A subsequent ordinary turn uses its own project and
plugin grants. Cairn never scans chat text, reviews or tool output for links.

### Reminders and agent waits

Linking or refreshing requests an asynchronous snapshot. An unknown state
or unavailable source is never evidence of success. Links show the last
observation time. Choose one or both kinds of follow-up.

- Personal reminders appear in your GitHub inbox. They follow the current
  head, collect selected changes by category until acknowledged, and keep
  other accounts' reminders and read marks separate. The installation checks
  subscribed items about once a minute, with up to 16 due items per pass and
  four simultaneous reads. A confirmed PR closure or merge stops reminders.
  Issue subscriptions can continue through closure to detect reopening.
- An agent wait is for an explicit mission on the last successful turn.
  The conversation must be idle and have no existing wait. After a Plan turn,
  complete a turn outside Plan mode before scheduling the agent. Compaction
  preserves that restriction. Personal reminders still work. The saved session,
  queue, Stop, pause, deadline and permission checks follow the ordinary
  continuation contract. The first matching observation can contain several
  results. A different head ends the original wait as `superseded`. PR closure
  or merge also ends the wait, even when unselected. A personal reminder
  does not start or replace a wait.

A failed PR refresh before dispatch withdraws the earlier evidence. The
`previouslyTriggered` categories describe historical activity only. They
never prove that a check is still green or a review still applies. A later
read of the same head can confirm a blocker again and supply fresh details.
Always verify the current state before acting.

Issues support `comments`, `closed` and `reopened`. Pull requests support
`comments`, `reviews`, `failures`, `success`, `conflicts`, `merged`, `closed`,
`approval_required` and `queue`. The [plugin](PLUGINS.md#github) describes
the observation windows and checks. To use `wait_for` directly, first send
`{"type":"github_follow","projectId":"22222222-2222-4222-8222-222222222222","kind":"pull","number":7}`
as the condition. Copy the returned `pluginResult.baseline` and `headSha`
into the condition and add the selected `events` for the next call. Within
a group, combine events for the same repository and number in one
`github_follow` condition so a single read determines the current head. Use
its check events when following that PR. A second `github_pr_checks` member
for the same target would mix observations and is rejected, including when
both members are checks and the projects are aliases of the same repository.

A registered condition shows a digest of its initial baseline. Cairn keeps
the full cursor privately until the deadline or conversation deletion, whichever
comes first. Immediate results discard the private cursor. Use the result of a fresh
snapshot to start another watch. A shared refresh can settle a pending
mission when it confirms a selected transition before the deadline. The
agent still needs the original grants and the normal admission checks.
A checks-only observation can withdraw a stale link summary and request a
separate refresh under the follow grant.

The integration makes read-only GitHub requests. It never posts a comment,
opens a PR or merges. After any uncertain external write, reconcile against
the repository before retrying. Check for an existing PR by repository and
head branch, or a comment by author and its stable operation marker. If
uncertain, stop and report that ambiguity. Re-read the exact head, approvals,
checks and repository policy before any authorized merge. Use a head-pinned
merge operation and stop if the commit changed. Local checks required by
the repository still apply even when GitHub has no required checks.

## Waiting for multiple results

There is no functional cap on the number of conditions. Groups remain flat and
each condition must be distinct after normalization. Request size, memory, and
processing time remain physical constraints; results are not truncated for the
agent.

Registration checks at most four plugin conditions in parallel, then returns.
The rest are registered immediately as pending and checked by the durable
observer: at most 16 distinct targets per pass, four in parallel, with
deduplication and re-verification of authorizations. A large group can therefore
return `deferred: true` even if remote results are already available but not yet
observed. The group timeout remains global. On web and Android, the summary shows
the number of results received and the deadline. Expand the card to view ten
conditions per page. When paused and in history, the gauge groups results by state
beyond ten conditions.

With several different conditions, `mode` selects when to resume:

- `all`: when every condition has a result;
- `any`: as soon as the first result is observed.

Groups accept `task_finished`, `job_finished`, and granted plugin conditions.
Mode `any` also accepts time conditions. Each member retains its own access
checks: delegated tasks remain restricted to their requesting conversation,
without requiring installation access. Already-recorded results are re-checked on
wakeup if permissions or the project's origin changed.
When the target conversation becomes ready before the deadline, Cairn records the
result in every matching wait. The result remains available if the target resumes
work before the waiting conversation resumes. The last turn may be finished while
a wakeup or message remains pending. A paused delegated task keeps the state
observed when it was paused.

```json
{
  "conditions": [
    { "type": "task_finished", "chatId": "11111111-1111-4111-8111-111111111111" },
    { "type": "task_finished", "chatId": "33333333-3333-4333-8333-333333333333" },
    {
      "type": "github_pr_checks",
      "projectId": "22222222-2222-4222-8222-222222222222",
      "prNumber": 193,
      "headSha": "1111111111111111111111111111111111111111"
    }
  ],
  "mode": "all",
  "timeoutSeconds": 3600,
  "reason": "Merge once docs, migration, and CI are finished"
}
```

A result is not a success: a failure, cancellation, or unavailability counts as a
result. `all` therefore waits for all conditions, even after a failure, and the
agent then inspects each result. `timeoutSeconds` is the group's deadline, not the
deadline of the waited tasks: on expiration, the agent resumes with the results
already received and the tasks continue.

The group observation keeps the results available when Cairn records its
resolution. The other members have a `null` result. Abbreviated example of an
`any` group resumed on the first result:

```json
{
  "state": "completed",
  "type": "group",
  "mode": "any",
  "members": [
    {
      "condition": { "type": "task_finished", "chatId": "11111111-1111-4111-8111-111111111111" },
      "result": { "state": "completed", "type": "task_finished", "status": "failed" }
    },
    {
      "condition": { "type": "task_finished", "chatId": "33333333-3333-4333-8333-333333333333" },
      "result": null
    }
  ]
}
```

Each plugin condition in the group is observed, deduplicated, and scheduled
separately. Results are recorded on the wakeup incrementally (`members`). The
active card shows the remaining task or an issue. Details give the resume mode,
reason, and results. A background job shows its name if available. GitHub links
open the tracked PR or Actions run. Once the conversation resumes, the list
collapses behind the segmented gauge described in ADR-0060. The group receives its
result and a `wait_ready` event as soon as it can resume. Cycle detection walks
all accessible executions with no cap on their count.

A single condition keeps the exact previous record format. A group is stored as
`condition: { type: "group", mode, conditions }` with an additional `members`
array. The previous version reads it as an unsupported condition and resumes the
agent with an `unavailable` observation, without losing or misinterpreting the
wait: the data compatibility epoch remains unchanged.
See [the decision](adr/0060-grouped-wait-conditions.md).

## Gain compared to a polling loop

For an illustrative 20-minute wait:

| Approach | LLM work during the wait | Source checks | Conversation resources |
| --- | --- | --- | --- |
| Status command every 60 seconds | About 20 inference resumes to decide to keep waiting | About 20 calls | Execution stays active if the process waits inside the VM |
| `wait_for` with `delay: 60`, then check | About 20 continuations and checks | About 20 calls | Released between continuations |
| `wait_for` with external condition | One registration, then one continuation with the result | Performed by Cairn; about 40 checks on a 30-second cadence | Released during the wait |

These counts illustrate the mechanism; they do not measure tokens or cost. The
main gain is removing inference and the VM from the wait loop. The requests
needed to observe the service still exist.

A Cairn dependency is checked by the existing scheduler, normally every second.
Plugin conditions are checked by a separate observer, normally every 30 seconds.
Actual resume time also depends on releasing the previous execution, accounts, and
node capacity.

The single-slot worker test verifies that the conversation finishes, lets its
dependency run, and then resumes the same session before its fallback timer. It
uses the native fixture transport; VM retention and eviction follow the existing
policy for durable wakeups.

## Possibilities and preconditions

| Case | What it would enable | Status and work needed |
| --- | --- | --- |
| Cairn execution finished | Chain a task after a dependency and free a slot for it | Available, with installation access, including for other agents' executions |
| GitHub workflow finished | Resume to analyze a pass, failure logs, or cancellation | Available, with project, run ID, and exact commit |
| Required checks of a PR | Resume when the commit's required checks pass or on a first failure | Available; requirements from classic protections and active rulesets, missing checks included |
| New commit on a PR | Abandon a stale wait and check the new commit | Available for `github_pr_checks`, with an explicit `superseded` result |
| Human GitHub review | Resume after a review decision on the expected commit | Use `github_follow` for current-head opinions and revoked decisions. Confirm merge eligibility separately |
| Independent agent review | Resume after the review ends and read findings | Add a durable subagent completion source and its access delegation; native collaboration tools are not Cairn runs |
| Multiple dependencies | Wait for an entire group or the first useful response | Available with `mode: all` / `any`, multiple external conditions; failures count as results |
| Task chain | Build, verify, then publish in separate executions | Simple dependencies are available; cycles are rejected, with no length cap |
| User response | Suspend the conversation until a reply, without keeping its VM active | Extend existing durable questions and preserve their state at end of turn |
| Explicit approval | Resume when a prepared action is authorized | Link the answer to the exact action and version; the wakeup must carry the verified decision |
| Build or long command | Wait for a job that continues independently of the turn | First create managed jobs with IDs, result, and cancellation; they keep their own resources |
| Deployment finished | Check the expected environment and version then continue | Add a deployment status source, linked to the commit and environment |
| Service ready | Resume after a service or version is available | Add a fixed-endpoint adapter, with auth and defined availability criteria |
| Import/export finished | Chain after work run by an external service | Add a job adapter with durable identity and result |
| Artifact available | Resume after publishing or processing a file | Observe a managed artifact or the job producing it, with its permissions |
| Plugin or connector message | Inspect a received event, for example in a chat integration | Requires an installed and authorized source, an identified event, and a policy on received data |
| Credential reconnected | Continue after owner intervention | The account queue already covers part of this case; a dedicated wait must not grant new rights |
| Capacity or node available | Resume when work can be admitted | Admission and placement already handle this; an observation does not replace a reservation |
| Date or retry after delay | Continue after a given time or service delay | `wait_for` offers `delay` and `at`. Clock schedules serve recurring work |
| Local process or file produced in the current VM | Wait for a local command without interrupting its work | Use native waiting; a wait that frees the VM requires a job with its own execution |

This matrix separates delivered capabilities from extensions to design. A
condition observes a state. Subsequent actions stay within the scope of the
initial request and current permissions.

## Resume contract

- One wakeup per conversation. An identical repeat keeps the deadline. Another
  request replaces the previous one, including between duration, date, and result.
- The timeout is mandatory for an external condition or group, between 1 second
  and 24 hours, and forbidden for time conditions. In a conditional wait,
  `wakeAt` represents the fallback deadline, not the minimum resume time. An
  available result may trigger an earlier resume.
- Results report `completed`, `timed_out`, `unavailable`, `superseded`, or
  `closed`. A resume delivers an observation and asks the agent to verify the
  current state before acting.
- A new message (or a queued message promoted to steer the turn), a stop, a
  cancellation, a deletion, a terminal failure, or a manual run retry invalidates
  its old wakeup. A message queued by a person during the turn (last written or
  edited by them) also replaces it at the end of the turn; rule and agent messages
  otherwise wait for resume. The queue then starts in order, and the first entry
  launched (possibly an older rule message) informs the agent of the canceled wait
  so it can reschedule it; a retry after a launch canceled before admission no
  longer carries that note
  ([ADR-0065](adr/0065-durable-conversation-wakeups.md)). Pausing the queue keeps
  the request and its deadline.
- Registration captures its initial checks and the message revision in a short
  transaction with no network requests. It revalidates the grant after a GitHub
  read and also checks messages already delivered during that read. The callback
  cannot restore a canceled or replaced wait.
- Launch revalidates the wakeup, permissions, and observation inside its
  transaction. The result never becomes a fake user message.
- Waits restart from persisted data. Expiration remains usable if the external
  source is temporarily unreachable.

### Turn that does not end

Cairn resumes automatically only after the proven end of the turn that scheduled
the wait (`succeeded` run). If that turn remains `running` after the result or
deadline arrives, the conversation's `waitResume` reports it. Results available
during the turn include managed job receipts. After registering a plugin
condition, Cairn waits for the turn to end before checking it again. Its deadline
can therefore make the wait ready before its result.

The state stays `waiting_for_turn` as long as the turn progressed within the last
10 minutes (60 minutes after the engine announced it is waiting on its own
background tasks), a tool remains open or its arguments are still arriving, a
managed job from the run is still running, or the turn holds a claimed input (only
Stop applies then), and then moves to `blocked`. Stopping the turn would also
stop that job, so resume is not offered while it is running. Pausing the
conversation holds a requested resume (`stopping`) until unpaused. A turn that
Cairn itself suspends (exclusive reservation, node updating or awaited, process
freeze by storage protection) is never declared `blocked`. The silence timer
restarts when Cairn lifts the suspension. An open tool or subagent and Cairn's
turn finalization have no limit: only Stop interrupts them, and it cancels the
wait. Cairn records the stopped turn's end with status `cancelled`, including if
the stop completes after a restart. Hooks observe this end. A plugin relay that
forwarded the message waits for the resume turn's reply. New adapter output, even
a message that looks final, refreshes the silence timer without proving the turn
ended. Identified replays, heartbeats, and status logs do not refresh the timer.
Cairn also accounts for turn markers, retries, engine-reported limits, and the
worker progress clock. If worker tracking is incomplete, Cairn stores the last
state of each turn item with the wait. Reading the conversation consults this
state updated on every event. A truncated thought counts as progress only if its
size grows. Each transition to `blocked`, once per quiet period, is announced by
a status event and a trace containing only IDs and durations. Cairn keeps the
wait if secret redaction prevents it from verifying the end of a turn tool. A
retry after an account change starts with its own activity clock.

Resume remains explicit: `resume_chat_wait` (web, Android, public MCP, and
`cairn_installation`, scope `run`) stops this turn with ordinary Stop and its
fencing, without pausing the conversation or canceling the wait. Once the stop is
confirmed, the conversation resumes with the stored result, the same session, and
the same workspace; the resume text asks the agent to check the effects of its
last actions rather than replay them. Queued messages wait for resume. If a new
message replaces the wait during the stop, already-queued messages keep their
place. The request is refused for a changed wakeup or a still-active turn;
repeating it while stopping does nothing, and after resume the old wakeup is
refused. If the stopped turn held an already-claimed input, stopping follows the
ordinary Stop rule. Stop, a new message, or a manual run retry keep their meaning
and cancel the wait. If Cairn removes the environment before the turn's confirmed
end or before the requested resume starts, `environment_lost` reports the loss of
the session and workspace. The wait and recorded results are preserved. After
revoking an unreachable node, Cairn waits for its lease to end and keeps the
result if starting the resume remains uncertain. The card displays the job outcome
and the full receipt remains associated with the run. A receipt recorded after the
deadline remains viewable while the wait observation keeps its state as of the
deadline. A new message starts a new environment. When reading the wait and its
history, Cairn checks current access to each recorded result. For a plugin, the
check covers the instances authorized to produce that result and the observed
project origin. If these permissions change, the stream refreshes the history shown
by web and Android, including after reconnecting at the same cursor. Cairn loads
the observation authorized for the agent at launch. Run metadata keeps the resume
reason. An access change during preparation blocks the plan before it is sent.

Temporary plugin errors keep the wait active until the next check or fallback
deadline. A project origin change, mismatched workflow identity, or removal of the
instance granted to the agent produces an unavailability observation. Reducing the
agent's permissions blocks preparation of its resume.

## Observing GitHub and preparing future sources

The GitHub plugin uses the account granted to the agent. Identical observers share
one check per agent, permissions, and project origin. Each batch contains at most
16 targets and four concurrent observations, each in a Luau worker. The scheduler
checks waits every 30 seconds, unless the plugin requests a longer delay. A
workflow or issue requires one call. Required checks for a PR normally take
four calls, at most ten with pagination. A PR follow adds one final metadata
read, for five calls normally and up to eleven with pagination. One observation
is bounded to 40 seconds.

A [GitHub webhook](https://docs.github.com/en/webhooks/webhook-events-and-payloads)
configured in repository rules may advance the next observation of the matching
workflow or checks. Cairn always verifies the project, grant, SHA, and GitHub
state with the usual authorized read before resolving the wait.

The [MCP Tasks](https://modelcontextprotocol.io/specification/2025-11-25/basic/utilities/tasks)
specification 2025-11-25, still experimental, describes durable IDs, deferred
results, and cancellation. They could serve managed jobs and their
interoperability. The conversation wakeup remains a responsibility of the Cairn
scheduler. The delivered conditions use the ordinary MCP tool protocol.

Dependency groups are available. Other sources may follow observed uses, with a
stable ID, authorized read, explicit result, and timeout. The Feed now
distinguishes a deferred conversation in its "Waiting" section ("Scheduled resume"
on Android), with a single card per wait in the conversation. The wait only
begins at the end of the turn: its card therefore follows what the agent did after
the call, and its reason is capped at three lines, expandable. Notifications must
still distinguish it from completed work.

## Schedules

A Clock schedule opens an ordinary conversation. The agent can use `wait_for` and
ask a question just as in other conversations. The overlap condition offered at
creation keeps the next slot free as long as a conversation from that rule is
working or waiting for a wakeup.

Disabling the rule prevents its future launches. The wakeup remains attached to
its conversation. Pausing the conversation holds its resume, and stopping cancels
its wait.
