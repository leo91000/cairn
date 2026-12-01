# Fresh sessions with retained conversation files

A failed or interrupted restored run can offer a fresh native agent session.
The installation uses `run.restoredAt` for this offer on an active chat without a
pending restart. A successful turn hides the action, and a later failure can
offer it again while the restoration marker remains.

A failed Codex session lookup with no saved session can also offer a fresh session
when an enrolled native node has retained the workspace in directory storage.
The controller verifies the workspace and reports the attempt that owns it. The installation checks this evidence for the current
environment before offering the action. Web, Android, public MCP and the
installation tool share the same eligibility and confirmation.

Confirmation clears the run's native session and resume availability, pauses the
queue, clears its durable wakeup and records `chat.sessionRestartRequested`.
A repeated confirmation returns the pending intention, so a lost HTTP response
can be retried. For the failed Codex lookup, confirmation also records the original
node. The next turn binds its checkpoint to that node, and the controller
checks the retained files before starting the turn.
The next queued message, after the user resumes, consumes that intention in
`continue_run` before `launch_turn` clears it in the same transaction. Continuation also reads the
checkpoint `freshSession` flag. These same-node restarts transfer the visible transcript,
reset launch/controller recovery state, and preserve the prepared workspace.
A subsequent ordinary message resumes the newly established session normally.

The regression forces a real live `Checkpoint::persist` after the request on an
isolated temporary database. This is a non-VM, forced interleaving, not evidence
of a production incident or its frequency. Continuation coverage separately
checks isolated and nonisolated prepared metadata.
