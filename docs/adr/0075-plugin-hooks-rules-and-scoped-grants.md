> [ADR-0112](0112-scheduled-prompt-refresh.md) allows a scheduled agent to refresh its own fixed launch prompt.
>
> [ADR-0102](0102-bounded-agent-administration.md) adds an owner-authorized exception for granting access to private agents within an execution’s own permissions.

# Plugin hooks, no-code rules, and resource-scoped grants

Date: 2026-10-28.

This decision supersedes external delegation in
[ADR-0038](0038-luau-installation-plugins-and-external-bot-delegation.md),
[ADR-0045](0045-declarative-plugin-contributions.md),
[ADR-0046](0046-plugin-transports-and-forms-in-luau.md),
[ADR-0051](0051-agent-centric-permissions.md),
[ADR-0057](0057-guided-plugin-setup.md), [ADR-0059](0059-delegated-tasks.md), and
[ADR-0068](0068-owner-chosen-agents-for-bot-delegation.md); partially supersedes
per-instance grants in [ADR-0045](0045-declarative-plugin-contributions.md) and
[ADR-0051](0051-agent-centric-permissions.md), grant editing in
[ADR-0056](0056-plugin-oauth-file-transfers-and-gmail.md), delegated-task coverage in
[ADR-0059](0059-delegated-tasks.md), the one-instance-per-package rule in
[ADR-0053](0053-github-as-a-bundled-plugin.md), shared-step reuse in
[ADR-0057](0057-guided-plugin-setup.md), and the member role in
[ADR-0029](0029-sharing-whole-installations.md); and clarifies
[ADR-0050](0050-trusted-native-execution.md),
[ADR-0073](0073-automatic-agent-placement.md), and
[ADR-0064](0064-opt-in-installation-tools-for-agents.md).

## Amendment of December 17, 2026

