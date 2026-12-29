# Enhancing agent questions

Scoping and synthesis approved by the owner on October 27, 2026. This document
describes the expected implementation behavior, independent of deployment.

## Confirmed scope

Questions in Cairn conversations support selecting multiple choices and adding an
answer comment. These capabilities are common to Codex, Claude Code, and
OpenCode, with native presentation on web and Android. The corresponding
operations maintain parity with public MCP and `cairn_installation`, along with
their authorization checks.

## Confirmed decisions

- The agent chooses single or multiple mode for each question. Single choice
  remains the default mode.
- In multiple mode, the agent may specify a minimum or maximum number of choices.
- An optional answer comment accompanies a single choice or multiple choices.
  Writing this comment does not deselect chosen options.
- A free-text-only answer remains possible when the suggested options do not fit.
- A recommendation is indicated visually, without preselection. The person makes
  their own selection and explicitly submits their answer.
- Bounds apply only to checked choices. A comment does not count as a choice and
  does not make up for an insufficient selection; a free-text-only answer remains
  accepted.
- A group is submitted all at once, with an answer to each question. An empty
  question blocks submission. Withdrawing an obsolete request remains distinct
  from answering.
- The answer sent to the agent distinguishes selected choices from the comment.
- A Cairn-managed tool carries the contract common to the three coding agents.
  Compatibility with old calls to this tool is not a requirement: the owner
  prefers a solid contract over a transition layer, since there are no clients to
  preserve.
- The tool creates the questionnaire and immediately returns its ID. The agent
  continues independent work or ends its turn while waiting for the answer. The
  questionnaire remains available across turns; submitting answers resumes the
  conversation or joins its in-flight execution.
- History of older exchanges remains readable. Old pending questionnaires are
  withdrawn when moving to the new format, without conversion; the agent can ask
  them again if needed.
- A submitted answer is immutable. Changing your mind is expressed in a new
  message, without retroactively altering the answer the agent received.
- The new Cairn tool is the only questioning path. Native tools are disabled
  where the engine allows it. A residual native call is refused with guidance to
  use the Cairn tool, without maintaining a second contract.
- A `blocked` outcome preserves pending questionnaires. The end of a turn counts
  as completion without a declaration
  ([ADR-0099](adr/0099-implicit-completion.md)): without an outcome or scheduled
  wait, it withdraws questionnaires asked before the turn began and keeps those
  from the turn; a plan turn keeps all of them. The agent itself withdraws a
  question from the turn that became unnecessary. An explicit `completed`
  outcome, declared to clear a block in the same turn, still withdraws pending
  questionnaires. Manual withdrawal remains possible and never constitutes an
  answer or authorization.

Example: select "Android" and "Web", then add "Android first".

Reference vocabulary appears in [CONTEXT.md](../CONTEXT.md). The choice of a
common tool is recorded in
[ADR-0074](adr/0074-common-agent-question-tool.md).

## Scope approval

Functional trade-offs and the overall synthesis are confirmed.

## Acceptance examples

| Situation | Expected result |
| --- | --- |
| Question without an explicit mode | Single choice, no preselection |
| Select "Android" and "Web", then write "Android first" | Both choices are kept and the comment is sent separately |
| Single-choice question with a comment | A single choice selected, plus the optional comment |
| Minimum two choices, one choice checked and a comment | Submission refused while the selection remains insufficient |
| Minimum two choices, no choice checked and a free-text answer | Answer accepted |
| At least one question in the group completely empty | Group submission refused |
| A recommended option | Visible indication, no automatic selection |
| Creating a questionnaire | ID returned immediately; answerable later |
| Turn end or coding agent change while waiting | Cairn questionnaire still available |
| Subsequent turn finished with no outcome or scheduled wait | Questionnaires from previous turns withdrawn |
| Explicit `completed` outcome with pending questionnaires | Questionnaires withdrawn with no implicit answer or agreement |
| Repeating the same create or submit request | No duplicate questionnaire or answer |
| Correction after submission | New message; the already-submitted answer remains immutable |

## Delivery constraints

- Distinguish Cairn questionnaires from native requests: closing a native
  request, a turn end, or a coding agent change must not withdraw a Cairn
  questionnaire still waiting for an answer.
- Deliver choices and the comment to all three coding agents, including after a
  conversation resume, without depending on a native request ID.
- Verify server-side validation of modes, bounds, and answers, as well as the
  absence of duplicate creation or duplicate delivery on request retry.
- Preserve existing authorization checks, withdrawal without implicit answer, and
  privacy rules.
- Verify the same selection and comment cases on web, Android, public MCP, and
  `cairn_installation`.
- Also expose withdrawal via public MCP and `cairn_installation` to maintain
  parity for this capability with the interfaces.

## Delivered contract

`cairn_workspace.ask_questions` accepts a UUID `requestId` and a list of
`questions`. Each field has an ID, a title, a `single` or `multiple` mode,
optional bounds, and identified options. An option may carry a description and an
explicit recommendation. Repeating the same `requestId` with the same content
returns the same questionnaire; reusing it with different content is refused.

The questionnaire contains at most 20 fields, each with at most 30 options, and
its canonical JSON representation does not exceed 64 KiB. Each comment is limited
to 10,000 characters. The answer stores, for each field, `selected` (option IDs)
and `comment` separately. The labels of selected options also accompany the
message sent to the agent.

Answers are validated server-side, regardless of the interface used. Long answers
matching this contract do not pass through the 50,000-character limit for
ordinary messages. Their delivery uses the same acknowledgments and privacy
protections as the conversation.

## Implementation verification

Local validation on October 28, 2026:

- `pnpm check`: 83 test files, 655 tests, TypeScript check, and build.
- Workspace backend suite run with the launcher isolating real credentials. After
  adapting tests for the old contract, the installation library passes its 635
  tests and the worker suite passes its 40 tests. The only file-permission
  mismatch was reproduced with the process's restrictive umask, then verified
  with the standard `0022` umask, without changing transfer behavior.
- Clippy on the workspace with all targets and warnings treated as errors.
- Browser tests for questionnaires under Chromium and WebKit, as well as the
  three agents' flows. The Claude Code and OpenCode suites pass their 18 flows.
- Android: formatting, unit tests, and lint; the two scenarios for withdrawal and
  multiple choice with a comment also pass on an Android 16 emulator.
- Contract review and standards review: no open remarks.

These results concern local code and the engine simulators used by the tests;
they do not constitute deployment validation.

## Reference before this change

The old contract limited each answer to a single non-empty string. Web and
Android presented single choices and free text as mutually exclusive. The server
already required an answer for each question in the group before submitting it;
this last rule is preserved.

## Private requests and accidental pastes

Use a [private browser fill](ONEPASSWORD.md#private-browser-fills) to ask the
owner for a granted 1Password field. Never request passwords, TOTP seeds or
recovery codes in a questionnaire or in chat. The private card is separate
from questions, messages, notifications and shared conversation history.
An answer, recommendation, agent action, notification or conversation outcome
cannot approve it. The agent checks status through `secret_request`. The
card does not send an answer or start another turn.

Both composers replace recognized tokens, bearer credentials, likely secret
assignments and private keys with markers before draft storage. Recognition
is heuristic. Use the attachment menu to hide an unrecognized paste. Original
values are temporary and can be forgotten when leaving the editor. Only
confirm a false positive if it is safe for the entire conversation and the
agent to receive and retain the text. Confirmation applies to one send or
edit. The API also checks incoming text. Management tools cannot override a
detection. Attachments are outside this text check.
