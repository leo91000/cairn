# Continue on an agent's fallback model

When every account of a coding agent has reached its limit, a conversation waits for hours.
A person can move the blocked request to another coding agent, but a rule that runs at night
has nobody to do so. The same happens when the accounts are signed out or paused.

## Choices

An agent can name a second coding agent and model. A turn moves to it when no account can
run the first one: the usage limit is reached, no account is signed in and active, or none
offers the model. A Codex model that no account lists can be an alias, and Claude Code
publishes no list: neither counts as a model nobody offers. A turn moves before it starts, or
partway through when the provider ends it for lack of usage. Full slots, unknown usage, an
unreadable model list and passing refusals only make it wait, as before. An account that stays
unreadable for ten minutes counts as signed out: some coding agents answer a revoked sign-in
and an outage alike.

The move is the one a person already asks for from the quota card
([ADR-0061](0061-one-account-pool-for-coding-agents.md)). It is accepted durably, it stops
the previous execution, and the same message runs again with the visible history and the
files. We considered a second execution next to the first. Two agents would then write in the
same workspace.

A turn moves once. Without this rule, two exhausted models would hand it back and forth, and
a person who chose the first model during the turn would be overruled.

The conversation then stays on the fallback, and shows why with a button to go back.
Returning on its own at the next reset would change the model between two messages without a
word, and start a new session each time. New conversations start on the first model. Messages
queued for the first model follow, or the next one would leave the fallback by itself. One that
names another model runs in between, and those after it still show the way back. A move
someone stops before it ends does not count.

The fallback has the access of its agent, and both models are saved with it. Two models of one
coding agent must be named: a default can change and become the other one. The choice lives
beside the agent, so that an editor that does not know it keeps it. To remove it, the provider
is saved as null.

The account that must be signed in again stays in Connections. The conversation no longer
waits for it, but new ones start on it.

## Consequences

Another coding agent reads the visible conversation, not the native session of the first
model. Another model of the same coding agent resumes that session. Partway through, it is told to check external effects before it repeats an action.
This cannot guarantee that nothing is done twice.

A plan turn only moves to a coding agent that can plan. A plan queued behind a turn that moves
to another one keeps the first model.

These turns do not move. They wait for the first model, or end with the error they would have
without a fallback, and the next message uses the fallback if it is needed:

- an Antigravity turn that already started, when running it again could repeat its effects;
- a turn resumed from a scheduled wait whose launch is claimed;
- a turn that fails in an environment kept alive while another account of the first model
  can take it;
- a Codex turn on the login of the host, whose usage Cairn cannot read, as long as that login
  exists;
- a turn whose authorized nodes cannot run the fallback, such as Antigravity on Windows.

When no account of the fallback is ready either, the turn waits for the first model and gives
both reasons. Without a saved session, or in an environment kept alive, it ends instead with
its coding agent's own error; the run log says why the fallback did not take it.
