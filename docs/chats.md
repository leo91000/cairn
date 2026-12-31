# Agent and project chats

The composer lets you choose **Codex**, **Claude Code**, **OpenCode** or **Antigravity** per message. Changing coding agents preserves the same chat and files, and starts a fresh native session with the visible conversation context. Queued messages retain their coding agent; the current turn finishes before a switch. A conversation that moved to its agent's [fallback model](AGENT-ACCOUNTS.md#fallback-model) says why above the composer, with a button that sends the next message to the first model. Messages already queued for that model follow the conversation to the fallback; those that name another one keep it, and a plan keeps the first model when the fallback cannot plan. See [Claude Code](CLAUDE-CODE.md) for context limits and recovery behavior.

## Review code changes

Open **Review changes** in the conversation menu. Select a repository and turn,
then choose a comparison. The turn list shows one entry per request in each
repository. **Unavailable** means the comparison could not be captured.
**No changes detected** means the scan found no changes in the files it could
read. Check warnings for omissions. Refresh reloads stored captures and cannot
reconstruct missing ones. **Open latest** switches to the newest revision of
the same comparison in the same repository.
The turn view compares files as the agent found them with the files at the end,
including edits it committed. Other views show changes left outside HEAD, the
branch since its merge base with the configured origin branch, or the last
commit against its first parent. All four are snapshots from the selected turn.
Pushing the same commit does not change file fingerprints.

![File navigation and the selected patch](screenshots/code-review/code-review-desktop.png)

Choose a path to load its patch in pages. Check mode changes and missing
final newlines on either side. Mark files read independently on
each Cairn account. A changed patch opens unread. Wait for a stable comparison
before commenting, as the next sample replaces the previous one. Select either line number
to save a private comment. The same paste protection as other secondary chat
fields masks likely credentials. Review comments have no override for false
positives. The drafts for a repository and comparison follow
you across revisions. Cairn moves a comment only when its excerpt matches exactly
one line on that side of both complete files and the new match is visible
in the patch. Excerpts with redaction markers stay outdated when the file
changes. Review outdated comments and replace or remove them before sending. **Send review** queues the batch
as one ordinary message with quoted excerpts and exact coordinates. Source
lines flagged by the sensitive text detector are replaced with `[redacted]`
in the sent message. The private anchor remains available for relocation. Like any
message it can appear on a shared conversation link. The review and unsent
drafts are never included on the link.

[See three annotations ready to send on mobile](screenshots/code-review/code-review-mobile.png).

**Generate review guide** builds a local checklist for the latest verified
revision, prioritizing unread files, conflict resolution, removals, migrations
and changes to error handling. It runs without a model or network access.
After a new revision arrives, generate another checklist.

### Capture and limits

Capture runs with the working copy's permissions in non-Plan turns. It requires
Git and Python 3.9 or later at the standard Linux paths. No fetch, checkout,
reset or index write is performed. Ignored untracked files and common private
paths are excluded. Files declared binary through Git attributes have no
line preview, even for UTF-8 data. Checking historical attributes also
requires Git with `check-attr --source` support. Capture normalizes text line endings, Git identifier
expansion and common working-tree encodings. Unsupported encodings are
omitted with a warning. External clean filters never run, so their checkout
transformations may appear as changes. Review text passes through the agent output redactor.
Workload reports describe observed changes, including concurrent edits. They
cannot prove who wrote a line. Exact unique renames are detected by content.
Submodule updates show the superproject's recorded commit pointers.
Changes inside nested checkouts are outside the comparison.
Recognizable unchanged imports are excluded after a merge or rebase. Mixed
edits and incomplete history carry warnings. A squash merge can leave only
staged changes with no verifiable parent. These appear as working edits.
Missing parents and remote refs
leave their comparisons unavailable. Deepen the private clone in a subsequent
turn when authorized.

Cairn checks for changes every 30 seconds. Unchanged samples are skipped.
The combined transport budget per turn allows 2 MiB of provisional data and
4 MiB of final comparisons. On a hard stop, the latest available sample
may be the only available evidence. A stop before the first sample can leave
no capture. Failed and interrupted adapters attempt a final capture.
After a failure, the capture has up to five seconds from the first failure
event across all repositories. A stop limits that work to leave time for
the native pause receipt. The
installation keeps the newest 128 comparisons per conversation, including
the other Git views. Review access follows the active conversation, agent
permissions and project configuration. Renaming a project or editing its
description keeps comparisons, drafts and read marks. A deleted project or a
change of checkout path, origin, source, source mode or base branch makes
earlier comparisons and drafts unavailable.