Rule editing on web and Android is done in JavaScript. This decision supersedes
the passages on no-code editing. The service evaluates the code in isolation during
validation and saving, with no access to installation operations. Each version
retains both the code and the validated tree. Only that tree is executed when an
event fires. Grants, budgets, and provenance checks remain applicable. Old versions
remain readable and executable. See the
[guide](../HOOK-RULES.md#writing-a-rule-in-javascript).

## Context

A bot plugin such as Discord is currently a Cairn conversation front-end: it admits
messages, starts or resumes a conversation for their author, and then redraws
progress, questions, the Stop button, and the reply inside Discord
(`plugins/discord/conversation.luau`). The agent cannot see Discord: it can neither
read a thread, nor react, nor post elsewhere. This mechanism only serves a
conversational bot and cannot be reused for "when X happens, do Y" (an opened pull
request, a received email). Finally, the instance chooses which agent replies and
which people are authorized, inverting [ADR-0051](0051-agent-centric-permissions.md)
where the agent carries its grants; a plugin is granted to an agent as a whole.

## Decision

A plugin only declares; the owner and members decide the rest.

### What a plugin declares

- **Hooks**: the events it emits and their payload (for example `message` with
  author, channel, and thread). Its transport emits these hooks; the `inbound`,
  `conversations.submit`, and `conversations.control` capabilities disappear: rules
  answer questions and stop conversations. Cairn keeps a bounded per-instance queue
  and deduplicates events, just as for the admission it replaces.
- **Tools and commands**: their input schema, as today.
- **Resources**: what its hooks and tools operate on (servers, channels, threads,
  people, repositories, etc.), how to list them, their hierarchy (a thread belongs
  to a channel, which belongs to a server), and which tool inputs, command arguments,
  and payload fields identify them.
- **Rule templates**: ready-to-use sets of rules ("Conversational bot", "Support").
  Installing a rule template asks for its parameters (agent, channel, etc.) and then
  creates ordinary rules owned by whoever installs it, with no link to the template:
  a plugin update does not modify them.

Service protocol obligations (acknowledging a Discord click in under 3 seconds,
heartbeats, reconnections) remain with the transport, which responds first and then
emits the hook; the asynchronous rules subsequently update whatever is needed.

### Agent grants

For an instance, the owner grants an agent either full access—including anything a
future version of the plugin adds, subject only to the run-credentials limit
below—or its contributions one by one. For a package that declares run credentials,
the agent receives them from a single instance, explicitly chosen by the owner and
recorded by Cairn; full access to other instances does not include them. Revoking
the grant on that instance leaves the agent without run credentials for that package
until the owner makes a new choice: a reduction never widens another grant. Tools,
commands, and hooks granted individually may be restricted to specific resources:
`discord.post` only in `#support`, the `message` hook only for `#support`. A grant
on a resource covers its descendants (a channel covers its threads). Cairn enforces
the restriction before the plugin, on every tool or command call, and does not
deliver to a rule an event whose payload names another resource. A restriction
applies to a resource type and its descendants: every resource of that type, or of a
descendant type, named by the input or payload must fall under a covered resource,
according to the hierarchy that Cairn itself resolves (a thread in `#general` is
refused when only `#support` is granted). Other types remain unrestricted:
restricting the `message` hook to `#support` does not prevent its author from being
anyone. An input or payload that names no identifiable resource of a restricted type
or of one of its descendant types, names contradictory resources, or whose hierarchy
Cairn cannot resolve, is refused.

Run credentials, prompt instructions, and wait conditions are also granted
individually, without resource restrictions; conditions remain bounded by project
access, and project and skill sources are granted the same way. Run credentials let
the agent do, on the service, anything the instance's account allows: granting them
renders its tools' resource restrictions moot. An agent receives run credentials from
at most one instance per package, whether granted alone or through full access
([ADR-0053](0053-github-as-a-bundled-plugin.md)); its other contributions may come
from multiple instances, and only an instance granted with full access counts as
granted for reusing its shared setup steps
([ADR-0057](0057-guided-plugin-setup.md)). Nothing is granted by default. Granting
an instance on the final step of the setup assistant gives full access, and counts
as choosing the instance providing run credentials if the agent does not have one
yet. Web, Android, and public MCP—with the agent-management authorization given to
it by the owner—grant and revoke all of these rights, including selecting run
credentials. `cairn_installation` may read and reduce these rights, within the
limits below, never grant them. A delegated agent
([ADR-0059](0059-delegated-tasks.md)) must be covered by its requester
contribution by contribution and resource by resource, not merely instance by
instance; coverage is rechecked on every task action, not only at creation.
Deleting the requesting conversation revokes the in-progress delegated turn,
including if it is waiting for an automatic retry, and leaves already-queued
requests paused. Once that conversation is deleted, any further resumption of the
delegated task requires access to its own agent.

A management operation already accepted at an agent's request (portrait, backend
migration, etc.) may continue after the normal end of its turn. It retains the
initiating agent's bounded grants and its requester's ceiling captured at
acceptance, rechecked before each new effect and each publication. Normal turn end
alone does not revoke it. Cancellation, deletion of the initiating or requesting
conversation, and revocation or reduction of grants remain revocatory, including
after an asynchronous wait or a hierarchy change at the service. Such an operation
acquires neither another agent's grants nor broader or irrevocable management
power. This internal authorization does not extend deferred resource reads, which
keep their own bounds and origin checks.

### Account access to agents

A member may start, continue, steer, manually launch, answer questions for, and use
as a rule's execution agent only those agents they have access to, and may not
create or modify tasks on another agent; pausing, archiving, or stopping a
conversation or task remains permitted to everyone (a rule is paused only as
described in the table below), while deleting a conversation requires access to its
agent; members continue to see all conversations
([ADR-0029](0029-sharing-whole-installations.md)). A member's scheduled tasks on an
agent they do not have or no longer have access to, including after an owner edit,
are suspended like their rules. The agent acts as a role: having access to it means
being able to obtain everything it can do. For a delegated task, access to its
requesting conversation's agent suffices to continue it, steer it, or answer its
questions: coverage by that requester bounds its grants. An agent with installation
access manages the whole installation with the owner's management authority
([ADR-0064](0064-opt-in-installation-tools-for-agents.md)): having access to that
agent is equivalent, through what it can do, to having access to all agents (access
checks remain those of granted accesses), and what a member has it create, aside
from their rules, survives the member's departure (a mission has the owner as its
author).

Only the owner grants or revokes these accesses, and only from web and Android; the
UI warns the owner when the agent has installation access. Like member management,
granting or revoking them is excluded from public MCP and `cairn_installation`, so
that no agent or external client can do so; reading them remains possible. The owner
has access to all agents; a new agent is accessible only to the owner. At rollout,
the first authoritative membership snapshot determines which members retain access
to existing agents. If the first snapshot is delayed by a Beacon outage, all members
present when it recovers are included, including those invited or reinvited during
the outage. Members arriving after that snapshot and subsequent reinvitations receive
no automatic access. These accesses belong to a membership: reinviting a member does
not restore them.

Access is checked when a message is accepted: revoking access to an agent does not
cancel already-queued messages, which remain delivered.

