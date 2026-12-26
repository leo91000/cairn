# Manage agents from installation conversations

Accepted 2026-12-26. Partially supersedes
[ADR-0102](0102-bounded-agent-administration.md) for profile and plugin grants.

## Decision

An installation owner can ask a trusted installation agent to provision another
agent or add skills to an existing one in a direct owner conversation. This also
works for an agent used by the owner's own rules. A second switch for ordinary
permissions made routine changes require manual intervention.

Installation access suffices for these grants. Apply the same caller ceiling,
turn provenance, publication checks and live grant validation as ADR-0102.
The caller must hold both the existing and requested access. Record stdio
revisions for installation turns so they can be checked separately from HTTP.
A current rule of the same owner can use an existing target. Keep the exclusion
for other accounts, previous pending rule versions and reused creation IDs.
Other target restrictions still apply, including shared accounts, bots,
browser sessions and unfinished work.

Ordinary edits and reductions retain their existing paths. A direct owner
turn can now widen access with the profile or plugin grant operations. Other
turns, including scheduled or delegated work, gain no grant authority.
A public MCP grant retains its own scope.

The existing owner-only agentAdministration flag additionally permits
explicit reviews for native administrator access on machines the caller
already holds. It retains the stricter profile editing and direction
restrictions of ADR-0102. Neither tool can enable this flag, approve external
bot delegations or share agents with accounts.

## Consequences

The change applies to existing installation grants without rewriting stored
profiles. Turning off installation access stops future grants. It leaves
previously configured agents in place. The apps explain these effects before
the owner grants installation access.
