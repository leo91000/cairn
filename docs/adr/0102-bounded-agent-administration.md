> [ADR-0109](0109-installation-agent-management.md) allows grants in direct owner chats with installation access, including agents used by the owner’s rules.

# Owner-authorized agent administration

Accepted 2026-12-23. Partially supersedes the grant restrictions in
[ADR-0051](0051-agent-centric-permissions.md),
[ADR-0064](0064-opt-in-installation-tools-for-agents.md),
[ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md) and
[ADR-0101](0101-patchright-browser-for-agents.md).

## Decision

An owner can trust a particular agent to provision working agents without
reviewing each one. The apps expose a second power,
`access.agentAdministration`, which requires installation management. It
defaults off for every profile, including Main, existing runs and migrated
databases. Omitting it on replacement preserves the current decision. Only the
authenticated owner in the apps can change it. A public MCP manage grant
retains its own scope.

The authority belongs to an execution. Require both the queued policy and the
current profile, the current execution bearer and the owner's eligible direct
conversation under ADR-0075. This excludes delegated and scheduled work, bots,
member turns, unknown writers and conversations reached by another agent.
Recheck at publication after asynchronous preparation. Revocation invalidates
outstanding installation grants for that profile. Already published profiles
are independent and keep their rights.

An administrator can create a private agent and edit an existing one only when
it covers both the old and proposed access. Check projects, skills, MCP
servers and individual tools, sandbox, placement, reservations, browser,
installation and task delegation. An empty selection grants nothing. A
wildcard reaches future resources. Each current MCP must be enabled and match
the revision issued to the execution. Stdio revisions are recorded separately
so they never grant HTTP gateway access. Require individual native machines
with current admission for the initiating turn. Copy an administrator review
only on an explicit request for a machine whose applied mode the caller
already holds. This does not change machine mode, native account trust or
external bot approvals.

Plugin grants are live. Full instance access and the run credential supplier
are separate decisions. The grant operation can pass on full or selected
contributions within the caller's access. For restricted resources use the
same roots or a subset, without assuming external ancestry from identifiers.
Only the caller's own selected supplier can render credentials. Keep rule
protections and instance revision checks. Setup cannot issue agent grants. An
ordinary installation manager retains its existing VM bot setup. An
administrator or a conversation acting on its input cannot use bot setup to
expose a profile or reapprove a delegation.

Reject edits of self, other administrators and targets shared through member
access, external bots, rules or delegated work. Include previous versions that
can still run from pending admissions or triggerings. Require an idle target
with no pending messages, open questions, wakeups, recoveries or saved browser
sessions, even after account access ends. Check retained references on
creation too, since a creation ID can be reused. A merge and a native coding
configuration edit must respect the same boundary. Account sharing remains
exclusive to the owner. An agent may give another agent installation
management and task delegation, but can never confer administration itself.
Its delegated and installation-directed descendants cannot edit agents on its
behalf, even through an ordinary installation grant. A persistent restriction
follows administrator input through mixed VM direction, forks, saved
instructions, skill revisions loaded or read by a turn and the versions of
rules the agent writes. Conversations that follow administrator-written
instructions retain this restriction after the profile changes. The
restriction grants no native authority. A new conversation can use
independently written instructions.

## Consequences

The owner should review the administrator's effective rights before enabling
it. These can include passwordless host sudo, access to plugin accounts and
the ability to manage the installation. Browser access creates a separate
profile for the new agent. No session or secret value is copied by the profile
operation. An administrator that loses access may need the owner to narrow or
revoke previously issued grants.
