# A common native configuration for both editing modes

Native settings for Codex, Claude Code, and OpenCode have installation defaults and per-Cairn-agent customizations. A form and a native text editor modify the same configuration: the form preserves fields it does not represent. An agent's text shows the effective configuration, distinguishes inherited values, and lets the user revert to inheritance without freezing the installation's other defaults.

Settings already present in Cairn stay synchronized with the corresponding native fields, with no two competing sources of truth. Cairn rights are the ceiling: a native configuration may restrict them, never widen them. An option incompatible with how the adapter operates is refused with an explanation before saving, never accepted and ignored. Account identifiers and temporary tokens do not appear in the text.

A change applies on the next message, including in an existing conversation, without interrupting an active turn. If applying it requires recreating a native session, the UI announces that before applying. Exposing native options does not implicitly re-enable features disabled by ADR-0013 and ADR-0042: any additional support must respect Cairn's resumption, permission, and account-management contracts.
