# MCP connections for agents

Open **Space → Connections → MCP servers → Add MCP** to connect an external server. Its single field accepts a
server URL, a command line (`npx -y @playwright/mcp@latest`, with optional leading
`NAME=value` variables) or an `mcpServers` block copied from Claude, Cursor or
VS Code. A pasted configuration lists its servers: those already added, that
need headers other than `Authorization: Bearer`, or that use the legacy HTTP+SSE
transport are left out. Fill in environment values and bearer tokens in the form.
Replace placeholders in URLs and command arguments in the pasted JSON. Use a
unique name for each environment variable in the form. Adding a command starts
its test in the installation manager’s home directory. Agents run the command
in their own runtime when they use the connection.

Cairn tests URLs with a query or a token-shaped path after they are added.

For the manager’s inbound `/mcp` endpoint, see [MCP.md](MCP.md).

The list of MCP servers shows connections that need someone first, with the reason and the
action that fixes it: sign in for OAuth, replace a rejected token, choose a sign-in
for a server that started asking for one, or test again. Each connection opens on
its own page with an overview and **Server**, **Sign-in**, **Tools**, **Agents** and
**Network** sections; edits are saved together against the revision they started
from, so a change made elsewhere meanwhile is reported as a conflict.

For access to Cairn itself, enable **Allow access to the current Cairn installation**
in the agent editor instead of adding a self-connection. This supplies a private,
run-authorized MCP with the complete public management catalogue across the
installation, including other agents' resources and work;
see [agent access](AGENT-ACCESS.md). External management clients and explicitly
configured self-connections retain their separate OAuth permissions.

## Managing connections through MCP

Agents and external clients can use the manager's own MCP tools:

| Tool | Scope | Purpose |
| --- | --- | --- |
| `list_mcps` | `read` | Inspect connections, authentication state and discovered tools |
| `probe_mcp` | `manage` | Inspect an unsaved HTTP URL without credentials. Reports whether it answers, its sign-in mode, its name, its anonymous tool count and whether it needs private network access. Creates no connection and records an audit entry |
| `create_mcp` | `manage` | Add an HTTP or command server. Reuse the same version-4 UUID as `creationId` when retrying an uncertain creation |
| `update_mcp` | `manage` | Replace connection settings, preserving omitted secrets |
| `test_mcp` | `manage` | Connect and discover tools. Command servers execute during testing. An optional revision restricts the test to one saved configuration |
| `disconnect_mcp` | `manage` | Clear local credentials and invalidate remote grants |
| `delete_mcp` | `manage` | Delete a connection and remove agent selections |
| `update_agent` | `manage` | Assign connections and tool permissions to an existing agent |

Create a connection, test it, and assign its ID through `update_agent` with
`access.mcps`. Read the agent first and preserve its other access fields: an
explicit `access` replaces the complete policy. Omitted top-level agent fields
retain their values. The main agent always receives every enabled connection.

A create retry that returns a previously saved connection includes
`replayedCreation: true`. The apps open or acknowledge the saved connection.
You can run its test or sign-in from the connection page.
Retry with the original settings and credentials. Changes to the submitted
request return a conflict and existing connections can be edited from their
connection page. If the connection was deleted after creation, the original
identity returns a conflict. An intentional new connection uses a fresh identity.
Credential removal also returns its committed revision so an editor can verify
which settings belong to that mutation before retaining a pending draft.

For OAuth, call `begin_mcp_connection` with the created connection's ID.
An optional revision guards the browser operation that starts sign-in. For
tool callers, the manager checks the revision before returning the `url` that
opens MCP settings in a signed-in browser. The person then starts authorization
from the saved connection. Consent stays bound to that
Cairn account; MCP clients cannot bypass it. Refreshes are automatic after
authorization. The callback page sends its parameters through the authenticated
installation API and removes them from browser history. Bearer tokens, client secrets and command environment values
are write-only and use the same encrypted vault as UI-created connections.

`update_mcp` requires the complete non-secret configuration. Omit secret fields
to retain saved values, or use `removeEnv` to remove individual environment
variables. Changing the endpoint or authentication settings clears existing
credentials. Access changes apply to new runs; connection changes can invalidate
remote grants in active runs. Creating a connection does not execute it.

