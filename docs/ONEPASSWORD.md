# 1Password service accounts

Discover commands with `cairn plugin onepassword --help`; use
`cairn plugin onepassword read --help` for secret-read arguments without reading a
secret. See [CLI help](CLI.md) for discovery and access requirements.

1Password is an ordinary plugin package (see [plugins](PLUGINS.md#1password)). In
**Space → Connections → Plugins → 1Password** on web (**Settings** instead of **Space** on a phone) or **Espace → Connexions → 1Password** on Android, add a service account with a
name and an `ops_…` token, then save and test it. Grant it to agents from each
agent's page, under **Secrets & plugins**. Every account starts with **no
authorized agents**, including Main agent; the instance lists them read-only.
Multiple accounts can have independent agent lists. Each account's panel lists the
vaults it can read on demand.

Editing with an empty token keeps the existing credential. Enter a new token to
rotate it. Disable the account, remove it from an agent, or delete the account to revoke
future reads, including in active conversations. A read already in flight is
checked again before its result is returned. Secrets previously retrieved by an
agent cannot be recalled. Grants are live and do not depend on a run snapshot.

The workspace `onepassword` tool supports `accounts`, `vaults`, `items` (with a
vault name or ID) and `fields` (with a vault and item, returns references without
values). Secrets are read only with `cairn plugin onepassword read --account ID
op://vault/item/field`, piped into the consuming command. Create the service account
in 1Password with access to only the intended vaults. The service account's
permissions remain the upper bound of access.

Writing is off by default. The owner turns on **Create items and edit fields** in an
account's permissions; agents granted that account can then run `create-item` and
`set-fields` from the CLI, never the metadata tool. To let only some agents write,
create a second service account with write access and grant it to them alone. Field
values arrive as a JSON argument that agents build from variables or command
substitution, so a value never appears literally in the command text. Cairn sends
them to `op` through stdin, as an item JSON template, never in its arguments, and
returns field references without values. `set-fields` rewrites the item from its
JSON, which carries no passkey, so it refuses Login items, as well as Document, SSH Key
and other less common categories, and items with attachments. Nothing deletes items. Installation agents can
turn writing off but never on.
Write requests have their own hourly quota and share the daily account quota.
Tool results containing secrets enter the authorized agent's context and may be
stored in run history; avoid asking
agents to print secrets in messages, logs or artifacts.

The package's instructions are added to isolated tasks and chats whose agent is
granted at least one enabled account. Agents discover their current grants with
`accounts` when credentials are needed; the CLI runs on the server, not as an
authenticated CLI in the task VM.

Passkeys cannot be retrieved or used through this integration. If a sign-in
requires one, agents must stop and ask the user to enable TOTP on that website
and save its configuration in the matching 1Password item, when supported.
They wait for confirmation before retrying, rather than changing authentication
settings or bypassing the passkey requirement. If TOTP is unavailable, they ask
how to proceed; unattended tasks report the required user action. Passwords,
TOTP seeds and recovery codes must not be requested in chat.

Tokens are secret instance fields, encrypted using the application's existing
AES-GCM credential vault. They are never returned by the management API, given to
the package's script, copied into a run/VM environment, or included in audit
records. Back up `mcp-encryption-key` together with the application database. The
manager runs the plugin’s locked official CLI as the package's declared program: an empty
environment with the token and `OP_CACHE=true`, arguments the package builds without item values (writes pass
them on stdin) and a 30-second timeout. Cairn supervises the official CLI's encrypted
in-memory cache daemon with a private home/socket per connection, shared only by
its authorized agents. It starts lazily, expires after ten idle minutes and is
invalidated on settings/token changes, disable/delete/disconnect or shutdown.
Draft/disabled connection tests use a transient daemon. Each read still checks
its grant before and after execution; Cairn keeps no plaintext secret cache.
The CLI owns cache refresh behavior, and upstream quotas still apply. CLI error output is not
exposed. Accounts saved before plugin API v2 were moved into instances with the same
IDs, grants and tokens. The plugin installs its own CLI on first use, on Linux
x86_64 or aarch64, from the official 1Password HTTPS hosts. It selects a stable
version >=2.39.0 <3 and records its archive/executable hashes. The archive has no
published SHA-256 sidecar; this does not verify its OpenPGP signature. Docker and
local development no longer require a global `/usr/local/bin/op`. **Installed
programs** on the plugin page lets the owner check, install or restore a release
on web and Android. Restarting keeps the installed release.

The connection test checks that the saved token can list its vaults. Saving does
not require 1Password availability; a failed test does not erase the token or
change agent grants. Token validity, expiry, account limits and permissions are
reported by a connection/read failure without exposing provider output.

References: [Service accounts with the CLI](https://developer.1password.com/docs/service-accounts/use-with-1password-cli),
[CLI installation](https://developer.1password.com/docs/cli/get-started/).

## Private browser fills

Use this when the owner should choose the field privately. It requires both
browser access and a live grant for the 1Password account's `read` command.
A reference never grants access. The existing grant gives the agent independent
read access to that account, so limit the service account's vaults first.
Consent controls this one handoff. It cannot revoke an independent CLI grant,
protect against a compromised execution machine, or recall what a site received.

1. In a working turn, the agent calls `cairn_workspace.secret_request` with
   `action: "create"`, a fresh UUID `requestId`, the canonical HTTPS origin
   (for example `https://portal.example`) and a unique top-level input
   `selector`. Use `#login-password`, `input[id="login-password"]`,
   `input[name="password"]` or `input[type="password"]`. Omit paths,
   credentials, query strings and page content. Retry with the same ID and
   identical destination. A change requires a new request.
2. The owner opens the conversation on web or Android, checks the agent, site,
   input and expiry, then denies or selects a reference. Pick the account,
   vault, item and field, enter an `op://` field reference, or choose a saved
   profile. Verification reads the field privately and returns a verdict.
   It consumes provider quota. For TOTP, select the current code with
   `?attribute=otp`. Fields shorter than three characters cannot be masked
   reliably and are unavailable here. Only approve a site you trust.
3. The agent checks `action: "list"`. Only `approved` permits
   `browser_fill` with the exact `selector` and `secret: { requestId }`.
   No snapshot ref, child frame, submit, or second source is accepted. The
   browser checks the page and the same input again after the private read.
   Submit separately if requested. A failed provider read permits another
   attempt while approved. Once released to the browser, the approval is spent
   even if the page changed, typing failed or the response was lost.
4. Requests expire ten minutes after creation. Before use, the owner can
   revoke consent and the requesting workspace can withdraw the request
   (`action: "withdraw"` and `requestId`). Stop after denial, withdrawal,
   revocation or expiry. Do not retry via chat or a direct read.

The browser uses the same private run channel, grant checks and result masking
as other secret fills. The destination page receives the value and controls
its own display. Avoid sharing screenshots or artifacts containing credentials.
There are at most five open requests per conversation. Cairn retains the last
30 requests and remembers retired IDs until the conversation is deleted.
Neither selected fields nor request decisions are appended to chat history.

### Reusable references

On the agent page under **Secrets & plugins**, manage private browser fills
against saved permissions. Save a name and a verified reference. Each use
still needs approval. A duplicate starts without a field or consent. Changes
and removals revoke dependent approvals together, and a stale list must be
refreshed before editing. Each dependency identifies both the conversation
and the request. Request IDs are unique only within a conversation.
Deleting a connection removes its local profiles.
These operations never edit or delete any item in the external vault.

Management clients with `manage` can use `manage_secret_references` with
`agentId` to list profiles and eligible accounts, browse metadata, validate a
reference, save or delete. Include the `verification` returned by `validate`
when saving. It identifies the checked source and account revision and grants
no access. For replacements and deletions supply the current
`profileId` and `revision`. Installation agents are restricted to their own
profiles. Neither management interface can consent or obtain the value.
