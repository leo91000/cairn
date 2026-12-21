# Conversation opening

Opening from the Fil shows only the selected conversation. A saved copy opens
immediately, saying it is updating when the Fil shows it is outdated; a conversation
never saved opens on an outline until the stream's first snapshot.

## Summarized activity

Readers receive tool activity as short summaries; the details load when the reader
opens them ([ADR-0097](adr/0097-summarized-activity-on-the-conversation-wire.md)).
The rules live in `crates/installation/src/live/wire.rs` and apply to every
conversation reader: stream batches, the opening window, older pages and
opened activity.

- **Calls.** An `item.*` event of tool activity loses its output, diffs, arguments
  and results; long prompts, reports, reasoning and other fields become previews.
  A command keeps the last line it wrote (`output_tail`) and its output size
  (`output_bytes`). The item says `detail_omitted` when anything was left out.
  Replies, the agent's own plan, its proposals and compactions arrive whole.
  Opening a call reads its event whole through the chunked `event-content`
  operation; while an opened call runs, each newer snapshot is read again.
- **Snapshots.** A page carries each call's latest snapshot only, with `started_at`
  from the snapshot it replaced, so durations stay exact.
- **Subagents.** A subagent's steps (`item.parent_id`) stay out of its parent's
  history: a page or live batch carries only each subagent's latest step and latest
  message, for its live summary. Opening the subagent reads its steps through
  `activity` with its item IDs; the reader polls every 2 seconds while it is open and
  running, every 10 seconds after a failed read, and shows the failure under the steps
  already read. A failed read of an opened call shows beside the details already shown.
- **Folded runs.** The opening window and older pages replace each run of at least
  three finished calls that the turn's end or the person's next message follows with one `activity.folded` event
  (`from`, `first`, `to`, `count`, `startedAt`, `kinds`) at the run's last event; `from`
  is the first snapshot of its calls and `first` its first finished call. Expanding it
  reads `activity` from `from` to `to` inclusive (`after: from - 1`, `before: to + 1`,
  `finishedFrom: first`), which returns the run's own calls with their start times; the
  reader splices them into its history and saves them. A call that finished without its
  start in the page started in an older page and is never folded, so that page's start
  completes. Live batches
  never fold. A file change keeps the lines it adds and removes (`added`, `removed`).
- **Opening window.** It reaches back up to five of the person's messages or 300
  summarized events, within the uncompressed SSE budget. Subagent steps that pages and
  batches skip do not count toward their event limits; at most four rows are read per
  counted event.

`POST /api/chats/{id}/activity` (`ReadChatActivityInput` →
`ChatActivityPage`) serves opened activity. It and the `event-content` and
`timeline-content` reads use their own per-account limit (1,200 per minute), so
polling opened work never uses up the account's writes; public MCP and `cairn_installation` read
the same pages with `read_chat_activity`. `read_chat_history` and `get_chat` keep
their complete events. A shared tool-heavy conversation in
`live/read_tests.rs` fails when the opening window or an older page outgrows its
byte budget.

## Reader and stream behavior

### Installation

- A conversation's stream carries the conversation list only when the client asks for it
  (`list=1`). A browser tab asks, so it keeps a single stream; Android follows the list on
  its own stream and no longer receives it with each conversation. The list stream
  (`/chats/stream`) keeps its payload and rebuilds the list at most every 250 ms after
  commits. Streams that carry the list share one rebuild per commit and account (cached by
  store revision: a read at a revision sees at least that commit). Deleted conversations are
  skipped before their view is built. The 15-second idle recovery check invalidates the
  account's list cache so external maintenance writes that bypass the store still appear.
- A stream sends the list whole in its connection's first page only. Afterwards
  `chatChanges` carries the conversations whose summary changed (`upserts`), those that
  left the list (`removed`) and, when the order changed beyond removals, every listed id
  (`order`); a batch's `state` omits the unchanged list. The conversation's `chat` omits
  `run`, which is the state's own `run`.
- Streams carry `historyRevision`, which deleting a conversation leaves unchanged. Clients
  adopt a first-seen value without clearing, drop every saved conversation when it changes,
  and drop the saved copy of each conversation that leaves the server's list.
