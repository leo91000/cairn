# Restart recovery

Active runs pause during graceful shutdown and automatically resume when the worker starts again. After unexpected process or container loss, recovery first checks whether continuation is safe. The run ID, activity log, agent conversation, workspace (including uncommitted changes), agent policy and selected skills survive. The browser retries failed activity requests automatically.

Recovery uses the account with the most available usage at the time of resumption. If no account is available, the run waits. Downtime does not consume the remaining execution budget. The worker checkpoints this budget every five seconds and during transitions; a hard crash can restore up to five seconds of budget since the last checkpoint. Explicitly choosing **Resume** gives the conversation a new timeout budget.

Explicit cancellations stay stopped. Failed and cancelled runs with retained history offer **Resume** in the run view. **Run again** starts a separate run with current task instructions. Runs that completed before shutdown are finalized from their checkpoint without starting another model turn. A missing checkpoint or lost retained session requires manual review.

## Native turns during planned restarts

On SIGTERM the manager closes native continuation admission and gives all
in-flight deliveries a shared two seconds to acknowledge or refuse the input.
Stop and node maintenance can still interrupt them. Reaching the deadline
leaves the launch claim intact.

During worker shutdown or node maintenance, the worker asks the controller to
stop the active provider turn while the relay is still connected. It drains the
output and saves the matching stop receipt before the environment is fenced.
Recovery continues the saved session with the same input marked as launched.
It preserves the original native admission deadline and quota checks. A planned
pause does not spend a controller failure retry.

Antigravity also has to report the disposition of the interrupted input. For
an acknowledged ACP prompt, the adapter continues from saved history. Pending
deliveries still require confirmation. A crash, a lost node, an older controller
or a forced stop can leave a dispatched continuation without proof. In that case
Cairn asks for a new message when it cannot establish a safe continuation. A
scheduled wakeup already dispatched remains subject to its own replay guard.

## Dispatched native continuations

After fencing the previous attempt, the worker can bind an unresolved claim
to its original provider, session and message. A replacement goes through
normal node, account, budget and permission checks. The adapter checks the
session on that node before sending input. Stop cancels recovery and queue
pause holds it. A wakeup retains its claim and the worker reauthorizes its
private observation at launch.

The same check applies when the manager keeps running but loses the answer to a
scheduled Codex wakeup sent into a retained environment. The run stays queued
while the previous attempt is fenced, spends one controller recovery and keeps
its original deadline. If its node stays unavailable past that deadline, the
turn fails as uncertain. Stop, a proven refusal, a provider failure or an
acknowledged input follow their own rules. Another message or provider whose
answer is lost this way stays uncertain.

Codex reads every page of the saved thread at a stable revision. One exact
user-message client ID lets it restore a finished reply or continue from
history without resending the request or attachments. An identified history
without that ID allows delivery with the original ID only if no prior
acknowledgement requires its presence. OpenCode needs a saved submission
receipt matching the session, input and original prompt key. It checks the
inbox and transcript and can reuse only that key for a missing prompt.

Claude Code continues only input its session received. Before sending a native
continuation, the adapter saves the message, session and wire UUID. It adds each
message or answer sent during the turn before sending it. After the previous
attempt is fenced, the session transcript must hold an entry for every saved
UUID. The adapter then restores a finished reply, or sends a short continuation
prompt without the request or its attachments, and acknowledges the messages
already received without sending them again. A missing entry cannot rule out
delivery, so the whole turn stays uncertain. This includes messages Claude Code
merged into one entry, which keeps only the last UUID. It also
includes a message still queued behind a running tool, even when a planned pause
stops a turn that was already reconciling.

A reconciliation keeps the deadline of the environment that held the
conversation. Once it passes, the turn fails as uncertain. A reconciliation that
fails before it starts has the same outcome, whatever stopped it. An exhausted
execution budget or an error confirmed about the previous attempt is reported as
such. None of these outcomes replays the input.

Ambiguous evidence, a missing session or an unsupported adapter leaves the
input protected against replay. Check partial output before sending a new
message. A delivery receipt cannot establish which external actions finished.

## Process and container ownership

Chat recovery requests thread metadata without embedding its history, then pages turn metadata and items, 100 per request: each request is a round trip to the execution environment, so reading one item at a time delayed every resume by minutes on long conversations. It retains user message receipts (including messages steered into an existing turn) and the final assistant answer, discarding historical tool output after reading each page. Codex summary view alone is insufficient because it omits steered messages. This prevents long histories from overflowing a single RPC response and prevents accepted messages from being sent twice. Codex shortens each listed item to about 250 KB, which keeps a page within about 25 MB. Codex frames have no size limit of their own; MCP frames are limited to 2 MB, with an explicit transport error when exceeded.

Each attempt records its own failure separately from the last successful result. A failed attempt displays that failure, never a previous reply or partial assistant commentary. Starting another attempt clears the error; dismissing the chat alert hides it until a new failure or page reload.

The worker records a supervisor's PID, Linux boot ID and process start time before allowing it to launch Codex. The supervisor watches its IPC connection and terminates its child process group when its manager disappears. Recovery verifies this identity and waits for the old process to stop before launching a replacement.

