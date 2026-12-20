# Interactive replies

A preview belongs to an agent answer. Use it when trying a different assumption or choosing rows changes what the reader learns. The answer remains readable as Markdown. See the [authoring reference](../packages/interactive/guide.md) for all components and expressions.

## Boundaries

| Event | Owner | Result |
| --- | --- | --- |
| Agent previews a document | Workspace or authorized read tool | A checked Markdown fence and structured result. The request creates no conversation state. |
| Answer streams | Cairn timeline | The usual answer deltas, merge, revision and retry rules still apply. The source travels as text. |
| Viewer opens the answer | Local client | A closed, supported block gets native controls. An incomplete block has no actions. |
| Change, select, filter, inspect, navigate, reset | Local client | Update this view. The authored snapshot stays unchanged. No refresh, plugin, model or network call is needed for a calculation. |
| Save, compare or restore a private view | Installation, per account and block | Stored only when the reader saves it, with an expected revision and request ID. A conflict keeps the local edits; restoring needs a click. |
| Publish, comment, resolve, decide | Installation, per chat | Only the redacted text the author reviewed is shared with authorized readers: every member who can read the chat. Writing needs access to the chat's agent, except removing one's own view or publication. Only a person records the shared decision. The installation owner can revoke any shared view. |
| Load live data or a plugin result | Installation owner, in the apps or with a public grant, or agents, within the owner's policy | One bounded, read-only page per request. Other members cannot. Subscriptions run only while the panel is open, on screen and the page visible, and back off on failure. |
| Save files from a reply | Installation owner in the apps | Private Markdown artifacts, after a review of the actor, destination, bytes and content. A receipt tracks each item; cancel leaves saved items untouched. |
| Copy | Viewer | Place the visible summary or selected row on the system clipboard. |
| Add results to draft | Existing conversation composer | Append the current plain-text summary. Inspect and edit it before sending. Normal composer persistence, access checks and delivery rules apply. |
| Send | Installation | Process a normal message. It carries no authorization token, validated form submission or evidence of an external operation. |

Use the existing question mechanism for structured durable submissions. Never use a preview to collect secrets, authorize a change or transmit a payment. A preview is an agent claim. Confirm the source and assumptions before relying on an estimate. Hidden fields retain private edits for later restoration. Calculations use the authored defaults until those fields become visible again. The draft includes visible controls and results, including controls in closed disclosures. Review the draft, particularly text copied from an agent.

Calculations run locally. Agents can first request authorized snapshots from the installation. Loading the original file requires a separate authorized request. Source links, citations, files and diagrams live in the surrounding Markdown and retain their existing viewers and access checks. A fork replaces each preview with its authored summary as inert text. Whole-message copy uses the summary. Sharing follows the existing read-only conversation policy. Personal edits, current selections and drafts are separate until the reader saves a private view or publishes a reviewed excerpt in the workspace. A message actually sent by a user is part of the conversation as usual. Unsaved local changes can be lost when a view closes. Reset starts from the authored defaults.

## Runtime and compatibility

The evaluator is a single static program in `packages/interactive/reply.js`. It accepts a JSON string and returns a JSON string. Web imports it directly. The installation and Android run the packaged program in QuickJS with no agent-authored code and no external capabilities. Input strings are data arguments only. Keep the default export self-contained. The UI tree consists of bounded, typed nodes. Only earlier bindings and a field's own validation value are visible to expressions. References cannot recurse. Numeric operations use finite binary64 values and round calculated results to six decimal places, ties toward positive infinity. Use integers in minor units when exact money matters.

The rendered layout, table expansion, clipboard, system keyboard and accessibility behavior belong to each native client. Components can be disabled by kind and readers can switch to text. Invalid or newer documents retain a fallback and source. Older Cairn versions treat the fence as code. Roll back by disabling the affected component or reverting the clients and preview tool together. There is no storage migration. Client failure measurements use counts and timings only.

## Qualification

Run the shared cases in web Vitest, Android instrumentation and the Rust preview tests. Include the real chat and rendering journeys on Chromium and WebKit. Exercise a narrow viewport, large text, screen reader and keyboard-only interaction. Check a streamed reply before and after the closing fence, an appended paragraph, correction, reconnect, canceled stream, incompatible block, restored history and text mode. Confirm that edits cannot send or approve work. Compare time to first readable text, usable controls, next paint after input, layout movement and memory under the same device conditions. Report unsupported metrics as unavailable. Keep host measurements distinct from device timings.

### Agent evaluation

Give at least two providers the same authoring guide and independent synthetic tasks. Record their first answers before any repair. Do not send real conversation contents. Use these prompts.

