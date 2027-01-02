# Cairn

Cairn lets you run conversations with agents and find their work again.

## Language

**Background job**:
A command handed by an agent to its environment so it keeps running independently
of the conversation turn that started it. Its completion includes its result and the
shutdown of its processes; it does not mean the environment has stopped.
_Avoid_: task (which refers to delegated work)

**Automatic placement**:
Choosing an authorized and available node for a new working environment, whether
it runs VMs or native processes. The chosen environment type is kept for the
duration of the conversation, unless its execution mode is explicitly migrated.
It never changes the node of an existing environment: only a confirmed node
change moves a conversation whose environment still exists to restart elsewhere.

**Agent node priority**:
An agent's own order of preference for placing its new working environments. An
unavailable priority node yields to the next one, then to other authorized nodes.
A preference grants no access rights.

**Background work**:
A turn that no person waits for: a delegated task, a hook rule, a schedule, an
agent's message or a continuation after a wait. It starts after the turns that
answer a person and leaves some slots free for them on each node that has at least four.
_Avoid_: background job (which refers to a command that outlives its turn)

**Goal**:
What a conversation works toward over several turns. Cairn starts another turn after
each successful one until the agent reports the goal complete or blocked.
_Avoid_: plan (the approach an agent proposes), delegated task

**Beacon**:
The service hosted by Cairn that provides the web and mobile interface, Cairn
accounts, and access to all of an account's installations. It does not store
agents' work.
It may retain technical diagnostics for the application, without conversation
content, to improve performance.

**Cairn account**:
A person's identity on Beacon, defined by a verified email address. Email codes,
Google, GitHub, and passkeys are merely ways to sign in to it. This identity is
required to access an installation's interface and API. An external person, for
example the author of a Discord message, has no rights: they are only hook data.
_Avoid_: GitHub user, coding agent account

**Installation**:
A self-contained setup deployed by a person on their machines, with its execution
nodes. It stores conversations, projects, coding agent accounts, and secrets; this
data never leaves the installation to be stored by Beacon.
_Avoid_: node, node set, instance, server

**Installation claim**:
Linking an installation to a Cairn account, which becomes its owner. An unclaimed
installation is accessible to no one.