An agent using the manager's own connection can manage other MCPs through it.
Testing or changing that same self-connection while it serves a gateway request
returns an actionable error instead of waiting on its own request lock. Use the
**MCP servers** page once that request finishes to manage the self-connection itself.

## Remote servers

Paste its final Streamable HTTP endpoint. Before saving, Cairn probes it without
credentials and preselects what it found: OAuth when the server publishes protected
resource metadata, an API token when it refuses without one, or no sign-in. Choose
**Add and sign in** for OAuth or **Add and test** otherwise. OAuth returns to the
connection's page in the same browser, including on a phone; no terminal callback
or laptop is needed.

Verified OAuth metadata can identify the sign-in even when the anonymous MCP
handshake fails. The form still shows the handshake error and leaves the tool
count unknown.

The callback uses the Beacon and the current installation. Register
the URL shown under **OAuth client and scopes** when your provider requires a pre-created client:

```text
https://cairn.example/installations/INSTALLATION_ID/mcps/callback
```

For a new authorization, Cairn uses a configured client ID first. Otherwise, when
the provider advertises Client ID Metadata Documents (CIMD), Cairn verifies that
Beacon serves the installation's document over public HTTPS and that it declares
the callback above. Cairn uses dynamic client registration when CIMD is unavailable.
If the provider refuses Cairn's CIMD identity, enter its registered
client ID under **Sign-in → OAuth client and scopes** and connect again. Refreshes use the same client
identity that obtained the tokens.

For providers requiring a pre-registered client, enter their client ID, optional
client secret, and scopes.
Public clients and `client_secret_post` confidential clients are supported.
Providers requiring another client authentication method need an adapter or
additional implementation. Legacy HTTP+SSE endpoints are not supported.

