# Forking a conversation from its messages

Decision of December 14, 2026.

## Context

Users may want to try two follow-ups to the same discussion, including during a
turn. An event in the Cairn timeline does not designate a native resume point. A
session may also contain private replies, tools, instructions, and paths specific
to its environment. Codex's thread fork notably retains tools (see
[ADR-0093](0093-engine-side-questions.md)). Cairn does not have a verified
operation that transfers a Codex or Claude Code session to another environment
while guaranteeing the chosen cutoff, removal of that data, and re-evaluation of
access rights.

## Decision

The creation transaction reads the active conversation without stopping it. It
copies the text of delivered messages and completed replies, in displayed order,
up to and including the source of the chosen card. Without a selection, it takes
the latest committed state. It refuses a stale, foreign, or uncopyable
selection. Identifiers are fresh. An explicit cutoff uses the copy's short name
in the title so it does not reveal a later topic. Without a cutoff, the title
reuses the source's title. A private reply remains hidden. Drafts, activity,
proposed plans, questions, waits, tasks, queued messages, and share links stay
in the original.

The copy keeps the agent and the project. Creating it requires the right to use
the agent itself, even for a delegated task. Access rights are re-evaluated.
Native restrictions tied to authors, plugins, and delegation remain applicable
to the imported text, even if the source used a virtual machine. The imported
history excludes the exclusive personal provenance required by
[ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md). A receipt durably
associates the request UUID with the source, the requested point, and the copy.
A retry never recreates a deleted copy.

The first request starts a fresh session on every engine with the agent's
current settings or those chosen when sending. The context transfer carries at
most 200 recent entries and 100,000 characters, with an excerpt of the first
request in the case of a cutoff. The displayed history remains complete. Neither
session, resume point, local files, attachments, nor artifacts are transferred.
The project is reopened according to its configuration. External effects,
including remote repositories and system changes on a native machine, remain
shared. Deleting one conversation leaves the other's history intact.