External people (a Discord author) have neither identity nor rights in Cairn: they
are merely payload data examined by a rule's conditions.

### Hook rules

A rule binds a hook to a tree applied to each event. For each hook, the creator
thus chooses who can trigger what: a bot open to everyone is a rule that does not
test the author. There is no filter separate from the tree.

- **Execution agent**: the rule names the agent whose grants govern the plugin hook
  it listens to and the tools it calls itself; its creator must have access to it.
  Naming it does not make it run work: doing so does not require native authority,
  even if its policy permits native execution. A member therefore cannot listen to an
  instance that their agents are not authorized to listen to. Grants on plugin hooks
  and tools exist only on agents.
- **Blocks**: nested if / else and loops.
- **Conditions**: a structured editor of nested AND / OR groups, operators on any
  payload field (equals, contains, regular expression, in list, present), and Cairn
  predicates (author is among chosen people, author started the conversation for a
  key, a conversation exists for a key, per-author quota).
- **Formulas**: any action or condition value may be a
  [CEL](https://cel.dev) (Common Expression Language) formula, extended with Cairn
  functions (truncate, split into chunks, format a date, etc.). A formula is pure,
  with no side effects or unbounded loops, and its evaluation cost is bounded. A
  text value may also be text where `{{…}}` inserts the result of a CEL expression
  (`discord:{{threadId}}`). The agent an action starts, and the tool and instance it
  calls, are chosen in the rule, never computed by a formula.
- **Actions**: start an agent, steer a conversation, call a plugin tool (never a
  Cairn tool such as `cairn_installation` or delegation), cancel the conversation for
  a key, answer an agent's question, store a value, wait and then resume (at most
  seven days, with a bounded number of pending triggers per rule). Each action may
  use the payload and the result of previous actions (`{{steps.post.messageId}}`)
  and does only one thing: starting an agent with an already-bound key fails, and
  the tree chooses whether to steer the existing conversation.
- **Conversation key**: a rule's actions reach an existing conversation only through
  its key. Starting an agent may bind the conversation to a key derived from the
  payload (`discord:{{threadId}}`). Keys belong to the rule's creator: two members
  using the same key designate two different conversations, and a rule reaches only
  its creator's keys. A key is freed when its conversation is deleted; a completed
  conversation keeps its key and may be steered again, but steering a paused or
  archived conversation, or answering its questions, fails until a person resumes
  it. Steering, cancelling, answering a question, or storing a value on a key's
  conversation additionally requires the creator to have access to that
  conversation's agent.
- **Stored values**: either on a conversation, by its key, shared by the rules that
  touch it and deleted with it, or scoped to the rule itself.
- **Cairn hooks**: Cairn emits four hooks for conversations bound to a key: reply
  ready (text and deliverables), question asked, progress (roughly every 8 seconds,
  a short step without detail, only one pending per conversation), and ended
  (completed, failed, or cancelled). A rule receives them only for its creator's
  keys, and only while the creator has access to the conversation's agent. Their
  payload indicates the turn's origin: a person and their account, a rule, an agent
  or `cairn_installation`, or a resumption with no new input (wakeup, completed
  wait).
- **Started conversations**: a conversation started by a rule has its creator as its
  author, which does not make it private
  ([ADR-0029](0029-sharing-whole-installations.md)); it records the external author
  as its origin.
- **Versions**: a trigger keeps the rule version with which it started; an edit
  applies only to subsequent events.
- **History**: every member sees the status of all rules' triggers; their details
  (payload and action results) are visible only to the creator, the owner, and
  members with access to the execution agent. A conversation started by a rule
  remains visible to all members, along with its contents.
- **Failures**: an error for which the service confirms nothing happened (rate
  limit, refusal before processing) retries the failed action alone, with an
  increasing delay respecting the delay requested by the service; already-completed
  actions are not replayed. An interrupted or unanswered mutation remains ambiguous
  and is never replayed ([ADR-0056](0056-plugin-oauth-file-transfers-and-gmail.md)):
  it stops the trigger. A terminal error, or exhausted retries, stops the trigger
  with error details in history.

A Discord bot becomes an agent with the `message` hook and the `read`, `post`, and
`react` tools restricted to a channel, accompanied by rules from the "Conversational
bot" template whose conditions choose which Discord authors it replies to. The plugin
keeps its transport, hooks, tools, and resources; rendering Cairn conversations in
Discord disappears.

### Rule authority