Each checkout is bounded to 65,536 paths and 12 MiB per Git tree or index
listing. The scan reads up to 256 MiB of working files, up to 16 MiB each,
and saves up to 8 MiB of dirty text. It reads files up to 512 KiB first,
prioritizing paths outside vendor directories within each size group. The turn baseline is
private to the workload home and checked by digest. Retries reuse it until a
new turn replaces it. Cleanup also removes abandoned samples older than a day
on subsequent starts. A lost baseline makes the comparison unavailable.
Each report fits in
1 MiB. A view lists up to 400 files. A file patch is limited to 128 KiB and
text blobs to 512 KiB. Truncation, unavailable objects and binary files are
identified. A draft batch accepts up to 32 annotations and 32 KiB of stored
draft data. Each comment can contain up to 2,000 characters. To reject delayed
retries, Cairn remembers the last 1,024 sent or removed comment IDs per
reader, conversation, repository revision and comparison type.

## Fork a conversation

Hover over a message or focus its actions with the keyboard. **Copy message**
copies the visible text, including Markdown. **Fork from this message** opens
the fork dialog with that message selected. Touch screens show the buttons
directly. A partial reply can be copied while it streams.

Open **⋯ → Fork conversation** and choose the latest message or a loaded message
under **Copy through**. Scroll up first for older choices. Cairn opens a separate
chat with the same agent and project. The original can keep running. Only delivered
user text and completed replies are copied. Private answers stay masked. Pending
messages, questions, waits, jobs, plans, tool logs, files, attachments, artifacts
and sharing links stay behind. Links written in messages remain text.

The first new message uses the current agent defaults unless you choose otherwise.
It starts a fresh workspace and native session with bounded conversation context.
Reattach files and push any project changes needed in the fork. Deleting either
conversation leaves the other intact. See [ADR-0098](adr/0098-conversation-forks.md).

## Deliverables

Agents can now publish [persistent deliverables](DELIVERABLES.md): screenshots, videos, audio, PDFs, Markdown, code and downloadable files. Open a card beside a response, or **Files** for the complete gallery. Versions, image comparison and a mobile fullscreen reader remain available after the VM stops.

Chats and task activity use [resumable live streams](STREAMING.md). Multiple browsers can follow the same conversation; refresh and network recovery replay missed events without restarting the agent.

Conversation titles reflect the whole conversation automatically. After a successful reply,
a separate GPT-6 Luna session with `xhigh` reasoning reviews the current title,
all user messages and completed assistant replies in chronological order,
without a message-count limit or truncated bodies. Histories exceeding 64 KB of
serialized input are summarized in ordered segments by the same model; summaries
are combined recursively until they fit. Every segment contributes, including
the beginning and middle of long conversations. Summarization is lossy, but older
exchanges are never simply dropped. Each model request has a two-minute timeout.
It keeps a title that still fits the broader subject and writes a short title in
the conversation's language when the discussion meaningfully changes direction.
Minor follow-ups and acknowledgements should not replace the broader subject. The initial title
remains available immediately; subsequent evaluations are at least five minutes
apart. Pending evaluations coalesce and survive server restarts. Older chats are
evaluated when they receive another completed reply.

This uses an available connected Codex account, including for Claude chats, and
respects that account's capacity and model availability. No separate API key is
needed. Queued Codex work takes priority and cancels a background title request
to release its account slot. The temporary session uses an empty workspace, read-only permissions,
disabled shell/apps/plugins/web search and no conversation tools. Tool output,
reasoning and private question answers are excluded. Failures keep the current
title and retry after the cooldown without interrupting the conversation. A
result made obsolete by newer messages is discarded. Updates reach web and
Android through the existing live stream and do not change the chat's recency.

