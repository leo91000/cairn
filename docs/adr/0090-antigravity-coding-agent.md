> Status: accepted. The second native bundle described in "Limitations" has been removed: `agy` ships in the single native tools bundle (1.5 GiB extracted, 768 MiB downloaded), under native host protocol 3. An earlier supervisor can no longer install a version and the node reports it; rerunning its install command updates it ([NATIVE-NODES](../NATIVE-NODES.md#updates-and-removal)).

# Antigravity via the `agy` CLI, bounded by Cairn hooks

Date: 2026-11-22.

## Context

Google publishes the Antigravity CLI (`agy`) without an npm package: an
installer reads a per-platform manifest (`version`, `url`, `sha512`) from Google's
update service. It offers a headless mode (`-p`) in NDJSON (`--input-format
stream-json --output-format stream-json`), resumption via `--conversation <id>`,
per-session settings (`--settings`), an ACP server, and a terminal sandbox. The
following measurements were taken on 1.5.14 with a fake local Gemini server
(`GOOGLE_GEMINI_BASE_URL`) and a synthetic key, without an account:

- All native state (conversations, settings, MCP, hooks, tokens without D-Bus)
  follows `HOME`, under `~/.gemini`. No variable moves this directory alone.
- A `stream-json` process chains messages: a message sent during a turn waits
  for the turn to end and produces its own `result`. `--model <id>
  --effort <level>` selects the model; an unknown level fails without fallback.
- `--mode plan` with `--sandbox` and `--dangerously-skip-permissions` lets the
  shell and `write_file` write to the workspace; the sandbox only refuses direct
  IP access. The `deny` rule `command` has no effect; `command(*)` denies the
  shell. `deny` rules apply even in `always-proceed`; an `ask` rule stops nothing
  in this mode: the tool runs.
- Commands run via bash, each in its own session. When interrupted (including by
  SIGTERM), `agy` leaves them running.
- `agy` resumes a conversation from its database alone (`conversations/<id>.db`)
  in a fresh HOME, including when that folder is a symbolic link, and does not
  load `~/.agents`. On the other hand, it loads plugins and settings from its
  state, which a previous turn can modify.
- `agy` loads `.agents/hooks.json` and `.agents/mcp_config.json` from the working
  directory or git root. Commands in those hooks execute even when Cairn's hook
  denies the tool; `trustedWorkspaces` makes no difference and no setting disables
  them.
- A `PreToolUse` hook receives the name and arguments of every tool, including
  `call_mcp_tool` (`ServerName`, `ToolName`). A hook that fails, times out, or
  returns invalid JSON denies the tool.
- The terms of service (§6) and FAQ, revised after the first version of this ADR,
  authorize a third-party harness to drive the unmodified Antigravity harness,
  headless or over ACP, including as a tool or subagent. They still forbid using
  OAuth tokens directly in third-party software, relaying the raw model, and
  pooling or sharing an account's entitlements across multiple people. A
  violation suspends access to Antigravity only.

## Decision

Antigravity uses ACP v1 starting with `agy` 1.5.21. The Cairn client negotiates
capabilities, opens or resumes a session, and matches each response to its
JSON-RPC request. The Antigravity adapter configures the process, model, and
accounts, then translates ACP events into Cairn events. `stream-json` remains in
use on older nodes and for agents that configure the native terminal sandbox
(`enableTerminalSandbox`), which is not qualified under ACP. An agent's `deny`
rules go through ACP starting with 1.6.2: before that, the ACP worker did not
always apply the rules from its on-disk settings, and those agents stay on
`stream-json`. Native qualification verifies on 1.6.2 that a command and a write
denied by these rules do not execute in an ordinary turn allowed by Cairn's hook.
On explicit resumption, the receipt allows keeping `stream-json` for an
interrupted turn even after an `agy` upgrade, including for an agent whose `deny`
rules now go through ACP.

**Subagents.** ACP does not identify child sessions: it only relays the parent's
call. An `invoke_subagent` call (a `Role` and a `Prompt`, or the pre-1.5
`Subagents` batch) or `swarm` with the `add` action becomes a `subagent` item
carrying the role and instructions, instead of a generic tool. Without a `name`
field, Cairn reads these two tools from the ACP title (`Run <tool>`,
`Running <tool>`, `Run <tool>?`); other unnamed tools keep their title. The call
ends when the child starts. Starting with 1.6.2, ACP keeps the turn open while
`invoke_subagent` children are working: its successful end finishes them. Before
that, in `stream-json` or for `swarm` workers, which may outlive the turn, the
subagent stays running and the end of the turn displays it as stopped. A failed
call yields a failed subagent with `agy`'s message, and a cancellation yields a
stopped subagent. Children's internal steps are not displayed: they live only in
`agy`'s undocumented native state
(`brain/<conversation>/.system_generated/logs/transcript.jsonl`).

Each execution reuses a native process. Cairn sends ACP messages in order, one at
a time, because response chunks identify the session without identifying the
request. The durable receipt restores a completed turn without a new model
request. If an ACP send was recorded before an interruption and its outcome
remains unknown, Cairn asks for a new message. Resume allows a single retry of
the initial message after a confirmed refusal before work begins. After a partial
reply, a tool action, or the refusal of an internal notification, Resume picks up
from the saved session. After a stop, the action resumes in that session from its
history when Cairn received the acknowledgment of the initial message. Stop waits
briefly for the ACP cancellation response before closing `agy`. The relay keeps
reading updates from the same turn during stop. On native nodes and VMs, the
controller first requests cancellation of the active Antigravity turn and waits
up to 1.5 s for its last lines to reach the log. The supervisor briefly gives the
Cairn wrapper time to forward cancellation to `agy` before signaling its
descendants. Forced closure of the environment remains the final step. The client
closes tools still in progress when the turn ends or the channel closes. Activity
indicates that their result remains unconfirmed and keeps the result of tools that
already finished. If the channel closes or returns an invalid frame, Cairn keeps
the partial text already received in the conversation and displays the turn
failure. The manager removes the Resume action when admission of the current
attempt remains uncertain, including if stop interrupts observation of the relay.
An initial or steering message sent without acknowledgment requires a new message.
A stop before the first send preserves proof that the message is still available,
even when `agy` was opening the first session. After the Resume action, a
preparation receipt preserves the original text and attachments. Cairn prepares
the message and validates its size before recording a possible send. The manager
keeps the authorization given by Resume during execution preparation and binds it
to a single attempt at startup. Automatic resumption of a sent turn requires
manager authorization. Without a recorded session, the manager may authorize the
first send with a checkpoint attesting that this message never started.
Resumption keeps the `stream-json` path when the turn's frozen native settings
and the `agy` version require it. Cancellation and end of execution stop `agy`'s
process tree, including its commands' process groups. Both modes reopen the same
conversation identifier in the same working directory.

Native state lives in the run's private HOME (`home/.antigravity`), passed as
`HOME` only to the `agy` process: other tools keep the shell's HOME. Cairn
rewrites the private `settings.json` for ACP. In `stream-json`, Cairn resets this
file and passes settings via `--settings` (`modelProvider`, `deny` rules).
`AGY_CLI_DISABLE_AUTO_UPDATE` prevents updates. ACP starts with
`--process-per-session` and `--disable-telemetry`. Cairn writes the MCP
configuration to `~/.gemini/config/mcp_config.json` and its hooks to
`~/.gemini/config/hooks.json`. The MCP file keeps the allowed tool lists and
execution authorizations, including questionnaires and artifact publication.
Project settings (`.agents/`) remain the repository's.

**Attachments.** Each file keeps its local reference. ACP also receives images if
the server advertises `image`. Since 1.5.27, `audio` signals support for audio
blocks and, with `embeddedContext`, binary video and PDF resources. The type of
ordinary files, stored as `application/octet-stream`, comes from the signatures
recognized by Cairn (WAV, MP3, Ogg, FLAC, M4A, MP4, WebM, PDF). A resource carries
a `urn:uuid:` URI and its bytes in base64. The worker requires a valid identifier,
an ordinary file with no final symlink, a matching SHA-256 digest, and a shared
10 MiB budget before encoding. Outside these limits, for an unknown format, or in
`stream-json`, only the reference is sent. Header recognition does not validate
codecs. Damaged media can make `agy` refuse the entire prompt (ACP error -32602).
With 1.6.0, the local Gemini server received the exact bytes of the PNG, WAV, MP4,
and PDF fixtures. The title-generation model receives a subset.

For native file tools, Cairn activity keeps the paths, status, and edit type. The
content stays in the native session.

**Cairn's hook is the boundary.** It is the Cairn binary itself
(`cairn antigravity-hook`), which reads its policy from a file in the private
HOME:

- ordinary turn: everything is allowed except the native `ask_question` tool,
  replaced by the common questionnaire
  ([ADR-0074](0074-common-agent-question-tool.md)), and MCP tools outside Cairn's
  allowed lists;
- plan turn: read-only allowlist (file reads, listings, searches, Cairn tools
  already restricted by the turn's authorization). Shell, writes, subagents,
  planning, workflows, and any unknown tool are denied. `deny` rules
  (`command(*)`, `write_file(*)`, URL) back up the hook. Unlike Claude Code and
  Codex, **an Antigravity plan turn has no shell**: `agy` has no read-only
  sandbox;
- side question: every tool is denied.

A plan turn enables native `plan` mode to guide the model. The hook enforces
read-only access on native tools, and Cairn's MCP server applies the turn's
permissions to its own tools. A plan turn runs in a fresh HOME: nothing a YOLO
turn wrote to native state (plugins, settings) applies there. Only its
`conversations` folder is a link to the native state's folder, where `agy`
directly resumes and saves the conversation: nothing is copied, and a stopped plan
turn loses nothing. A plan-turn HOME that cannot be deleted fails the turn. The
plan turn is also refused when that folder, or anything inside it (database,
journal, WAL), is a symlink, hard link, or special file: SQLite would write
through it, outside native state. A plan turn or side question is refused, with
the offending path, when the working directory or one of its parents contains
`.agents/hooks.json` or `.agents/mcp_config.json`: those repository commands
cannot be bounded.

**Side questions.** `agy` 1.6.0 advertises `sessionCapabilities.fork` and creates
a second persistent database as soon as `session/fork` runs. Cairn therefore
reserves this operation for a separate process, in a temporary HOME with its own
working directory. Only the conversation database is copied via `VACUUM INTO`,
after the same link check as for a plan. The process receives current broker
credentials, an empty MCP configuration, and the hook that denies all tools. It
starts without auto-approval. The adapter requires a new session identifier. If
the capability is missing or the method is unknown (-32601), ACP resumes the
private copy. Other errors interrupt the question. In `stream-json`, the process
resumes the copy via `--conversation <id>`. The entire HOME disappears when the
question ends, including on cancellation. The main turn receives nothing. The
reply sees the steps already recorded.

**Compaction.** `agy conversations compact` deduplicates on-disk metadata and
keeps a backup in `conversations_precompact`. On 1.6.0, the command also returns
zero when it skips a session modified less than ten minutes ago or with no space
to reclaim. It does not shrink the context sent to the model. For this action,
Cairn resumes the idle session in a clean HOME linked to conversations, with no
MCP and all tools denied. It waits for the ACP session to advertise `compact` and
then sends `/compact` alone. An ordinary message starting with a slash remains
text. The action delivers no message and does not read the queue. It fails if the
session is missing, if restrictions require `stream-json`, if the command is
missing, or if the CLI does not confirm the summary. The UI offers the action
based solely on the frozen settings (the sandbox): it does not know the node's
`agy` version. A conversation with deny rules resumed by an `agy` older than
1.6.2 therefore sees the action refused at launch. On 1.6.0, success produces
`end_turn` with output tokens, no reply text, and no failure diagnostic. A model
refusal can also produce `end_turn` with a warning and no tokens. The native test
verifies the presence of `<CONTEXT_SUMMARY>` on resumption. This summary includes
recent requests and the native command. Visible history and Cairn's latest reply
remain unchanged.

**Accounts.** An Antigravity account is one of:

- a Gemini API key (`GEMINI_API_KEY`, `modelProvider: gemini`);
- Google Cloud credentials (service account or `authorized_user` JSON file,
  project and region), installed as a private file pointed to by
  `GOOGLE_APPLICATION_CREDENTIALS` with `AGY_ADC_AUTH=true`;
- a Google account signed in via `agy acp --login`: Cairn displays Google's link
  and forwards the pasted code, as for Claude Code. Cairn stores and forwards the
  token, but only unmodified `agy` uses it with Google: Cairn does not call
  Google APIs itself with that token. Web and Android remind the user, without a
  confirmation step, that the account must remain personal: the terms forbid
  sharing access.

Secrets remain in the encrypted vault and pass only through the run's existing
broker. Google Cloud credentials are provided as-is to the run: an
`authorized_user` file therefore contains its refresh token, as chosen by the
user. The manager lists models in a private temporary directory, deleted
afterward. On the execution node, the Google Cloud credentials file and access
token are deleted at the end of every launch, including cancellation, along with
temporary files from an interrupted write: the run's HOME may be a durable disk on
a native node or microVM. Measured with a test account: without D-Bus, `agy` writes
the OAuth token (`oauth2.Token` format: `access_token`, `refresh_token`, `expiry`)
to `~/.gemini/antigravity-cli/antigravity-oauth-token`, and works with the access
token alone. **The refresh token stays on the manager**: a run receives a file
without it. To renew the access token, the manager writes the full token, marked
expired, into a private temporary directory and runs `agy models` there; `agy`
refreshes it itself, and Cairn never embeds the CLI's OAuth client secret. An
`agy` process does not reread its file: when its token expires during a turn, the
step fails (`token expired and refresh token is not set`). The adapter then
obtains a new token from the broker and relaunches the same conversation with a
resumption instruction, at most 48 times per turn. In ACP, this instruction
resumes from the session's history for an already-received message. If expiration
happens before the message is acknowledged, the user sends a new message.

The owner can read an active Google account's quotas with the check button in
Connections. The manager uses `agy usage --json` starting with version 1.5.22 and
`agy -p /usage --output-format json` on earlier versions, in a private temporary
HOME with only the access token. The request does not depend on the sample age,
and the usual Connections refresh displays the results, kept in memory until the
manager restarts or the account reconnects. The tools expose the latest sample to
authorized agents, and checking remains an owner action. A Gemini API key and a
Google Cloud project keep their Google dashboards.

Qualification of 1.6.0 uses a synthetic account and a local HTTPS server with no
external relay. The JSON keeps `command.data.groups`. Only windows with a known
fraction between zero and one are representable. Unit-count balances and purely
informational groups are omitted. Without a valid window, or with a manager whose
CLI does not know `usage`, the reading is unavailable and the last sample remains
visible on failure.

The reading shows model groups, remaining quota, and reset time when known. The
CLI may report a placeholder time for windows not yet used. The reading omits
those times and marks the windows in the informational `antigravityQuota` field.
This field keeps groups distinct from the usage that governs admission. A
confirmed quota error triggers shared exhaustion. The account becomes eligible
again after the existing five-minute admission delay. The turn keeps the reset
reported by the provider when available. Resuming the turn after a quota refusal
requires explicit action. A structured violation of the Gemini API daily quota
also constitutes a confirmed quota refusal.

For a temporary capacity refusal or rate limit, Cairn keeps the validated
`AGY_ERROR` diagnostic fields. If ACP surfaces the error in a response chunk,
Cairn verifies that the same diagnostic arrived on the `agy` process's error
stream during the prompt. It redirects native diagnostics to that stream with
`--log-file /dev/stderr`. Starting with 1.6.3, the chunk can replace the error
with a message for the user, such as "You have exhausted your quota on this
model."; Cairn then reads the reason and reset time from the last executor error
logged for that prompt. A logged executor error that no warning accounts for fails
the turn and requires a new message. So does a final warning without a logged
error when the reply has no token usage; with usage, that text is an answer. Cairn
keeps the logged executor errors apart from other output, and losing one counts as
an unaccounted error. Subagents share the log, and a failed one can wake the main
agent after its own refusal. Once one starts or resumes, any warning in the turn
can be a refusal, its text must agree with the logged error it takes, and an
unaccounted error does not fail a turn that ends with an answer. Confirming a
refusal or account exhaustion requires this native diagnostic. A corrupted
structured diagnostic prevents automatic retry. A warning corroborated by a
truncated diagnostic signals turn failure and requires a new message. Cairn tracks
bounded retry of a confirmed failed turn. An automatic retry waits at least the
provider delay and the end of the previous execution. Only a refusal confirmed
before a response or tool call allows automatic retry. A turn where a follow-up
message was sent to the native engine requires a new message. The manager consumes
retry authorization before starting the process. If the outcome of that retry or
the session cannot be confirmed, a new message is required to continue with the
preserved files. 429 refusals with no specific reason can be retried manually if
the session was recorded, or handed off to another engine.

**Catalog.** `agy models` lists identifiers that include the level
(`gemini-4-neon-high`). Cairn groups them into a model and its reasoning levels.
At launch, Cairn resolves the chosen model and level in the catalog of the leased
account type and passes the native identifier to ACP or `--model`. If the ACP
session does not offer the requested model, Cairn reports the refusal before
sending the message. The catalog depends on the account type; an agent without a
model takes the first model of the leased account type. When listing an account
type fails, the catalog is kept for only 30 seconds, and launch re-lists a missing
type instead of refusing the account.

**Access.** Like OpenCode, Antigravity requires YOLO access: its sandbox matches
neither Cairn's read-only nor workspace-write modes.

**Version.** Each build resolves the current version from the official
`linux_amd64` manifest (the image is x86_64 only), verifies its SHA-512, and
installs exactly that version; `AGY_CLI_DISABLE_AUTO_UPDATE=true` prevents any
update. CI qualification runs the resolved binary against a fake Gemini server.

## Limitations

- The binary (about 260 MB) does not fit inside the 1 GiB budget of the native
  node tools bundle, imposed by already-installed supervisors. It ships in a
  second native bundle that contains only `agy`, with its own budget; an earlier
  supervisor does not know about it and its nodes refuse Antigravity.
- The token file format is undocumented by Google. It was measured on 1.5.14 with
  a test account; Cairn's fixture reproduces it. CI qualification cannot verify it
  without a Google account: a new `agy` version that changed it would fail Google
  accounts ("Reconnect"), not the others.
- Cairn sees `agy`'s commands by walking its descendants every 250 ms and on stop.
  A detached command (`nohup … &`) whose shell exits before being seen leaves this
  tree: as with other engines, only environment cleanup stops it (the per-turn
  subreaper in a microVM).
- No speed setting and no context-fill measurement.