- The opening page is sent without the 25 ms coalescing delay meant for live updates.
- A resume past more than one page of events first reads the newest window. When it
  reaches back to the saved cursor, which a backlog of replaced text snapshots usually does,
  the reader receives only what it lacks and keeps its history and position. Otherwise the
  behavior is unchanged: the recent window for a reader following the latest output, the
  replay for a reader of older messages.
- History pages read the run and its events only, not the stream metadata. Their
  event arrays use a 256 KiB gzip budget and at most 1,000 events, with a separate
  4 MiB decoded ceiling. One oversized event remains readable whole so cursors
  always advance. Backwards candidates are measured in chronological wire order;
  unused candidates remain reachable through the next cursor. Candidates are
  serialized once and reused for bulk gzip probes; probes at least double their
  decoded input, and at most two proportional cuts precede a single-event
  fallback for highly uneven rows. Pages can therefore leave budget unused.
  HTTP still compresses the final response separately. The opening window counts 300
  summarized events and five user messages; replay windows and forward batches keep their
  100-event limit, not counting the subagent steps they skip; all keep their raw-byte limits. Public MCP and agent-tool responses retain
  their bounded previews and chunked full-content reads.
- Relay requests preserve compression negotiation and encoding headers. Web and
  Android direct channels request gzip and decode it explicitly, with the same
  8 MB decoded-response bound as their wire bodies. Older browsers without
  DecompressionStream request identity. Direct streaming paths, including shared
  artifact files, request identity as well, so file contents and JSON error
  responses remain readable through streaming frames. A direct client that can decode
  gzip asks for compressed event streams with `x-cairn-stream-encoding: gzip`; the
  installation then compresses the whole SSE response in one gzip stream and flushes
  every chunk, so each event decodes on arrival while repeated summaries share the
  compression history. Files, errors and streams without that header stay identity.
  Relay SSE streams remain uncompressed.
- Reads share one queue across four SQLite connections instead of alternating between two,
  so a slow page no longer delays the next read queued behind it.
- New image attachments record their displayed size (the camera orientation applied),
  read from the header at upload. These are optional fields of the attachment record.

### Web

#### Ownership and review

| Module in `apps/web/src` | Responsibility | Check when changing it |
| --- | --- | --- |
| `live-frames.ts` | Assemble and validate fragments, pages and batches within one attempt. | A malformed or interrupted frame cannot publish a list prefix. |
| `live-delivery.ts` | Track list progress and silence separately. | A ping keeps the stream alive. A direct handover waits for acceptance of the latest in-flight list on a healthy relay. |
| `live-connection.ts` | Open a source, own its cancellation, retry with backoff and close permanently. | A replaced source cannot advance the cursor or arm a new timer. |
| `live-sync.ts` | Track the visible snapshot and replay progress. | An empty confirmation clears the updating notice while retaining the saved origin. Only a complete replay can replace a saved window. |
| `use-live-run.ts` | Apply batches to the conversation and timeline, load older pages and persist the window. | A late response cannot update a different conversation. |

The Vue views own navigation and composition. Preview focus and placement live in
`use-fil-preview.ts`, draft file selection and upload in `use-chat-attachments.ts`,
and input forwarding from the detached editor actions in `use-configuration-scroll.ts`.

Prefer a separate PR for each independently testable change to these responsibilities.
For changes that cross boundaries, review the transitions together. Exercise interrupted
delivery, switching conversations during a pending read, and direct handover. Run the
web latency matrix at 100, 1,000 and 10,000 conversations for opening or rendering changes.

#### Opening and recovery

- On a direct conversation URL the account session and sign-in options start
  loading alongside the chat module. The shell consumes those requests once.
- The Fil keeps every conversation available for filtering, keyboard navigation
  and unread counts. For sections longer than 48 rows it mounts the visible
  rows with a 420 px margin. Measured row heights replace estimates as they
  become available. Focus, selection, the keyboard cursor and the scroll
  anchor can keep individual rows mounted beyond that margin.
