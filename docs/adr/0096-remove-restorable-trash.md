# Remove restorable trash

Date: 2026-12-07. Supersedes the retained recovery of previously trashed
conversations in [ADR-0041](0041-immediate-conversation-deletion.md); its immediate,
irreversible deletion is unchanged.

## Context

Since ADR-0041, a new deletion has no recovery window: the conversation was moved to
the trash with a purge deadline equal to its deletion time, so restoring it always
failed. Only conversations trashed before that decision kept their original
deadline. None remains in production. The trash view, its command, the restore
action and the `restore_chat` tool therefore had no conversation to act on, while
every client, the public MCP and `cairn_installation` still carried them.

## Decision

Deleting a conversation sets its lifecycle to `deleted`: it is hidden at once, its
public links are revoked and its pending input is cancelled, as before. Cleanup
claims it once its agent has stopped (`purging`), fences the nodes that hold its
environment and purges its records. `deleted` and `purging` stay distinct because a
node revocation still expires the environment of a deleted conversation that
cleanup has not claimed.

The trash lifecycle and its timestamps (`trashedAt`, `purgeAt`, `restoredAt`) and
the previous lifecycle a restore returned to are removed from the conversation
contract and the database. There is no trash list (`view=trash`), no « Conversation
trash » command and no restore action on web or Android, and no restore route or
`restore_chat` tool in the public MCP and `cairn_installation`.

The v42 upgrade rewrites any remaining trashed conversation as deleted, so the next
cleanup pass purges it; no restore deadline is kept.
