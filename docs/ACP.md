# ACP instances

In Connections, select Grok Build or Mistral Vibe directly. AWS Kiro stays disabled during qualification. Use **Other ACP engine** to search the remaining approved profiles. Expand **Technical details** to inspect the
publisher, distribution, license, release, SHA-256 and execution target. Searching
does no network I/O. Only a signed-in installation owner can **Prepare and connect**
using the authentication method for that profile. Use a distinct name for each connection.

| Pinned profile | Credential | Selected model | Reopen |
| --- | --- | --- | --- |
| [Grok Build 1.0.122](https://x.ai/build) | Grok account | Subscription default | ACP resume or load |
| [Mistral Vibe 3.2.9](https://github.com/mistralai/mistral-vibe/releases/tag/v3.2.9) | Mistral API key | Mistral Large 4 | ACP resume or load |
| [Kiro CLI 3.14.0](https://kiro.dev/docs/cli/authentication/) | Qualification only | Default, v2 engine | ACP new and load verified |

Kiro session creation and load worked with a synthetic credential. Tool
discovery and prompts remain unqualified. The catalog shows the release with
a reserved `qualification-only-` prefix and disables connection. Neither the
catalog entry nor its unprefixed version can authorize a run.

Vibe refreshes its MCP descriptor cache before resuming so tool discovery uses
the current grant. The CLI authenticates when the turn starts. Connecting checks the
key's format and distribution integrity. It cannot verify an entitlement offline.
Vibe and local profiles use keys.

## Grok subscription

In Connections, add an account, choose **Grok Build** and edit the suggested name if needed. Choose
**Sign in to Grok**, open the xAI verification page and check the device code.
The [official CLI](https://github.com/xai-org/grok-build/blob/main/crates/codegen/xai-grok-pager/docs/user-guide/02-authentication.md)
handles login on the Linux x86-64 manager. It also runs on the selected node.
Both must be able to download the pinned executable from x.ai. Access and usage
limits depend on the signed-in account. Cairn does not display remaining Grok
usage or fall back to an xAI API key.

Choose the instance's `grok-build[default]` model for the CLI's default. Select
**Firecracker** or **Native** explicitly on a Linux x86-64 node with YOLO access.
Native execution requires the usual node grants and trusts the host. A process
running as the same user can read the temporary access credential during a turn.
Use only trusted projects and tools. The manager stores the login encrypted,
renews it with `grok models` before launch when near expiry, and sends only the
access credential and required metadata through the run broker. If the access
credential expires during a long turn, check the last completed action before
sending another message. Reconnect in Connections if renewal fails.

For local qualification without an account, put the pinned gzip file in a
directory and run `python3 -I scripts/tests/acp_loopback.py --grok DIRECTORY`.
It verifies the digest and exercises a new and resumed session with a synthetic
access credential, a loopback model server and two different MCP grants.

## Other profiles

Create an agent with **ACP**, an explicit instance/model, **Firecracker** and
**YOLO**. Select a configured Linux x86-64 VM node. Ordinary turns can edit
files and run shell commands in that VM. Use trusted projects and MCP servers.
A program running as the same guest user can access the native agent's
environment, including its provider key. Do not grant untrusted workloads
access to a credential. Cairn provides scoped HTTP MCP servers through its
gateway. The gateway checks grants on each call. A command MCP server with a
tool allowlist prevents launch because ACP cannot enforce that selection.

All profiles exclude sandboxed or Plan
turns, side questions, steering, compaction, reasoning or speed controls,
automatic fallback, or account switching. Queue a new message or stop the turn.
Use a new conversation for another instance. A failed native session load
does not create another session. If a submission has an uncertain outcome,
check the files and partial answer and send a new message. A reconnection
requires the instance to be idle.

## Distribution policy

The installer only accepts release IDs built into Cairn. The [ACP
registry](https://github.com/agentclientprotocol/registry) can inform a
release review but has no runtime authority. The manager and the guest each
need HTTPS access to the release host on first use. Both cache only verified
archives by digest. The guest verifies the digest again before extracting to
a fresh private directory. Temporary directories are removed on normal exit.
When the manager reports an ongoing download, retry Connect after it finishes.
That background operation holds only the public distribution, never a key.

To restrict releases, place an administrator-maintained JSON file at
`DATA_DIR/acp-policy.json` on the manager. Without this file, the catalog lists Grok Build, Vibe and Kiro.
Kiro remains unavailable for connection. An empty allow list disables all built-ins. An invalid
file fails closed. Replace the file atomically. The next launch and credential
request recheck the policy. Removing a revision does not interrupt an already
running process.

```json
{
  "allow": ["vibe-3.2.9", "grok-1.0.122"],
  "local": []
}
```

An owner can also install a self-contained executable on the manager and add a
local manifest. The program can be a script with a shebang for an interpreter
installed in the VM. Set its SHA-256 from the exact program bytes. Install only
reviewed programs in an administrator-controlled directory. The manager reads
the file and never executes it. Use a program up to 48 KiB and a manifest up to
8 KiB. Each listed program must implement ACP v1 over stdio, support HTTP MCP,
session loading and cancellation, and accept a key from the named variable.

```json
{
  "allow": [],
  "local": [{
    "name": "internal",
    "version": "1.0.0",
    "license": "Proprietary",
    "program": "/etc/cairn/agents/internal",
    "sha256": "<64 lowercase hexadecimal digits>",
    "args": ["--stdio"],
    "env": { "ACP_REGION": "eu" },
    "keyEnv": "ACP_API_KEY",
    "models": ["default"]
  }]
}
```

Arguments are literal. Environment names start with `ACP_`. Use `keyEnv` to
reference the connected key. Keep all other values free of secrets. A manifest
change creates a different revision. Retain the old manifest and file during
an upgrade, connect the new version separately and select it for new work.
To roll back, select the previous instance or restore its exact manifest and
program. A missing or mismatched digest prevents activation. A changed program
cannot receive credentials from a previous manifest.

## Automation and recovery

The public MCP and `cairn_installation` expose
`list_coding_agent_account_providers`, `list_coding_agent_accounts` and
`list_models` under the same read authorization. Pass `provider: "acp"` where
applicable. Use the complete opaque model ID from that instance in agent
settings and set `reasoning` to `""`. The UUID prefix identifies the account
and the suffix selects a native model. A message may select another model
on that same account. Management grants do not authorize preparing programs,
starting subscription sign-in, providing keys or reading the manifest. A delegated task can use an allowed
ACP agent within its existing access. The execution's account lease, frozen revision
and current policy must agree.

The transport reuses the turn receipts and stop protocol in
[ADR 0090](adr/0090-antigravity-coding-agent.md). An ACP provider never falls back to
Antigravity's legacy transport. Agent settings, grants and conversation
snapshots continue to use [the adapter boundary](adr/0037-coding-agent-execution-adapters.md).
Database schema 53 extends provider constraints. The manager rechecks the
current policy during agent and message admission. Back up
the installation before upgrading. An older manager requires the pre-upgrade
backup.
