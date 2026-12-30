# Search and organize conversations

Use **Search and organize** from the Fil or search palette. On Android use
Search. Clear the query to work through the queue. Select a project, agent
or personal group to narrow either view.

## Find a passage

Titles appear locally as you type. Search checks active conversations for
delivered user messages, current assistant replies and completed top-level
proposed plans. A source filter restricts the results. Tool output, notices,
private questionnaire answers, queued drafts and side questions are excluded.
A newer revision of a reply replaces its earlier text.

Use double quotes for adjacent words, for example `"rolling update" staging`.
Every term must occur in the same record, in any order. Terms match literal
substrings. The first term or phrase supplies the highlighted occurrences.
Case is ignored, accents are significant, and whitespace folds even across
lines. Markdown links contribute their visible labels. Code, table cells and text in HTML blocks are searchable. The historical reader uses plain text, preserving line breaks.

Open a hit to recheck the selected occurrence against its revision and read
up to 3,000 characters on either side. Use the previous and next controls to
move between matches. A changed or deleted passage can be searched again.
Reading here does not mark the conversation read. New activity is indicated
without moving the passage. Join the latest activity to resume normal live
reading or explicitly acknowledge the observed work.

## Work through a queue

Create a group for an objective, select conversations and add them to it.
A conversation can belong to several groups. Removing a membership or
deleting a group leaves every conversation intact. Names can contain up to 80
Unicode code points. Each account can keep 100 groups with 4,000 memberships
in total. Membership changes accept up to 200 conversations at a time and
fail together if a conversation disappeared.

Filter for work needing attention, unread work or snoozed conversations.
Sort by priority, time or title. During a pass the queue keeps the order
of existing rows as new work arrives. Read marks apply to the observed
activity. They do not answer questions, restart agents or resolve failures.

Timed snoozes end on newer activity. Conditional reminders can stay quiet
through ordinary progress. Choose the next pending question, failure,
interruption or completed blocked turn, or the end of a current account quota
wait. Leaving the quota wait also includes a stop or a different reason for
waiting. The deadline, at most 30 days away, brings the conversation back
even if the condition never happens. Restore it earlier from the snoozed list.

## Access, storage and tools

The public MCP and `cairn_installation` expose the same operations. A public
grant needs `read` for `search_chats` and `list_chats`, and `manage` for
`organize_chats`, `mark_read` and `snooze_chat`. Groups, read marks and
reminders belong to the authorizing account. Installation executions can
search shared conversation history with a live installation grant. Without
account delegation they cannot use a personal group filter or manage
personal state. No account ID is accepted in a request body.

- `search_chats` takes a query of up to 200 characters and optional
  `agentId`, `projectId`, `chatId`, `groupId` and `source`. Continue with
  the same criteria and `cursor` set to `nextCursor`, even after an empty
  page. Set `open` to an anchor instead of sending a cursor to retrieve one
  passage. Restart on `stale`. The open response also carries the latest
  assistant revision for detecting new activity, including a completed
  top-level plan that arrived without a new message.
- `organize_chats` takes an action of kind `list`, `create`, `rename`,
  `delete`, `add` or `remove`. The result includes the account's groups
  and active conversation IDs. Use those IDs together with `list_chats`
  to sort and select work.
- `snooze_chat` accepts a `wait` action with `trigger` set to `attention`
  or `quota`. Pass the same observed `finishedAt` and fallback `until`
  as for a timed snooze. Use `restore` with the observed `finishedAt`, `until` and
  `trigger` (when present) to bring it back early. A changed reminder returns
  a conflict. Omitting all three fields restores the current reminder unconditionally.
  After a reminder fires or is restored, refresh the list before rescheduling.
  Its new `readAt` protects the reminder from an earlier request. A stale
  conditional request returns a conflict. A stale timed request returns the
  remaining active timed deadline or null.
- To acknowledge an active reminder via `mark_read`, include its observed
  `snoozedUntil` and `snoozeTrigger` if present. This protects reminders
  rescheduled with a different trigger at the same time.

Each page checks current access in a database snapshot. Search interleaves
delegation trees and reads at most 32 hits, stopping after 2,048 records or
the record crossing 4 MiB of rendered text. The existing timeline supplies
message positions. A partial SQLite index contains plan positions only.
There is no second copy of the transcript, persisted search history or
snippet cache. Deleted conversations disappear from search and group lists
as soon as their lifecycle changes. Final deletion cascades to memberships
and plan positions.
