# Keep the latest events of a source to try rules

A person writing a rule wants to see what it would have done before enabling it.
Cairn could not show that. An event is dropped when no enabled rule listens to its
hook, and one that led to no action is only counted
([ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md)). A new rule therefore
had nothing to be tried on.

## Choices

Cairn keeps the latest events of each plugin instance: 20 at most, for seven days,
64 KiB each. Disabling the instance or saving it again forgets them, except
for a new name on Gmail and GitHub, or another choice of what GitHub watches, which leave
what they leave of the events a rule waits for: on GitHub, those of the repositories watched
before and after, without its notifications. The hook
with the most of them gives up its oldest one, so a busy channel does not push out a
rare event. We considered keeping only the events that
rules already received. That stores nothing more, but it helps to change a rule and
not to write one.

They live apart from the rule engine's queue. Nothing acts on them, they carry no
receipt, and removing the instance removes them. A busy service sends several events
a second, which is why unlistened ones were never written. They gather in memory and
the plugin maintenance pass writes them in the transaction it already runs every two
seconds. A stop, or new settings, can lose the last ones, which only makes a trial shorter.

A trial runs the planner of the engine on a triggering that is never stored. It supposes
that each action succeeds, unless the conversation of its key would refuse it now or its tool
does not take its input, and stops where something reads a result nobody has: that of
a tool or of a new conversation, or whether a conversation still works after an action
that would change it. We considered inventing results to go further. The rest would then
be a guess shown as a fact.

Each event passes the check of a real delivery before it is evaluated or returned: the
execution agent must hold the hook on the resources it names, and the creator must still
use the agent of the conversation a Cairn hook tells of. As for a delivery, a hook held on
some resources only can make the plugin ask its service which ones an event names. The definition must be one
the caller could save for their own rights. A saved one, whose remembered values and
history are read, can be tried by its creator, by the owner and by an agent with
installation access, which already reads every triggering. At most two trials run at once,
and they give up rather than wait for a code worker, which live rules need.

## Consequences

Events received before the update are not available. GitHub checks access to the
repository before it hands an event over, so an event no rule listens to is only taken
once a minute for each hook.

Conversations, quotas and remembered values are read as they are now, not as they were.
Hourly limits and refusals of a tool are not foreseen, and both apps say so.

An agent that tries a rule reads the content of its events. This counts as an agent
entry in its conversation, like reading a triggering.