- The web requests `listPages=1` on list streams and on conversations with
  `list=1`. The latter can deliver the conversation with `state.listPending`
  before building the list. A delegated opening includes the active requester's
  agent so members can direct the conversation while the list loads.
  A large snapshot uses `list-page` events of up
  to 256 rows and 4 MiB each. A single larger row travels as consecutive
  `{index, data, last}` fragments in the same event type. The reader joins
  their UTF-8 JSON text in zero-based order before counting that row.
  Oversized deltas use a fresh paged snapshot. The same 4 MiB limit applies
  to the complete `batch`, including detail and inline list or delta. A split
  batch uses the same fragment format and only its last part has a cursor.
  The next batch commits the pages with `state.listCount` and
  its cursor. A disconnect discards unfinished pages so that they cannot
  trigger deletion of saved conversations. Older clients keep the inline
  list. Switching conversations still uses one subscription per tab.
  A list that stops progressing gets one early reconnect after 12 seconds.
  Subsequent attempts allow 45 seconds between pages. Pings and repeated
  pending notices do not extend that deadline. Only acceptance of a complete
  snapshot clears the retry backoff for a paged subscription.
- The web prepares one deserialized history for the next opening. Its first
  reader takes ownership. Replacing or evicting the serialized entry also
  drops the prepared copy. The ordered timeline can render immediately and
  builds its indexes when an update, expansion or older page needs them.
- Switching shows the selected conversation only. A saved copy opens in the same task as
  the click when it was read in this page; hovering, focusing or pressing a Fil row reads
  it from storage first. A copy the Fil shows as outdated (another turn, work in progress
  or a later change) shows « Updating… » at once until the stream completes it; a current
  one shows it only when revalidating takes more than a second. A conversation never saved
  opens on an outline of a conversation, revealed after 200 ms, under the header the Fil
  names. The saved copy resumes the stream from its cursor and still shows offline.
- The reader uses browser scroll anchoring and pins the end while following. Only a
  reader scrolling up pauses following; positions the feed sets and anchoring adjustments do
  not. Before prepending history it records a visible row's pixel offset, then corrects
  any movement the browser did not absorb. This covers large pages that suppress
  native anchoring, the very top and engines without anchoring. `column-reverse` was evaluated
  and not used: with anchoring, both directions keep the reader's text in place in Chromium,
  WebKit and Firefox, and the normal direction keeps scroll offsets, saved reading positions
  and their tests unchanged.
- Opening fills the view and one screen above it; the three-screen buffer of older pages
  loads once the browser is idle. « Loading history… » appears only for a reader waiting at
  the start.
- Resting the pointer or the focus on a Fil row for 150 ms reads the conversation ahead
  when it has no saved copy: `GET /api/chats/{id}/opening` returns the batches the
  stream would send first and its cursor. The reader saves them as the conversation's copy,
  so opening paints at once and the stream resumes from that cursor. A saved copy, even an
  outdated one, is kept: it resumes from its own cursor with its loaded pages and position.
  One read runs at a time; none runs offline. Opening the conversation stops its read ahead;
  on Android, selecting a conversation waits only for a read ahead under way.
- While following new output and until a scroll gesture ends, the browser keeps
  the first eight and last 24 entries laid out. This gives WebKit room to scroll
  up through short replies before measuring older rows. Most entries in between
  use `content-visibility: auto` to skip layout and paint off screen. Pausing keeps
  a visible row anchored while the browser measures the loaded rows. Saved
  offsets and prepended pages then use actual heights when the reader returns.
  Collapsed calls, folded runs and unopened subagents render no details.
- The Fil follows the list on the conversation's stream on the conversation page and on the
  list stream elsewhere, instead of polling every 30 seconds; the Fil page has no stream of
  its own. A conversation that fails terminally releases list delivery to the shell,
  so the Fil remains available. A retry takes back its stream
  slot before connecting, preserving the per-account capacity. A link by identifier to a
  conversation the Fil knows opens under its slug, so both
  forms share one saved copy.
- The conversation opens from its stream alone; there is no finite compatibility read.
- The history cache keeps serialized entries in memory (no re-serialization of every entry
  on each save) and evicts through an IndexedDB index of ages and sizes instead of reading
  every saved conversation. Streaming updates schedule a save after two seconds.
  While reading older messages, scrolling can defer serialization until 200 ms
  of quiet or ten seconds from scheduling, whichever comes first. Hiding the
  page, leaving the conversation and disposing the reader still flush immediately.
- A single sent image reserves its box from the recorded size; older uploads still size
  themselves when they load.

### Android

The selected conversation shows its saved copy at once, with the same rule as the web: an
outdated copy says « Actualisation… » at once, a current one only after a second. Pressing a
conversation row in the Fil or drawer starts a read ahead through `opening` if the
conversation has no saved copy, as hovering a Fil row does on the web. Opening
a drawer leaves the current conversation in place. A conversation never saved
opens on the same outline as the web.
See [web parity](../apps/android/docs/WEB-PARITY.md).

