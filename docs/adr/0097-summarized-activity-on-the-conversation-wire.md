# Tool activity arrives summarized; details are read on open

Date: 2026-12-10.

## Context

Opening a conversation transferred raw tool events: command output, diffs, MCP
arguments and results (up to 16 KiB per event), every snapshot of the same call,
and all steps of each subagent in its parent's history. The opening window (100
events, 256 KiB) filled up with details that were collapsed on screen, and
multiple round trips were needed to fill one screen. T3 Code, which opens
quickly, strips these bodies at the wire boundary and reads them on click.

## Decision

The projection stays server-side, on read
(`crates/installation/src/live/wire.rs`): stored events and MCP
`read_run_history`/`get_run` are unchanged.

- A call arrives summarized (`detail_omitted`), with only its latest snapshot
  and its start time (`started_at`). The reader fetches the full event via
  `event-content` when the call is opened, and refetches it on each snapshot
  while it is open and running.
- A subagent's steps stay out of the parent's history, except for its last step
  and last message. They are read on open via `activity` (`events_steps` index,
  schema 44).
- The opening window and older pages fold runs of at least three completed calls
  followed by the end of the turn or the person's next message into an
  `activity.folded` event, unfolded via `activity`.
- The opening window goes back up to five messages from the person or 300
  summarized events.
- `GET /api/chats/{id}/opening` allows prefetching a conversation (hovering a
  row in the Feed on web, press or pager neighbors on Android).

Web and Android build their rows from the summary; public MCP and
`cairn_installation` read the same pages with `read_run_activity`. Earlier local
copies, which contain full events, are discarded.

## Consequences

- Opening a call, a subagent, or a folded run requires a network read.
- A tool-heavy conversation opens in a few kilobytes; a budget test
  (`live/read_tests.rs`) fails if the window or an older page exceeds its
  budget.
- A step of a nested subagent may arrive without its parent in history; readers
  ignore it and retrieve it when opening the subagent.
