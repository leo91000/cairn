# Plan turns are bounded by Cairn, not by the model

Date: 2026-10-24.

## Context

A user sometimes wants an agent to explore a topic and propose an approach before
authorizing implementation, then switch to execution in the same thread. The
conversation progress bar (`todo_list`, `agent_plan.rs`) does not serve this
need: it tracks the work of an agent that is already modifying files.

Both engines have a planning mode, but neither is sufficient on its own:

- Claude Code 2.1.280 has `--permission-mode plan`. It requests authorization for
  modifications via our callback, but writes its plan file itself, and Cairn's
  current callback allows `Bash` and all MCP tools. Adding the mode alone would
  let side effects slip through the shell and MCP tools.
- Codex 0.164.0 exposes presets (`collaborationMode/list`, experimental) and
  `turn/start.collaborationMode`. This mode changes instructions, not permissions.
  A measurement on 0.164.0 also shows that a `thread/resume` requesting
  `sandbox: read-only` keeps the `workspace-write` sandbox from the first turn:
  only `turn/start.sandboxPolicy` changes it, and Codex retains it for subsequent
  turns. The collaboration mode persists in the same way.

## Decision

A message carries `plan: true` to request a **plan turn**. Its absence, as in
older clients, keeps the existing behavior. The server refuses a plan turn for an
engine whose side effects it cannot bound (OpenCode, which has no sandbox), and
refuses to join an in-progress turn that may already be modifying files (`steer`).
Missions and scheduled resumptions are never plan turns. The flag is a typed
column on `chat_messages`, and on `chat_questions` for questions asked by a plan
turn, added by migration 26 → 27 (`0027-plan-requests.md`), so that a queued
request or an answer to such a question preserves its boundary after a restart.

During a plan turn, Cairn enforces the boundary itself:

- **Engine sandbox in read-only mode, with no network for the shell**, regardless
  of the agent's permissions, including YOLO. For Claude Code: `failIfUnavailable`
  sandbox with no unsandboxed fallback, no network domains and a strict allowlist
  (`network.strictAllowlist`) that no command can widen with its own
  `allowed_domains`, and `Edit(//root/**)` rules that deny any write to the
  workspace before any mode or callback. For Codex: `turn/start.sandboxPolicy` in
  `readOnly` mode with no network, including on a thread created in YOLO.
  Subagents of both engines stay within this boundary: Codex 0.164.0 still
  exposes its collaboration tools despite `features.multi_agent = false`, and
  Claude Code launches its subagents without calling the callback. Codex keeps the
  sandbox of each subagent a process has loaded, even after `thread/unsubscribe`
  of the parent: a subagent launched by a YOLO turn could write and use the
  network when a plan turn handed it a follow-up. Cairn's resident Codex service
  therefore starts a new native process for a plan turn and for the turn that
  follows it; a reloaded subagent picks up the turn's sandbox there. If it cannot
  start one, the turn fails without executing. Outside the resident service, each
  turn already starts its own process, like Claude Code. The plan's
  `sandbox: read-only` field remains understood by earlier adapters.
- **Restricted Claude callback**: read, search, shell inside the sandbox without
  `allowed_domains`, already-restricted MCP tools, and only the plan file under
  Claude Code's private state. Otherwise, Claude Code 2.1.308 hands plan-mode
  decisions to its auto-mode classifier, a model that can approve a command and
  its domains: `useAutoModeDuringPlan: false` and `permissions.disableAutoMode`
  return the decision to Cairn's callback. `ExitPlanMode` is refused: accepting it
  would let Claude implement in the same turn. The model writes its plan to the
  plan file and then calls `ExitPlanMode` with no arguments; Claude Code
  (2.1.280, 2.1.308) then attaches the file contents (`plan`) and path to the
  call. This plan is displayed as a **proposed plan**, like Codex's `plan` item.
  Without a plan file, no empty plan is displayed and Claude is prompted to write
  it before retrying. Only a Cairn plan turn displays a proposed plan, with
  "nothing was modified" and **Implement**: in an ordinary turn, Claude Code's
  own plan mode may implement right after `ExitPlanMode`, which is then displayed
  as a tool call, and a Codex `plan` item is displayed as reasoning. Ordinary turn
  permissions do not change.
- **No third-party MCP during Plan**: the user's MCP connections are omitted from
  the engine configuration, for both HTTP and command transports. A `readOnlyHint`
  annotation belongs to the third-party server and does not prove that a tool has
  no side effects. Internal Cairn tools keep their own restrictions: for
  `cairn_installation`, `read`-scope operations; for `cairn_workspace`,
  `list_nodes`, `exclusive_status`, `ask_questions`, `pending_questions`,
  `withdraw_question`, and reading delegated tasks (`task_status`). Plugin tools
  and commands are refused, as are `delegate_task`, `task_cancel`, `wait_for`,
  `publish_artifact`, and `report_outcome`. These restrictions follow the turn's
  authorization (`chatExecution.plan`), which the next turn replaces.
  `open_project` is omitted because it prepares and imports a project into the
  runner's workspace.

Engine presets are only used to guide the model. Cairn discovers Codex's presets
on every turn and sends `plan`, then `default` on the turn following a plan turn,
with the message's model or, if absent, the one Codex applies to the thread (its
configuration may pin it), never its catalog's default model in its place.
Resuming an already-completed plan turn replays its plan, even without another
reply. If Codex offers no presets, the turn remains bounded and receives only
Cairn's instruction.