For the official [Slack MCP server](https://docs.slack.dev/ai/slack-mcp-server/),
use `https://mcp.slack.com/mcp`. Prepare an internal or Marketplace-published
Slack app that allows S256 PKCE before signing in. Cairn sends PKCE parameters
on every sign-in. Enabling PKCE marks the Slack app as a public OAuth client
and requires Slack Support to undo. Check the impact on an existing app before
changing this setting. [Slack PKCE setup](https://docs.slack.dev/authentication/using-pkce/#enabling-pkce)

In the Slack app, turn on **Slack Model Context Protocol (MCP) Server** under
**Agents**. Under **OAuth & Permissions**, add the user scopes you need and
register Cairn's callback URL. Obtain workspace approval if required. Enter
the app's Client ID and the same user scopes in Cairn. If Slack requires a
Client Secret for that PKCE-enabled app, enter it as well.

OAuth uses PKCE, a ten-minute, single-use state bound to the signed-in Cairn account, issuer validation, and refresh tokens when supplied by the provider.
Concurrent calls share serialized refresh handling. Reconnect starts fresh
consent; cancelling it leaves the connection requiring sign-in.

Private DNS or IP addresses and plain HTTP endpoints require explicit
**Allow private network** for the exact URL, including each server of a pasted
configuration. A replacement URL requires its own consent. The probe waits for
consent before making requests to private addresses.
This permission also applies to OAuth discovery and token endpoints. Connections
pin the validated DNS address and reject redirects; instance metadata addresses
are always blocked. Use the final server URL rather than a redirecting URL.

## Command servers

Paste the command line, or choose **Command in the agent VM** in the connection's
**Server** section and give an executable with one argument per line.
Add credentials as environment variables, rather than command arguments.
Executables must be available in the agent image; the built-in toolkit includes
Node, pnpm, Python, uv, and mise. Package runners can install a server on demand.

During a task the command runs in that agent’s environment, including its
separate container when resource or sandbox restrictions apply. **Test** starts
the command in the manager’s home to discover tools. Only configure trusted
commands: command configuration is an owner-level execution capability.

## Agent access

The main agent receives all enabled connections. Other agents can inherit all
connections or select individual ones on the agent's page, under **MCP & tools**.
Restricted agents receive only the connections their owner grants.

The connection's **Tools** section chooses the connection-wide tool allowlist,
grouped by family and marked read-only, writes or destructive from the server's
own annotations; each agent can narrow it further. **All tools, including new
ones** includes future tools. The **Agents** section lists the agents that reach
the connection and links to their access. An explicit empty list
allows no tools. Effective access is the intersection of both selections.

Remote calls go through the manager gateway with a temporary run credential.
The gateway enforces tool access on every call, checks the run and current agent
policy, and rejects expired or revoked grants. Provider credentials stay in the
manager. Connection settings or credentials changed during a run invalidate its
remote grant; rerun the task to use the new configuration.

Command tool allowlists are passed to Codex. Cairn also filters the live
catalogue and calls for selected command tools in Claude. These lists restrict
the MCP tools exposed to the model. Project restrictions and sandbox modes
enforce operating-system boundaries for commands.

Resources, resource templates, and prompts on an allowed remote connection are
forwarded too; tool checkboxes do not restrict those capabilities. The gateway
supports ordinary request/response tool calls, not persistent subscriptions,
server-initiated sampling/elicitation, or resumable background MCP tasks. Tool
calls and other forwarded operations open an upstream session with bounded
requests and an 8 MB response limit. Calls time out after 60 seconds.
That session negotiates its own protocol version, so the gateway drops the
agent's `io.modelcontextprotocol/protocolVersion`, `clientInfo` and
`clientCapabilities` request metadata, sends those of its own session when that
session uses the modern protocol, and keeps other `_meta` fields. A modern
agent can therefore call a server that supports only the session-based
protocol. Once the upstream session is open, a failed request leaves the
connection state unchanged unless the server rejects its credentials or refuses
access; failing to connect still marks the connection as failed.

The gateway can serve `tools/list` from a validated catalogue held in manager
memory for up to five minutes, capped by the recorded OAuth access token
expiry. A cached listing becomes eligible for a
background refresh after one minute. The refresh uses the current credential
snapshot and can run while tools are called. Live requests handle OAuth token
rotation. Background refresh has a fixed request deadline, page and HTTP
response-byte budgets, and up to eight concurrent connections per manager. The connection
revision and encrypted credential record identify the
catalogue, and each listing checks the live run grant and filters the
descriptors to its allowed tools. A cold or expired catalogue is fetched live.
**Test** still probes the upstream directly and can populate the catalogue.

The first page of `prompts/list`, `resources/list` and `resources/templates/list`
is kept for up to one minute, under the same revision, credential, expiry and
grant checks. Any tool call through the gateway drops the listings of its
connection when it starts and when it ends, because it can change them. A change
made outside Cairn can stay hidden for that minute. Partial listings, listings
over 256 KiB and later pages always come from the server. These three listings do
not wait for a tool call in progress on the same connection, unless OAuth
credentials need renewal; a cold or expired `tools/list` does.

A launch requests these listings while its environment is being prepared: tools
for every engine, prompts and resources for Claude Code, which reads them from
every server before it opens a session. An engine that asks while a request is in
progress shares its outcome, including a failure or a listing that is not kept.

## Credentials and backups

Tokens, refresh tokens, client secrets, and command environment values are
encrypted with AES-256-GCM in the manager database. The API exposes only saved
secret indicators and environment variable names. Leave secret fields blank to
preserve saved values; removing an environment row deletes that variable.

Back up **both the database and `DATA_DIR/mcp-encryption-key`**. The key is created
with mode `0600`; without it, encrypted connections cannot be restored. Keep the
backup private. The key and database live in the persistent data volume.

**Remove credentials** clears locally stored authentication and immediately
invalidates remote run access. Provider-side consent can be revoked separately
in the provider account. Already running command processes retain their
environment until their run ends. **Delete MCP** also removes agent selections.

## Validation

Integration tests use a local OAuth/MCP provider to exercise PKCE, client
registration, registered confidential clients, refresh rotation, session and
issuer checks, denial, replay, encrypted storage, gateway permissions, resource
and prompt forwarding, revocation, and command-server discovery. No live
third-party account is needed for the tests.

The browser journey covers connection creation, OAuth redirects, tool selection,
agent permissions, command credentials, and removal. Screenshots cover light
and dark appearances at 320, 390, and 1440 pixels. Container smoke tests verify
that isolated runs receive their MCP run token while manager credentials and
unselected resources remain inaccessible.
