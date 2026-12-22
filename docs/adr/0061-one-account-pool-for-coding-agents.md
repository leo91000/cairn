# One account pool for all coding agents

Codex and Claude Code now share the same coding-agent account model. A single pool handles creation, pausing, the concurrent-run limit, selecting the account with the most remaining capacity, execution leases, failover when usage is exhausted, and sign-in orchestration. What genuinely differs sits behind a per-coding-agent driver: the official CLI's sign-in protocol, credential storage, usage reading, and delivering tokens to a run. Both Codex and Claude Code can therefore have multiple accounts, under the same rules and the same interface.

The other options were keeping two parallel implementations—which duplicated selection, limits, and UI while locking Claude Code to a single account—or flattening everything into a uniform abstraction. The latter would have hidden real differences: reserve resets exist only for Codex, and Claude Code usage may be unavailable without blocking runs. These differences remain driver capabilities.

Hard-to-reverse consequences:

- Accounts for both coding agents are stored in a single collection. Runs reference their account by a neutral identifier (`accountId`).
- Claude Code's native session belongs to the run rather than to the account, so a conversation can resume on another Claude account.
- Serialized-transfer delivery of Claude credentials (`sync-required`), which predated the access broker, is removed.
- The old `/api/codex/accounts` and `/api/claude/connection` routes are replaced by `/api/accounts`. The server and the Android app are released with the same tag.

See [coding-agent accounts](../AGENT-ACCOUNTS.md).