**Rename conversation** in **Chat details** ("Rename" in Android's ⋮ menu) sets a
title of up to 90 characters, trimmed and without control characters. The title is then
the person's: neither the first message nor automatic evaluation replaces it again, and an
evaluation already in progress is discarded. Saving reads the conversation first, so nothing that
happens while the dialog is open blocks the rename: a message, a turn, an automatic title or a
rename elsewhere. A title that changed meanwhile is never replaced unseen: the dialog names it and
the next save replaces it. A revision that moves between that read and the rename is read once
more; a second refusal from the installation is reported in the dialog. Public MCP
and `cairn_installation` agents rename through `rename_chat`, with the same effect.

Completion is implicit: a reply that ends without a blocked report needs no badge ([ADR-0099](adr/0099-implicit-completion.md)). When an agent reports blocked work, **Blocked** appears beneath the reply with its reason. **View evidence** expands the supporting details, including clickable commit and workflow links; **Hide evidence** collapses it. Reports without evidence use **View details**. An agent can ask a question from the same conversation. These are agent-reported outcomes, and a new reply clears the previous report. The composer remains available while reading the evidence. A failed or interrupted run is reported by Cairn itself, never by the agent.

The conversation reads like the Android app. Your messages sit in a tonal bubble; the agent's replies are plain text under its name. Short conversations sit just above the composer. The agent's actions between two messages collapse into one sentence (for example *Read 2 files, searched once, edited 2 files, ran 2 commands*) with the step count and any failures; expanding it shows a timeline where consecutive reads fold into one step, and each step opens a sheet with its command, output and technical details. While the agent works, the step in progress is left to the working indicator. Deliverables appear as a compact horizontal rail beside the reply. Connection status (**Reconnecting…**, **Updating…**) floats over the conversation instead of moving it.

Routine session updates (connecting, starting, finishing and success) are hidden from chat, including inside tool groups. The working indicator and completion footer provide that status. Failures and unresolved interruptions appear as inline notices; recovered connection retries disappear. Raw lifecycle events remain in run activity for troubleshooting.

On phones, the **Conversations** button opens a searchable conversation selector in a bottom sheet, grouped by Today, Yesterday and Earlier; wider windows keep the Fil beside the conversation. Selecting a conversation keeps each chat’s draft and swaps the conversation in place: the Fil, header and composer stay put, and the previous conversation stays visible (dimmed after a moment) until the selected one is ready, for at most one second before **Loading conversation…** appears. Escape or the close button returns to the current chat. The header floats over the conversation: the title, sharing and the button of the **Conversation panel**. The title opens a card with its full text and, on phones, **Conversations**; wider windows switch conversations from the Fil or with `Ctrl`/`⌘` `K`. The avatar's ring shows that the agent works; a status appears only when it says more: a queue, quota or scheduled wait, a pause, an exclusive suspension, background tasks, or a failed or interrupted response in red. A mark on the panel button says that something inside asks for attention, such as a nearly full context or the execution node. The **Conversation panel** has three tabs. **Overview** holds the full title, agent, status and context, the plan, delegated work and the actions of this conversation: pause, stop, rename, fork, compact, the execution node for owners whenever execution can involve another one, the connection and deletion. **Files** lists its artifacts and **Messages** what the person wrote. It stays beside the conversation on wide windows and opens as a sheet elsewhere; a delegated conversation shows its **Delegated by** link there. Search, navigation, appearance and notification settings stay in the workspace and Settings: on phones, **Back to the Fil** leads to the Fil header's search and the bottom navigation, which a conversation hides along with the global top bar and the separate activity toolbar.

Open **New conversation**, or **New task** on an agent or a project. Project chats select Main agent by default. Choose another agent before the first message; its project, skill, MCP, GitHub and sandbox restrictions still apply. A chat owns one persistent conversation and workspace. It does not create a scheduled task.

Send starts a reply. Steering joins the current turn when possible. The message shows **Waiting for Claude Code** while pending and **Received by Claude Code** once acknowledged. A foreground subagent may delay acknowledgment. Steering does not interrupt an active tool. If the execution node becomes unavailable, Cairn waits for access and retries eligible interruptions within its existing recovery budget. Follow-ups waiting their turn open the composer itself, as on Android: the headline says **Sent when the agent finishes**, or **Queue paused · nothing is sent** with a **Resume** button, and the next message shows with **Now** to steer it into the current turn. **+ N other messages** expands the rest. Selecting a queued message opens its actions: **Send now**, **Edit**, **Pause the queue** or **Resume the queue**, and **Remove from queue**. Reloading preserves in-flight sends without duplicating acknowledged messages. The round button at the end of the composer toolbar follows the Android app: **Send** (arrow) when idle, **Send now** (arrow) during a reply, which joins the agent's current turn, **Queue** (plus) while a paused queue holds messages, while a reply is being stopped or compacts, or when the message changes the agent, model, reasoning or speed, or asks for a plan, and **Save** (check) when editing, which keeps the message where it was unless its new choices need the next turn. While the agent works, typing adds a **Send after this turn** (clock) button that queues the message for the next turn, and an empty field shows **Stop response** instead. Queued messages can be edited or removed until dispatch begins. Pause queue holds follow-ups without stopping the current reply. Stop response and Cancel scheduled wait also stop all active delegated tasks at every depth. What the turn never delivered comes back to the composer of the person who wrote it, and their next message continues the conversation ([ADR-0091](adr/0091-failed-turns-return-unsent-messages.md)). On desktop, Enter sends (into the current turn while the agent works), Shift+Enter adds a line, and Alt+Enter queues for the next turn. Touch keyboards use Enter for a line break.

**Delivery unconfirmed** means Cairn cannot tell if the agent read the message. An implementation approval requires a fresh review of the current plan. You can dismiss its old notice. Check the conversation before choosing **Resend**. It queues a new copy with the original files and settings, leaving your draft and any pause intact. **Dismiss** hides the notice for everyone without sending anything. These actions apply once per message, across devices. Answers to questions can only be dismissed. Messages known to be unsent still return to their author's composer.

The composer options contain searchable model and reasoning selectors for the next message. They use Codex's live `model/list` catalog, including descriptions and each model's supported reasoning levels. Agent settings use the same selectors. Changing model resets reasoning to that model's default; **Agent default** follows the agent configuration. Saved models absent from the current catalog remain visible. Model and reasoning changes need a new turn; they cannot change an already running turn. Queued edits preserve both choices. Drafts stay in the current browser tab across reloads. Submitted messages, queue state, transcripts and working files persist on the server.

Model discovery is authenticated and cached for five minutes per enabled Codex account. Usage polling refreshes it using the existing account session. The picker combines available models, hides catalog-hidden entries except a saved selection, and offers the reasoning levels shared by accounts exposing that model. It offers every speed any enabled account lists for that model and marks a speed as `limited` when some signed-in account able to run the model lacks it or cannot confirm it. Account selection uses fresh catalogs to avoid routing a known model to an account that does not expose it. Discovery failures keep the last catalog with a visible retry status. Custom provider aliases remain supported by the API. [Codex model discovery protocol](https://learn.chatgpt.com/docs/app-server#models).

For OpenCode, `hidden` is catalog presentation metadata, not a general access rule: a selected `provider/model` route remains pinned even if it is deprecated. An `auto/<model>` entry needs at least one available provider route; when every route is deprecated, its parent is hidden and resume rejects it without choosing a different model.

## Speed

Codex models can offer faster **service tiers** in exchange for higher usage. The picker shows a **Speed** row inside the chosen Codex model's card, with **Standard** and every tier that model lists in the live catalog (`model/list` `serviceTiers`, for example `priority`, which Codex names **Fast**). The description under the choices is Codex's own wording for that model and account, such as "1.5x speed, increased usage", followed by a link to [OpenAI's speed page](https://learn.chatgpt.com/docs/agent-configuration/speed). Cairn does not display usage multipliers itself: on 24 October 2026 that page listed Fast at 2.5× and Ultrafast at 8× the Standard rate for included subscription limits, 2× and 6× for purchased credits and Enterprise pay-as-you-go, and API-key billing by tokens; the rates differ per plan and change over time. Ultrafast appears only when the account's catalog offers it (OpenAI limits it to Pro $500, eligible Enterprise and Edu plans).

The speed is independent of the model and the reasoning level: changing either keeps it. **Agent default** / **Conversation default** inherits the agent's or conversation's speed; without one, **Default** is Standard. Codex's app server does not apply a model's catalog `defaultServiceTier` (only Codex's own terminal client does), so Cairn never shows it as the speed in use. Agent settings save a default speed. Each message, including queued ones, keeps the speed chosen when it was written; editing a queued message restores it (an editor that sends no speed keeps it), and steering cannot change the speed of the running turn. Switching to Claude Code or OpenCode drops the speed: they expose no speed setting, and the API rejects a speed for a message whose turn runs with them, whether it names the coding agent or inherits it from the queue or conversation. Messages and agents saved before speeds existed carry none and run at Standard, as they did before.

Codex accepts the tier in `turn/start` and keeps it for the thread, even across `thread/resume`. Cairn therefore sends a tier with every turn: the chosen one, or `default` for Standard and for turns without a speed, so a turn never silently keeps an earlier turn's faster tier. Codex 0.164.0 silently omits a Fast or Ultrafast tier its catalog does not advertise for the model (it passes `flex` through). Routing prefers accounts whose cached catalog confirms the tier: usage polls refresh each account's catalog before it expires, and for speeds a catalog stays authoritative for 30 minutes, since polls skip a busy account. The decision belongs to the turn: just before `turn/start`, each attempt asks the Codex process that will run it for its `model/list`, the catalog Codex itself applies. When that list names the model without the tier, the turn asks for Standard and the conversation shows **This turn runs at Standard speed**. When the list cannot be read, or does not name the model exactly (a custom alias, or a dated version Codex may match to a listed model), the turn still asks for the tier and the conversation shows **Speed not confirmed for this turn**: it may run at Standard. A turn without a chosen model is checked against the model Codex reports for the thread, which its configuration may set; routing only uses the catalog default to order accounts. Codex answers `model/list` with its built-in list, which offers Fast for its main models, when it cannot fetch the account's, and says nothing about it; Cairn's cached account catalogs come from the same call. So a list that names the model without the tier is the account's own and decides: when the process's list or the account's recent cached catalog does so, the turn asks for Standard with the notice above. When both name the tier, the conversation shows **Selected speed requested for this turn**: a request, since the account's plan decides whether it applies, and Cairn does not measure speed. When the account's catalog is unknown or older than 30 minutes, the turn shows **Speed not confirmed for this turn** instead. Notices are recorded only for an attempt Codex accepted. A retried or resumed attempt, possibly on another account, checks again, and the conversation only shows a change of outcome, such as the selected speed after an earlier attempt ran at Standard. A speed must be a `serviceTiers` id from the catalog or `standard`; Codex's list does not name another id, such as its own `fast` alias, so Cairn asks for Standard for it and the notice says so. The picker marks a speed *limited* when some account able to run the model lacks or does not confirm it; the picker label then says the speed is *requested*, as it does when the model's speeds are unknown. Queued messages and the Android agent overview always call a faster speed *requested*, adding *not listed for this model* when the model's catalog lacks it, since each turn reports how it runs. A run without a connected account uses the local Codex catalog the same way, and the speed Cairn sends replaces a `service_tier` set in the host's `~/.codex/config.toml`, which such runs otherwise copy: choose the speed in Cairn instead.

## Plan turns

**Plan** in the composer makes the next messages plan turns: the agent explores and
proposes an approach without changing anything. Each such message shows a **Plan**
badge. The proposal appears as a **Proposed plan** card; **Implement** on the latest
one queues an ordinary message in the same conversation, which runs with the agent's
usual permissions. Turning **Plan** off and writing a message does the same.
Historical proposals without an authored request ID remain visible. Ask for a
fresh Plan proposal before approving one.

A selected or saved Plan choice is never silently converted to an ordinary request. If the current engine cannot run Plan (OpenCode), sending is blocked until you choose Codex, Claude Code or Antigravity, or explicitly turn Plan off. The same rule applies after restoring a draft or switching engines.

Cairn enforces the boundary rather than asking the model to respect it. During a plan
turn the engine's sandbox is read-only with no shell network access, whatever the
agent's access. Connected third-party MCP servers are omitted during Plan because
their `readOnlyHint` is not trusted; Cairn-owned tools retain their policy checks.
`cairn_installation` only offers `read` operations. `cairn_workspace` only offers
`list_nodes`, `exclusive_status`, `ask_questions`, `pending_questions`,
`withdraw_question` and, for an agent that delegates, `task_status`; `open_project`
is unavailable because it imports project files into the runner workspace.
Delegating or cancelling a task, plugin tools and plugin commands are unavailable.
Builds and tests that write files fail. Claude Code runs in its plan permission mode; Codex receives the
`plan` collaboration preset it lists. Subagents of either engine stay inside the
same boundary, including Codex subagents an earlier turn started: the resident Codex
process is replaced for a plan turn and the turn after it. Claude Code's auto-mode
classifier never decides in place of Cairn. Antigravity has no read-only sandbox: its plan turns have no shell, Cairn's hook allows only reading and searching, and they run in a fresh private home that shares only the conversation with the agent's usual state. They are refused in a repository whose working directory or a parent defines `.agents/hooks.json` or `.agents/mcp_config.json`, because Antigravity runs those commands even when Cairn refuses the tool. OpenCode cannot run plan turns. A plan request cannot steer a running turn
that may change files: queue it. One sent to steer while no turn runs waits for its
own plan turn rather than joining a later turn. See
[the plan-turn decision](adr/0080-plan-turns.md), which also records the native
qualification of each engine release.

## Invoking skills with `$`

Type `$` in the composer to list the skills this chat can use: global skills and those of the chat's project that the agent is allowed to access (all accessible projects when the chat has no project). The list filters as you type, matching the name first, then word starts, substrings, letters in order and the description. Each suggestion shows the name, description and Global/project scope. On the web, ↑/↓ move, Enter or Tab inserts and Escape dismisses; clicking works too. On Android, tap a suggestion; Back dismisses the list. The chosen skill is inserted as `$name ` and highlighted in the draft and in sent messages.

The message is stored and displayed exactly as typed. When a reply starts, or a message steers the current turn, the server finds `$name` tokens that match a skill in the run (outside inline and fenced code, not after a letter, `$` or backslash) and appends an `<invoked_skills>` block. That block tells Codex or Claude Code to follow those skills' `SKILL.md` for the request. Tokens like `$HOME`, `$5` or unknown names are left unchanged. The same rules are implemented in `crates/installation/src/skills/mod.rs`, `apps/web/src/skill-mentions.ts` and `SkillMentions.kt`.

## Execution and recovery

All executions use the conversation protocol. Codex uses app-server `thread/start`, `thread/resume`, `turn/start` and `turn/steer`, tested against Codex 0.154.0. Steering includes the active `expectedTurnId`. If that turn has already finished, the message remains pending for the next turn.

`Chats` owns durable user messages and dispatch. `Worker` owns account selection, project locks, timeout budgets, restart fencing and execution. The Rust coding-agent adapters map engine notifications to the shared Activity format. Each active reply has a supervised process; idle chats hold no account or worker slot. Restricted agents run the same adapter inside the isolated environment, with a read-only inbox containing only that run's steering messages.

Messages use client-generated IDs. Requests can be retried without duplicating submissions. On recovery, Codex's persisted user-message client IDs reconcile accepted messages, using paginated turn history when required. A completed saved reply is recovered without another model turn. Interrupted replies continue with the existing workspace and conversation. After a failed or stopped turn, the messages a person wrote that the agent never received come back to their composer; the next message starts a new turn in the same workspace. Messages from rules and agents stay queued behind a pause, as before, and after a failure rules wait until a person starts the next turn. Usage exhaustion follows the existing account failover path.

A stopped chat can resume its saved run with a same-provider model, reasoning or Codex speed choice. An untouched blank model remains blank in the saved request, even while the picker displays the catalog default. If reasoning or speed changes, `preserveModel: true` keeps that blank model instead of replacing it with the displayed default. An empty model without that flag keeps its existing API meaning and resolves to the current catalog default. A failed turn that ended before any process launched returns its message to the person who wrote it, when a person wrote it; send it again to continue. Messages from rules, agents and plugins are held behind a pause instead.

SQLite schema version 4 adds indexed chat messages; records and task runs are preserved. Chat events are excluded from the normal 30-day task-event pruning and event-count cap. Workspace cleanup disables further messages in that conversation.

Validation includes authenticated API boundaries, restricted project access, live steering, queue editing and deduplication, model overrides, account-backed isolated execution, restart and lost-completion recovery, process disconnection, and Chromium/WebKit journeys with desktop/mobile light/dark screenshots.

## Questions during a reply

Codex, Claude Code and OpenCode use the same `cairn_workspace.ask_questions`
interface. It creates a questionnaire and immediately returns its ID. The agent
can continue independent work or end its turn while it waits for the answer. On wide web
windows the questionnaire takes the composer's place, one question at a time, with
numbered choices. It opens with its conversation, or as it arrives when nobody is in
the message field; otherwise it waits in a banner above the composer. **Answer later**
returns to that banner and to the untouched draft. Phones open it as a sheet, and
Android presents the same choices in its native dialog. A question with a single choice to make can also be
answered from the home page on web, and from its notification on Android.

Each question defaults to single choice, or can allow multiple choices with
optional `minChoices` and `maxChoices`. A comment accompanies selected options;
text alone is also accepted. Bounds apply to checked options: a comment cannot
replace a missing choice. Recommendations are visible and never preselected.
Every question needs a response before the group is submitted in one operation.

Questionnaires survive navigation, restarts, turn completion and coding-agent
changes. An explicit `completed` outcome, which an agent reports only to clear
an earlier blocked report, retires unanswered questionnaires. A turn that ends
without an outcome or scheduled wait retires those asked before it started and
keeps its own; `blocked`, plan turns and a relaunched turn that had reported
blocked keep them all. Manual withdrawal supplies neither an answer nor approval.
Answers steer an active turn or start a continuation, including when the
ordinary queue is paused. Selected option IDs and labels remain separate from the comment in
the message the agent receives. Submitted answers are immutable; corrections use
a new chat message. Repeated creation and submission requests are idempotent.

Native question tools are disabled or rejected. Questions and their
notification outbox entries are committed together. See the [questionnaire
contract and examples](USER-QUESTIONS.md) and [ADR-0074](adr/0074-common-agent-question-tool.md).

## Conversation panel

The button at the top right opens what belongs to the conversation:

- **Overview**: Share, Fork, and Pause or Stop while they apply; the current plan;
  the context used; the machine and project it runs on; then the other actions.
- **Files**: every published file, and the gallery to select or clear them.
- **Messages**: the person's own messages, by day, with a search. Older ones load on demand.

On wide web windows the panel floats beside the conversation and a file opens in its
place, so both stay usable; its full-screen button gives the file the whole window. Narrower
windows and phones open the panel as a drawer and a file over the page.

Search (`Ctrl` or `⌘` and `K`) finds conversations, pages, agents, projects and
skills. `Ctrl` or `⌘` and `Enter` gives the typed words to an agent as a new
conversation, which you can still edit before sending.

## Side questions

While Claude Code, Codex or Antigravity works on a reply, you can ask a quick explanatory question
without steering it. Use the side-question icon on the working row (**Ask a side
question**; on Android, **Ask a side question**), or select a passage of an agent
reply and choose **Ask about selection** (on Android, **Ask on the side** in the
text-selection menu). Replies carry no ask action of their own. The question opens a
side panel (a drawer on desktop, a bottom sheet on phones and Android) where the answer
appears, linked back to its reply: **Show reply** scrolls the conversation to it (or,
for a reply outside the loaded history, reopens the panel and says so). Each reply
shows how many side questions it has; that count reopens them, and asking there is
about the whole reply by default. The icon, on the working row or in the conversation header,
reports a pending or unread answer.

A side question never joins the queue, steers the turn, pauses or resumes it, or
enters the conversation's history or native session. It is answered beside the
running turn, from what the engine already knows, with tool calls denied. An operator’s managed-policy hooks may still run and have side effects before a denial:
explain a decision, a term or a step, not "check this file". Answers that would need
tools say so and suggest asking in the conversation. Pending questions can be
withdrawn; cancellation is best effort and cannot undo effects already performed. Up to five can wait at once.

| Coding agent | Side questions |
| --- | --- |
| Claude Code | The streaming CLI's `side_question` control request (the same one as `/btw`), with best-effort withdrawal using `control_cancel_request`. Claude Code denies every tool before it could run, answers in one response from the live conversation (an unfinished tool call is marked as still in progress) and skips its transcript. It still runs `PreToolUse` hooks before that denial; Cairn configures none and ignores user and project settings, so only an operator's managed-policy hooks could run. |
| Codex | The app-server's `thread/sample` (Codex 0.172.0 or later): one response sampled from a copy of the running turn once Codex has recorded its request, withdrawn with `thread/sample/cancel`. A tool call the model attempts there never runs: the question fails instead. A web search enabled for the agent can still run, read-only, on OpenAI's servers within that response. The sample is not written to the thread. Its `/side` conversations (`thread/fork`) keep their tools and stay unused ([ADR-0093](adr/0093-engine-side-questions.md)). |
| Antigravity | ACP forks a temporary copy of the saved conversation when supported. Older agents resume the copy. All tools are refused and the copy and fork are deleted. It answers from the conversation recorded up to the last finished step. |
| OpenCode | Unavailable: it has no side mechanism. |

OpenCode conversations never offer the action, nor does a reply that is starting,
stopping or compacting, one run by a Claude Code release before 2.1.308 or a Codex
release before 0.172.0, or a conversation between replies. CI qualifies the Claude Code
and Codex releases each build ships ([ADR-0093](adr/0093-engine-side-questions.md)). The
side-question panel, when its earlier questions open it, and the API and tools
(`sideQuestionReason`) say why. No second coding agent with write access is started,
and the conversation's own transcript never contains the side question.

During automatic compaction, side questions already accepted wait for compaction
to end; withdrawals remain available. They become unanswered if the reply ends
first, without delaying its completion.

The adapter of the running turn announces when its native session can answer a
side question. Before that (while starting, and again after a resume, retry or
recovery) and between replies, the action is unavailable and the API returns 409
with the reason. Adapters from earlier releases never announce it, so their inbox
never contains side questions they could mistake for steering. Side questions never
delay the reply: admission closes when the native reply ends, before its final
context report or process cleanup. Questions still being answered are withdrawn
and, like those still pending, marked unanswered with an explanation. Retried submissions
return the retained question for the same UUID and content. Once a question is pruned, a small identity marker remains until conversation deletion and any reuse is refused. The answer uses the subscription of the account running
the turn, and secrets masked in the conversation are masked in it too. A conversation
keeps its 30 latest side questions, at most 5 waiting at once, with answers of up to
20,000 characters. An oversized native answer is reported as unanswered without keeping
its text, so it cannot be cut through a secret before redaction. A reply holds at most 10 open side questions at once: those waiting
and those withdrawn while it runs. A question about a whole reply reaches the agent with
the first 2,000 characters of that reply. Clients identify a reply by its stored
event as well as its native item ID, so an ID reused in a later turn does not select
the later reply. Earlier clients can omit the event and use the item-ID lookup; Cairn stores the resolved event so later reuse cannot retarget the saved question. If that ID already appears in multiple turns, the request is refused until it identifies an event.
The encoded side request, including its reply context and JSON envelope, must fit in one
atomic pipe write (4,096 bytes on Linux); a larger request is reported unanswered.
Side controls are attempted once without waiting for the pipe: a busy channel makes
the question unanswered, and withdrawal remains best effort. This
bound keeps a stalled control channel from blocking the main reply or receiving a partial
request. The 4,000-character input limit still applies independently.

## Notifications

Open **Settings → Account** (or the account menu's **Account settings**) and, under **Notifications**, choose **Enable on this device**. Permission is requested only after that click. Web Push can deliver while the app is closed; clicking a notification opens the relevant chat and question. Each device can opt out independently. A browser notification contains no question or answer text. The Android app reads that text from Cairn itself, never from the push, and a locked screen hides it by default.

A device is told about questions, and about the end of a turn: finished, stopped on an error or blocked. Only the last person who wrote in the conversation is told, about ten seconds after the turn ends, and not if they already read the reply, wrote again or stopped the turn themselves. This includes conversations another agent delegated and paused ones, which the Fil does not mark as unread; an agent that will resume by itself, and ordinary replies in a plugin's own channel, stay quiet. A turn that ends on a question, asked in its last minute, is told by that question alone, unless it failed. Each conversation keeps a single end-of-turn notification, which the next one replaces.

On iPhone and iPad, install Cairn using Safari's **Share → Add to Home Screen**, then enable notifications from that installed app. This requires iOS/iPadOS 16.4 or newer ([WebKit guidance](https://webkit.org/blog/13878/web-push-for-web-apps-on-ios-and-ipados/)). Delivery depends on the browser, OS notification settings, and network availability.

The public app must use HTTPS. No notification SaaS account is required: VAPID keys are generated automatically and encrypted with the existing persistent application key, along with browser subscription credentials. Keep the data volume and its encryption key when moving the deployment. Supported push providers are Chrome/Chromium (FCM), Firefox, Safari, and Edge's Windows notification service. The server validates provider endpoints, removes expired subscriptions, and retries temporary failures for up to an hour. It skips notifications for questions already answered. The service worker does not cache pages or authenticated API responses.

Tests cover common questionnaire creation, native-tool rejection, choices with comments, late answers, replay, restart, API authorization, notification retry and expiry, private push content, device enrollment/revocation, notification routing, and desktop/mobile question screens in Chromium and WebKit. Browser automation replaces the OS permission prompt and push provider; actual delivery to a phone requires opting in on that phone.

## Scheduled conversations

In **Rules**, **Schedule an agent** creates a Clock rule. Enter the agent,
optional project, brief, time zone and a recurring cron or one-time date.
**Run now** triggers the current version and opens its history. Each start
opens a fresh conversation with the rule as its origin. From there a person
can reply, answer a questionnaire or view the files and history.

## Plan turns

During Plan, `ask_questions`, `pending_questions` and `withdraw_question` keep the
common questionnaire lifecycle available. Withdrawal only retires a pending
question owned by the current execution and conversation; it never supplies an
answer or authorizes implementation. Questions answered in ordinary chat or made
unnecessary by exploration should be withdrawn. Delegation and tools with external
effects remain unavailable.

Oversized proposed-plan events are sent as bounded source references on app streams and history pages. Web and Android hydrate the complete redacted event through checksum-bound `event-content` chunks before presenting it or committing the cursor; public MCP and `cairn_installation` use the same `read_chat_content` implementation. Content, completion identity, authored request and parent attribution remain intact.
