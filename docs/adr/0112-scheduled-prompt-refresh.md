# Let a scheduled agent refresh its own prompt

Accepted 2026-12-27. Partially supersedes
[ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md) for prompt updates.

A daily schedule can keep a checkpoint in the text it sends to the next
conversation. Requiring a person to start the conversation that saves that
checkpoint breaks unattended work.

## Decision

Allow an installation agent to replace the fixed launch text of the active
clock rule that started its current turn. Verify the rule, creator, agent,
triggering version, sole message, recorded writer, message digest and launch
grant together inside the replacement transaction. Check current membership,
blocks, revision and the creator's rights as for an ordinary save. A new
version ends the turn's ability to refresh it, even after a fresh read.

Compare the complete definition except the single prompt. Support a structured
start action and a small grammar for a single JavaScript start call with a
constant template literal. Reject interpolation and arbitrary escape sequences. General JavaScript
edits could introduce new actions or send instructions to another conversation.

Keep the original native authority narrowed to what the creator still holds.
Record the agent and conversation on the new version. This exception confers
no general authorship, agent administration or ability to change grants.

## Consequences

The agent can persist instructions it saw during the run, including misleading
content from outside sources. Treat the next prompt as having been edited by
the agent. Keep sensitive data out of checkpoints. Every saved prompt remains
in the rule's version history. Missing launch evidence fails closed.
