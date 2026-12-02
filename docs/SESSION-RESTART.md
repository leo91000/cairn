# Fresh sessions with retained conversation files

A failed or interrupted restored run can offer a fresh native agent session.
The installation uses `run.restoredAt` for this offer on an active chat without a
pending restart. A successful turn hides the action, and a later failure can
offer it again while the restoration marker remains.

A failed Codex session lookup with no saved session can also offer a fresh session
when an enrolled native node has retained the workspace in directory storage.
The controller verifies the workspace and reports the attempt that owns it. The
installation checks this evidence for the current environment before offering the
choice. Older failures can use the recorded lookup failure or native controller
interruption when Cairn saved no session ID. Earlier provider contact may be
unknown, so restart requires explicit confirmation and current workspace evidence.
Current builds mark incomplete or ambiguous lookups as unverified.
After a recorded native node mode change, an unverified lookup can offer the same
explicit restart once the node verifies the retained directory.
Web, Android, public MCP and the installation tool share the same eligibility and
confirmation.

Confirmation clears the run's native session and resume availability, pauses the
queue, clears its durable wakeup and records `chat.sessionRestartRequested`.
A repeated confirmation returns the pending intention, so a lost HTTP response
can be retried. For a failed Codex lookup, confirmation records the original node
and the attempt that owns the files. The controller checks the workspace and
its ownership under the workspace lock before starting the turn. If that
workspace is retired before a new session exists, the queue waits for someone
to resume the conversation again. If the controller confirms the start never
activated, Cairn offers another restart when it can verify the same workspace.
The next queued message, after the user resumes, consumes that intention in
`continue_run` before `launch_turn` clears it in the same transaction. Continuation also reads the
checkpoint `freshSession` flag. These same-node restarts transfer the visible transcript,
reset launch/controller recovery state, and preserve the prepared workspace.
A subsequent ordinary message resumes the newly established session normally.

Plugin input deferred during workspace verification keeps its place in the
queue when its reply expires. The scheduler resolves the inventory wait by
checking current evidence for the run. A wait still unresolved at its
60-second deadline pauses the queue until Resume.
A plugin reply expires 24 hours after admission,
including while the queue is paused and after Resume.
A person's new message in an unpaused chat releases the wait in queue order
when Cairn can start the next turn and no prior input is held. When a launched
Codex turn has no saved session, the next message waits for conclusive inventory.
Confirm a fresh session if the original workspace is retained. If the inventory
confirms absence, distinct input can start a new workspace without replaying the
old turn. If prior input is held, withdraw it or confirm a fresh session before
resuming.

The regression forces a real live `Checkpoint::persist` after the request on an
isolated temporary database. This is a non-VM, forced interleaving, not evidence
of a production incident or its frequency. Continuation coverage separately
checks isolated and nonisolated prepared metadata.
