# Agents, task scope, and execution

Tasks choose an agent. **Main agent** is created automatically and includes all
registered projects, available skills, and shared connections, including future
additions. Its model, instructions, timeout, and execution mode are editable;
its resource access cannot be reduced and it cannot be deleted.
1Password service accounts, other plugin instances and exclusive node
reservations are explicit exceptions: even Main needs a grant in its **Secrets &
plugins** and **Machines** sections. Those grants apply live; see
[1Password access](ONEPASSWORD.md) and [agent-centric permissions](adr/0051-agent-centric-permissions.md).

Every permission is edited on the agent's page, on web and Android. Its **Access** tab
summarises effective access and opens one section per area; **Settings** holds the
instructions, model and limits, and on Android the execution mode, which the web
lists under **Access**. The page keeps a single draft and reviews
sensitive changes (new powers, secrets, reductions that stop work, suspended plugin
delegations) before saving. Machines and plugin instances only list their agents.

**Manage this installation** is also opt-in, including for
Main and existing agents. The owner enables it in the web or Android agent editor.
It automatically supplies `cairn_installation` to Codex and Claude Code, without
a server URL, personal access token, or OAuth setup. This delegates the complete
public management catalogue across the installation: agents, projects, global
and project skills, MCP connections, conversations and run history. This authority applies
even when the agent's direct resource, plugin or node permissions are restricted.
It includes managing other agents and their work. Account administration
remains outside the public MCP catalogue.

