# Keep a native environment ready between two messages

Date: 2026-12-24. Extends the lifecycle of [ADR-0089](0089-background-jobs-and-live-environment-waits.md)
to finished turns without background work. Paused VMs keep the policy of
[ADR-0020: Bounded CPU-paused conversation retention](0020-paused-conversation-retention.md). The
[ADR-0089: background jobs and live environment waits, addendum of 2026-12-25](0089-background-jobs-and-live-environment-waits.md#addendum-2026-12-25-containers-no-longer-keep-an-environment)
replaces "only while a job or container runs" and "a job or container found later"
below: containers hold the environment only while a wait is pending, a keep holds it
with nothing running, so containers left behind stop when the
window ends. A kept environment is held from its turn and never becomes idle.

## Context

A native environment outlasts its turn only while a job or container runs.
Otherwise it closed at once, and a message sent seconds later built the same
mounts, cgroup, supervisor and broker again. In a local measurement of the
controller path alone, that start took four times as long as `ResumeTurn` in
the environment that had just closed. With the real Claude Code and Codex
programs, reuse brought the first model request about 200 ms closer. A new
engine process alone cost about 100 ms, so the environment is the part worth
keeping.

## Decision

After a successful Claude Code or Codex turn, its owner keeps the native
environment for 120 seconds. `CAIRN_ENVIRONMENT_IDLE_SECONDS=0..300`
changes this on the manager. Zero closes it with the turn, and an invalid value
refuses startup.

The environment stays with its owner, conversation, attempt, slot and deadline.
It is never assigned to another conversation. The provider process has exited,
the account lease is released and the turn's MCP token is revoked. The next
turn uses the existing `ResumeTurn` path, with a new engine process, newly
authorized credentials and the saved session. No engine process is shared
between turns, so its model, effort, speed and account can change.

An idle environment gives way to everything else:

- It never uses the last free slot of its node, nor a slot kept for people
  ([ADR-0104](0104-people-before-background-work.md)), and does not count as
  background work there. Work refused for capacity also closes the idle
  environments on the nodes that refused it, and no others.
- It takes no node from other work. If a start would fit a better-ranked node, or
  the only node left, without the idle environments there, they close and Cairn
  chooses again, once. Between nodes of equal rank an idle environment
  counts as load, so new work spreads as it would beside a running turn.
- Its disk allowance counts while it is idle. It closes before pressure or the
  disk reserve deletes the files of an inactive conversation on its node, and
  only a remaining shortage deletes them. It also closes when running work on
  its node is refused more disk.
- Node pressure, drain, maintenance, an exclusive reservation, a deployment
  lease, manager shutdown, a pause, a wait and an expiration close it.
- Its Git and plugin credential files stay readable until it closes, so a
  removed or changed connection that supplied them closes it.
- A message that cannot lease an account immediately returns to the queue.
- A job or container found later makes it an ordinary ADR-0089 hold again, so
  reuse and pressure never stop observed work.

The turn queued next must match the one that built the environment. Compare its
saved snapshot and execution rights, excluding the task and the agent fields
each turn sets again. An unknown new snapshot field ends reuse; a right stored
outside the snapshot must join the compared list. The node must report the
runtime and privilege mode the attempt was admitted with. The environment must
answer once more, with its disk writable. Any difference or failure up to this
point closes it and leaves the message queued for an ordinary start, under the
time limit it was sent with. The engine has not received that message, so this
cannot run it twice. If the old environment is still writing its disk, the
message waits for those files instead of failing. It fails only if the node
cannot confirm that the finished turn's files were flushed, as any next message
would.

The message then travels to the environment. If Cairn knows the environment did
not receive or accept it, for example because an attachment could not be
transferred or the node lacked disk space, the environment closes and the
message returns to the queue for an ordinary start, without using a recovery.
If the engine proves that it failed before it submitted the message, the
automatic retry is an ordinary start too.
If the connection was lost before an answer, Cairn cannot know, and the message
is not sent again. The same holds, as for any held turn, until the engine
confirms that it received the message or reports that its turn failed. From then
on the turn recovers, retries, resumes after Stop and restarts like one started
in a new environment. When only the answer was lost and the node later proves
that it refused the message, the turn ends as failed, as for any held turn. The
message is kept, and the user can resume it.

An environment is compared with the settings it was built with. It does not
become idle if a later turn it held brought others.

Delegated tasks and agents with a time limit keep no idle environment. A limit
applies to one turn while the environment has one fixed deadline. For the same
reason reuse stops when less than 12 of its 13 hours remain.

An idle environment is not work. Stop and rules do not act on it. Closing it,
moving the conversation or revoking the node does not fail the completed turn,
and a manager restart settles that turn as completed. As in ADR-0089, only a
confirmed failure to write the turn's files, or a disk cleanup never confirmed,
still does, now up to one window later. Maintenance announces no interruption
for it. A key-value marker names the idle attempt, then the message that took its
environment. The checkpoint format does not change, so the previous manager
version can still read it.

## Consequences

A process the engine left behind without a job can live until the window ends.
It stays in the same cgroup, privileges and conversation, and closing the
environment stops it as before.

Claude Code on a VM still starts cold. Extending the VM retention pool needs
its own memory measurements. Keeping the engine process itself was rejected:
it saves less than 100 ms and would retain account credentials between turns.

## Addendum (2026-12-25): the end of a keep

When a person ends an agent's environment keep, the environment closes without
this window as soon as no job (or containers with a pending wait) holds it, including after a turn that was
still running when the keep ended: the person asked for its running work to stop.
A keep that runs out leaves the environment to this decision like any finished
turn.