Isolated executions use unique attempt IDs. The broker serializes start/stop requests and retains stop markers in its dedicated `/runner-state` volume, rejecting late starts even after its own restart. Recovery requires confirmation that the old container was removed. If Docker or the broker is unavailable, the run remains queued with a recovery message; its project and account stay reserved. Credentials are recovered and removed only after the previous execution is fenced. Fresh MCP grants and scoped credentials are issued for the next attempt.

Prepared workspaces and private Codex homes remain under `/data/runs/<run-id>`. If shutdown interrupted workspace preparation, recovery creates a separate workspace generation instead of overwriting partially prepared files. Current agent access and saved paths are revalidated. A lost session or invalid workspace produces a visible failure rather than restarting the original prompt from scratch.

## Native first-message recovery

Starting the runner client can precede the agent by several minutes. The
client initially allows 180 seconds for turn startup. On successive polls,
an increase in distinct preparation phases or work completed by that attempt
renews the 180-second interval, up to eight minutes total. If Linux
pressure stall information shows at least 20% full I/O stalls or
50% CPU contention over ten seconds, the initial allowance rises to five
minutes. Sustained pressure alone cannot renew it. Missing pressure data
keeps the normal allowance. Once the native controller authenticates
the environment, a separate 180-second allowance covers provider startup,
including the first command’s preparation and acknowledgement. Other control
requests and storage-gated continuations keep their existing limits.
The controller records the elapsed time at the turn-start event, before
waiting for the output log. The client allows up to 30 additional seconds
to read a delayed cursor for an on-time start. A lost start response allows one retry of the
same cursor read without submitting the turn again. Explicit recovery
cutoffs, execution limits, cancellation and lease fencing remain in force.

A recovered continuation keeps the cutoff of the environment it replaces, which
can be hours away. This leaves room for a long storage wait or a slow workspace
preparation. The client stops watching earlier when nothing shows that the start
can still happen: after 30 seconds if the controller has neither the environment
nor a receipt for the turn, or after eight minutes without an advance in
preparation or an answer from a connected environment. Windows nodes report no
advance, so their preparation has eight minutes in total.

The turn fails with its reason if stopping that environment proves that the input
was never sent, or if the environment recorded its own exit code, such as a
helper error. Otherwise the delivery stays uncertain. Before the cutoff, a
scheduled Codex wakeup then goes through the same check as
[a lost answer](#dispatched-native-continuations). Other continuations ask for a
new message. The input is never replayed blindly.

For the first native message the manager records both the message ID and
the controller turn ID. It asks the controller to seal that turn when fencing
the attempt. Only an authenticated refusal for the matching attempt and turn
can undo the relay launch claim. A missing session or lost response alone
cannot authorize replay. The same check applies after manager restart.
If the receipt service is temporarily unavailable the manager makes up to
three reads. Older Codex checkpoints with an exact controller turn can use
an existing receipt. Without proof the original delivery remains uncertain.
For a first native launch with no session and no observed agent progress,
the original message stays held. Explicitly resuming the queue starts a new
session in the same workspace using the current queued message, respecting
edits and withdrawals. Check for possible prior effects before resuming.

When the preparation or the connection of a native environment fails before its
agent receives the input, its refusal also keeps the first 512 characters of that
error, which a first message shows in its conversation. Once the worker has read
the controller's own failure, that message is not retried: the proof that nothing
was sent does not say that a retry would help. A relay lost before that verdict is
retried as described below, and the retry shows the same error. The conversation
may not name a stop that the node decides itself, such as an expired lease or a
full disk. The node keeps that reason in its own logs.

On Linux, when systemd does not confirm the workload unit within 30 seconds, this
error also gives the unit's last state and the CPU time it used. It says so when
systemd did not answer a last request made then. If a request fails or exceeds its
own 25 seconds earlier, the error is that failure instead. In both cases the node's
log adds whether systemd answered the last request, the user, system and throttled
CPU time, and the number of mounts. Throttling includes the quota that all attempts
share. Until systemd executes the workload, CPU time goes into building the unit's
sandbox.

After fencing a startup interruption, an unsent first message can retry on the same run and workspace
without a saved provider session. The usual [retry budget](adr/0063-bounded-agent-error-recovery.md)
allows five retries with delays of 5, 10, 20, 40 and 80 seconds plus jitter,
within ten minutes of the first failure. Stop and failed finalization prevent
automatic replay. On exhaustion, [unsent-message handling](adr/0091-failed-turns-return-unsent-messages.md)
returns ordinary messages to their authors. A new message continues on the
existing run. Held input can resume from the queue without a provider session.
Direct turn resume checks the pending message against its recorded content
and claims it in the same transaction. If the author edited or withdrew it,
resume the queue to select the current input instead.

## Persistence and limits

Keep the existing `/data`, `/home/node` and project volumes, plus the broker’s `runner-state:/runner-state` volume from `compose.yaml`. The broker keeps read-only access to `/data`; only its stop-marker volume needs write access. Add this mount when upgrading an existing Coolify Compose service. Back up the database, vault key, run directories and project files together. Session history and workspaces can contain sensitive project material; protect backups accordingly. This is single-manager recovery for the existing Linux deployment, not shared-volume active/active orchestration.

Resume continues the model conversation, not the memory of a killed shell process. A command interrupted in the middle may need repair. The continuation prompt instructs the agent to verify previously completed external effects before repeating them; model-driven PR creation, releases and other external actions cannot be guaranteed exactly once. Worktree cleanup disables resume, and removing retained session files prevents conversation recovery.
