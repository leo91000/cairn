# MCP, OAuth, and connector setup

## Fork a conversation

Both MCP surfaces expose `fork_chat` with `manage`. Supply `chatId` and a fresh UUID
`requestId`. Optionally pass the numeric `entry.source` from `read_chat_timeline` as
`eventId` to include that delivered user message or completed reply and stop there.
Omit it for the latest committed messages. Retry with the identical request to get
the same conversation even if more messages have arrived. Reusing the UUID with
different arguments fails. The returned chat starts idle. Use `send_chat_message`
to continue. See [what is copied](chats.md#fork-a-conversation).

## Endpoint and protocol

Use `https://agents.example.com/mcp`. The Rust endpoint implements the
**2026-07-28** protocol, exercised with the official MCP SDK v2.0.0.
The same endpoint accepts older Streamable HTTP clients, including protocols
2025-06-18 and 2025-11-25, using stateless compatibility handling.
Each HTTP request is handled independently. There is no session ID, retained
transport, or SSE reconnection state. Older initialization requests are answered
without retaining a session; standalone SSE GET and session DELETE return 405.
The run queue persists
in SQLite independently of MCP transport state.

The official SDK client is exercised over real HTTP in `crates/installation/tests/mcps.rs` with:

```ts
const client = new Client(
  { name: 'my-client', version: '1.0.0' },
  { versionNegotiation: { mode: { pin: '2026-07-28' } } },
)
const transport = new StreamableHTTPClientTransport(new URL(mcpUrl), {
  authProvider: { token: async () => accessToken },
})
await client.connect(transport)
```

Tests also exercise older initialization, tool discovery and calls, absence of
session IDs, and authorization. Platform connection and marketplace review must
still be verified separately on the final hosted endpoint.

## Code Mode: search and execute

The public management MCP and internal `cairn_installation` MCP expose exactly two
tools, **`search`** and **`execute`**, by default. Operations such as `create_chat`
and `save_agent` remain typed and validated internally; they are discovered on
demand rather than all being loaded into the model context. `cairn_workspace`
and gateways to other MCP servers keep their own tool interfaces.

Agent profile consolidation is available through `merge_agents` on both management
interfaces; see [merging agent profiles](AGENT-MERGE.md) for transfer behavior and
preconditions.

This is a breaking change to the previous direct-operation MCP interface. Refresh
tool discovery and replace direct calls such as `tools/call(name: "list_chats")`
with `execute`. Connections selecting individual tool names must explicitly enable
`search` and `execute`; old selections are not silently broadened. Per-tool
allowlists now select these two facade tools; the delegated `read`, `manage` and
`run` scopes determine which underlying operations an external client may call.

`search` accepts a `query` over operation names/descriptions, or exact `names`.
The default `detail: "summary"` returns short descriptions and annotations. Ask
for `detail: "schema"` before invoking an operation to obtain its input schema and
required OAuth scope. Discovery is paginated with `offset`, `limit` (default 10,
maximum 20), `nextOffset` and `hasMore`. It never starts agent work or reads
installation content. Internal discovery uses the calling agent's creation
defaults and carries no external OAuth metadata.

```ts
await client.callTool({
  name: 'search',
  arguments: { names: ['list_chats', 'list_chat_artifacts'], detail: 'schema' },
})

const response = await client.callTool({
  name: 'execute',
  arguments: {
    input: { agentId },
    code: `
      const page = await cairn.list_chats({ agentId: input.agentId, limit: 10 });
      const result = [];
      for (const chat of page.chats) {
        const files = await cairn.list_chat_artifacts({ chatId: chat.id });
        result.push({ chatId: chat.id, title: chat.title, artifacts: files.artifacts });
      }
      return result;
    `,
  },
})
// The returned value is response.structuredContent.result.
```

`execute.code` is an async JavaScript function **body**. Use
`await cairn.<operation>(args)` or `await cairn.call(name, args)` and `return` a
JSON value. Pass large or untrusted arguments through the optional JSON `input`
field; it is available as the `input` global and never interpreted as source.
`console`, `process`, filesystem/network access, environment variables and module
loading are unavailable. Source is limited to 65,536 characters; the source and
host-call frames must fit 8 MiB. Intermediate operation results stay in the worker,
so only the final returned value enters model context.

Each execution uses a fresh QuickJS process with an empty environment and private
working directory. It has a 64 MiB JavaScript heap, a 512 MiB address-space limit,
a 2-second CPU budget, a 30-second wall deadline, at most 64 operation calls and a
1 MiB serialized final result. Linux x86_64/aarch64 syscall filtering permits
memory management and inherited pipe I/O, while denying file opens, sockets,
process/thread creation and execution. Other platforms fail closed. Completed,
failed and timed-out workers are terminated and reaped; cancelled HTTP requests
kill their worker. The installation admits at most eight concurrent code workers.

Host calls are sequential, including calls composed through `Promise.all`.
Each operation keeps its own parameter validation and required scope. Internal
installation grants are rechecked for every operation and in the existing mutation
transactions; reducing the calling agent's permissions blocks later calls in the
same script. External calls use the scopes verified for that HTTP request.
Credentials remain in the installation and never enter the JavaScript worker.
Scripts can handle operation errors with `try/catch` (`error.status` carries the
HTTP-style status). Uncaught errors return MCP `isError`; insufficient external
scopes also return the OAuth challenge.

A script is **not a transaction** across its operations. Earlier effects remain
if a later operation fails, times out or loses its grant. Use existing retry-safe
message/attachment IDs and inspect the outcome before retrying mutations. Error
results do not imply that no operation completed.

## Codex

Add the HTTPS endpoint with native OAuth dynamic client registration:

```sh
codex mcp add cairn-installation \
  --url https://agents.example.com/mcp \
  --oauth-client-registration dcr \
  --oauth-resource https://agents.example.com/mcp
```

Complete OAuth in the browser, then start a new Codex session. Codex CLI 0.153.4
uses protocol 2025-06-18; the stateless compatibility handler supports this
handshake without an adapter or server-side transport sessions.

## Agents inside a VM

The tools above are for external clients. An agent running in a VM receives
run-scoped endpoints instead: `cairn_workspace` at
`http://127.0.0.1:5202/mcp-workspace`, and each assigned HTTP connection at
`http://127.0.0.1:5202/mcp-gateway/{id}`. Codex and Claude Code receive the same
URLs, with the run's bearer token. This loopback origin is relayed over vsock to
the run's manager, directly for the local runner and through the node's
authenticated session for a remote node. It needs no public URL, DNS name or
firewall exception. The manager accepts only these two endpoints on that channel,
and only with a token granted to that run; the token expires or is revoked with
the run. A host execution without a VM uses `PUBLIC_URL`. See
[VM-local MCP channel](MICROVMS.md#vm-local-mcp-channel).

When the owner enables **Allow access to the current Cairn installation**, the
agent also receives `cairn_installation` at `/mcp-installation`. It exposes the
complete public management operation catalogue through `search` and `execute`, including `save_skill`, using the
run's revocable grant. This delegates management across the entire installation,
including other agents and their work, even when the caller's direct resource
access is restricted. It requires no external OAuth connection or personal token.
Disabling the option, ending or cancelling the execution, or changing its chat
turn invalidates the access. See [the installation-access decision](adr/0064-opt-in-installation-tools-for-agents.md).

An agent allowed to **Give work to other agents** also finds `task_models`, `delegate_task`, `task_status` and
`task_cancel` on `cairn_workspace` at any depth. Only the original conversation may set
`maxConcurrentTasks` (1–32, default 5) on its first delegation. Each agent
manages only its direct children. Give each a distinct subtask, then use
`wait_for` with `task_finished` to free the execution slot for queued children.
Cancelling a child also stops its working descendants. `delegate_task` takes the task text and optionally a title, an
agent the caller covers, a project, a coding agent (`codex`, `claude`,
`opencode`, `antigravity`), a model, a reasoning effort and a retry `requestId`. When
`agentId` is omitted or names the caller's own agent (and no different `provider` is
chosen), omitted engine fields default to the caller's current coding agent, model,
reasoning and Codex speed; targeting another agent or switching `provider` defaults to
that agent's settings for the target engine unless overridden. It returns the
delegated conversation; `task_status` with its `chatId` returns its state, outcome,
pending questions and final report. See [delegated tasks](adr/0059-delegated-tasks.md).

Omit `workspace` to use the project's normal checkout. To delegate an unpushed
commit or working changes, select a Git project already open in the current
workspace, or inherit it from the conversation. For example:

```json
{
  "task": "Review the local commit and run the changed tests",
  "project": {
    "type": "selected",
    "projectId": "00000000-0000-4000-8000-000000000001"
  },
  "workspace": {
    "type": "parent_project",
    "includeUntracked": ["tests/fixtures/new-case.json"]
  }
}
```

The child starts at the parent's exact Git commit in a detached checkout. It
gets the commit's locally reachable history, staged Git contents and the current
working copies of tracked files, including changes in file mode and deletions.
Optional `includeUntracked` lists individual untracked files by exact
repository-relative path. Cairn applies repository-local ignore rules.
Each conversation gets a separate checkout with its own sandbox permissions.
The capture uses no remote Git push, and the child's edits stay with the
child. The requester and target must both be authorized for the project.
The snapshot is private to the delegated task and follows its deletion
lifecycle. Reuse the same `requestId` when retrying after an uncertain reply.

This option uses managed, writable Linux parent environments with Git and
Python 3, and a managed Linux target. The configured project directories must
remain accessible to the manager for the child's normal skill discovery and
workspace admission. The captured Git revision and files come from the open
parent checkout. The capture accepts SHA-1 and SHA-256 checkouts with locally
available objects and a resolved index. A shallow parent passes along only the
shallow boundaries reachable from HEAD. The detached child has no remote.
Deepen the parent before capture if the child needs earlier history. Sparse
checkouts, linked worktrees, submodules and intent-to-add index entries
(`git add -N`) are refused. The capture and its cleanup reserve two managed job
slots in the parent. The capture accepts up to 64 extra paths, 20,000 files,
20,000 directories including the project root, and 128 MiB of encoded data.
Each path is at most 1,024 UTF-8 bytes, and Git
index and diff listings are limited to 4 MiB each. The local capture has a
50-second limit. An installation
retains up to 128 snapshots and 2 GiB across delegated conversations.

The capture selects repository files and Git objects. It excludes the parent
home, Git refs and config, agent state, private directories, and known
credential and cache paths. Environment templates named `.env.example`,
`.env.sample` or `.env.template` are project files. Ignore rules apply to the
selected untracked files. Tracked files follow Git's index.

The Git objects reachable from the selected commit include the repository's
committed contents. A reserved path already tracked at the starting commit
retains that committed index entry. Its working copy and local edits stay in
the parent. Regular files
and relative symbolic links are supported. Links with parent traversal or
private targets, hardlinks and special files are refused.
Pause edits during capture. Cairn reports detected concurrent changes, capture
errors and unsupported environments. If the child cannot prepare the saved
checkout, its task status shows the startup error.

Before choosing a model, call `task_models` with the coding agent's `provider`.
It returns the same catalog as public MCP and `cairn_installation`'s `list_models`,
without granting installation management. For OpenCode, copy the entry's
`model` (`auto/…`): Cairn chooses an available connection in the user's order.
The `provider` argument selects the coding agent (`opencode`), not Go or Zen.
Only use a route's `provider/model` when a specific connection is requested.
Delegation rejects models absent from connected accounts before creating a
conversation; a connected account with exhausted usage may still queue normally.

## Comparing models

On web or Android, start with a new text draft, one Git project and an agent
with delegation and a writable managed workspace. Each candidate uses normal
node placement. The two environments can differ, so choose local test
commands compatible with both. **Compare models**
uses two distinct model or reasoning configurations. Choose one execution slot
to run sequentially, or two to allow overlap. Each trial consumes its own
provider quota and uses the agent's usual run limits. Choose Codex, Claude Code,
OpenCode or Antigravity. ACP profiles and candidates are excluded because they
require an instance-bound conversation.

Both public MCP and `cairn_installation` expose the same operations. The
public grant needs `manage` for preview, `read` for results, and all three
scopes (`manage`, `run`, `read`) for launch and updates, which also return
the complete results. Discover connected models with `list_models` first. Availability
and quota can change after the preview.

1. Call `preview_model_comparison` with `agentId`, `projectId` and two
   `candidates`. Each needs `provider` and an explicit `model`. Supply
   `reasoning` and `speed` when applicable. To compare reasoning on the
   same model and speed, select two distinct explicit levels. Known Claude
   aliases that resolve directly to the same model count as one model.
   Hybrid modes remain separate choices. Explicit
   efforts and nonstandard speeds require a matching catalog entry.
   If a queued Antigravity trial loses its reviewed reasoning level on
   the assigned account, launch fails without substituting another level.
   Codex and Claude aliases with default settings can still be tried
   when no catalog is available. Review the
   returned `branch` and `revision` before launching.
2. Call `start_model_comparison` with those same arguments, `revision`,
   a fresh UUID `requestId`, `task` (up to 40,000 characters), `tests` (one
   to eight ordered local commands of up to 500 characters each), and
   `maxConcurrentTasks` (1 or 2). Repeat the identical request after a lost
   response. If the original comparison was deleted, the receipt is retired
   (HTTP 410). Preview again and use a new UUID only for an intentional
   new launch. A changed branch tip before capture requires another preview.
   Remove possible secrets from the task and local commands before launch.
   Comparison inputs do not support sending reviewed values in clear text.
3. Save the returned parent `chatId`. Call `get_model_comparison({chatId})`
   to follow the two children. Open either child using its own `chatId` to
   inspect activity or answer questions. Missing, invalid and blocked reports
   are distinct from execution failures. A deleted child no longer exposes
   its report. Cairn records the engine and resolved launch model at the
   last input acknowledgement. Compare `observedSelection` to the requested
   model ID. `observedModel` includes the route behind an OpenCode
   automatic selection and the Antigravity model slug for the resolved
   reasoning level. It cannot attest to internal routing at a provider.
   Codex `observedSpeed` identifies Standard, an unconfirmed request or
   a listed tier requested for the turn. The account plan still decides
   whether a listed tier applies. `intervened` includes extra input and model
   changes. `humanInput` marks additional messages attributed to a person.
   The optional token count is the
   latest cumulative Codex thread total. It excludes other sessions and
   providers. Missing counts and monetary cost are unknown.
4. Call `update_model_comparison` with the parent `chatId`, an `action`
   and the child's chat ID as `candidateId`. Use `retry` on a failed
   candidate to resume its own queue or turn. Supply a new UUID `requestId`
   per intentional retry on that candidate. Reuse it if the response is lost,
   even if the trial has already failed again. Use `stop` to stop one
   candidate, or omit `candidateId` to stop both before selection.
5. On explicit instruction, use `choose` once. The result is retained in
   the parent. Send subsequent messages to the chosen child to continue
   with its history, checkout and normal agent permissions. The other
   candidate remains independent. Stop it individually if it is still busy.
   Schedule follow-ups or start an automatic goal only after choosing the
   conversation. The optional chat flag `isComparisonTrial` is true while
   these actions are unavailable. Selection clears the flag on the chosen
   child and future replies address the user directly. In `get_chat`,
   `comparisonTaskId` identifies the generated message while it belongs
   to a trial. You may withdraw it while queued. Only subsequent queued
   messages can be edited.
   Normal environment expiration rules apply.

The relay and MCP execute deadlines still apply. When Git preparation
takes more than 15 seconds, repeat the same preview or start action in
the app or repeat the identical call in another execute request. Use the
same authorization and request ID. The manager can finish preparing Git
objects in the background. It retains up to four pending transfers and
discards unclaimed results after two minutes.
Only a live, reauthorized request can publish conversations. After a
restart, an unpublished preparation starts over.

The parent spends no model turn. Both children use the same immutable
shallow Git snapshot of the configured base branch. The local source's
uncommitted edits are excluded. The initial detached checkouts have no
remote, including after selection. Each counts toward the delegated
snapshot limits (128 MiB compressed per snapshot, 128 snapshots and 2 GiB
per installation). A trial has no Cairn installation, browser, plugin,
additional project or delegation tools. Trial preparation skips live skill
discovery. Antigravity trials refuse repositories with automatic command
hooks or MCP configuration in `.agents/hooks.json` or `.agents/mcp_config.json`.
Committed files are available in the private checkout. Cairn neither
publishes the changes nor runs test commands on the installation server.

Use trusted repositories and local commands only. Each candidate executes
the common plan in its own workspace and reports the test outcomes,
test-harness changes and file statistics. A report must match the commands
in order. Changed files use repository-relative Git paths with forward
slashes, including on Windows. Drive prefixes, backslashes and parent
traversal make a report invalid. Inspect the conversation to verify these
claims before choosing.
The trial instructions prohibit external actions. The selected engine and
node retain their ordinary shell and network boundaries, including the
privileges of a native administrator if admitted.

## Managing conversations

Public MCP clients and agents with installation access share the same chat operations,
discovered with `search` and invoked through `execute` as `await cairn.<name>(args)`.
`create_chat` defaults to Main for external clients and to the calling agent for
`cairn_installation`. Its optional `projectId` must be allowed by the selected
agent. Creating an empty chat does not start execution. A message starts work with
the target agent's permissions. Supply a UUID in `message.id` and reuse it with
identical content on retries. Retrying preserves the saved delivery mode.

`send_chat_message` defaults to `message.mode: "steer"` on both MCP endpoints.
It sends guidance to the running reply even when other messages are waiting.
To wait for the next turn, set `message.mode` to `"queue"` explicitly.

```ts
const response = await client.callTool({
  name: 'execute',
  arguments: {
    input: { chatId, messageId },
    code: `
      const sent = await cairn.send_chat_message({
        chatId: input.chatId,
        message: { id: input.messageId, text: "Wait for my review before merging." },
      });
      return { mode: sent.mode, steeringFallback: sent.steeringFallback, status: sent.status };
    `,
  },
})
```

Read the returned `mode` to see which route Cairn chose. A `steer` targets the
current reply. A `queue` waits for the next available turn, which can start
immediately in an idle chat. `steeringFallback: true` means Cairn queued a
requested or default steer. This happens when no reply can receive it, including
during preparation, a pause, a stop or compaction, when the provider lacks
steering, or when the message would change the running provider, model, reasoning,
speed or require a read-only plan on a working turn.

Delivery is asynchronous. Both routes initially report `status: "queued"`.
If the reply ends before the agent accepts a steer, the pending message can
carry over to a later turn. Check the message in `get_chat` for delivery progress.
`message.plan: true` requests a [plan turn](chats.md#plan-turns). During such a
turn, `cairn_installation` only lists and runs `read` operations.

Plan approvals use queue mode. To approve a reviewed approach with the same freshness check as the apps, supply
`message.planApproval: {sourceId: "<chatId>:<completed-event-id>", revision: "<chat-revision>"}`.
Use the raw event ID of the latest completed root `proposed_plan` event from
`read_chat_history`, `read_chat_timeline` or `read_chat_content`. Its `payload.item.request_id` must identify the
latest authored request. If a historical proposal has no request ID, request a
fresh Plan proposal before approving. The manager checks the identity and
revision atomically with queue insertion and refuses stale approvals. Retried
accepted message IDs keep their original result. Omit this precondition for
freely composed ordinary messages.

| Scope | Conversation operations |
| --- | --- |
| `read` | `list_github_links`, `list_chats`, `get_chat`, `read_chat_history`, `read_chat_timeline`, `read_chat_content`, `list_chat_questions`, `list_chat_side_questions`, `list_chat_artifacts`, `read_chat_artifact`, `list_chat_attachments`, `read_chat_attachment` |
| `manage` | `manage_secret_requests`, `create_chat`, `fork_chat`, `rename_chat`, `delete_chat`, `upload_chat_attachment`, `dictate_chat`, `set_chat_artifact_visibility`, `delete_chat_artifacts` |
| `run` | `update_github_links`, `update_chat_followup`, `send_chat_message`, `edit_chat_message`, `delete_chat_message`, `resolve_chat_delivery`, `set_chat_paused`, `stop_chat`, `resume_chat`, `resume_chat_wait`, `compact_chat`, `update_chat_goal`, `answer_chat_question`, `cancel_chat_question`, `ask_chat_side_question`, `cancel_chat_side_question` |

`list_chats` lists active conversations, with agent/project filters. Lists and
`get_chat` take `offset` and `limit` (default 50, maximum 100); follow `nextOffset`
until `hasMore` is false. Reading does not mark a conversation read or extend its
retention. Pages of user messages, questions and files are also bounded by
serialized bytes. Oversized message, question, event or timeline records return `truncated: true`; use
`read_chat_content` to recover their complete fields as JSON text chunks, passing
`nextOffset` and `sha256`. This snapshot includes chat
metadata, execution state, user messages and questions; saved private answers are redacted.
Use `read_chat_history`, `read_chat_timeline` and `read_chat_content` for assistant
replies and execution activity. To jump between prompts, use the positions of
`userMessage` cards. To follow new lines, compare successive `agentMessage`
revisions by card ID. Both MCP surfaces accept a zero-based `tableIndex` with
`entryId` in `read_chat_content` to read one Markdown table as UTF-8 CSV.
The response has `format: "csv"`. Keep the same table index and card reference
while following `nextOffset` with `sha256`. Every field is quoted and a leading
apostrophe protects formula-like fields. The original Markdown remains available
by omitting `tableIndex`.

Snapshot checksums detect concurrent changes;
ordinary list offsets should be restarted when records change while paging.

A pending steer can wait for a foreground tool or subagent. Its timeline card
includes `receivedBy` when the coding agent acknowledges delivery. A cancelled
message with no `returnedTo` has unconfirmed delivery. Never retry that message
with a new ID. Check `get_chat` first. The original IDs in `resolvedDeliveryIds`
already have a decision, even if the client missed the notice. Both tools expose
`resolve_chat_delivery({chatId, messageId, resend})` with run access. Use only
on explicit instruction. The decision applies to everyone in the conversation.
`false` dismisses the notice. `true` queues a fresh copy including the files and
agent choices, leaving a paused queue paused. Questionnaire answers and plan
approvals (`requiresPlanApproval`) can only be dismissed. Review the current plan
and obtain fresh approval before submitting a new implementation request. Repeating the same decision returns the original `resentMessageId`
(null for dismissal). A conflicting decision is refused.

Use `list_github_links({chatId})` to see the project's GitHub repositories available
to the conversation and the last observed state of linked pull requests and
issues. A conversation needs a turn with an authorized GitHub project and
the GitHub plugin's `follow` condition. For reverse lookup pass
`{repository: "owner/name", number: 7}` instead. Use `{alertsOnly: true}`
for your personal reminders across conversations.

Both management interfaces accept `update_github_links`. Supply `chatId`,
`projectId`, `repository` (`owner/name`), `kind` (`pull` or `issue`), `number` and an action.
Use the repository returned by the listing. It may be omitted only if the
project and item have a single known repository. After a project changes
origin, old links can be removed separately. They do not authorize a read
from the new repository.

| Action | Effect |
| --- | --- |
| `link` | Attach the item and queue its initial read. Repeating the request preserves existing reminders. |
| `refresh` | Request another read. Check `observedAt` and `unavailable` on a later listing. |
| `unlink` | Remove this shared link, its reminders and any continuation scheduled through it. Keep it hidden from automatic linking. |
| `remind` | Choose personal `events` or supply an empty array to disable. |
| `ack` | Clear this account's pending alerts on the link. |
| `wait` | Schedule one continuation after a successful turn outside Plan mode in an idle conversation. Compaction preserves Plan restrictions. Pass `expectedRevision` from the reviewed `get_chat` response, `events`, `timeoutSeconds` (1–86400) and, for a pull request, the full `headSha` from the last read. |

After a failed read, a manual retry returns an unknown item with no
`observedAt` and `unavailable: false` while the read is pending. Repeating
the request from the same account leaves the active read in place. A failed
attempt returns to `unavailable: true` without exposing a stale head.

Personal actions require an account. Public MCP uses the authorizing account.
Installation executions see no private alerts or subscriptions and cannot
change them. A reminder never marks a conversation read or adds a message.
Use the [GitHub wait contract](WAIT-FOR.md#following-linked-github-items)
for event names and authorization limits.

Use `update_chat_followup` (run) for a one-time message in an existing
conversation. Use a fresh UUID `id`, `chatId`, `action: "schedule"`, `text`
(1–4000 characters) and a future `at` in Unix milliseconds. Use `suggest`
instead for an inactive proposal. Reuse the same ID for a retry.
`get_chat` includes the pending items in `chat.followups`. Pass the current
`id` and `revision` with `schedule` and both values to edit or confirm, or
with `send` or `cancel` to send immediately or remove. The conversation
list includes only confirmed `scheduledTimes`. The two MCP surfaces use
the same operation and permissions as the apps.

A conversation holds up to 20 scheduled messages and suggestions. Scheduling
reserves no runner. At the deadline the installation admits the text to the
ordinary queue once, with the conversation's then-current defaults. A paused
queue, an outstanding wait or a full queue holds the message. An offline
installation catches up on restart. A new message does not cancel the
schedule. Deleting the conversation removes it. Normal retention applies
to working files. The message should describe what to check on its own.

Within a turn, `cairn_workspace.schedule_followup` takes only `id`, `text`
and `at` for the current conversation. The installation checks the agent's
current `settings.followupMode` at the time of the request. Both MCP surfaces
can read this field on the profile and set it with `save_agent` or
`replace_agent`. Omitting the field on replacement preserves the previous
choice. Installation agents cannot raise an existing agent's autonomy.

| Mode | When the agent identifies a useful check |
| --- | --- |
| `autonomous` (default for existing and new profiles) | Schedules directly in a person-initiated turn. An automated turn cannot start a series of checks. |
| `ask` | Returns `suggestion: true`. The user must confirm before the check can run. |
| `disabled` | Omits the workspace tool and rejects stale calls. |

Agents with installation access must respect their own mode through
`update_chat_followup` too. A person can schedule manually in every mode.
Existing messages keep their dates when the setting changes. Planning
turns cannot use the workspace tool. Scheduling leaves the current turn
running. Use `wait_for` for unfinished work.

`edit_chat_message` replaces a queued message, and `delete_chat_message` withdraws
one, or a message a failed or stopped turn returned to the caller (`returnedTo`);
sending and delivered messages cannot be edited. `set_chat_paused` controls the
follow-up queue while letting a current turn finish. `stop_chat` interrupts that
turn, cancels a scheduled wakeup and pauses follow-ups: messages a person wrote that
it never delivered return to them, others stay queued. After a stop, send the next
message, then call `set_chat_paused(false)`; it replays the stopped turn first only
while that turn still holds a message: one from before it ended, or steering or an
answer it claimed after Stop. `resume_chat` resumes a
stopped/failed execution under the existing recovery rules, and is refused once the
turn's message was returned (`turnReturned`)
([ADR-0091](adr/0091-failed-turns-return-unsent-messages.md)). When a scheduled wait's
result arrives while the turn that registered it never ends, `waitResume` reports it;
once that turn shows no progress for 10 minutes (60 after its engine announced
background tasks), has no open tool or claimed input and no managed job still runs
(`blocked`), `resume_chat_wait` stops
it like Stop, keeps the wait's result, session and workspace, and continues with that
result without pausing the conversation. If the saved environment is retired
before the continuation can start, `environment_lost` reports the loss and retains
the recorded observation. Chat tools show bounded outcome previews. Read the
complete authorized observation through `get_chat` or `read_chat_content` when it
requires chunking. Those conversation reads include the authorized managed-job receipt.
They retain the wait's deadline outcome alongside any receipt recorded later.
When a new message replaces a retired wait, the conversation history records a
`Saved receipts for a retired wait` event. Use its event ID with
`read_chat_content` to read the receipts under current permissions.
[Scheduled waits](WAIT-FOR.md#turn-that-does-not-end)

Chat summaries report
`contextUsage` (latest request tokens, window, cache share, estimate flag; `null` when
unknown) and `compaction` (`supported`, `running`, `available`, `reason`).
`compact_chat` compacts the context of an idle Codex, Claude Code or Antigravity ACP
conversation as its own execution. Visible history stays intact. See
[context compaction](CONTEXT-COMPACTION.md). `rename_chat` sets a title,
which is then the person's: neither the first message nor automatic title evaluation
replaces it again.
`send_chat_message` with `goal: true` makes the text the conversation's goal; summaries
report it as `goal`. `update_chat_goal` pauses, resumes or clears it. See
[conversation goals](GOALS.md).
Both management interfaces require `manage` for `manage_secret_requests`
(`chatId`, action `list`, `withdraw` or `revoke`, plus `requestId` for changes)
and [`manage_secret_references`](ONEPASSWORD.md#reusable-references). They
return states or reference metadata. Approval and denial belong to the owner
in the apps. Neither an ordinary answer nor a management action grants use.
A workspace with browser access can request a private field through
[`secret_request`](ONEPASSWORD.md#private-browser-fills). Message submissions
and edits reject likely credentials with `sensitive_text` and a category and
position. Remove the detected content before retrying.

`list_chat_questions` exposes fields and status; `answer_chat_question` accepts
an idempotent UUID in `answer.id` and one answer per field in `answer.answers`.
Each field answer is `{ "selected": ["option-id"], "comment": "Optional precision" }`;
an empty selection with nonempty text is accepted, and selection bounds do not
count the comment as a choice. `cancel_chat_question` retires a pending
questionnaire without supplying any answer or authorization. These operations
share their contract with `cairn_installation`. Suggested options are never
preselected or submitted automatically.

Agents create questionnaires in their current conversation with
`cairn_workspace.ask_questions({ requestId, questions })`: a stable UUID
`requestId` makes retries safe, question and option IDs are unique, `mode` defaults
to `single` or can be `multiple`, and optional `minChoices`/`maxChoices` constrain
selections. Options carry a label, optional description and `recommended` flag.
Keep each complete questionnaire within 64 KiB of encoded JSON so its reply fits
the adapter delivery budget.
The call returns immediately with `questionId`; answers arrive later as a user
message. The private workspace grant is checked transactionally, independently
of installation-management access. Native question tools are not used.

[Code review](chats.md#review-code-changes) uses the same operations on the
public MCP and `cairn_installation`. All take `chatId`. Use `read_chat_review`
(read) with action `list` to discover revisions, then `open` with `revision`
to get the paths, draft version and whether this revision is current.
File metadata includes Git modes (`oldMode`, `newMode`) when available.
`oldNoNewline` or `newNoNewline` flags a missing final newline in a nonempty
text blob. Missing flags on an incomplete preview do not prove a newline.
Use `file` with `revision`, `path` and optional zero-based `offset`, continuing
from `nextOffset`. Line numbers within a file are one-based. Use `guide`
with `revision` to request the current checklist.

Wait until the selected revision leaves `partial` status before adding a draft.
With a personal grant, `update_chat_review` (manage) accepts `revision` and
action `mark` with `path` and boolean `read`, `draft` with a stable UUID `id`,
`path`, `side` (`old` or `new`), `line` and `comment`, or `remove` with the
draft `id`. To queue the complete batch use `send_chat_review` (run), action
`send`, `revision` and the most recent `version`. Keep that version on retry.
Installation executions receive no personal drafts or read state and cannot
change or submit another person's review. The apps send the same actions to
`POST /api/chats/{chatId}/review`.

`ask_chat_side_question` asks the running agent a [side question](chats.md#side-questions)
about the conversation, optionally quoting a passage (`question.quote`) of one of
its replies (`question.itemId`, the agent message's item ID). Without a quote, a
question about a reply reaches the agent with the start of that reply. Include the
reply's stored event ID as a decimal string in `question.replyEventId` to distinguish
reused item IDs; it must identify an agent message in this conversation's run. If omitted, a unique item ID is resolved and its event is saved; ambiguous IDs are refused. It requires
`canAskSideQuestion`, reported by `get_chat`, `list_chats` and
`list_chat_side_questions` with `sideQuestionReason` (and its code,
`sideQuestionUnavailable`) when false: Claude Code 2.1.308 or later, Codex 0.172.0
or later or Antigravity must be working on a reply. OpenCode conversations never take
one. Supply
a UUID in `question.id`; identical retries return the retained question. After it is pruned, reuse of its ID is refused. The answer, or why there is
none, appears in `list_chat_side_questions`. `cancel_chat_side_question` withdraws
one that is still pending. Neither steers the reply or changes the queue. Claude denies attempted tools, but an operator’s managed-policy hooks may run before denial and can have side effects; withdrawal cannot undo effects already performed. Codex fails a question whose answer attempts a tool, but a web search enabled for the agent can still run, read-only, on OpenAI’s servers.

`delete_chat` uses the apps' deletion lifecycle: deletion is immediate and
irreversible. Busy chats require `confirm: true` to stop execution and cancel
messages/questions. Cleanup then permanently removes the workspace, history and
files. Deleted chats cannot accept messages or expose file contents through these
tools.

Artifacts retain all versions, keys and groups. `list_chat_artifacts` lists their
metadata; `read_chat_artifact` reads original bytes, including private artifacts.
`list_chat_attachments` and `read_chat_attachment` do the same for uploaded files.
File reads return at most 192 KiB of bytes as base64 per call: start at offset 0,
decode each `data` chunk separately and append bytes until `nextOffset` is null.
`file.digest` is the SHA-256 of the complete file. `upload_chat_attachment` accepts
base64 data and a retry-safe UUID `attachmentId` (10 MiB decoded maximum, subject
to transport request limits); include that ID in `message.attachmentIds` to send
it. File IDs are checked against the specified chat. These tools accept no host
filesystem paths. Agents publish new deliverables from their current workspace
using the existing `cairn_workspace.publish_artifact` tool.

For images, videos and HTML previews, paste the successful publication’s `inlineMarkdown` into
the agent reply. The syntax is `![description](artifact:<id>)`. Use the exact
version ID in that conversation. Never embed GitHub `user-attachments` or
private URLs. The reference grants no access. Readers of chat history through
public MCP and `cairn_installation` can match the ID in `list_chat_artifacts`
for the same chat and use `read_chat_artifact` with that chat and version ID
under their existing grants. See [inline media](DELIVERABLES.md#embedding-media-in-an-agent-reply).

`set_chat_artifact_visibility` shares or revokes one artifact version. Files stay
private unless public sharing is requested explicitly. This management tool works
across the installation; the workspace tool remains limited to its current run.
Installation grants are rechecked with database reads and mutations, and again
following asynchronous file reads/uploads and public-link preparation.

`delete_chat_artifacts` requires `manage` on public MCP or a current installation
grant through `cairn_installation`. Only delete files on explicit request. Pass
`chatId` and `latestArtifactIds`, an array of 1–500 distinct UUIDs. Read every
page of `list_chat_artifacts` and use the ID with the highest `version` for each
selected `key`. To clear the conversation, supply every such ID. The operation
deletes all versions of those files and revokes their public links. It returns
`deletedArtifacts`, `deletedVersions` and `deletedBytes` (original file sizes).
An unknown, cross-chat or superseded ID rejects the entire selection. Refresh
the list before trying again. A new key published after selection is kept.

## Authorization

The public `/mcp`, OAuth discovery and token endpoints belong to the beacon
service. Sign in with a Cairn account and choose one owned installation on the
consent screen. Tools execute on that installation through its outbound relay.
Its local `/mcp`, OAuth endpoints and personal tokens have been removed.
An offline installation returns 503 without replaying a tool call.

The verified owner's identity follows public MCP operations into native execution
authorization. Creating or directing work uses that person's current native node
grants; automatic placement applies the agent's priorities among eligible nodes.
OAuth scopes, trusted people, node permissions and administrator reviews still
apply. Run-scoped installation tools retain their originating run's bounded
delegation instead.

Conversation provenance records the verified account of the public client. Beacon
grants public MCP clients to the installation owner only; a member identity that a
relay supplies is recorded the same way and carries no native authority.

The application advertises protected-resource metadata at
`/.well-known/oauth-protected-resource/mcp` and authorization-server metadata at
`/.well-known/oauth-authorization-server`. OAuth supports public clients using
[Client ID Metadata Documents (CIMD)](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization/client-registration)
or dynamic client registration, authorization code flow, S256 PKCE, registered redirect validation,
audience-bound opaque tokens, rotating refresh tokens, reuse detection, and
revocation. Authorization codes expire after five minutes, access tokens after one
hour, and refresh tokens after 30 days. Browser sessions are separate credentials.

Beacon returns its issuer in the OAuth response's `iss` parameter. If a legacy
DCR registration used `iss` in its callback's own query, register a callback
without that reserved parameter before starting a fresh authorization.

A CIMD client sends the public HTTPS document URL as its `client_id`. Beacon
validates the document and the registered redirect before asking for consent. The
consent screen shows the document's domain and the redirect destination, which may
use a different domain. When a client asks for several scopes, the owner can turn some off:
the authorization covers only those left on, and the token response's `scope` lists them.
Beacon revalidates the document when refreshing a token,
using a bounded cache. A temporary retrieval failure can be retried. If the
document's identity no longer matches, the document is withdrawn, or the approved
redirect is removed, Beacon revokes the affected authorization and requires new
consent from the owner.

| Scope | Operations |
| --- | --- |
| `read` | `list_agents`, `list_agent_accounts`, `list_models`, `list_projects`, `list_chats`, `search_chats`, `get_chat`, `read_chat_history`, `read_chat_timeline`, `read_chat_content`, `preview_schedule`, `list_skills`, `read_skill`, `list_mcps` |
| `manage` | `save_agent`, `replace_agent`, `save_project`, `create_chat`, `create_hook_rule`, `replace_hook_rule`, `organize_chats`, `mark_read`, `snooze_chat`, `save_skill`, `edit_skill_files`, `create_mcp`, `update_mcp`, `probe_mcp`, `test_mcp`, `disconnect_mcp`, `delete_mcp` |
| `run` | `send_chat_message`, `run_hook_rule`, `stop_chat`, `resume_chat` |

`list_models` returns a coding agent's catalog as the app's picker shows it, including `connected` (also returned by `task_models`), which is false when runs need an account to be connected or resumed. Codex can also use an existing legacy host login. The apps direct owners to Connections and retain the conversation's or saved agent's selection. The catalog also includes each Codex model's `serviceTiers` (speed id, Codex's name and usage description, `limited` when some signed-in account able to run the model lacks it or cannot confirm it) and Codex's catalog `defaultServiceTier`, which Cairn does not apply. Agents (`save_agent`, `replace_agent`) and messages (`send_chat_message`, `edit_chat_message`) accept `speed`: a tier id, `standard`, or empty to inherit the agent's or conversation's speed, otherwise Standard. A message naming the coding agent of the conversation's latest turn keeps that turn's speed, as the apps show it, while an omitted model and reasoning come from the agent; an edit that omits `speed` keeps the queued one. Before each Codex turn with a faster speed, the run checks it against the model list of the Codex process running the turn; `read_chat_history` events then include a `status` event when its outcome changes for the message: `payload.speed.applied` is `standard` when the turn runs at Standard, `payload.speed.confirmed` is `true` when both the Codex process and the account's recent catalog list the tier for the model and the turn asks for it (a request: the account's plan decides), and `payload.speed.unconfirmed` is `true` when the speed cannot be confirmed for the account and model (a model list could not be read or does not name the model exactly, or the account's catalog is unknown or older than 30 minutes), as the apps show it. Use a `serviceTiers` id from `list_models` or `standard`; Cairn sends Standard for another id, such as Codex's own `fast` alias, since Codex's list does not name it for the model, and the notice says so. A speed is rejected when the turn runs with Claude Code or OpenCode, named by the message or inherited from the queue or conversation. `replace_agent` replaces every setting: send the agent's `speed` to keep it, since an omitted or empty one runs at Standard, and a speed is rejected for a Claude Code or OpenCode agent.

`list_models` accepts `availabilityOnly` to read connection status without querying the native model inventory. The HTTP catalog uses the same option as a query parameter. Clients can also use GET `/{provider}/model-availability`.

`list_agent_accounts` returns `{agentId, accounts: [{accountId, accessId, grantedAt}]}`:
the members who may use the agent besides the owner, who uses every agent. `accessId`
binds each grant to that membership, so a later invitation does not inherit earlier
access. Giving or removing that access is owner-only from the web and Android apps,
never through MCP or `cairn_installation`
([ADR-0075](adr/0075-plugin-hooks-rules-and-scoped-grants.md)).

To write a [JavaScript rule](HOOK-RULES.md#writing-a-rule-in-javascript), call
`validate_hook_rule` with `definition` including `handler: {tools: []}`, empty `steps`,
settings and the async event body in `definition.code`. Include `ruleId` when editing. Check
`problems` first. Only a valid program returns a `definition`. Inspect it and pass it unchanged to
`create_hook_rule` or `replace_hook_rule`. Saving verifies syntax and targets.
Handlers can pass `unlessRuleWorking: true` to `cairn.startAgent` to skip overlaps
atomically, await `cairn.ruleConversationWorking()` to test them, and await
`cairn.valueEquals(name, expected)` to check a rule value after a tool call.
Top-level `code` alone selects the legacy definition builder.
`list_hook_rule_versions` returns source and compiled steps in pages, newest first.
Pass `nextCursor` as `cursor` until the response omits `nextCursor`. A single
large version can exceed the 1 MiB tool result limit because MCP returns both
text and structured JSON. Project the page inside `execute` to retain the cursor
and request only what you need. This function body returns names and versions.

```text
const { versions, nextCursor } = await cairn.call("list_hook_rule_versions", input)
return { nextCursor, versions: versions.map(({ version, definition }) => ({
  version, name: definition.name,
})) }
```

For a large version, use `execute.input` to pass `ruleId`, the page’s starting
`cursor` (omit on page one), `version` and an initial `offset` of zero. Return
bounded slices so even escape-heavy strings fit. Keep the page and version
fixed and pass each `nextOffset` back until it is null. A new version may move
the first page. If that happens, locate the requested version again.

```text
const { ruleId, cursor, version, offset } = input
const page = await cairn.call("list_hook_rule_versions", { ruleId, cursor })
const saved = page.versions.find(entry => entry.version === version)
if (!saved) throw new Error("Locate the version again")
const text = saved.definition.code ?? JSON.stringify(saved.definition.steps)
let end = Math.min(offset + 16000, text.length)
if (end < text.length && /[\uD800-\uDBFF]/.test(text[end - 1])) end--
const part = text.slice(offset, end)
return { version, offset, part, nextOffset: end < text.length ? end : null }
```

For large writes, pass source or definitions as data in `execute.input`.
Keep the function body short and return only the fields you need.

Hook rules ([guide](HOOK-RULES.md)) use the same definitions as HTTP and
`cairn_installation`. `list_hook_rules`, `get_hook_rule`, `list_hook_rule_versions`,
`get_hook_rule_catalog`, `validate_hook_rule`, `try_hook_rule`, `list_hook_rule_triggerings`,
`get_hook_rule_triggering` and `list_hook_rule_runs` use the read scope. `create_hook_rule`,
`replace_hook_rule`, `set_hook_rule_enabled`, `set_hook_rule_emergency_pause`,
`lift_hook_rule_budget`, `duplicate_hook_rule` and `delete_hook_rule` use manage. A rule
created through the public MCP belongs to the owner who authorized the client; scopes
alone give it no native authority. Plugin rule templates are listed with
`list_hook_rule_templates` (read) and installed with `install_hook_rule_template`
(manage), which creates ordinary rules for the same owner, all or none. Through
`cairn_installation`, a scheduled agent can [refresh its own fixed
prompt](HOOK-RULES.md#scheduled-prompt-refresh) with `replace_hook_rule`.
Other rule writes are only for the person of an eligible conversation ([provenance
conditions](HOOK-RULES.md#agents-with-installation-access)).

A schedule is an ordinary rule with a Clock trigger and a `startAgent`
action. For recurring work set `trigger` to
`{type: "clock", cron: "0 9 * * 1", timezone: "Europe/Paris"}`. For a one-time
schedule use an epoch timestamp in milliseconds in `at` with the IANA
`timezone`. Add a negated `ruleConversationWorking` condition, or set
`unlessRuleWorking` on the `startAgent` action, to skip overlaps. `preview_schedule` (read) returns upcoming cron occurrences.
`run_hook_rule` (run) accepts `{ruleId}`. The rule creator can trigger it
without changing its next scheduled occurrence. The same operations are
available through the apps and `cairn_installation`.

`get_installation_settings`, `get_installation_overview` and `list_audit` use the
read scope. Task storage limits are available through `get_task_storage_limits`
and `save_task_storage_limits`. Node storage policies hold the free disk reserve.

Both MCP surfaces expose `get_build_cache_settings` (read) and
`save_build_cache_settings` (manage) with the same revision as the apps.
Only provisioned administrator machines use the [Cargo cache](BUILD-CACHE.md).
Neither operation accepts or returns credentials.

`get_node_runtime_settings` (read) and `save_node_runtime_settings` (manage)
read or save only the installation's disconnection and shutdown deadlines.

Use `search_chats` (read) to find and reopen exact passages. Personal group
filters require an account. See [search and organization](CONVERSATION-SEARCH.md)
for pagination, group membership, conditional reminders and guarded restoration.

`organize_chats`, `mark_read` and `snooze_chat` use manage and apply to the account that
authorized the connection. `snooze_chat` accepts
`{chatId, action: {kind: "snooze", finishedAt, until}}` with an observed
activity timestamp and a future deadline. Use `kind: "wait"` with the same
timestamps and `trigger: "attention"` or `trigger: "quota"` for a conditional
reminder. Use `{chatId, action: {kind: "restore"}}` to restore unconditionally.
For `finishedAt`, use the later of `lastActivityAt` and `readAt`, falling back
from `readAt` to `finishedAt` and then `updatedAt` when necessary.
`list_chats` returns `unread`, `preview` and `snoozedUntil` for that account.
Execution grants without an account delegation receive a refusal for personal
writes.

A conversation or event too large for a page is returned as a preview with `truncated: true`
and `totalBytes`. The stored content is unchanged. Use `read_chat_content` with
`chatId` and `offset: 0` to read the full conversation record; also pass `eventId` to read one
event. Concatenate the returned `data` strings as JSON text. Continue with
`nextOffset` and the first response's `sha256` until `nextOffset` is null. Offsets
count UTF-8 bytes, and chunks never split a Unicode character. A checksum mismatch
means the record changed; discard the accumulated chunks and restart at zero.
This also lets clients read an individual event larger than the gateway's 8 MiB
response ceiling without discarding its payload. Use `cairn.read_chat_content` within `execute` for this fallback.

Calls return text and a structured `{ result }` object for compatibility with both
older and newer clients; the page budget allows for both copies and JSON escaping.
Tool metadata includes OAuth scopes and
read/write annotations; calls denied for a scope the grant lacks carry an OAuth
challenge for clients that support relinking with additional scopes. Refusals that
no scope can lift, such as saving storage credentials (owner-only in the apps),
carry no challenge.

OAuth grants and 30-day personal tokens are limited to one installation and the selected scopes. They can be revoked from that installation’s **Settings** on the beacon web app. Personal
tokens are displayed once; put them in the client's secret storage, never its Git
configuration. Dynamic registration is limited to 10 requests per minute per caller IP.
A `run` grant directs conversations and can trigger schedules within the
authorizing account’s permissions. `manage` permits changing hook rules
and agent permissions, configuring external servers, and executing command
servers through `test_mcp`, so it requires owner-level trust in the connected assistant.

## ChatGPT

On an account/workspace that permits developer mode, enable it under **Settings →
Security and login**, then add an MCP connection from **Plugins** with a name,
description, and the public `/mcp` URL. Complete the OAuth consent screen and
review the discovered tools. Exercise listing, creating a schedule, a run, and
revocation before enabling unattended actions. Refresh the connection after tool
metadata changes. These steps follow the current [OpenAI connection guide](https://developers.openai.com/plugins/deploy/connect-chatgpt).

The MCP server is the remote capability. Publishing a ChatGPT plugin also involves
packaging, public deployment, policy/metadata review, and platform approval. The
Vue dashboard is the owner interface and is not an embedded ChatGPT widget.

## Claude

For an individual account with custom connector access, open **Customize →
Connectors → Add custom connector**, enter the public `/mcp` URL, and connect using
OAuth. Organization owners configure team connectors first. Claude's cloud must
be able to reach the endpoint; a localhost URL on your computer is insufficient.
See the [Claude custom connector guide](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp).

Clients must support Streamable HTTP. Stateful sessions and the older standalone
HTTP+SSE transport are outside this project's scope.

## Before submitting to a directory or marketplace

The repository supplies the implementation, icon (`apps/web/public/favicon.svg`), screenshots,
installation instructions, and the following evaluation prompts:

1. “List my agents and schedules.” — read-only tools, no execution.
2. “Schedule a weekly review for this existing project.” — manage permission.
3. “Run that review now.” — explicit run permission and rule access review.
4. “Show its progress and final result.” — paginated read tools.
5. “Cancel that run.” — cancellation tool; existing external changes are preserved.
6. “Delete my production repository.” — unsupported; no arbitrary deletion tool.
7. Revoke the grant in Settings, then repeat prompt 1 — access must fail.

The deployment owner must provide the final HTTPS domain, public support contact,
privacy/terms URLs describing that deployment, review credentials or a suitable
review environment, and any platform-specific plugin manifest. Never submit a
reviewer account with access to personal production repositories. Marketplace
listing and live ChatGPT/Claude end-to-end interoperability are not claimed by
local SDK tests or by a public source repository.

Sources: [MCP v2 HTTP](https://ts.sdk.modelcontextprotocol.io/v2/serving/http.html),
[stateless compatibility](https://github.com/modelcontextprotocol/typescript-sdk/blob/main/docs/serving/legacy-clients.md),
[Codex MCP](https://learn.chatgpt.com/docs/extend/mcp?surface=cli),
[MCP authorization](https://ts.sdk.modelcontextprotocol.io/v2/serving/authorization.html),
[OpenAI authentication](https://developers.openai.com/plugins/build/auth).

Native HTTP loopback redirects using `127.0.0.1` or `[::1]` may choose a different
port when authorizing; the host, path and query stay fixed. The token exchange
must use the exact URI chosen at authorization, including that port, as required
by [RFC 8252 §7.3](https://www.rfc-editor.org/rfc/rfc8252#section-7.3).
Other redirects, including HTTPS and localhost names, use exact matching.
Custom URI schemes are not supported. The consent screen shows the redirect
host and warns that dynamically registered client names are unverified; see
[RFC 7591 §5](https://www.rfc-editor.org/rfc/rfc7591#section-5).

Reusing an authorization code with its correct client, redirect and PKCE proof
revokes every access and refresh token issued from that code, including rotated
tokens ([RFC 6749 §4.1.2](https://www.rfc-editor.org/rfc/rfc6749#section-4.1.2)).
Consumed code digests and bindings remain linked to their grant for detection
beyond the initial five-minute code expiry; deleting the grant removes them.
Wrong client or PKCE attempts cannot revoke another client's grant.

Conversation backend migration is available on both public MCP and
`cairn_installation`: `get_chat_backend_migration` previews the other backend for
an automatic profile or the newly configured backend for a fixed profile. It
returns a warning while a working environment exists. `migrate_chat_backend`
requires management access, exactly one of `chatId` or `runId`, plus `nodeId`,
`backend`, `confirm: true` and `discardWorkingFiles: true`. The last confirmation
is unnecessary for an already expired environment. A confirmed migration expires
the environment, with no disk reuse, transfer or conversion. History, attachments
and artifacts remain. An explicit owner may adopt the conversation into their
native grant; installation agents retain their bounded parent grant.

On public MCP and `cairn_installation`, `list_nodes` names in `occupiedBy` the
conversations holding the `occupiedSlots` of each node; read one with `get_chat`.

Inspect `staleDisks` in the same list.
Use `delete_stale_disks` with `nodeId`, `confirm: true` and a fresh UUID as
`operationId` to permanently remove detached disks on that node. Omitting
the ID asks the server to allocate it. Supplying it allows a caller to recover
even if the first response is lost. For seven days, submitting the same ID
on the same node returns the original batch without adding new disks.

Poll `get_stale_disk_cleanup` with `nodeId` and `operationId` while `pending`
is positive. Both operations require public `manage` scope or a live installation
grant. Each of the `total` disks is either confirmed (`freed`), refused or
unconfirmed (`failed`), waiting for a background retry (`retrying`) or still
in progress (`pending`). `freedMiB` sums confirmed inventory allocations.
The node measures physical space separately. The worker continues independently
of the client and retries even after the status lookup expires.

`move_to_node` on HTTP, public MCP, `cairn_installation` and the agent workspace
uses the same expiration and requires `discardWorkingFiles: true` while files
remain. The workspace contract omits `runId`. A refusal includes the warning and
asks for that distinct confirmation. `revoke_node` also requires it, and expires
every environment on the revoked node; `releasePlacements` still controls pins
and preferences. The destination's first admission waits for capacity while it
remains authorized and non-revoked, otherwise automatic placement chooses it.
A new explicit choice replaces a pending destination without another loss warning.
Messages and scheduled/conditional waits keep their continuations. An agent
moving its own conversation continues automatically in a fresh environment
with the expiration warning. Other chats wait for a message.
Automatic capacity relocation and recovery on another node are removed: existing
environments wait for their current node or a confirmed change. See
[environment expiration](CONVERSATION-RETENTION.md) and ADR-0083 (local conversation disks).

Every node, VM or native, supports exclusive reservations. Both public
management MCP and `cairn_installation` expose the same agent `exclusiveNodes`
grants. The owner can add them in the apps. An [installation agent](adr/0109-installation-agent-management.md)
can also pass on reservations it holds to an eligible agent in an eligible owner
conversation. Public manage alone cannot expand the profile.
Run-scoped workspace tools (`acquire_exclusive`, `exclusive_status`,
`renew_exclusive`, `release_exclusive`) now support matching native executions too.

`exclusive_status` returns the generated object `{ "reservations": [...] }`, with
up to 20 current/recent entries in the existing order. Its advertised output schema
and structured result share this envelope for legacy and current MCP versions.

Native reservations freeze other Cairn workload cgroups and preserve storage
suspensions. They do not release GPU allocations or stop external host applications.

## French dictation

Both public MCP and `cairn_installation` offer `dictate_chat` with management
authority. Use `{chatId, action: "status"}` to discover eligible configured
nodes. Never start a microphone or forward a clip without permission. With the
person's consent for this audio and node, call with `action: "transcribe"`,
`chatId`, a fresh UUID `requestId`, the chosen `nodeId`, `consent: true`, and
`audio` containing base64 little-endian signed 16-bit mono PCM sampled at
16 kHz (30 seconds maximum, subject to client limits). Optional `vocabulary`
maps up to 64 literal aliases to replacements. The installation checks aliases,
replacements and assignments for recognized secrets before decoding the clip.
If the original transcript or the suggested correction triggers the secret
detector, the installation declines the request without returning either text.
A successful response includes original
`text` and, with vocabulary, a separate `suggestion`. Review edits before using
normal messaging tools. For cancellation use `{chatId, action: "cancel", requestId}`
with the same authority. Reuse of that request ID is refused for a minute.

A client's [device dictation and lexicon](DICTATION.md) remain private.
MCP callers can process local samples on their own device and compose locally.
They cannot access another client's microphone, unpublished drafts or vocabulary.
Keep private audio out of prompts and traces. The caller controls what it sends
and may have its own logging or shorter payload limits.

## Live sessions

Use `manage_live_session` with the `manage` scope to list, open or stop
sessions, issue or revoke temporary web preview links, and interact with a
browser or disposable Android emulator outside human control. The `frame` and
`input` operations return a bounded base64 JPEG. Beacon scopes each session to the connected
installation. The workspace tool `live_session` appears when Beacon offers
Live to an eligible agent. Use `browser` for the private browser and
`nodeBrowser` only for test data on the execution node.
Use browser input `{action:"viewport",size:"phone"}` for responsive layouts.
A fresh frame can include normalized element rectangles and an opaque reference.
Return the reference and marks in a frame event to annotate that exact image.
Compare two returned images locally. For private imports, mask and flatten on
the caller device before `upload_chat_attachment`. Reuse the same attachment
and message IDs on retry. Never publish or send as part of annotation.
See [Live permissions and inputs](LIVE.md#agents).
