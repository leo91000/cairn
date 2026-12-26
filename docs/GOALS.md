# Conversation goals

A goal keeps a conversation working until the agent has verified that the
objective is met. Write it in the composer on web or Android:

| Command | Effect |
| --- | --- |
| `/goal <objective>` | Sets the goal, replacing any previous one, and sends the objective as a message. |
| `/goal pause` | Lets the current turn finish and starts no other. |
| `/goal resume` | Continues, with a new allowance of 50 automatic turns if the goal had stopped or the queue was paused between turns. |
| `/goal clear` | Removes the goal. |

The goal bar above the composer has the same controls and shows the objective,
the agent's final reason and the automatic turns used. An objective has at most
4,000 characters and cannot be combined with Plan.

After each successful turn Cairn starts another one. Your messages come first:
the agent answers them, then returns to the goal. Pausing the queue, an open
question, a plan to approve or the agent's own `wait_for` holds the goal. A
question closed without an answer, for example when its environment expires, no
longer holds it.
Each turn has the agent's full time limit, unless a background job still running
or the agent's `keep_environment` keeps the previous environment and its deadline.
Running containers alone do not keep it.
Stopping the agent pauses it, and a failed turn holds it until you resume it or
write again.

A `paused`, `blocked` or `limited` goal continues only when you resume it: a
message alone gets one answer. Resuming also continues after a plan turn, without
approving its plan.

A turn already queued counts as the current one: use Stop to cancel it. The
current turn can still complete a goal you just paused. Pausing the goal leaves a
wait the agent already scheduled in place. A goal message that never reached the
agent comes back to your composer as a `/goal` command.

| Status | Meaning |
| --- | --- |
| `active` | Another turn follows each successful one. |
| `paused` | Paused by a person, or by Stop. |
| `blocked` | The agent needs someone or something else. |
| `limited` | The goal used its 50 automatic turns. |
| `completed` | The agent reported that the objective is met and how it checked. |

Over HTTP, send a message with `goal: true`, then use
`POST /api/chats/{chatId}/goal` with `action` set to `pause`, `resume` or `clear`.
The public MCP and `cairn_installation` offer the same through
`send_chat_message` and `update_chat_goal`.

See [the decision](adr/0107-conversation-goals.md).