## Current client contract

Streams accept `list=1` to include the conversation list; they always send list
changes and a chat without its duplicated run. The web and Android apps
use the current stream protocol and installation API. The browser stores saved
conversations in `cairn-history-v5`. Images may carry dimensions. An image without
dimensions sizes itself when loaded.

## History cache

Web (IndexedDB) and Android (encrypted atomic files) retain loaded history pages
within the existing byte budget instead of discarding everything except the last
200 events. Reopening displays saved output immediately; an outdated copy says it
is updating under the freshness rule above. Resumption uses the validated cursor. The web client skips its initial full HTTP history read
when a saved snapshot exists. Revalidation preserves the earliest loaded page;
a history reset replaces that boundary.

Summarized activity discards previous local history copies, which hold complete
events, and their reading positions (web `cairn-history-v5`, Android snapshot
format 4). Reopening while online rebuilds the saved history for offline use.
The web removes the previous database on first use and when clearing the cache.
After a rollback, the previous web client can recreate its own database. Android
rejects snapshots with the previous format when it reads them.

The cache remains session-scoped, expires after seven days, and holds at most
60 conversations / 20 MiB. A saved conversation holds its own history only: neither
the conversation list nor the chat's duplicated run. The web saves the list once,
apart (at most every 2 seconds and when the page is hidden), and shows it until a
stream delivers the server's list; Android's list stream keeps its own saved copy. The history suffix has a 3 MiB budget including state
and headroom; web accounts conservatively in UTF-16 bytes, Android in UTF-8 bytes.
An evicted prefix remains available from server pagination. Evicting a prefix also
invalidates its reading position. Logout and a changed history revision
(`historyRevision`) still invalidate every saved conversation. A conversation that leaves the server's list (deleted, or no
longer shared) loses its own saved copy on web and Android, is not saved again while the page
or app is open, and the session's saved run logs go with it, since a run does not name its
conversation. Server lists only move forward, so a conversation missing from a
later one is gone; only against a list another web tab saved, a conversation created within
10 seconds of the newest one the server lists (server clock) is spared; the web also compares the server's
first list with the list it saved last.

Consecutive calls share a summary until a message, team or other timeline card
separates them. Opening it shows the latest 30 steps. Earlier and newer steps
are available a page at a time. The page ends at a saved event so live appends
can update the count without moving the steps being read. An open sheet also
tracks its event across history loads. Each successful read step holds at most
30 calls to bound the number of detail cards. Failed and running reads remain
separate. Android reuses unchanged presentations within the loaded row.

### Android persistence

`HistoryCacheWriter` saves sequentially with one latest pending snapshot per
reader, so a disk write does not block publication of received output. Exit and
cancellation drain the final pending revision. A reopening reader can restore a
queued snapshot before it reaches disk. Shared offer identities, generations and
cursor ordering reject invalidated or superseded work across readers; automatic
cleanup preserves newer pending offers. Position validation uses the same bounded
history representation and cursor order as persistence, and clears anchors whose
retained boundary changed. Warm LRU reads reuse estimated sizes. Cold reads and
explicit flushes can still wait for the filesystem mutex.

## Rendering

Web timestamps cache the exact native Date labels within a reader, invalidating
on locale, time zone, calendar, numbering or hour-cycle context changes. Removed
messages do not accumulate in the cache. Markdown still parses and sanitizes the
complete document on every content change, so references, raw HTML and incomplete
syntax retain their existing semantics. A bounded component-owned cache reuses
unchanged code highlighting. Sanitized nodes are moved directly into the reader;
equal top-level prefixes and suffixes retain selection, link focus and table scroll.
Documents with raw HTML tokens keep the historical serialization/reparse after
transformations, preserving SVG namespaces and raw-text container semantics.

Android skips activity presentation for events already classified as messages
while scanning for recovered connection notices. User turn boundaries still clear
pending notices; agent messages still count as recovery. Timeline folding, wire
IDs, display keys, lazy rendering and native Markdown layout remain unchanged.

The web keeps the whole loaded history in the document. While following, distant
entries skip layout and paint through `content-visibility`. Full-document Markdown parsing remains
linear in answer size; a giant native paragraph requires whole-paragraph layout.
