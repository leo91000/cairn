# Reply operations

Installation-owned reads and writes for an interactive block. Neither a block nor its author can supply credentials, URLs, file paths or new operations. The owner's policy limits all of them.

## Reads (`read_reply_workspace`)

- `{"op":"policy"}` returns the current limits and their `revision`. The installation owner changes them in the apps against that revision, so a stale screen never undoes a newer change. Non-owner members cannot run these operations.
- `{"op":"query","kind":K,"id":ID, ...}` reads one bounded page.
  - `kind` is `artifact` (JSON records or CSV/TSV), `plugin` (a result started by `pluginList`), `job`, `task`, `conversation`, `plan` or `wait`.
  - `id` defaults to `self`, the current chat. For `job` it names a job of this chat; every source belongs to this chat.
  - Optional fields: `fields` (≤32 columns), `filter` (text), `predicate {column,test:eq|gt|lt,value}`, `sort`, `descending`, `aggregate` (a numeric column for count, sum, min, max and mean), `sample` (1–1000 evenly spaced rows), `limit` (1–100) and `cursor`.
  - The result has `state`, `rows`, `columns`, `total`, `stats`, `partial`, `nextCursor`, `revision` and `at`. `state` is `completed` once the rows are final. A plugin read that is still running answers with its current `state`, no rows and `partial: true`; query it again until it is `completed`, and compare pages only between completed reads. A cursor from an older revision returns 409; restart at the first page.
- `{"op":"pluginList","instanceId","pluginId","resourceType","query","page"}` starts one read through the installed plugin's grant and returns its `operation` ID. Load its result with `query`, `kind:"plugin"` and that ID as `id`.

## Writes

Only the installation owner in the Cairn apps saves private Markdown artifacts to the chat (non-owner members are refused). They prepare the batch (up to the policy's item limit, optionally as a new version of an existing private Markdown artifact), review the actor, destination, bytes and each original and new text, then confirm. Receipts let them verify the outcome after a lost response, retry only unsaved items or cancel the rest. A saved version is never undone automatically; the original stays available.

Agents and public grants cannot prepare, execute, cancel or read receipts, nor change the policy: these calls are refused. To propose a file, write it in your reply or attach it as an artifact and let the person decide.