To grant access, start a direct conversation as the owner that meets the
[writer requirements](HOOK-RULES.md#agents-with-installation-access).
With **Manage this installation**, the agent can use `save_agent` and
revision-guarded `replace_agent` to configure another idle agent within its
own permissions. The owner's current rules can use that agent. Agents shared
with members or bots, agents with saved browser sessions and agents with
unfinished work remain protected. Use `replace_agent_plugin_grants` with the
returned revision for selected contributions and `runCredentialInstances`.
The caller must already hold the requested grants and selected supplier.

**Grant native administrator access** is a separate owner decision under
**Agents → Access → Elevated rights**. This mode restricts all profile edits
to eligible targets. To copy an existing host approval, select specific native
nodes in `settings.access.nodes` and list the approved administrator machines
in `review.nativeNodeReviews`. Turning off this option leaves ordinary grants
available until installation management is disabled. Neither action removes
previously issued grants. An agent cannot enable this option, share a profile
with an account, elevate a host or reapprove a bot.
See [ADR-0109](adr/0109-installation-agent-management.md).

**Give work to other agents** (task delegation) is a narrower opt-in power in the same section. It gives a
conversation's agent the `cairn_workspace` tools `delegate_task`, `task_status` and
`task_cancel`, without installation management. A delegated task is an ordinary
conversation, possibly on another coding agent and model, that records its
requester and reports back; the requester waits with the `task_finished`
condition of `wait_for`. The task runs as the requesting agent or as another agent
whose access the requester covers, in its own workspace. An agent with this power can delegate again at any depth.
The root can set a shared limit of 1–32 concurrent delegated turns on its first
call (default 5). Waiting for children frees a slot. Stopping a conversation
also stops working descendants. Turning
the power off is a reduction. See [delegated tasks](adr/0059-delegated-tasks.md).

The `delete_agent` management tool removes an unused agent, including its saved
portrait and plugin grants (GitHub accounts, 1Password). Main and agents with
active work are protected. Finish or cancel active work before deleting the
agent. Cairn retains its completed run history.

An installation agent can inspect, cancel or wait for work belonging to other
agents, subject to each tool's authorization. It manages Clock rules for the
person whose eligible conversation supplies the provenance required by ADR-0075.
The rule keeps that person's authorship and current access. See
[agent access to rules](HOOK-RULES.md#agents-with-installation-access).
Disabling installation access denies active calls immediately. Completed,
cancelled or superseded chat turns cannot reuse their token. Tokens issued
without installation access cannot acquire it by enabling the setting; a new
run or chat turn receives the updated setting. Older profile editors preserve
it when omitted.

Other agents can select projects, skills, MCP connections and tools. GitHub accounts
are plugin instances granted on the agent page, like 1Password. Agents created on the web or Android page start restricted (no
projects, skills, MCP connections or plugins, the current runner only) and the
owner widens them; the API still defaults omitted settings to full access and YOLO.
Restricted agents need the isolated runner, which every production installation has.
A task inherits its
agent's resources, or can choose its initial project context and skills under
**Customize task scope**. Task overrides cannot expand agent access. Project
restrictions are configured on the agent; selecting a task project does not revoke
access to its other authorized projects. A task needs no project;
it starts in a scratch workspace and opens repositories only when needed through
`open_project`. Selecting a project prepares only that repository at startup. Runs snapshot the effective resources when
queued. Reducing an agent's access (fewer projects, skills, MCP servers or tools,
or a stricter sandbox) prevents its queued runs, resumptions and chat
follow-ups from executing under the old grants, and revokes their project and MCP
access; enqueue again or start a new chat to use the new policy. Unchanged or wider
access, other saved agent settings and node grants do not
interrupt work: it continues with the grants it was queued with. Running work keeps
its snapshot: cancel it before changing permissions when immediate revocation matters.

Saving an agent changes its revision even when its permissions stay the same.
If that invalidates credential or project preparation, the worker discards the
stale authorization and prepares again against the current profile. It checks
the queued policy, delegation and live plugin grants again. The same applies
when the requesting agent of a delegated task is saved. The worker only retries
before dispatch, while it can prove that no turn was submitted. While observing a
background job, it retries on the next observation with the same `wait_for`,
provider session, environment and deadline. This does not start the job again.
If a retained turn has already been accepted, the worker can reconnect its
output relay after verifying the same environment, live permissions, plugin
grants and credential suppliers. It never submits that turn a second time.
A policy reduction that no longer covers the run still blocks execution.

An OAuth provider can rotate a single-use refresh token while a profile is
being saved. If a revision change or loss of access prevents publication,
the manager keeps the encrypted replacement in memory for up to ten minutes.
A fresh request must still authorize the same instance, package and unchanged
vault entry before the replacement can be saved. Disconnecting during that
interval uses the matching replacement for provider revocation and clears
the pending rotation. A manager restart loses this temporary result and
the account may need to be reconnected.

## Execution modes

Every production run, including Main, executes in a Firecracker microVM. Resource
scope and Codex sandbox policy are independent of VM isolation.

| Mode | Project writes | Guest privileges |
| --- | --- | --- |
| YOLO (default) | Allowed in private copies | User 1000 with passwordless sudo; Docker available |
| Workspace write | Codex writable roots | User 1000 without sudo; Codex sandbox |
| Read only | Read-only workspace mounts | User 1000 without sudo; Codex sandbox |

The runner fails closed if KVM, the guest image, or isolation setup is unavailable.
Local development without RUNNER_URL retains subprocess execution; production
workers require RUNNER_URL.

Projects are independent Git clones inside the run's private disk. Agents publish
changes through Git rather than editing the manager's checkout. Existing
worktree=false tasks also use private copies in production. The same disk is
retained for subsequent chat turns, account handoffs and restart recovery.
Historical conversations import their saved files and session history once.

Only selected skill resources are copied; symbolic links in skills are rejected.
Project Codex configuration and skill discovery directories are masked. Configured
MCPs use the existing scoped gateway. Project contents may themselves contain
secrets; project selection does not remove credentials already stored there.

Account refresh tokens stay in the manager. A run-specific vsock relay exposes
only the selected account's access-token exchange. Chat steering, answers and
attachments are delivered to the guest while the agent runs. They do not require
host filesystem mounts or expose the manager's Docker socket.

## GitHub accounts

GitHub is the bundled GitHub plugin ([plugins](PLUGINS.md#github)). Each account
is an instance, connected by signing in with GitHub or with a pasted token, and
granted to agents on their page; nothing is granted by default, Main included. An
agent holds one GitHub account: its runs receive that account's credentials for Git
and the `gh` CLI. Remote authorization is determined by the account or token:
selecting projects here does not reduce its GitHub permissions, so give restricted
agents an account with a fine-grained token limited to the intended repositories.
Tokens are encrypted in the installation's vault, never returned by the API, and
written only into granted agents' run homes, which lose them when the grant is
withdrawn or the run ends. Plugin grants are live: withdrawing one does not stop
queued work, and a pending GitHub wait ends as unavailable.

## Git commit identity

Isolated runs keep the manager account's global Git `user.name` and `user.email`
when both are configured. Only these identity values are copied into the run.
Otherwise, runs of an agent granted a plugin account with a commit identity use it:
for GitHub, the account name (or login) and its
[GitHub noreply address](https://docs.github.com/en/account-and-profile/reference/email-addresses-reference).
Both commit author and committer use this identity, regardless of the agent name.
If neither identity is available, Git requires an explicit identity before committing;
it never substitutes the agent name or `agent@localhost`.
This applies when a run environment is prepared; existing commits and already
running environments are unchanged.

## Runner deployment

Use both services in compose.yaml with the same immutable CAIRN_IMAGE. The runner
needs Linux x86-64, hardware virtualization, /dev/kvm and /dev/net/tun. It owns
persistent runner-state storage and launches Firecracker through its jailer.
Its infrastructure capabilities stay outside the guest. The agent never receives
the runner credential, host devices or a host Docker socket.

Do not publish runner port 4311. The manager authenticates requests with the
private runner-secret file. Guest Internet access permits TCP on all ports to
public hosts, including SSH on custom ports, and DNS (UDP 53). Other UDP, private
networks, metadata endpoints, neighboring VMs and runner services remain blocked.
Remote Git operations can use HTTPS or SSH to public hosts. New inbound connections
to guests remain blocked.

See [MicroVM architecture and operations](MICROVMS.md) for storage, upgrades,
recovery, host prerequisites and validation.
