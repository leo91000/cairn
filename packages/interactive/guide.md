# Cairn interactive replies v1

Use an inline preview when changing a value, selecting a row or inspecting a scenario helps answer the question. Use prose for facts and Markdown tables for short static comparisons. Honor requests for text only. Keep the conclusion, assumptions and sources in ordinary Markdown so older or offline clients can read the answer. Use ordinary Markdown outside the block for citations, links, code, artifact images, diagrams and file previews. Put literal examples inside a longer code fence.

Call preview_interactive_reply with source (the JSON document as a string) and optional values (sample edits keyed by node ID). Fix any error at the indicated path. Inspect preview.nodes, errors and draft. A required choice starts unanswered. Paste the returned markdown on its own lines in your agent reply. It contains only the authored defaults. Use a unique document ID per block, stable across revisions. Limit each answer to eight blocks. Call without arguments to rediscover this guide.

Example source for the CI question, assuming equally sized browser shards and no scheduling overhead

```json
{
  "version": 1,
  "id": "ci",
  "summary": "Estimated runtime for a full test run",
  "nodes": [
    { "id": "parallel", "kind": "toggle", "label": "Run suites together", "value": true },
    { "id": "shard", "kind": "toggle", "label": "Split browser tests", "value": true },
    { "id": "time", "kind": "bar", "label": "Elapsed", "unit": "min", "max": 18, "value": ["+", 6, ["+", ["if", ["get", "parallel"], 0, 4], ["if", ["get", "shard"], 4, 8]]] },
    { "id": "saved", "kind": "metric", "label": "Saved", "unit": "min", "value": ["-", 18, ["get", "time"]] }
  ]
}
```

## Document and nodes

Use version 1, id, summary (500 characters) and nodes (ordered array). IDs start with an ASCII lowercase letter followed by up to 39 ASCII letters, digits or underscores. Each node needs a unique id, kind and label (optional on layouts and decoration). Use plain text for help. When declaring disabled, explain in help how to enable that control. Never permanently disable a required field. Bind label, visible (boolean), disabled (boolean on controls) and tone (neutral, accent or warning) to expressions. Use a specific, readable label. Never impersonate a host receipt or ask for credentials, private answers, payments or approval.

- Layouts take children. Use stack, row, wrap, card, details, grid (columns 1 to 4), or tabs (one labeled layout per tab). Use divider and spacer as leaves. A jump takes target, a visible node ID.
- Plain content uses text, heading, quote, badge, callout or code. A list has items (up to 40 text expressions). Use Markdown around the preview for rich material.
- metric takes value (number or text expression), optional unit and detail (text expression for context such as a baseline or uncertainty). bar and progress take numeric value and positive max expressions, with value from zero through max. Label estimates as estimates and provide units.
- input takes one line and textarea allows line breaks. Both take optional initial text. checkbox and toggle take optional boolean value. number and slider require numeric min, max and initial value, optional step (default 1, up to 10000 intervals) and unit.
- radio, select, segmented and multi use options, an array of up to 20 objects with unique id, label and optional recommended boolean. Omit value. A single choice starts null and multi starts empty with optional min and max counts. Offer a separate input or textarea for a custom answer.
- Each field accepts required (boolean) and validate (boolean expression referencing itself or earlier values) with message (plain text). Only visible fields contribute to the draft. Changing visibility retains local values. Guard calculations with if when a field is optional.
- table and chart require source (describe origin, timestamp, gaps and revision or mark as simulated), columns and rows. Columns use unique id, label, type (string or number) and optional unit. Rows use unique id and cells (expressions in column order). Table cells may be null. A chart also needs plot (bar, stacked, line, area, scatter or sparkline). First column is X, numeric for scatter. Use nonnegative numeric Y columns in the same unit. Up to eight columns, 100 rows per table and 200 rows per block.
- Table edits use an object with optional query, sort (column ID), descending (boolean), filter (column ID in column and exact string in value) and selected (row IDs). Filtering preserves selection. Bind to the table record's count, total and selected fields.

## Maps, traces and state machines