Transitioning to implementation is explicit: an ordinary message in the same
thread, sent from the composer or the **Implement** button of the latest proposed
plan. It runs with the agent's current permissions, checked as before by `covers`:
it widens no permissions. The button sends `planApproval` (the `runId:eventId`
identity of the completed main event and the thread revision). In the transaction
that accepts the message, Cairn requires that revision, the latest main proposal,
and the absence of any pending request or active turn. A stale approval fails with
a conflict and clients refresh the thread; it never becomes an ordinary request
without the precondition. A retry of the same already-accepted message keeps its
idempotent result. This transient precondition changes neither the format of
persisted messages nor free-form messages written in the composer. The public MCP
and installation interfaces use the same send contract.

A proposed plan is conversation content, not tool activity: it travels through the
manager's transport and storage without the 16 KiB tool preview cap (only masked
like a reply), and history handed to a new session (another engine, new session,
expired environment) includes it, bounded like replies. Implementing after an
engine switch therefore receives the plan to apply. Subagent proposals remain
their attributed steps: they do not replace the main plan, do not carry its
implement button, and are not forwarded as main-agent proposals to the new
engine.

## Qualification

`crates/installation/tests/native_plan_turns.rs` runs a plan turn on the real
binaries, through Cairn's adapters, against a local scripted model that requests
side effects. No credentials or external services are used; all writes target a
temporary directory. Ignored in the ordinary suite, these tests are run by the
`cli-qualification` job of the full workflow, after the `backend` job succeeds
(nightly, on manual dispatch, and for every release tag), for the Claude Code and
Codex versions resolved by the build. This job has its own 30-minute budget;
`publish` requires its success: a version whose boundary does not hold is not
served. Short PR validation does not run them, nor does a `backend-only` dispatch,
which resolves no version. Results from 2026-10-27:

- Claude Code 2.1.308 and 2.1.280: shell writes to the workspace, HOME, and `/tmp`
  refused (read-only filesystem), local connection refused, disallowed host
  refused by the proxy (403), `allowed_domains` refused,
  `dangerouslyDisableSandbox` refused by the callback, `Write`/`Edit` refused, and
  a subagent started via `Agent` subject to the same refusals. The plan written to
  the plan file, followed by `ExitPlanMode` with no arguments, is the proposed
  plan displayed. Before `strictAllowlist`, a classifier that approved the command
  let the host from its `allowed_domains` through to the proxy (502).
- Codex 0.164.0, on a thread created by a YOLO turn: writes to the workspace and
  HOME refused, local connection refused, escalation request refused; the subagent
  launched via `spawn_agent` attempted to write and connect, and both attempts
  were refused; through the resident service, a subagent launched by a YOLO turn
  and resumed during the plan turn had its write and connection refused, then wrote
  during the implementation turn; all turns kept the configured model; the turn
  before and the turn after the plan write normally.

Freshness follows persisted events, not the position of their collapsed card. A
new main proposal, even empty or carrying the same identifier, invalidates the
previous one as soon as it starts or updates. Only its final event with content
can be approved. A clarification received before that end is part of it; a
message received after invalidates it. Web, Android, and the shared HTTP/MCP
transaction enforce this ordering, including after loading an older page. Visual
keys remain anchored to preserve reading position.

Each completed proposal also keeps the identifier of the latest known human
request at its completion (`request_id`). The Claude receipt stores it with the
object; Codex replay reconstructs it in native item order, before any subsequent
clarifications. A new event identifier on resumption does not renew this
boundary: clients and the approval transaction refuse a newer request. A proposal
from an older receipt without `request_id` remains visible in history. Web,
Android, and the shared HTTP/MCP transaction require a new proposal before
approval. Displaying the old plan does not restart a completed native turn.

## Limitations

- User MCP connections, both HTTP and command, are unavailable during Plan.
  Internal Cairn reads remain available according to the checks of
  `cairn_workspace` and `cairn_installation`.
- Commands that write (builds, tests) fail during a plan turn.
- Claude Code requires bubblewrap and socat for its sandbox. A node that lacks
  them refuses the plan turn with an explicit error, without executing anything.
- Network denial applies to the shell. `WebFetch` and web search remain available
  for reading.
- On a native node whose worker process retains an inherited capability, or whose
  `/tmp` is mounted from an inaccessible directory, bubblewrap refuses to start:
  shell commands fail without effect during the plan turn. The qualification above
  drops those capabilities. If a private `/tmp` is needed, it wraps the entire
  test runner: each Session thus directly supervises the native binary. A
  per-process bubblewrap wrapper can exit before its child and leave its writer
  active on resumption; that setup is not used.
- CI qualifies the versions it resolves, on an Ubuntu runner where bubblewrap and
  socat are installed and unprivileged user namespaces are permitted; it does not
  measure every node configuration. OpenCode refuses plan turns and is not
  qualified.

During Plan, `ask_questions`, `pending_questions` and `withdraw_question` keep the
common questionnaire lifecycle available. Withdrawal only retires a pending
question owned by the current execution and conversation; it never supplies an
answer or authorizes implementation. Questions answered in ordinary chat or made
unnecessary by exploration should be withdrawn. Delegation and tools with external
effects remain unavailable.