A rule acts with its creator's authority, rechecked on every action: a missing right
for an action causes it to fail. Only the creator edits their rule. Other members
see it without being able to edit it; they may duplicate it if they have all the
grants it uses, with the duplicate belonging to them. The creator may delete their
rule, and the owner may delete any rule; deleting a rule stops its in-progress
triggers. Like tasks ([ADR-0029](0029-sharing-whole-installations.md)), a rule
belongs to a membership, and, for a member, a trigger requires a recently verified
membership, rechecked again before any action following a wait. If it cannot be
verified, the trigger waits, and fails after seven days without verification.

A rule triggers only if nothing prevents it. Each blocker is lifted independently
of the others:

| Blocker | Cause | Lifted by |
| --- | --- | --- |
| Disabled | its creator, or a duplication (the duplicate starts disabled); stops in-progress triggers | its creator |
| Emergency pause | the owner; also stops in-progress triggers | the owner |
| Budget exhausted | an hourly cap exceeded; the creator is notified | its creator or the owner |
| Permissions lost | the creator loses access to the execution agent or to an agent the rule starts, or the execution agent loses the plugin hook being listened to | the grant returning, on its own, or the creator editing the rule (another execution agent or another started agent); stops in-progress triggers |
| Membership ended | the creator is removed, leaves, or is deleted; reinviting them does not change this | never: only duplication remains; stops in-progress triggers |

An agent with installation access only writes rules for a person who remains, at
the time it writes, owner or a member with access to the conversation's agent. The
turn must have been started by an input from that person, and every input to the
conversation, since its creation, must have been written by them on web, Android,
or public MCP: messages, steering, question answers, and edits to a pending message,
which count as an input by whoever edits. A conversation that a rule, an agent,
`cairn_installation`, or another person has touched (reading a delegated task's
report counts as an agent input), a task (scheduled, manually launched, or
delegated), and a mission never qualify, even later; nor does a conversation whose
agent has had its instructions or skills modified, since the conversation's
creation, by anyone other than that person (a skill imported from a source counts as
written by whoever imports it, an accepted residual risk as below), or whose agent
follows instructions or skills written by an agent, at any time (a plugin's
instructions count as written by the owner who granted it, including for grants
predating this decision, which only the owner could give). It writes on that
person's behalf: it creates rules under their name, and only edits, disables,
re-enables, or deletes that account's rules. While any rule of that person is in
emergency pause or budget exhausted, it writes none of their rules: no creation,
duplication, editing, re-enabling, or deletion—only disabling remains permitted; it
never lifts those blockers and never duplicates anyone's paused or budget-exhausted
rule. It grants no permissions to any agent or account, and never touches another
account's rule. Finally, in any conversation, it never reduces a grant on a hook or
tool used, on its execution agent, by a rule of an account other than that person
(the owner, or a member whose membership continues), including resources and
regardless of the rule's state; outside a conversation meeting these conditions,
this applies to rules of all accounts. A conversation, instructions, or skills for
which Cairn has not recorded who wrote them—such as everything predating this
decision except plugin instructions—never qualify for writing rules. A rule created
through public MCP has as its creator the owner who authorized that client.

A rule reaches an agent whose policy allows native execution, or a conversation
running natively, only if its creator held native authority
([ADR-0050](0050-trusted-native-execution.md)) in the authenticated request that
saved that version of the rule. A request from `cairn_installation`, or from public
MCP without native authority, cannot grant it, as with delegated tasks
([ADR-0059](0059-delegated-tasks.md)). That authority is retained with the version,
and a conversation started or steered by a rule carries it for everything it
subsequently launches (delegated tasks, missions, migrations, resumed turns): the
retained native authority is the intersection of that stored authority and the
creator's current authority, and without it that work fails
([ADR-0050](0050-trusted-native-execution.md)). On every action that resolves, at
trigger time, a native agent or conversation, Cairn checks both this retained
authority and the creator's current native authority; without them, the action
fails. Native work started by a rule keeps the node limits and lease renewal of all
native work.

Merging or deleting agents ([guide](../AGENT-MERGE.md)) puts rules whose execution
agent, or an agent they start, disappears into "Permissions lost" until their
creator edits them. Merging also detaches the keys of the conversations it moves: no
rule can steer them or answer their questions anymore, and an agent receiving
conversations does not thereby inherit the strangers steering them; a conversation
moved to another agent no longer qualifies for writing rules. Account accesses to the
merged agent do not transfer to the receiving agent: only the owner grants them.

### Rule engine budget

