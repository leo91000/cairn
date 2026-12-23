> [ADR-0102](0102-bounded-agent-administration.md) adds an owner-authorized exception for granting access to private agents within an execution’s own permissions.

> Status: clarified by [ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md): having access to an agent with installation access is equivalent to having access to all agents; such an agent may neither grant nor revoke an account's access to an agent, and it only writes rules in a conversation whose every input since creation comes from the same person, on that person's behalf, and subject to the other limits listed in ADR-0075.

# Explicit agent access to the current installation

Date: 2026-10-11.

Updated: 2026-10-14 — access covers the entire management MCP catalog.

## Context

Agents have a private MCP channel (ADR-0035), but inspecting missions and runs required configuring Cairn as an external connection, with a personal token or OAuth. That workaround did not represent the agent's permissions.

## Decision

The owner can enable access to the current installation in an agent's editor, on web and Android. `access.installation` defaults to `false`, including for Main. Since #403, profiles use full replacement with an expected revision; no partial-update path or old format is retained.

The option adds `cairn_installation` to Codex and Claude Code configurations. `/mcp-installation` reuses the private channel and the run's token. The right is recorded in the grant: knowing the URL, or enabling the option after issuance, grants no access. The manager checks the active run, the current turn, absence of cancellation, and current permissions before every request. The channel refuses another run's token, on both local and remote nodes.

The catalog mirrors all public management MCP contracts: agents, projects, skills, MCP connections, missions, and runs. The first version limited this access to the calling agent's missions and runs; that limit prevented the owner from asking it to create a global skill in Cairn.

Enabling this option now delegates management of the entire installation, even if the agent's direct access to projects, skills, connections, GitHub, or nodes is restricted. It may edit profiles and assign missions to them; those missions use their own identities and grants. The owner's decision for #395/#403 nevertheless forbids an agent from widening a profile's permissions or granting it a plugin, an exclusive node, or native execution. Those actions remain owner-only; no agent-side one-off confirmation flow is built in this slice. This authority is the one already granted to the external management MCP, rather than a new divergent subset of its tools. It does not add administrative functions absent from the public MCP catalog, notably for accounts.

Every request rechecks the run's grant and current permissions. All management writes recheck the grant inside their transaction, after asynchronous preparation and lock waits. Skills prepare their temporary file before this check, then publish the final file under the same authorization transaction. MCP discovery also rechecks the grant before the external request and before saving its result. OAuth discovery, client registration, and token renewal writes recheck this same grant inside the publication transaction. Creating a mission uses the calling agent by default, though another agent may be chosen explicitly. Listings and reads cover the entire installation. Durable waits may also target other agents' runs.

This access is an explicit delegation from the owner to the agent. As with the existing management MCP, newly scheduled missions have the owner as their author and follow normal reconciliation of the owner's access. Members can have authorized agents do work from the app, without granting external MCP access or administering their permissions. The glossary rule for external MCP authorization remains unchanged.

Beacon's external MCP remains limited to one installation and the scopes granted by its owner. No personal token is copied into the agent's environment, and the VM firewall does not change.

## Validation

Native tests cover the option being disabled, both engine configurations, creating and updating scheduled missions, reads, cancellation, atomic invalid writes, old grants and clients, revocation, and binding the channel to a single run. Web and Android journeys verify that the choice persists in the editors. Tests also cover parity with the public MCP catalog, creating and updating resources (including global and project skills), managing other agents' missions and runs, and revocation during an in-progress MCP discovery or OAuth renewal.