**Permanent installation revocation** ("Revoke and forget installation"):
Removing an installation's link and identity from Cairn, decided by its owner,
which ends its access and sharing while keeping its data on the machine. Returning
requires a new claim under a new installation identity.
_Avoid_: detach (which keeps the installation's identity)

**Installation owner**:
The Cairn account to which the installation is linked. Only the owner manages its
nodes, coding agent accounts, secrets, and sharing.
Without an owner, an installation becomes unclaimed again; ownership cannot be
transferred.

**Installation MCP grant**:
The access an owner grants to an external client for a single installation and
specific rights. Members run the agents they have access to from the app, without
being able to grant or use this external access.

**Account access to an agent**:
The right, granted by the owner alone, to run an agent and use it as the
execution agent of a rule. The agent acts as a role: having access to it means
being able to obtain anything it can do. The owner has access to all agents; a new
agent is accessible only to the owner.

**Installation member**:
A Cairn account invited by the owner. A member sees all conversations on the
installation and runs the agents to which the owner grants access, therefore using
the owner's coding agent accounts and secrets without being able to manage them.
_Avoid_: guest, collaborator

**Current installation**:
The installation currently open in the interface; only one is shown at a time and
you switch between them.

**Context occupancy**:
The share of the model's context window occupied by the coding agent's last
request, as measured or estimated by that agent. It is never inferred from a
conversation's cumulative usage; when unmeasured, it remains unavailable.
_Avoid_: consumption, cumulative usage

**Timeline card**:
What a conversation displays for one or more events, interpreted once by Cairn:
message, agent reply, lifecycle, error, or retry notice. A card keeps its
identity as a reply grows or an error is retried; apps render it without
re-reading raw events.
_Avoid_: event (a card's raw source), activity entry

**Context compaction**:
The summary, produced by the coding agent, of its earlier context to free space
in its window. It does not alter the visible conversation history and is not a
user message.

**Relay**:
Routing traffic between the interface and an installation through Beacon over the
outbound connection opened by the installation. It is the fallback path when a
direct connection is impossible or interrupted; it carries agents' work without
storing it.
_Avoid_: tunnel (which refers to the installation's technical connection)

**Direct connection**:
Traffic between the interface and an installation without going through Beacon,
established when the network allows it and authorized by the installation for a
Cairn account, a session, and a role. It carries the same traffic as the relay
and falls back to the relay if it drops.
_Avoid_: local access, P2P

**Signaling**:
Beacon introducing an interface and an installation so they can establish a
direct connection. It carries authorization and connection parameters, never
conversation content.

**Direct connection authorization**:
The permission signed by Beacon, scoped to one installation, one account, one
session, and a few minutes, without which the installation refuses a direct
connection. Revoking or expiring it closes the connection.

**Node gateway**:
A local service on a machine added without a manager address, through which its
node reaches the manager: directly when networks allow after introduction by
Beacon, otherwise through Beacon, always encrypted to the manager's **node
certificate**. It holds no rights: the node and manager always authenticate each
other.
_Avoid_: proxy, node tunnel

**Node certificate**:
The manager's persistent certificate on which connections from nodes added
without an address terminate. Its fingerprint appears in the install command, and
the gateway refuses any other certificate.
_Avoid_: manager TLS certificate

**Execution node**:
A machine attached to an installation to perform an agent's work, according to
its capabilities and granted permissions. A node may be intermittently available.
_Avoid_: agent (which refers to the agent doing the work, not the machine)

**Native execution**:
Agent work performed by the node's operating system, with its drivers and
resources shared with its owner. It requires selected agents and explicitly
authorized people, with a weaker isolation boundary than a VM.

**Conversation execution mode migration**:
Explicit choice of a conversation's execution mode between Firecracker VM and
native Linux, which never run on the same node. If its working environment still
exists, it is a node change: that environment expires, and the conversation keeps
its thread, history, attachments, and artifacts. If it has already expired,
migration only picks the backend and node for the next environment, without a
warning. Explicit owner authorization allows continuing the conversation with
native rights; a delegation remains bounded by its current rights.
_Avoid_: environment switch, environment conversion

**Node capability**:
A verified ability to run work on a node, distinct from the mere presence of
hardware and from its availability at request time. A capability grants no
additional rights to the agent.

**Node tag**:
A label used to describe or select a node among those authorized for the agent. A
tag does not constitute authorization to access projects or accounts.

**Resource reservation**:
The share of a node's resources allocated to an execution within configured
ceilings. It is accounted for before accepting additional work on that node.
For compatible native disks, the manager also protects granted capacity that is
still unused; it can grow it automatically in increments within the shared
budget. The workspace and managed `/tmp` draw from the same capacity.

**Per-conversation storage limit**:
The growth ceiling for a conversation's working environment on an installation,
set by its owner. Lowering it preserves capacities already granted; an agent
cannot raise this limit.

**Conversation node change**:
Switching a conversation whose working environment still exists to another
execution node, explicitly confirmed by the person, MCP client, or agent
requesting it. Its working environment expires: it keeps its history,
attachments, and artifacts, but not its working files.
_Avoid_: move (which implies files follow)

**Conversation working environment**:
The set of files, installed tools, and data kept for a conversation's work. It
includes unpushed project changes and the data needed to resume them, beyond
message history alone. It exists only on the conversation's execution node.

**Environment expiration**:
Deletion of a conversation's working environment after inactivity, on a node
change, on revocation of its node, or during a storage migration. The
conversation keeps its history, attachments, and artifacts; its next turn starts
with an empty environment.

**Conversation fork**:
A new independent conversation that copies the visible exchanges of another up to
and including the chosen message. Each conversation then has its own continuation
and its own working environment.

**Deleted conversation**:
A conversation the user deleted, hidden immediately while its associated data is
permanently erased. Deletion is irreversible: there is no trash or recovery.
_Avoid_: trash, trashed conversation

**Coding agent**:
The engine that performs an agent's work: Codex (OpenAI), Claude Code (Anthropic),
OpenCode, Antigravity (Google), or an ACP instance such as Grok Build. Each agent
chooses one. An ACP conversation stays on its instance. Other conversations can
switch from one message to the next. When a quota blocks the current request, the
user can pick another coding agent with an available account to resume that same
request with its history and files.
_Avoid_: provider, driver, code assistant

**Fallback model**:
The second coding agent and model an agent may name. A turn continues on it when no account
can run the first one, and the conversation stays on it until someone goes back. New
conversations start on the first model.
_Avoid_: backup model, secondary model, failover

**Coding agent configuration**:
Settings specific to a coding engine, shared by default across the installation
and customizable for each Cairn agent.
_Avoid_: profile (which suggests an independent reusable configuration), coding
agent account

**Coding agent override**:
A setting specific to a Cairn agent that replaces the installation value.
Removing this override makes it follow changes to the installation default again,
even when both values were identical.

**Coding agent account**:
A subscription connected to a coding agent (a ChatGPT account for Codex, a Claude
account for Claude Code, or a Grok account for a Grok Build ACP instance), an API key tied to a model provider for OpenCode (for
example OpenCode Zen), or, for Antigravity, a Gemini API key, Google Cloud
credentials, or the owner's personal Google account (which Antigravity's terms
forbid sharing among multiple people). Executions consume its usage. A coding
agent may have several accounts; a paused account is no longer selected for new
executions.
_Avoid_: Claude connection, Codex account (except when referring to an account of
that specific coding agent)

**Usage window**:
The period over which the coding agent caps an account's usage: 5 hours, week, or
week limited to a model.

**Remaining capacity**:
The lowest share of remaining usage across the usage windows that apply to a
model. A new execution picks the available account with the most remaining
capacity; it is the **next** account.

**Parallel executions**:
The maximum number of simultaneous executions on an account. Reducing it lets
in-flight executions finish.

**Reserve reset**:
A usage window reset offered by Codex, automatically used when an active
account's remaining capacity drops to 2%. It does not exist for Claude Code.

**Plan turn**:
A conversation turn in which the agent explores and proposes an approach without
modifying anything: Cairn itself bounds files, shell networking, and side-effecting
tools, regardless of the agent's rights. Implementation begins with an ordinary
message in the same thread, with the agent's usual rights.
_Avoid_: work plan (the progress list of an agent actively working)

**Speed**:
The Codex service tier requested for a turn (Standard, Fast, Ultrafast, …), chosen
independently of model and reasoning for the next message or as an agent default.
Only tiers that an account's Codex catalog advertises for the model are offered;
a faster speed consumes account usage faster. Claude Code, OpenCode, and
Antigravity do not offer this.
_Avoid_: tier, fast mode (except when naming Codex's Fast tier)

**Agent question**:
A request for an answer addressed to a person by an agent in a Cairn
conversation; a hook rule can also answer it. It may offer choices or let the
person answer in free text.

**Agent questionnaire**:
A set of one or more agent questions that a person, or a hook rule, answers in a
single submission. It stays available in the conversation while awaiting answers.

**Answer comment**:
The free text a person adds alongside the selected choices for an agent question
to clarify their answer.

**Side question**:
An explanatory question asked while an agent is working on a reply, about one of
its replies or a selected passage. Claude Code answers it from the conversation
context while refusing requested tools; operator-managed policy hooks may still
run before that refusal and produce side effects; Antigravity answers it from a
copy of the conversation recorded up to its last completed step, refusing all
tools; Codex and OpenCode do not offer it because they cannot strip their tools
before answering; the answer appears separately, linked to the relevant reply. It
does not steer in-flight work, does not enter the queue, and does not alter the
conversation history.
_Avoid_: steering, message, conversation fork

**Model comparison**:
One draft and one ordered test plan sent to two delegated tasks on private
copies of a single Git commit. An idle parent records the comparison. A
person can select one candidate and continue in that conversation.

**Delegated task**:
A conversation that an agent authorized to delegate creates from a conversation,
possibly on another coding agent and another model, for work that belongs to it.
It keeps its requesting conversation, runs in its own space with its agent's
rights, which every requesting agent must cover.
It may delegate in turn if its agent is authorized to do so, with no depth limit.
Tasks in the same tree share a concurrent execution limit. Access to the
requesting conversation's agent is enough to continue it, steer it, or answer its
questions, as long as that conversation exists.
_Avoid_: subagent (reserved for a coding agent's native subagents), parent, child

**Conversation snooze**:
An account's choice to defer a conversation in "For You" until a deadline.
By default, new activity ends the snooze. The account can instead ask to be
reminded when human attention is needed or a current quota wait ends.

**Conversation group**:
A personal selection of conversations that serve the same objective, across
projects and agents. Membership changes neither access nor execution.

**Search occurrence**:
A match within a specific revision of a title, delivered message, reply or
proposed plan. [Reading a passage](docs/CONVERSATION-SEARCH.md) leaves newer
work unread.

**Skill**:
Reusable know-how that agents apply: its instructions and accompanying files
(references, templates, scripts, images). A skill is global or project-specific;
a conversation receives all of its agent's skills as they were when it was
created.
_Avoid_: prompt, plugin

**Skill source**:
The location from which a skill was imported by a plugin's skill source (for
example a folder in a GitHub repository), along with the imported version. The
source lets you compare the skill against a newer version and replace it with that
version; edits made in Cairn since import are then lost.

**Plugin instance**:
A plugin configuration created by the owner, for example a Discord bot, a
1Password service account, or a GitHub account: its settings and encrypted
secrets. Agent rights on the instance, full or contribution by contribution, are
chosen on each agent's page, or on the last step of agent creation, which only
adds rights. No agent is authorized by default.
_Avoid_: connection (reserved for coding agent accounts)

**Plugin setup assistant**:
The steps the owner follows to add or edit an instance, in the order each becomes
possible: what to create first with the service (for example a Google Cloud app),
settings, sign-in, and agents. The catalog announces what sign-in requires:
signing in, pasting a token, or creating your own app. A shared step, such as an
app's OAuth client, is configured once and reused for subsequent instances of the
same plugin.
_Avoid_: wizard, onboarding

**Plugin contribution**:
What a package declares in its manifest and Cairn displays and enforces: an
instance form (which the package can complete while filling it out), device
sign-in, commands and tools given to authorized agents, their instructions, run
credentials, wait conditions, hooks, resources and rule presets, project and skill
sources, an instance panel, and its test. Package code only responds; it never
receives secrets.

**Device sign-in**:
Connecting an instance to a third-party service that Cairn walks the owner
through: the owner enters the code Cairn displays on the service's page, and
Cairn keeps the resulting token as the instance's credential without showing it
to the browser or the package.
_Avoid_: OAuth (the protocol), login

**Run credentials**:
What Cairn writes into an execution's environment for an agent authorized on an
instance: tool configuration files, Git credentials, and commit identity, rendered
from the instance. A revoked right erases them on the next resume; the end of the
execution removes them. An agent receives those of only one instance per plugin.

**Project source**:
What a plugin offers to import as projects through an instance, for example a
GitHub account's repositories. Cairn clones the chosen project with the
instance's credentials and remembers the instance as the project's source.

**Plugin condition**:
What an authorized agent can wait for with `wait_for` through a plugin, for
example a pull request's required checks. Cairn holds the wait and resumes the
conversation; the plugin only reports whether the condition is met.

**Plugin transport**:
The connection a package maintains itself with an external service, for example
the Discord Gateway: a dedicated worker per instance drives a socket that Cairn
opens to declared hosts, maintains the service's protocol obligations, and emits
the plugin's hooks.
_Avoid_: native transport

**Hook**:
An event that a plugin declares it can emit, along with its payload: for example
a message written in a Discord channel, with its author and thread. Cairn also
emits its own: those for conversations bound to a key (reply ready, question,
progress, end) and the Clock. A hook does nothing on its own; hook rules react to
it. A plugin's hook is granted to an agent; a conversation's hooks follow access
to its agent, and the Clock requires no right.
_Avoid_: webhook (the HTTP mechanism), trigger

**Hook rule**:
Its creator writes in JavaScript what should happen when a hook occurs.
On save, Cairn verifies the code and stores with it a tree of conditions, loops,
and actions (start an agent, steer a conversation, call a tool, …). It acts with
its creator's authority, who alone can modify it. A plugin may offer ready-to-use
rule presets.
_Avoid_: hook (the event it reacts to), automation, workflow

**Rule preset**:
A set of ready-to-use hook rules offered by a plugin, with parameters to choose
when installing it (agent, channel, …). Installing it creates ordinary rules with
no link to the preset.
_Avoid_: template, recipe

**Rule invocation**:
Handling an event by a hook rule, from its first condition to its last action,
using the rule version in force when it started.
_Avoid_: execution, run (reserved for an agent's work)

**Clock**:
The hook Cairn emits at a fixed time for a rule listening to it, according to a
cron expression or a single date in a given timezone. After an interruption,
missed slots produce only one invocation.
_Avoid_: cron (the syntax), timer, scheduler

**Schedule**:
A hook rule listening to the Clock that starts an agent with a brief. Each
invocation opens a new ordinary conversation whose origin is the schedule.
_Avoid_: mission, scheduled task, routine

**Rule execution agent**:
The agent whose rights bound the plugin hook a rule listens to and the tools it
calls itself. The rule's creator must have access to it.
_Avoid_: executing agent (it does not do the work, it carries the rights for it)

**Plugin resource**:
What a plugin's hooks and tools act on, and which the plugin can list: a Discord
server or channel, a person, a GitHub repository. An agent's right on a tool,
command, or hook may be restricted to certain resources and what they contain.
_Avoid_: scope, node resources (see Resource reservation)

**Conversation key**:
The external identifier, taken from a hook, to which a rule binds a conversation,
for example a Discord thread, to find and steer it on subsequent hooks. Keys
belong to the rule's creator.
_Avoid_: thread, binding

**Cairn hook**:
An event Cairn emits for a conversation bound to a key: reply ready, question
asked, progress, or end. Only the key creator's rules receive it, as long as they
have access to the conversation's agent.
_Avoid_: notification, callback

**Chain depth**:
The number of links traversed by a sequence of rule actions on conversations and
the Cairn hooks they trigger. Cairn alone records and bounds it.
_Avoid_: recursion, level

**Declared program**:
A server executable listed by a package in its manifest and approved by the owner
along with it. Cairn launches it without a shell, with an empty environment and,
if needed, the instance's secrets as environment variables. It runs outside the
Luau sandbox.

**Agent browser profile**:
The persistent state (cookies and local storage) of an authorized agent's
Patchright browser, encrypted at rest in the installation's private storage and
reused across its conversations. Only one active turn holds it at a time; neither
its cookies nor its storage appear in conversations, logs, or public
deliverables.
