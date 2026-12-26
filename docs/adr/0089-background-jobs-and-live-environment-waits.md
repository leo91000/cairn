# Background jobs and live environment waits

Date: 2026-11-16. Updates the execution-release rule in ADR-0065 and ADR-0067;
ordinary waits without useful background work retain that rule. The
[addendum of 2026-12-25](#addendum-2026-12-25-containers-no-longer-keep-an-environment)
replaces "jobs or useful containers" below: running containers alone hold an
environment only while a wait is pending, or while the agent keeps it.

A provider turn ending and its environment stopping are separate lifecycle
boundaries. A run-owned environment supervises provider turns and explicit
`start_job` commands. Each command has a private receipt channel, a fixed
monotonic deadline, bounded logs and a helper that adopts and reaps descendants.
A completion receipt means the command tree stopped; it never means the disk
was retired. Unknown termination requires the existing outer VM/cgroup fence.

A change of UID inside a command does not change its owner. On cgroup v2
the guest controller delegates a fresh subtree to the environment. Native
administrator mode uses the existing systemd delegation. Each helper tries to
place only its command in a fresh leaf before exec. After graceful termination,
the helper uses the pinned `cgroup.kill` file for that leaf. Managed containers,
other jobs and the helper itself remain outside. A successful kill still
requires a complete inventory, reaping through `ECHILD` and an empty leaf.

Without usable delegation or for a child outside that leaf, the subreaper
signals only direct children, verifying parentage and start time around
`pidfd_open`. If procfs hides both start-time samples, a non-consuming
`waitid(P_PIDFD)` must also confirm the pinned process is still a child.
A change of visibility or identity requires a fresh inventory. VM and native administrator helpers may use the workload's existing
passwordless sudo permission to send SIGKILL through the verified pidfds.
A private Unix socket transfers those descriptors in batches to one privileged
reader per adoption pass, within the original forced-stop budget. Protected
native execution never requests sudo. No command can request wider authority.
An unconfirmed stop still requires the outer fence. The controller can carry
the numeric UID to the final diagnostic without recording process arguments.

A deferred wait releases the provider account and its turn credentials. While
jobs or useful containers remain, the environment and disk lease remain owned
by the same execution owner. The scheduler observes job state without starting
an LLM turn. A new provider turn gets fresh authorization and credentials in
that same environment; it cannot widen the pinned execution policy. The original
environment deadline bounds all turns and background work together.

Job admission uses the authenticated tool call identity. Repeated delivery of
the same request returns the same job; changed arguments under the same identity
are rejected. An ambiguous response does not authorize another command. Job IDs
are scoped to their run. Stored observations contain a bounded, redacted result,
never the command or credentials. Job completion and elapsed time can be combined
with external wait conditions in `any` mode; elapsed time is anchored to the
persisted registration time.

Loss of supervision invalidates running job outcomes. Recovery fences the old
environment before releasing ownership and reports the interruption; it does
not replay jobs. Existing runs use the legacy single-turn path until a freshly
admitted environment negotiates this protocol. Retained directories and VM images keep the storage lifecycle of ADR-0088;
legacy journal conversion remains subject to that decision. Database version 36 adds job references and extends wait
conditions while preserving prior wakeups and observations; rollback requires
a reader that understands that database version.

The environment deadline is fixed at admission, capped at 13 hours (the existing controller deadline limit), and survives
agent continuations without renewal. The environment keeps its physical node
slot while releasing its provider account. A scheduler-queued continuation wins
atomically over idle closure; cancellation and restart fence the original
attempt and never send a job to its replacement. A missing start acknowledgement
is reconciled by its original request identity rather than by issuing a command.

When the environment reaches its deadline after the conversation has finished,
Cairn keeps the completed turn's outcome and records the deadline in activity.
The controller still closes the environment and any unconfirmed job outcomes
become unknown. The saved outcome survives a manager restart during fencing.
A successful controller receipt also identifies the exact completed chat turn
if the manager restarts before publishing its outcome.
A confirmed workspace finalization failure overrides the completed outcome.
An outstanding wait or in-flight continuation still reports an interruption.

Native continuation refreshes existing transient bind inodes through controller-
owned handles. Managed provider credentials are removed inside the retained environment after
the provider tree is reaped and before its completion is acknowledged. A changed
credential directory or failed removal requires the outer fence. Observation of
job results has separate, revocable authority pinned to the retained attempt and
generation; it does not restore a provider tool credential.

New native credential paths require a fresh environment; continuing cannot add
mount authority. VM turns refresh credentials within their already imported home
after rechecking current grants; this does not add a guest mount. Home imports
resolve directory components without symlinks, pin the destination inode and
extract as the workload UID while retained jobs are alive. Provider/account exhaustion stops this
environment explicitly. Retained runtime configuration is refreshed only after
the previous provider tree is reaped. VM continuation preserves the guest
workspace while refreshing transient credentials and inbox imports. Both routes
retain their existing outer cleanup barrier even when helper observation fails.

Plan/read-only turns cannot start arbitrary background commands. Moving from a
plan turn to execution may restore the original environment sandbox; it never
widens that pinned sandbox. Existing jobs remain subject to the same deadline
and cancellation owner while an agent plans its next action.

## Addendum (2026-12-25): containers no longer keep an environment

### Context

The rule above let running containers hold an environment after its provider
turn, as if they were useful work. Nothing told a forgotten container from a
service the next step needed. In conversation `40d5ec3c`, a buildx builder
left running after a finished turn held 31.8 GiB of RAM and 9.2 GiB of swap
for 43 minutes, with no job, wait or person needing it.

### Decision

Running containers alone no longer keep an environment. After a turn with no
running managed job (`start_job`), and no running containers while a wait is
pending, the environment follows
the ordinary end of a turn: the idle window of
[ADR-0105: Idle native environments between two messages](0105-idle-native-environments.md) when it applies, then closure,
which stops its containers and processes. Jobs keep their meaning. Running
containers still hold the environment while a wait is pending, so a wait can
still observe a service it started. The next turn of a goal
([ADR-0107: Pursue a goal over several turns](0107-conversation-goals.md)) is
not a wait, and it leaves the previous environment no idle window: running
containers do not hold that environment for it, and it closes at once unless a
job or the agent's keep holds it. Only then does the goal's turn continue there.

A keep preserves running containers. Commands launched from the turn's shell
still stop with the turn, as before, so a service needed by the next message
runs in a container.

An agent that needs its services for the next message asks for it explicitly
with the `cairn_workspace` tool `keep_environment`:

- `durationSeconds` (0 to 46,800) and a `reason` (1 to 200 characters, no
  control characters, direction overrides, line separators, tags or
  zero-width characters) are both required, and no other argument is accepted.
  Only Cairn writes keep notices: no runtime or agent event can carry one.
- The keep ends at `now + durationSeconds`, cut to the environment's fixed
  deadline. It never moves that deadline; the answer says when it was cut.
  A keep does not override the run's other limits: an agent time limit or an
  account wait can still close the environment before `until`.
  Before it is stored, the reason is masked like a job name: known token
  formats and the credentials the run has seen.
- A new call replaces the keep, so it can shorten or extend it within the
  deadline. Zero ends it. A retried call (same tool-call identity) returns its
  first answer without changing the current keep; the same identity with other
  arguments is refused. Each applied call is remembered until an hour after
  the environment's deadline, and deleted with the environment's keep. Like
  managed jobs, an environment takes at most 64 keep calls, releases
  included; that limit never blocks a release.
- Planning and read-only turns cannot keep an environment, as they cannot
  start jobs: plan turns are not offered the tool and read-only turns are
  refused, so a keep set earlier runs on through them until it ends or the
  person ends it.
- While it lasts, the keep holds the environment whether or not anything runs
  in it, and the environment is not idle in the sense of [ADR-0105: Idle native environments between two messages](0105-idle-native-environments.md): node pressure on
  idle environments does not close it.

The keep belongs to one environment attempt and lasts across the later turns
that environment serves, until it ends; the agent releases it with zero. It is stored under the key
`environment-keep:<conversation>` in the key-value table, beside the
checkpoint, which does not change. It stops counting as soon as the
checkpoint names another attempt or the attempt is released. Retiring a held
environment or deleting the conversation deletes it; after a turn that closed
its environment directly (a failed or cancelled turn), the inactive record
remains until the next retirement or the deletion. While the cleanup of such a turn
retries, the keep still shows until the environment is confirmed closed. Scheduler
continuation, Stop, cancellation and restart are unchanged: a restarted manager
fences the old environment as before and deletes its keep at once (recorded
as run out if its time passed meanwhile), and a new environment starts without
a keep.

When the keep ends and no job (or containers with a pending wait) holds the
environment, it closes as in
the first rule. A keep that ran out is recorded once in the timeline. A person
who ends it (`end_chat_environment_keep`, the **End keep** action on web and
Android) closes the environment at once, without the idle window, unless a job
or running containers with a pending wait still hold it. Ended while a turn runs, it closes the
environment when that turn ends, also without the idle window: the owner reads
the end from the stored keep. A message already queued when the keep ends still
continues in the same environment, like any queued follow-up; that later turn
ends with the usual idle window. The agent cannot keep the environment again in
the turn during which the person ended it; it may in a later turn, and the
person sees that new keep and can end it too.

The timeline shows each keep and its end through the shared reducer
([ADR-0078: Timeline semantics belong to Cairn](0078-cairn-timeline.md)) as an `environmentKeep` notice: until when, the agent's reason, and
whether the agent, the person or its own end time ended it. When the
environment itself ends first, no separate keep end is written and the
conversation no longer shows the keep; a keep that lasted to the fixed deadline
is recorded as run out before the deadline card. Stop, cancellation, the fixed deadline
and a failed turn have their own cards; a next message that needs a new
environment, node maintenance and an agent time limit close it without one. The reason is read from
the source event, never stored in the projection. `get_chat` and `list_chats`
expose the active keep as `environmentKeep`.

### What survives closure

Closing an environment never deletes its durable storage:

- Native: the workspace, the managed home and the conversation's Docker data
  (images, build cache, named volumes and stopped containers) remain. The managed `/tmp` is cleared on every attempt.
- VM: the retained disk image keeps the workspace and Docker data.
- Running containers and processes, their memory, network connections, runtime
  sockets and network namespaces do not survive. A native closure asks Docker
  to stop containers before the outer fence. Cairn does not restart them in
  the next environment. Native Docker refuses restart policies; in a VM,
  Docker may start a container with a restart policy again when it next
  starts there.
  Containers started with `--rm` are deleted when they stop, with their
  anonymous volumes.
- Native administrator is the exception: with host sudo an agent can start
  services through the host's own systemd or Docker, outside the managed
  fence. Closure does not stop those, as for any other administrator change.

A successful Codex VM conversation can still be CPU-paused and retained for a
short time ([ADR-0020: Bounded CPU-paused conversation retention](0020-paused-conversation-retention.md)), so its frozen processes may resume when the next message
comes within that window. Agents must not rely on it.

### Security

The keep adds no authority. The tool uses the run's existing workspace bearer,
is re-authorized inside the transaction that saves the keep, and is pinned to
the environment attempt that was current when the call arrived. It cannot
outlive or extend that environment's deadline, start a process, or widen its
sandbox. Ending a keep needs the same `run` scope and conversation authority as
`stop_chat`, on HTTP, the public MCP and `cairn_installation`. The agent's
reason is untrusted text: it is bounded, masked like job names (token patterns
and the credentials the run has seen), shown as plain text and kept out of the
stored projection.

Like a running job, an active keep means the environment is not idle, so the
idle-only checks of [ADR-0105: Idle native environments between two messages](0105-idle-native-environments.md) (a removed connection, a paused or moved
conversation, node pressure) do not close it while the keep lasts. Access
reductions are still enforced as for any held environment, the keep is visible,
and the person can end it at any time.

### Consequences

Forgotten containers no longer hold memory and a node slot after a turn. An
agent that wants a database or dev server for the next message runs it as a
container and must say so,
and the person sees it and can end it. Agents told by earlier guidance that
"useful containers keep the environment" now see the new rule in their
instructions and tool descriptions, for every provider and backend.

No database migration is needed and the node protocol does not change.
Rolling back to an earlier manager ignores the key, so running containers hold
environments again. An earlier manager decodes stored timeline cards strictly
and fails to read the timeline of a conversation that has an
`environmentKeep` card. Android apps older than this release decode strictly:
they reject every conversation, which now carries `environmentKeep` (null when
there is no keep), and the new notice code. Update apps and installation
together, and prefer a forward fix over a rollback once keeps have been recorded.