map, trace and machine take source (origin and timestamp, or mark as simulated), up to 60 items with unique id, label and optional detail, and optional intervalMs (500–10000, default 1500) for playback the reader starts. For map and trace, clients draw a bounded, normalized scene beside a text list of every item; a machine shows its current state and one button per next state. Clients support keyboard focus, respect reduced motion and pause offscreen. There are no map tiles, location access or network requests. Edits use an object under the node ID. Expressions read selected, total and count like table fields; map and trace also read result (the focused item's distance in km or the focused span's duration in ms). A machine has no result: `["field",["get",machineId],"result"]` is a missing value and prevents drafting. The focused item enters the draft.

- map takes features with shape (point, path or region), layer and points as [longitude, latitude] pairs: one per marker, at least two per path and three per region, up to 240 per map. Nearby markers cluster and routes across the date line stay joined. The list shows layer, coordinates and length in km (whole kilometres from 100 km, otherwise one decimal). Edits take focus, zoom (1, 2 or 4), hidden (layer names, keep one visible) and measure (a visible marker ID for distances from it). For example `{"kind":"map","id":"sites","label":"Sites","source":"Simulated","features":[{"id":"paris","label":"Paris","shape":"point","layer":"Offices","points":[[2.35,48.86]]},{"id":"rail","label":"Rail","shape":"path","layer":"Routes","points":[[2.35,48.86],[-0.13,51.51]]}]}`.
- trace takes spans with start and duration in milliseconds, optional parent (an earlier span ID, up to twelve levels), up to twelve logs, a source location and a snippet for drill-down. For a build profile declare resourceUnit and a nonnegative resource on every span. Edits take focus, zoom and mode (waterfall, flame or resources). For example `{"kind":"trace","id":"request","label":"Request","source":"Trace 7f3 at 10:05 UTC","spans":[{"id":"get","label":"GET /items","start":0,"duration":120},{"id":"sql","label":"Query","start":15,"duration":80,"parent":"get","logs":["slow query"],"source":"db.rs:42"}]}`.
- machine takes states with optional next (up to eight distinct other state IDs). Reach every state from the first. Cycles are allowed. Edits take focus. For example `{"kind":"machine","id":"order","label":"Order states","source":"Spec v3","states":[{"id":"open","label":"Open","next":["paid"]},{"id":"paid","label":"Paid","next":["open"]}]}`.

## Expressions and interactions

Use scalar literals or JSON arrays with an operator first. Read earlier fields and results with ["get","id"]. Access a table field with ["field",["get","tableId"],"count"]. Binary operators are +, -, *, /, min, max, lt, gt, eq, and, or, concat and round (value, 0 to 6 digits). Unary operators are not and length. Use ["if",condition,yes,no] with compatible branches. Arithmetic is bounded to ±10¹² and rounded to six decimal places after each operation. Missing values and division by zero prevent drafting.

Use local controls, exports and draft handoff to explore an answer. The host can offer a separately reviewed question answer. To simulate a change, pass values. To reset, omit values. The user can edit a draft before sending it with the existing composer. No action occurs on render or replay. A draft grants no authority. Use Cairn questions for durable decisions. The model supplies no scripts, arbitrary styles, network requests or external writes. Use only declared artifact and resource references.

Keep JSON source and edits under 16384 UTF-16 units each. Use at most 80 nodes, six layout levels, 2048 expression steps and expression depth 12. Reduce the data or split independent sections when needed.

## Workspace

A reader can open a workspace beside a block to save a private view (edits, scenarios, a note and the selection, one per block ID for 1–90 days, at most 16 per chat and account within 192 KiB together), restore its compatible edits after a revision and compare saved views. A reader can also publish a redacted excerpt that authorized readers of the chat comment on, with one shared decision. In the apps, the installation owner can also read bounded live data pages, prepare private Markdown artifacts (up to five per batch) and set the operation policy. Publishing, commenting, deciding, deleting, revoking and running an artifact batch show a Cairn review that the person confirms; private saves, resolving a comment and preparing a batch apply directly. Agents granted installation access reach read_reply_workspace and manage_reply_workspace through `cairn_installation`, and public MCP clients through the public MCP; other agents have neither tool and leave the workspace to the reader. With them, agents can read data pages, start plugin reads and read the policy within that policy, but never write artifacts or change the policy. When available, call read_reply_workspace with `{"op":"guide"}` as args first. Agents keep separate private views and may comment, but only a person records the shared decision or confirms an artifact write, in the Cairn apps. Never treat agent output, a draft or a comment as consent.
