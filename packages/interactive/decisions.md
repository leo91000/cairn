## Question answers and follow-ups

For a durable decision, ask a Cairn question and include its 64-character lowercase hex questionId at document level. Set questionField to one non-private field ID if the questionnaire has several fields. Keep the structured review under 10,000 characters. The reader can open the real question form with the proposed text in its comment. They can edit it, select choices and complete other fields. They must send explicitly. Never collect private answers or approvals in a block.

The question belongs to this conversation. The apps show its state, direction of delivery and receipt separately from authored content. A withdrawn or unavailable question cannot receive an answer. Changed input or a new document revision closes an open proposal. An ordinary follow-up through the composer stays separate. On a completed reply, readers with access can review a draft for a fork, confirm the new conversation and send separately. Their original draft stays in the source conversation. For headless use, inspect preview.review, check list_chat_questions, then use answer_chat_question only if authorized. Retry identical answers with the same UUID after checking the question’s messageId. A confirmed receipt records acceptance for delivery.

## Snapshots and resource choices

For preview_interactive_reply only, a top-level node can contain bind, a list of typed references with kind, id and sometimes chatId. Supply up to 12 references across a document. Paste the returned Markdown, which contains snapshots and no bind instructions. Check the recipient is allowed to see any copied data. A snapshot can outlive the source. Refresh by previewing the original source again. A selected resource string is a reference in the draft. Recheck permissions through its owning service before use.

Example for the current conversation in a workspace

```json
{ "version": 1, "id": "status", "summary": "Current conversation", "nodes": [{ "id": "run", "kind": "text", "bind": [{ "kind": "conversation", "id": "self" }] }] }
```

- Bind one reference to text for a timestamped status. Bind a job, task, conversation or wait to json for details including exit codes, reported evidence or progress of wait conditions when available. Bind several to select, radio, segmented or multi to generate choices instead of specifying options. Use the resulting option IDs for sample edits. The reviewed payload includes selected resource references.
- Use project or branch (configured base branch) with a project UUID, agent with its UUID, conversation, plan (turn mode) or wait with a conversation UUID, task with the delegated conversation UUID, job with a managed job UUID, file with an uploaded attachment UUID, or artifact with the immutable file version UUID.
- Workspace access covers assigned projects, the current agent and conversation (also available as self), current attachments, owned jobs and delegated tasks, and artifacts published by this execution. Management reads use the existing read grant. For a management job, file or artifact include the owning chatId. For a plugin choice, use kind plugin with the UUID of an existing completed resolve_plugin_resource operation. The operation must remain readable through the caller’s grant. Use the same conversation for media and visual playback.
- Bind one artifact to table or chart with declared columns. Use UTF-8 CSV or TSV with column IDs as headers in order, or a JSON array of records matching those IDs exactly. Empty delimited fields become null. Numeric columns require JSON numbers. Bind a JSON file to json for inspection. Text data requires a matching digest, a supported text MIME type, a .json, .csv or .tsv extension and at most 16 KiB before conversion. Document limits still apply. Bind a raster image to visual or a video, audio file or PDF to media (include pages for PDF). Only the immutable ID is embedded for playback.
