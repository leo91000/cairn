# Start or steer by key, once per deduplication key

Date: 2026-12-06.

Status: accepted, implemented. Clarifies
[ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md) ("Actions" and
"Conversation key").

## Context

ADR-0075 wants each action to do only one thing: starting an agent with an
already-bound key fails, and the tree chooses to steer the existing conversation
with `conversationExists`. That choice happens when the engine evaluates the
condition, not inside the action's transaction. Two overlapping events for the
same key (a push to the target branch and an update to a pull request's source
branch, two rules, or two different triggers) both read "no conversation", and
the second start fails; or both read "one conversation", and steer it twice with
the same information. A stored value does not fix the second case: its read and
write are also separated by other actions.

## Decision

`startAgent` keeps its default behavior and accepts two optional settings, which
require a key and remain generic:

- **`ifBound: steer`**: if the key is already bound, the action sends its message
  to that conversation, with the checks of `steerConversation` (creator's access
  to the conversation's agent, chain depth, native authority, hourly cap).
  Otherwise it starts the conversation. The choice and the effect happen in the
  same transaction, like any conversation action. A conversation waiting for a
  person (paused, or whose last turn failed) receives nothing: the action succeeds
  with `held: true`, without failing, so that a loop over several keys
  continues; the pause remains the person's, and only they lift it.
- **`deduplicationKey`**: a value computed by the rule (for example, a pull
  request's two commits). The key's conversation receives at most one start or
  message per value, regardless of which rule or trigger sends it. A repeat is a
  successful action with no effect (`duplicate: true`), which does not count
  toward the conversation cap. A held conversation does not consume the value.
  Cairn keeps the last 100 values for each conversation, deleted with it or with
  its keys.

The rest of ADR-0075 is unchanged: keys belong to the rule's creator,
`steerConversation` and the default start still fail on a paused conversation or
one whose last turn failed, and any other refusal (access, depth, native
authority, cap) stops the trigger. In the full editor, a Clock rule can use this
keyed start. The quick schedule editor continues to open a new conversation on
every trigger.

## Consequences

- Only one conversation per key, even when several events arrive together, and
  only one message per deduplication value; a new value reaches the same
  conversation after its current turn.
- Web, Android, public MCP, and `cairn_installation` expose these settings
  through the rule contract, with the same checks.
- The GitHub plugin adds no synthetic hook: rules combine its native hooks and
  its pull request reading tools ([GitHub](../PLUGINS.md#github)).