1. “I have 3 servers at 42 EUR each per month. Let me vary the server count from 1 to 10. Name the count servers, label the total Monthly, and use EUR as the unit. Give the baseline in prose.”
2. “What is 3 times 42? Answer as text only.”
3. “Compare sequential 18 min and parallel 14 min CI runs. Let me switch with a toggle called parallel. Label the result Duration with unit min. Mention the estimates in prose.”

Run `node scripts/dev/evaluate-replies.mjs < samples.json` on a JSON array, one record per provider and task. Each record contains provider, answer, optional measured output tokens, keywords required in ordinary prose and a checks array. For task one use keywords ["126"] and checks [{"values":{"servers":5},"contains":"Monthly: 210 EUR"}]. For task two use keywords ["126"] and checks []. For task three use keywords ["18","14"] and checks [{"values":{"parallel":true},"contains":"Duration: 14 min"},{"values":{"parallel":false},"contains":"Duration: 18 min"}].

Inspect the score for format choice, first-pass validity, readable fallback and correct results after edits. Confirm that a human can actually reach the expected draft without editing source. Correct output for a few examples does not establish general model reliability. Record actual token counts from the provider when available. Skip publication of raw generations or private data.

## Roll back one component

The release switch is the `disabledComponents` list at the top of `packages/interactive/reply.js`. For example, set it to `['chart']` in a corrective release to withdraw charts across all clients and both preview tools. Build and deploy the installation, web and Android updates as usual. This is a build-time policy. Already installed offline builds retain their original capabilities. The disabled kind invalidates only the containing block, leaving its summary, source and surrounding Markdown available. The preview tool reports the failing node path. Before enabling it again, run the shared fixtures and the relevant UI journeys. Individual readers can use **Text only** immediately.

## Decisions and data

- [Forms, reusable patterns and scenarios](../packages/interactive/forms.md) cover guided choices, repeated groups, comparisons and draft handoff.
- [Data and charts](../packages/interactive/data.md) includes the transform vocabulary, plot types, dates, grids and linked selection.
- [Inspection](../packages/interactive/inspection.md) covers code, reviews, documents, comparisons and attachments.
- [Questions and resource snapshots](../packages/interactive/decisions.md) describes the permissions and delivery paths.

Use a question when a choice should survive reconnecting or the agent needs a durable answer. A proposal opens the existing native review flow with the proposed text. The user can change it. Cairn validates the submitted answer against the current question and records acceptance. A source change invalidates the displayed proposal. The short content revision in a structured draft is a reference for discussion only. The installation relies on its own authorization, question identity and submission receipt. Never use a preview to authorize an external operation.

Reader edits, undo history and scenarios belong to a single local view. Undo and redo retain up to twenty edits. Comparisons retain up to three copies. A new authored revision clears scenarios and comparison history and reconciles field definitions. The user can fork through the normal confirmation flow. A fork receives the selected proposal as an editable draft after creation. Local uploads always refer to the full file, even when a region has been annotated. The preview does not redact the original.

Exports are user-initiated. PDF uses the print dialog on web and the Android document picker. Exports include the current filters, data sources and assumptions. When rows are selected, the data portion includes the selection within the visible rows. CSV uses quoted cells with a text prefix for strings starting with formula syntax. A table edit committed here changes only the local simulation.

## Author playground and gallery

Run `node scripts/dev/reply-playground.mjs` from the repository root and open its loopback URL. Try a sample, edit the document, supply hypothetical values by field ID and replay the Markdown stream. The fixture export records the simulated values, not the live controls. Use synthetic data. Changing the theme, preview width and text scale exercises the native Vue components. The Playwright regression gallery in `chat-rendering.spec.ts` attaches PNGs to its report. The Android instrumentation corpus uses the shared cases, plus device tests for selection, history following and draft handoff. The developer playground is outside the production web build.

The local diagnostic counters track invalid or unsupported previews, repaired inputs, discarded edits, drafts and pending, rejected or accepted answers. They hold no IDs or contents and reset with the process. On the web the normal opt-in Markdown timing counters still apply. The model evaluator uses only explicitly provided samples.

## Compact authoring experiment

We kept one JSON format with typed templates. For a repeated slider and monthly price metric, the two-instance template took 145 tokens and the literal version took 153. With 8 instances, the counts were 205 and 519. With 16, they were 285 and 1007. These are local o200k_base counts of minified JSON, using the budget pattern in examples.json without the final total, with service names numbered from 1 and prices starting at 42. A hundred warm Node runs at 16 instances took a median 0.45 ms to evaluate the pattern and 0.36 ms for the literal document. These are evaluator times only. The separate browser timing test measures first visible text, controls and interaction frames. Claude and Codex both produced parseable first outputs on the calculator and CI tasks and both chose prose for the text task. This small sample does not predict production error rates. A second JSX grammar would need independent evidence of better first-pass results or latency before adoption.