The rule engine is bounded so that a loop (an action triggering the hook that
launched it) stops on its own. Cairn cannot always link a tool call to the event
it causes back on the service; the budget is therefore carried by each rule: a cap
on triggers and a cap on conversations started or steered per hour, with default
values that the creator can change below a maximum fixed by Cairn. On overflow, the
rule is suspended until its creator or the owner restarts it, and its creator is
notified; this suspension lets in-progress triggers finish, bounded by their own
limits. Chains that Cairn can track, when an action causes a Cairn hook, also have a
maximum depth. Each trigger is bounded in step count (blocks and iterations) and
tool-call count, excluding waits; on overflow, it stops in error.

A trigger that finishes with no effect (no action executed outside blocks and
conditions) does not count toward the hourly caps and is not stored in history,
which keeps only the count: an active channel does not exhaust the rule's budget.
Progress triggers, already rate-limited by Cairn, do not count toward the trigger
cap; conversations they start or steer still count.

### No migration

Existing bots and delegations are deleted rather than converted: the only
installation using them is the project owner's. Their deletion revokes their
in-progress work and its descendants. An agent's existing grants on an instance
become full access to that instance, which now includes its hooks: by the owner's
choice, members can therefore listen immediately upon rollout to the instances
their agents use, until the owner reduces those grants. The instance currently
providing an agent's run credentials becomes the chosen instance for them. Cairn
now records who writes each conversation input, as well as agent instructions and
skills; what existed before lacks that trace.

## Rejected options

- **Keeping per-instance delegation**: specific to the conversational bot and
  contrary to the model where the agent carries its grants.
- **Granting rights to external identities**: unnecessary once a rule acts with its
  creator's authority; checking the author suffices.
- **Giving accounts direct grants on tools**: a second permission system alongside
  the agent permission system.
- **Whole-instance grants only**: makes it impossible to grant a single channel
  without granting the entire server.
- **A Cairn-specific formula language, or Luau expressions**: the former would have
  to be written and maintained, while the latter pull rules closer to code and
  weigh down every evaluation. CEL is standard, bounded, and has a Rust
  implementation (`cel-interpreter`).
- **Filters separate from the tree**: rejected in favor of a single tree per rule.
- **A linear sequence of actions**: would have required duplicating rules with
  opposite conditions for each branch.
- **Hooks and tools only, without rules**: every message would trigger an agent,
  with no way to respond reliably.

## Consequences

Resource restrictions rely on what the package declares: the fields identifying
resources and the list providing their hierarchy. An approved package therefore
remains trusted for those declarations, just as it was for admission.

A rule that does not test the author opens its agent to anyone: the editor, public
MCP, `cairn_installation` (via a notification to the person the agent writes for),
and installing a rule template warn the creator when the started agent—or the agent
of a conversation bound by its keys that a rule without an author test steers or
answers—has plugin grants, MCP connections, multiple projects, file-writing or
command-execution permissions, delegation power, native execution, or installation
access, just as the bot assistant did
([ADR-0068](0068-owner-chosen-agents-for-bot-delegation.md)).

Before a grant widens an agent (plugin grants, MCP connections, multiple projects,
file-writing or command-execution permissions, delegation power, native execution,
or installation access), the owner review—on web, Android, and public MCP—lists the
accounts that have access to that agent and the rules of all accounts that start
it, use it as their execution agent, or (when their creator has keys bound to its
conversations) steer conversations or answer their questions by key; approving a
plugin update likewise shows full-access agents, their accounts, and their rules
that receive its new contributions, so what the agent can then do for strangers is
visible when granting it.

The risks of an overly broad grant lie with the owner; Cairn must instead make those
grants readable and grant none by default. Plugin capabilities that do not pass
through tool inputs cannot be restricted: a tool must receive as input what it
touches.

An agent started by a rule acts for its creator on content written by strangers. It
cannot write rules, but if it has installation access, an external author can try to
make it do everything else that access allows, including deleting the agent or
instance that other accounts' rules depend on: an agent answering a public channel
should not have it. Likewise, in a turn started by a person, an agent reading
external content through a tool (a channel, an issue), or a repository's instruction
files (`AGENTS.md`, project skills, which are project content and not Cairn
instructions), can be pushed to write a durable rule on that person's behalf; the
same applies to tool descriptions of an MCP connection. This residual risk is
accepted, and a rule's versions show which conversation each one was written in.

Like every UI capability, rules (including the editor) and resource-scoped grants
ship on web, Android, public MCP, and `cairn_installation` at the same time, with
the limits above: `cairn_installation` grants no permissions, and account access to
agents remains web- and Android-only.
