> Status: Clarified by [ADR-0099](0099-implicit-completion.md) for turn end: a turn that finishes with no outcome and no scheduled wait withdraws questionnaires from earlier turns, and `completed` is now used only to clear a block from the same turn.

# A common Cairn tool for agent questions

Cairn defines a common questioning tool shared across Codex, Claude Code, and OpenCode, rather than letting available capabilities depend on their native tools, whose contracts differ and are not defined in this repository. The same contract carries single or multiple choice, optional bounds, recommendations without preselection, and a comment separate from the choices; the web, Android, public MCP, and `cairn_installation` interfaces share these rules and retain their authorization checks. The owner accepts breaking the old contracts of this tool and prefers a coherent design over a compatibility layer, since there are no clients to preserve.

The Cairn tool is the only questioning path: native tools are disabled where possible and residual calls are refused with guidance to use Cairn. This avoids maintaining two competing contracts.

The tool immediately returns the questionnaire's identifier; answers are delivered later into the conversation, which can resume after a wait. This avoids keeping an MCP call open during a human wait. Cairn questionnaires must therefore have a lifecycle distinct from coding agents' native requests. History remains readable, but old pending questionnaires are withdrawn rather than converted.

A turn end preserves pending questionnaires; a `completed` outcome withdraws them, whereas `needs_input` preserves them. A withdrawal never counts as an answer or authorization.

The [scoping document](../USER-QUESTIONS.md) details the rules and acceptance examples. The summary was confirmed by the owner on October 27, 2026.
