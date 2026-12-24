> [ADR-0102](0102-bounded-agent-administration.md) adds an owner-authorized exception for granting access to private agents within an execution’s own permissions.

> Status: Partially superseded by [ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md): a grant on a plugin instance becomes full access, alongside per-contribution grants, whose tools, commands, and hooks can be scoped to resources; the public MCP exposes these grants, and `cairn_installation` can read and reduce them within the limits of ADR-0075 without ever widening them; external delegations, their suspension, and their re-approval disappear.

# All of an agent's permissions are configured on its page

Date: 2026-10-18.

## Finding

An agent's rights were scattered. Projects, skills, MCP connections, GitHub,
nodes, and installation management were configured in the agent editor.
Exclusive node reservation was toggled in that node's configuration, under its
budgets (`node.exclusiveAgents`). Access to plugin instances, including
1Password service accounts, was toggled on each instance (`agentIds`). Node
access could also be edited from the node. So there was nowhere to see "what
this agent has access to and what it can do", and some rights stayed hard to
find.

## Decision

The agent carries all of its permissions. Two fields are added to the agent,
alongside `access`:

- `exclusiveNodes`: nodes on which the agent can suspend other conversations;
- `plugins`: plugin instances (including 1Password accounts) whose commands,
  tools, and instructions it receives.

No access is granted by default, including Main. Web and Android present an
agent page: a summary of effective access, one section per domain, a single
draft, and a review of sensitive changes before saving. Resources keep their
technical settings and display agents read-only. Only the final step of adding
a machine still lets you choose who can use it, using the existing
`PUT /nodes/{id}/agents` API in `add` mode, which grants without ever revoking.
An exclusive reservation requires the right to run on the node: revoking it
also revokes the reservation. It applies only to Firecracker VMs: a native
agent, or a native node, cannot receive one.

These two rights remain applied live, not frozen at enqueue time: they are not
part of `access`, hence not part of `policy()`. Revoking them therefore does
not interrupt queued work and does not suspend an external delegation; granting
a 1Password account (or another plugin instance) to an agent with an
open-to-everyone delegation suspends it, and the preview indicates this. An
exclusive reservation does not suspend it, as before. The management MCP
catalog does not expose them: an agent managing the installation cannot grant
itself a 1Password account or an exclusive reservation, and its edits preserve
the ones the owner configured, except reservations it makes impossible: the
one on a node where it revokes the right to run, or all of them if it switches
the agent to native execution.

Every save updates the agent's `revision`. An editor submitting a stale
revision receives a conflict instead of overwriting newer rights.
`POST /agents/{id}/preview` describes, without writing anything, the runs that
an access reduction would stop and the delegations (Discord bot) that would be
suspended. The owner can re-approve those delegations in the same save
(`reapproveDelegations`), under the same rules as the instance screen. Only
those suspended by this change are pre-checked: a delegation already suspended
by an earlier change (`alreadySuspended`) remains to be re-approved explicitly,
so rights the owner has not reviewed are never approved.

## Compatibility

Nodes and instances keep a copy, `exclusiveAgents` and `agentIds`, written in
the same transaction as the agent. Enforcement reads that copy. At startup, the
copy wins: the agent side is rebuilt and IDs of deleted agents are removed from
the copies. Older clients that still send `exclusiveAgents` to a node or
`agentIds` to an instance update the agents, and omitting them preserves
existing rights.

The previous version merges every key of `access` into its policy and compares
that policy to an external delegation's approved access. The two rights are
therefore stored outside `access`: both versions compute the same policy,
including after a save by the previous version, which ignores those fields (the
copies on the resources remain, and the next startup rebuilds the agent).
Startup also assigns a revision to agents saved before its introduction.

Since the refactoring campaign (2026-10-25), clients require the current
protocol and APIs. The `grantsOnAgent` flag, read-only rights for older
installations, and the fallback without preview have been removed. Edited
instances omit `agentIds`: the server preserves their live rights.

Other edits to an agent preserve its live rights, for example removing an MCP
connection, which also bumps its revision. An existing grant on an instance
whose package is awaiting review remains accepted so other edits to the agent
can save; granting it to another agent requires an active package.

Deleting an agent now also removes it from `exclusiveAgents`. Previously, that
orphaned ID caused the node's next save to fail.

## Consequences

- 1Password remains authorized per service account: the owner configures in
  1Password what the account sees, and creates another account for different
  rights.
- External delegations remain selected on the instance (which agent answers
  people). The agent page shows them and offers their re-approval.
- Coding-agent accounts remain a shared pool ([ADR-0061](0061-one-account-pool-for-coding-agents.md)):
  the page indicates this without creating a grant.
