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
contract and the database. Listing conversations returns active conversations,
and the `view` selector is removed from HTTP, public MCP and `cairn_installation`.
Web and Android remove the trash list, its command and the restore action.
HTTP removes the restore route, and both tool interfaces remove `restore_chat`.

The v42 upgrade rewrites any remaining trashed conversation as deleted, so the next
cleanup pass purges it; no restore deadline is kept.
