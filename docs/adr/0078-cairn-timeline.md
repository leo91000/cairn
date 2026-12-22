# Timeline semantics belong to Cairn

Date: October 30, 2026. Status: accepted for slice C1 (#424) of spec #398.

Coding-agent adapters (ADR-0037) feed Cairn events; a pure Rust reducer builds from them the timeline of cards presented by the apps. Web and Android keep native, localized presentation (labels, layout, collapsing, scrolling), never the interpretation of engine events: they no longer fold reply snapshots, repeated failures, automatic retries, reconnections, engine restarts, or usage limits.

The `timeline_entries`/`timeline_state` projection is updated in the transaction that records each event. It is a materialized index: events remain the source of truth, the projection rebuilds from them, and it copies neither message text nor details, which are read from the source event (`source`). A card has a stable identity, a position (event of first appearance), and a revision (event of its latest change); the live stream and history pages carry cards changed by their events, using the same cursor as the events. A streaming reply sends only the appended text over a connection that has already received the card.

Conversion proceeds by semantic families. An event presented by the timeline carries `timeline: true`: unconverted families read it only as a boundary, avoiding duplicate display. Undeleted cards remain in the run log; the conversation displays only cards marked `prominent` and omits `echo` replies. Public MCP and `cairn_installation` read the same cards with `read_run_timeline`.
