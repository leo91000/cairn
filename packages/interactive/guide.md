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

## Expressions and interactions

Use scalar literals or JSON arrays with an operator first. Read earlier fields and results with ["get","id"]. Access a table field with ["field",["get","tableId"],"count"]. Binary operators are +, -, *, /, min, max, lt, gt, eq, and, or, concat and round (value, 0 to 6 digits). Unary operators are not and length. Use ["if",condition,yes,no] with compatible branches. Arithmetic is bounded to ±10¹² and rounded to six decimal places after each operation. Missing values and division by zero prevent drafting.

Use local controls, exports and draft handoff to explore an answer. The host can offer a separately reviewed question answer. To simulate a change, pass values. To reset, omit values. The user can edit a draft before sending it with the existing composer. No action occurs on render or replay. A draft grants no authority. Use Cairn questions for durable decisions. The model supplies no scripts, arbitrary styles, network requests or external writes. Use only declared artifact and resource references.

Keep JSON source and edits under 16384 UTF-16 units each. Use at most 80 nodes, six layout levels, 2048 expression steps and expression depth 12. Reduce the data or split independent sections when needed.
