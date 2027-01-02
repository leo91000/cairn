# Android 0.6.0 / web parity

## Conversation controls

Both clients use a split view icon to compare models. Android puts it beside
the agent and project selectors and web keeps it beside the model picker.
Recent pairs show a matching agent and project name once while retaining both
in the accessible label. Timeline navigation uses chevrons beside the range.
Refresh and jump controls carry counts. The footer appears for more than five
visible steps or when jumping to the latest skips a page. The summary still
collapses any open timeline. Action labels remain available to screen readers
and through long press on Android or hover on web.

## GitHub links (2026-12-29)

Both clients link multiple pull requests and issues to a conversation. Each
link opens GitHub and shows its last observation, review, required checks and
blockers. An unavailable source hides stale state. The Fil offers private
reminders and reverse lookup by `owner/repo#number` or GitHub URL. Dismissing a
reminder leaves read marks alone. The optional one-time agent wait uses the
same event choices, requires a deadline and pins the conversation revision
and full pull request head. Both clients bind edits to the listed repository.
Changing a project's origin resets the link draft. An unavailable link from
the former repository can be removed independently.

On Android, open **PR et tickets GitHub** in the conversation panel or the
branch button in the Fil header. Native bottom sheets and filter chips replace
the web dialogs and checkboxes. Both clients read reminders while visible.
No background notification permission is needed.

## Comparing models (2026-12-29)

Both clients start two delegated tasks from one text draft, one Git project and
an agent allowed to delegate. Both clients exclude ACP agents and candidates
because ACP conversations stay on their assigned instance.
They preview the same revision, model settings,
test plan, per-task time limit and concurrency limit. Android uses its native model picker in a
bottom sheet and stacks the candidate reports below a shared test summary.
Web starts with two slots and copies candidate A into B for editing.
Android starts with one slot and suggests a different connected provider
for B when available. Both let the user review and change the candidates
and slot count before launch. After a branch conflict, web clears the
preview automatically. On Android, choose **Prepare another comparison**
to preview the latest revision.

The parent conversation reopens the comparison. Both clients show partial
failures, partial results from blocked trials, skipped tests, changed,
unchanged or unknown test setup, requested and observed
models, human intervention and unavailable metrics. Test and file results are
reported by the candidates. Readers can inspect either conversation, and
authorized users can stop one or both tasks, retry an eligible candidate or
choose a solution and continue in that conversation. Both clients allow ordinary
messages in trials, hide scheduling and explain why `/goal` is unavailable.
Choosing a solution restores scheduling and goals in that conversation only.
While the generated task is queued, users can remove it but cannot edit it or
send it into a running turn. Ordinary follow-ups keep their usual queue actions.

Android keeps unconfirmed request IDs across process restarts until confirmation
or local logout. Re-entering the same task and settings at the same revision
reuses the launch ID. Reopening the comparison restores pending retry IDs.
Only a digest of the launch input is saved alongside the scoped ID.

Both clients keep hidden passages masked in both trials, even when the user has
reviewed them for inclusion in an ordinary message. Common test inputs use
the same protection as other secondary inputs. Canceling the preview leaves
the ordinary draft and its review intact. On Android, finish or discard
a pending dictation or image edit and remove attachments before launching.
Confirmation clears the submitted text and preserves later draft edits.

## French dictation and visual context

The + menu offers French dictation and an image editor. Dictation uses the
Android on-device recognizer on Android 12 or later and requires a French
language pack. Web requires browser support for local speech recognition.
In an existing conversation an owner can instead select a transcription node.
Both clients ask again after recording, before any sound leaves the device.
There is no automatic change of destination. The microphone stops when the
conversation closes. The original, editable suggestion and insertion point
stay with its draft. Vocabulary is local to the account, installation and
project. Android seals it with a device key. The lexicon is optional, with
up to 64 distinct literal aliases. Queued message edits do not offer dictation.
Both clients protect transcript and image comment pastes and check for secrets
before and after vocabulary corrections.

Detected credentials cannot be saved as vocabulary, whether in an alias, its
replacement or the complete entry. Android removes likely secrets from the
transcript, corrected text and visual comments before displaying or retaining
them. The composer checks these insertions again in context and revokes any
prior approval to include a masked passage. A restored draft keeps the
markers but cannot recover their values or reuse an earlier approval.

Both clients can mark a region, pick a historical element when Live provides
its bounds, mask pixels, crop, zoom, undo and add a comment. A browser Live
session can be resized explicitly for phone, tablet or desktop capture.
Android offers an image picker and a comparison pin before attaching. Web
compares two images already staged in the draft. Both clients use PNG, JPG,
JPEG, WebP or GIF extensions when the import provides no specific media type.
Image numbers follow the recipient's mosaic, including reused images.
Android decodes large images
with sampling above four megapixels to bound peak bitmap memory. All edits
use the displayed bitmap's coordinates. The exported PNG contains only the
flattened pixels. Review and editing are local. Only the normal composer
send action uploads attachments and text. A device's microphone, original
images and unsent drafts are never exposed to installation tools.

On Android each flattened image receives a generated name, retained when
editing again. Captions reference that name and the comparison role. Once
an upload has been attempted, its source is no longer editable. Android
reserves the message and attachment identifiers before the first network
request so rotating during creation or upload keeps the same retry identity.

VoiceComposerTest and VisualDraftTest use synthetic input. ImagePasteCases
exercises the native UI on both Robolectric and Android instrumentation.

## Conversation code review (2026-12-31)

Both clients open a private review from the conversation, grouped by repository
and turn. Each repository lists a turn once. Android keeps the repository
filter and scroll position when returning from the detail screen. The web
workbench has separate repository, turn and comparison selectors. Both clients
offer the local, branch and commit comparisons alongside the turn diff and
can jump to the latest revision of the same comparison. They distinguish
unavailable captures from empty patches and hide empty read counters. They show
capture status and warnings, paths grouped by directory, renames, binary and
truncated files, additions and deletions, Git mode changes and which side
lacks a final newline. The initial conversation response
does not include patches. Android opens a full-screen review from the conversation
panel, appending requested pages of the selected file to a lazy list. The web
workbench displays one page at a time.

Both clients can limit the file list to unread paths, show progress and mark
files and lines with drafts. They group sent comments into collapsible files
with a project, comparison, commit summary, side, line and literal excerpt.
The queue and fork picker show summaries. The queue sheet and the shared
web reader reuse the grouped presentation. Editing a queued message keeps
the full source. The agent still receives the original message. Invalid envelopes display as
plain text. The web highlights diff rows near the viewport with Highlight.js.
Android uses the native code tokenizer in its lazy list. Both apply the same
512-character cutoff per line, including in draft and sent excerpts.
Longer lines remain fully readable as text.

On both clients, readers mark files as read, annotate either side by line
number, inspect moved and stale anchors, remove drafts and send a single
batch to the agent. Provisional patches remain readable, but new comments are
disabled until the turn settles so a replacement cannot erase an unfinished
comment. A stale draft or superseded revision prevents sending.
Requesting a guide requires the current revision. Conversation updates clear
the guide and refresh the review. Both clients check the newest comparison
before displaying the guide and every five seconds while it is active, including
provisional captures that do not change the conversation stream. The apps emit the same opt-out-aware events
without source text or identifiers. The corresponding MCP operations are
`read_chat_review`, `update_chat_review` and `send_chat_review`.

`CodeReviewTest` and `CodeReviewDeviceTest` share native interaction and
HTTP assertions for page loading, personal read state, both sides, batch
delivery and retries, guide invalidation and stale drafts.

## Direct connection cards (2027-01-02)

Web and Android show approved Grok Build and Mistral Vibe profiles as named
cards with editable suggested names. AWS Kiro remains disabled during
qualification. Other ACP engines use the searchable catalog. Release details
expand on demand. Connected accounts and model choices use the same engine
marks. Android also shows the cards in the combined Add connection sheet.
The installation catalog and credential boundaries are unchanged.

## Grok Build subscription (2027-01-02)

On web and Android, choose Grok Build in Connections. The API key field
disappears. Both clients show the xAI link and device code, follow sign-in,
and reconnect the same account. Android opens the verification page in the
system browser. Web opens a new tab. Both editors allow the subscription's
default model on a Linux x86-64 native node or Firecracker VM with YOLO access.
Use an explicit backend. Both clients report the existing account event with
provider `acp` and authentication kind `oauth`.

## ACP key instances (2026-12-29)

On both platforms, owners can search Connections for the installation's approved ACP profiles.
The built-in catalog offers Mistral Vibe for connection and lists Kiro for qualification.
Gemini models remain available through the separate Antigravity integration.
The owner names an instance, reviews its distribution and compatibility, then
prepares it with a dedicated API key. Replacing a key preserves the profile.
Android uses a scrollable sheet with radio buttons. A change of profile clears
the key. The search stays local to the loaded list. Both apps show Kiro and
other qualification-only profiles as unavailable and disable key submission.

Both editors require an explicit instance and model, Firecracker on Linux
x86-64 and YOLO access. They show matching machines within the agent’s grants.
Each conversation can select another model within that instance. Messages sent
during a reply wait in the queue. Neither app offers engine switching, steering,
Plan, side questions, compaction, native settings or fallback for ACP.
Existing connection, agent and conversation analytics use the provider code
`acp` and omit profile names, models, instance IDs and credentials.

## Private browser requests and draft protection (2026-12-29)

Both clients replace likely credentials with numbered markers before storing a
conversation draft. They scan both the pasted text and the result of the edit,
so a neighboring word cannot hide a token boundary. Detection is heuristic.
The composer can also mask an
unrecognized paste manually. Android offers **Paste and hide text** under **+**,
uses a Compose input transformation before undo or restoration can see the value,
and protects the review dialog against screenshots. Removed or forgotten values
cannot be recovered from another page. Messages retain markers by default. A
confirmed false positive is sent in clear text once and becomes part of history.
An edit, failed attempt or request to steer a queued message requires fresh
confirmation. Scheduling is unavailable while a passage is selected for clear
text delivery.

Only an owner can decide a private 1Password request. Both clients show the site,
target field and expiry outside the transcript, and support refusal or revocation.
Android uses a secure dialog and excludes these requests from notification replies.
The agent’s **Secrets & plugins** section manages reusable references within
existing grants. Both clients can browse fields or enter a reference directly,
verify it, inspect dependent approvals by conversation and request, duplicate
a profile without its field and remove a reference.
No vault value appears in the selector or in saved Android state.

## Bot feedback (2026-12-27)

Web and Android render the Discord feedback switch from the same package.
The people step on both platforms can remove hourly limits per bot. Both
continue to show usage and hide the meter and per-person cap while unlimited.

## Audit corrections (2026-12-26)

- **Conversations and activity.** Both clients preserve multiline drafts and avoid
  adding a returned attachment twice. They distinguish files with the same name,
  count lines starting with triple signs inside diff hunks, and retire usage warnings
  when the limit resets, even during a quiet turn. Android also announces continued
  goals, keeps pending delegations visible and lets readers expand wrapped prompts.
- **Diagrams and previews.** Both parsers keep quoted labels and links following
  style declarations, count implicit sequence endings against the item limit and
  distinguish numeric pie metadata from slices. Both layouts fit wide number badges.
  Android handles mirrored JPEGs, sharing failures and PNG export errors through
  native controls. The web reports PDF and clipboard failures in the browser.
- **Machines, plugins and rules.** Both clients preserve fractional GiB budgets
  and clear invalid machine choices. Owners see full and selected plugin access
  together, including on an instance with only selected grants. These displays
  use existing per-agent reads and leave the grant editor's inputs intact.
  Reordering equivalent contributions does not change the review. Rule overviews
  account for computed helper calls through aliases. Android restores expanded
  rule history and lets detail polling retry independently.
- **Editors and navigation.** Both clients protect drafts during saves and
  imports and surface connection failures. Android enforces selection limits,
  resets hidden filters, offers a copyable destination when a browser cannot
  launch, and prevents duplicate notification navigation on recreation.
  Android pauses APK downloads during an update recheck. Keyboard shortcuts,
  URL routing and browser menu navigation are web-specific.

## Cargo build cache (2026-12-24)

Web Installation and Android Storage and cleanup expose the same administrator
build cache policy, per-machine target, S3 destination, automatic R2 region
and separate publish switch. A private HTTPS mbx-cache server replaces direct
S3 when selected and offers separate protected native and VM switches. Both
apps explain the risk of running binaries published by isolated tasks. Both use revision checks and record only the
settings section in analytics. Machine credentials stay outside the apps.

## Less text in the settings (2026-12-26)

- Settings pages say what a control does in a few words. The longer explanation sits
  behind an "i" beside the name of the control or section, on both: web `UiHelp.vue`
  (a mouse resting on it reads it; a press or the keyboard keeps it open; Escape, a
  second press or a press elsewhere closes it), Android `HelpTip` (a press opens it;
  Back, a second press or a press elsewhere closes it).
- What a person must know before acting stays on the page: lost data, weakened
  isolation, access and cost, what the diagnostics send, errors, states and
  confirmations.
- Descriptions of a plugin's fields and of the coding agents' own settings, which come
  with their manifests and descriptors, follow the same rule. What stays visible of a
  plugin: what each step asks for, what an agent gets with access, risky choices, what
  a switch that is on does and needs, and why a choice cannot be picked.
- Each app words and places its texts for its own layout, so a fact can be on the page
  in one and behind the "i" in the other.

## Agent management in owner conversations (2026-12-26)

Both apps explain that installation management includes granting the caller's
own access in direct owner conversations, including agents used by the owner's
rules. Both label the additional owner-only switch for native administrator
access and retain the existing confirmation and save analytics.
See [ADR-0109](../../../docs/adr/0109-installation-agent-management.md).

## Private agent administration (2026-12-23)

Both apps expose the owner-only administration switch beside installation
management. Android uses the agent's Access tab and the native elevated rights
review. Web uses Elevated rights in the agent editor. Both require installation
management, warn about credentials and host sudo, preserve concurrent decisions
on reload and record a boolean on the existing agent save events. The server
enforces [ADR-0102](../../../docs/adr/0102-bounded-agent-administration.md).

## Web redesign, seventh step: settings, sign-in and authorizations (2026-12-25)

- **An assistant's authorization** shows a switch for each right when it asks for several.
  All start on; the approval covers those left on, and cannot be given with none. Both apps
  keep the declared name marked as unverified, the redirect destination and the proof of
  identity before approving. Android repeats the rights left on in its confirmation sheet
  and after the decision; the web returns to the assistant at once.
- **Settings** opens on cards in both apps. In wide windows the web lists the parts of each
  page beside it: sign-in and devices, notifications, appearance, people, access tokens and
  recent changes. Each has an address, such as `/settings/account#appearance`. Android and
  the web on a phone list pages instead.
- The web names a signed-in device by its browser and system. The account's devices, its
  access history, its deletion, and the installation's people and invitations are managed
  on the web. Android shows people only in the access of an agent.
- **Signing in** to the web asks for the email address, then the code, beside the stones;
  Google, GitHub and passkeys come after the address. Without an installation, the web gives the
  command to run on a machine and accepts a machine's code or an invitation.

## Web redesign, sixth step: skills and coding-agent settings (2026-12-25)

- **Skills** opens a skill to read it, as Android does: its instructions first, then its
  files, where it works, its source and, for the owner, the agents that receive it. The
  web keeps the list beside it in wide windows and lists the files above the text, where
  Android has three tabs. Android narrows its list with chips for the global skills and
  each project; the web finds them by the project's name in its search. Each skill has
  its own address, `/skills/{scope}/{name}`, which the command palette opens. The web
  groups the skills by place, those usable everywhere first, marks the ones to fix in
  their group and counts them in the Space list. Android puts the ones to fix above the
  others and writes the place on each row. Links between the files of a skill open them in
  the web page, which also shows the images it holds.
- A skill whose SKILL.md carries another name than its folder keeps the folder's name in the
  list of both apps, HTTP, public MCP and `cairn_installation`, as their other calls expect.
  A folder whose own name is not a valid skill name is listed as before, but cannot be opened
  to edit.
- When the skills of a project cannot be read, the server lists one entry for all of them.
  The web names it **Skills that cannot be read** and says why instead of opening it as a
  skill. Android still lists it as a skill to fix named `repository-unavailable`.
- Members read the same page. Editing, importing and deleting stay with the owner. The web
  page downloads the skill as a zip too, as its editor does. Leaving the web editor with
  unsaved changes, by going back or closing the tab, asks first.
- **The settings of a coding agent**, on its page or for the installation, show their groups
  as cards, and offer **Discard** and **Save** in one bar.
  Options, inheritance and text mode are the same as before, and as on Android, and the
  installation checks the values the same way. Only the web page writes in its bar whether
  everything is saved, tells a value to fix from a check that could not run, offers **Check
  again** for it, checks a pending change again when its discard fails, and offers to reload
  a configuration changed elsewhere as soon as a check finds it.

## Trying a rule before enabling it (2026-12-26)

- **Try it** on the web and **Essayer** on Android show what a rule would do with recent events, or
  on its next dates, without running any action. Both are in the rule's editor, for the version last
  checked, and on the page of a saved rule for its creator and the owner. Changing the rule clears
  the answer. The dates of a schedule are in its own time zone.
- Each event says in one line what would happen; opening it shows the words the rule would use and what
  it received. Both apps say when events were left out, because the rule may not receive them or
  because trying them all is too long or too large, and what is not foreseen.
- `try_hook_rule` is the same for HTTP, public MCP and `cairn_installation`. An installation not
  updated yet refuses it, and both apps then ask to update it.
- `rule_tried` sends `is_schedule`, `event_count` and `acting_count` on both, without any content.

## A page for each project (2026-12-26)

- The web opens a project on its own page, as Android does: its current conversations and the latest
  ones, the rules that start work there with their switch, the agents that may work there, its skills
  and where its code comes from. The name on its card and the search lead to it; **Edit** and
  **Delete** are in its menu, on the card and on the page. **Show it alone in the Fil** is Android's
  **Ouvrir dans le Fil**, and also clears the Fil's search.
- **The rules that start work there** are new on both. `list_hook_rules` tells them, for HTTP, public
  MCP and `cairn_installation`, in `startedProjectIds`: the project chosen in the settings of
  a rule written as code, or those its **Start a conversation** steps name. A rule that names none is on
  no project's page. An installation not updated yet does not send the field, and both pages then say
  so. Both list them all, and each opens in **Rules**. Android also leads to that list from the section;
  the web offers to add a rule when there is none.
- An owner opens an agent from the page; a member only sees the agents they may use. On both,
  **New task** (web) and the field at the bottom (Android) start a conversation there with the default agent, or
  the first one that may work in it, and are absent when no agent of the person can. On the web, `C` does the same,
  or opens a plain conversation when none can.
- The web's page lists each skill; Android counts them and leads to **Skills**.

## Shown project on the web (2026-12-26)

- The Fil has a button under its title, **All projects**, that shows one project alone, as the
  project name does in the middle of Android's header. Its menu gives each project the number of
  conversations to follow, counted as on Android. It is absent while the installation has no project.
- The shown project narrows the sections, the agents at work and **Mark all as read**, whose label
  then names the project. The Fil's search looks inside it. The number on the **Fil** icon and the
  home page's questions still cover every project, as the dock badge does on Android.
- A new conversation starts in the shown project, with the default agent or the first one that may
  work there. A link that names an agent keeps it, and takes the project when that agent may use it.
  On the web the composer stays beside the Fil: showing another project moves it while it is empty,
  unless a link chose its project, and leaves a message already being written with its agent and
  project, also when the reader opens another conversation and comes back, or reloads the page. A
  link that names an agent or a project, or asks for none, still decides that part.
  The command palette offers its words to the agent the composer opens with. Describing a rule
  starts with the main agent and no project, on both.
- The choice stays while the page is open on that installation; **Find in the Fil** on an agent's page
  shows every project again, as that agent's work may be anywhere. On Android it stays while the app
  shows that installation's pages: an outage, or a member opening an agent from the search, shows every
  project again. There it also narrows the list of **Agents** and the conversations drawer, which has
  the same choice; the web's list of agents and its conversation switcher keep every project.

## Windows machines (2026-12-26)

- Adding a machine starts with its operating system, Linux or Windows, on both apps.
  Windows hides the isolation choice: it only offers Native administrator, and the form
  says so before a code is created.
- A Windows machine never offers « Passer en Natif protégé » or a switch to a VM. Until
  its access is confirmed, its mode panel offers « Autoriser l’accès administrateur ».
- Both apps show the same PowerShell removal command, which
  `scripts/tests/native-uninstall.test.ts` compares.
- Warnings name administrator rights instead of `sudo` for these machines.
- `node_token_created` carries `os` beside `backend`.

## Web redesign, fifth step: machines (2026-12-25)

- The web page is named **Machines**, as on Android, and says “machine” wherever it said
  “node” in its own text: agent permissions, placement of a conversation, storage and
  settings. Its address stays `/nodes`; the API, the MCP tools and most errors the server
  sends keep their words. Android says « machine » in the same places: this page, an agent's
  permissions, a conversation's placement and migration, the retention setting and live sessions.
- Both apps list the machines by name, so a refresh does not move them.
- **Each machine is a card**: its state, the conversations on its slots, the free slots, the
  memory and disk in use against their limits and the agents allowed there. A machine that
  needs the owner says why at the top of its card. The web card opens up to six of its
  conversations, counts the others and frees old disks directly; Android's card names the latest conversation and counts the
  others, with the state of the latest when it is not working, and its page does both.
  Android gives the memory and disk in use as percentages on the card, and in amounts on
  the page. The web card also gives the machine's CPU budget, which Android shows under
  **Configurer** on the page.
- **What runs on a machine** comes from `occupiedBy`, new in `list_nodes` for HTTP, public MCP
  and `cairn_installation`: the conversations holding `occupiedSlots`, including one that waits
  with its environment open. Web lists them under **On its slots** in the machine's panel,
  Android under **Sur ses slots** on its page, with the state of one that is not working:
  the state of its turn, even while the Fil hides it for a snooze. The web names what a
  waiting one waits for, Android says « Reprise prévue ». Between two turns of a goal,
  both say that it continues toward the goal. A slot held by a
  conversation missing from the person's list is only counted. An installation not updated
  yet does not send the field: the web card says how many slots are in use, and Android
  keeps that number in the state line.
- A machine out of contact shows neither the memory and disk it uses nor its conversations on
  the card. Its state, how it runs and the agents allowed there stay, with its CPU budget on
  the web.

## Web redesign, fourth step: projects and connections (2026-12-25)

- **The list of the Space** says under each name how that place is doing: the projects
  being worked in, the connections that need the owner, the slots taken on the machines,
  the skills to fix. Android's **Espace** names the projects, and counts the accounts
  and tools, the free places on the machines and the skills to fix; what needs the owner
  is in its **À voir** section, above the remaining quotas. The web also counts a server
  never tested, a machine that is offline or still to set up, every account to sign in
  again and a coding agent only a waiting conversation needs; **À voir** leaves these
  out, and names an account only when its coding agent has no other one to use. On
  phones the web shows its list in Settings. A place whose data cannot be read says
  nothing in the list; its own page reports the failure.
- **Projects** are cards with what waits for the person, the work in progress or the
  last conversation, the agents that may work there, the branch and repository, and a
  button that starts a task there. Editing and deleting are in the card's menu.
  Android's list counts, in the same order, the questions, the conversations to handle,
  in progress and to read of each project, and opens a page for it with its current
  and latest conversations, a link to the others in the **Fil**, and its skills. The web's card shows one
  conversation, and also opens a page, see *A page for each project*.
- **Connections** gathers the accounts and the tools in use on one page, as
  **Connexions** does. What waits for the owner comes first in each part, with the
  reason: a coding agent a conversation waits for without an account, an account to sign
  in or resume, a plugin to review, a server to fix. Accounts that runs try in an order,
  as for OpenCode, keep that order on the web, where Android lists the one to repair
  above the others. The web keeps two more tabs beside it, **Plugins** with the whole
  catalogue and **MCP servers** with its search, where Android puts its search and its
  chips on that one page. « Connect something » on the web and « + » on Android add any
  of the three.
- An account's row shows what is left of its two shortest general quotas with their next
  reset, and how many of its slots are in use. The other quotas are in its details.
  On Android the row says in words what is left, and when an account out of quota starts
  again; the bars and the reset of each quota are on the account's page.

## Web redesign, third step: rules (2026-12-25)

- **The week**: on wide windows, Rules opens on a calendar of the week with the runs
  that took place, their result and the next planned ones. Rules that run many times a
  day are gathered above the hours. Phones on the web keep the agenda, as Android does.
  The calendar reads the new `list_hook_rule_runs` operation, also in the public MCP and
  `cairn_installation`. It is a presentation for wide windows: on a phone, the runs of a
  rule stay in its history, on Android as on the web.
- **The list beside the page** groups the rules that are on and the stopped ones, marks a
  failed latest run and finds a rule with `/`, then the arrows. A rule is turned on or
  off on its page; the agenda of phones keeps the switch on its rows.
- **A rule's page** has four tabs: Overview, History, Code and Versions. Overview reads
  the code as steps and shows the last 30 days. Android's single page shows the same steps
  (**Ce qui se passe**) and the same 30 days above its history, and keeps the code and the
  versions one tap away. A launch skipped because a conversation of the rule still worked
  is told apart in both and is not counted as a run.
- **The editor** has fields for the name, the description, the trigger, the schedule, the
  execution agent and the hourly limits. The JSON of the trigger and settings stays under
  Advanced (**Réglages avancés**). On the web it takes the whole window, with line numbers
  and the lines changed since the saved version beside the code: phones and Android stack
  the same parts, and Android does not mark the changed lines.
- A sentence given to the main agent opens a conversation that starts with it: from the week
  or the editor on the web, from the editor or the sheet that creates a rule on Android.
  Nothing is saved until the agent does it there.

## Web redesign, second step: agents (2026-12-24)

- **An agent's page** has the same three tabs as Android: Activity, Access and
  Settings. The execution mode is a card of Access on the web, a section of
  **Réglages** on Android. Activity shows the work in progress, recent work, the rules it follows and
  its access at a glance. Each card of Access opens its list; the elevated rights are
  written below them, each with a plain sentence and its full explanation.
- The card of machines says why one of them takes no work, such as an owner review
  still to come; Android says it in the section.
- `Ctrl` or `⌘` and `S` saves the page.
- **Settings** starts with the instructions. An agent not created yet starts there with
  its name, and shows no Activity.
- `/agents/:id?section=…` links keep opening the section they name.
- **The list beside the page** finds an agent with `/`, then the arrows. On
  Android the header's search finds agents.
- `C` on an agent's page starts a conversation with that agent, like the field at the
  foot of the page.

## Web redesign, first step: frame, Fil, home and conversation (2026-12-24)

The web takes the look of the mobile rework, laid out for wide windows. Data,
operations and MCP tools do not change.

- **Rail and list**: Fil, Agents, Rules and Space stay at the left edge with search,
  settings and the account. The list beside them follows the open page. Android keeps
  its bottom bar and the same four places; **Espace** is the web's Space.
- **Home**: `/` opens the composer with, below it, up to three conversations that need
  the person and the next runs and waits. A question that one choice settles is
  answered there. On Android the same answer is given from the notification or the
  conversation, and the Fil stays the home screen, as on phones on the web.
- **Recent pairs**: on wide windows, a new conversation offers the last agents and
  projects used together; phones on the web keep their agent and project buttons. The home page replaces them with starting ideas when nothing needs the person.
  Android lists them under « Récents ». Both propose the shown project first, see *Shown project on the web*.
- **All balanced**: the home page says when nothing needs the person, as the Fil does
  on Android.
- **Conversation panel**: Overview, Files and Messages, like the right drawer of the
  mobile rework. A file opens beside the conversation when the window is wide enough;
  Android keeps its full-screen viewer.
- **Questions** take the composer's place on wide windows, one question at a time, and
  a number key picks a choice. Android and phones on the web keep their sheet.
- **Search** gives the typed words to an agent with `Ctrl` or `⌘` and `Enter`.
- `G` then `F`, `A`, `R`, `P` or `S` opens the Fil, Agents, Rules, Space and Settings.

## Mobile rework, first step: shared base and Fil (2026-12-23)

Android changes its presentation without any new data or operation: both MCP
tools and the web keep their contracts. These differences are specific to the
phone.

- **Bottom bar**: it takes the composer's material and leads to **Fil**,
  **Agents**, **Règles** and **Espace**. Above them, a « Confier une tâche à… »
  field opens a new conversation: it grows into the composer where it stands and
  the keyboard opens at once. It folds away while the page scrolls down. An
  agent's page has the same field for that agent, hidden while it holds unsaved
  changes. A page opened from a tab stays in that tab, and tapping the open tab
  goes back one page. A link to one of these pages, such as **Règles** in a
  conversation's drawer, selects its tab: Back then follows that tab and ends on
  the Fil. The web has a rail, see above.
- **Agents** takes the Fil's header, shown project and scrolling. It reads its list
  again each time it opens, as it has no refresh button. **Au travail** lists the
  agents with a running or queued conversation, or one waiting for an answer;
  **Disponibles** the others, including those waiting for a quota, an account or a
  later time. Each row gives the description, the coding agent and one state taken
  from all the agent's conversations, with a button that starts a conversation. The
  shown project only chooses which agents are listed. The summary of its access is
  on its page, which only an owner opens; the web keeps it in its list.
- **Agent page**: three tabs. **Activité** holds the agent's current conversations,
  the rules that use it with their switch, and its recent conversations.
  **Accès** holds what it can use, its elevated rights and who may use it.
  **Réglages** holds its identity, engine and execution. Each section still opens as
  its own page, and one draft still covers all of them. A new agent starts on
  **Réglages**, without **Activité**. The web has the same tabs, see above.
- **Règles** takes the same header; its middle shows which rules are listed: all of
  them, the account's own, or those of the agent or instance the page was opened
  for. There is no project filter: the page of a project lists the rules that start work in it.
  **Semaine** lists the coming days, then the event rules; **Toutes** lists every
  rule by state. Rules stopped by anything but their switch come first on both, and
  other stopped rules are on **Toutes**, or on **Semaine** when no rule is active.
  Rules are found from the global search instead of a field of their own.
- **Rule page**: a sentence says when the rule runs and as which agent, above its
  history; its code and its versions open as pages of their own. On a phone it takes
  the whole page, and Back returns to the same list. From 840 dp it stays beside the
  list. The history is per rule, as on the web.
- **New rule**: **Programmer un agent** is a page with once, daily, weekly and cron
  choices, and it previews the next dates as the schedule changes. **Écrire une
  règle** opens the JavaScript editor. The web keeps its cron field and its dialog.
- **Espace** gathers what agents work with: projects, skills and, for an owner,
  connections and machines, each row with its state or count. An owner first sees what needs them there, such as an account an agent waits
  for, then the remaining quotas. Rows whose data cannot be read say so. The web keeps
  these pages in the Space column beside its icon rail.
- **Projects**: the list gives each project's repository, branch and what its
  conversations are doing. A project has a page with its conversations, the agents
  that may work in it, its repository and its skills, and starts a conversation in it.
  The web has the same page, see *A page for each project*. Neither platform lists
  files on it.
- **Connexions** gathers on one owner page the coding-agent accounts, plugins (« Services »)
  and MCP servers. The web's Connections page does too, with the plugin catalogue and the
  MCP servers in two more tabs. What waits for
  the owner comes first with its action, whatever its kind: an account to sign in or
  resume, a plugin to review or with access requests, a server to fix. Chips narrow
  the page to one kind, and « + » then adds that kind. One search covers all three.
  An account opens as a page with its remaining usage, its settings and what runs on
  it. The **Plugins** and **MCP** links of the rest of the app open this page on
  their kind.
- **Skills**: rows by scope, the ones to fix first, and « + » to write or import one.
  A skill opens on its rendered instructions; its files and, for an owner, the agents
  that receive it are in two other tabs. Unsaved edits keep a bar with **Enregistrer** on
  screen. The web shows the same page beside its list and edits in a dialog.
- **Machines** is the web's page of the same name. See *Node health and fleet summary*.
- **Réglages** opens from **Espace** and the **Connexion** sheet, for members too.
  It holds the account, the installation, this device and, for an owner, one page
  each for coding agents, storage, web address, server, assistants and tokens, and
  the audit log. The theme is chosen in place. Its search also finds pages of
  **Espace**. Storage used and people of the installation are not shown.
- **Fil header**: the account and connection state on the left, the shown project
  in the middle, search on the right. The account opens the **Connexion** sheet,
  which leads to **Compte Cairn**. The Fil scrolls underneath, blurred.
- **Shown project**: it filters the Fil and becomes the project proposed for new
  conversations, with the default agent or, when it may not use that project, the
  first one that may. The dock badge still counts every project. The web has the same choice
  under the title of its Fil, see *Shown project on the web*.
- **Sections**: **À traiter**, **À lire**, **En cours**, **Prévues** and
  **Récentes**, in the same order and with the same rules as the web, which keeps
  its English labels. One chip per present section shows that section alone.
- **Rows**: the expected action is a button (**Répondre**, **Reconnecter** or
  **Voir**), and an unread result shows its first two lines. A long press opens
  the preview and every action: mark as read, postpone, delete.
- **New conversation**: the agent and project are chosen from the composer,
  without leaving the text. As on the web, each has its own choice, which closes
  once made. A model, reasoning level or speed already chosen is dropped when the
  new agent uses another coding agent, unless the coding agent was chosen too, or
  the choice came from a catalog that was not the agent's own, or that was shown while
  the agent was not read. Without
  such a choice, a message sent or edited before the agent is read leaves its coding
  agent to the server, unless the edited message already named one. A choice also keeps
  its coding agent when the conversation, or its agent, moves to another one after it.
  Recent agent and project pairs, and unsent first
  messages, are picked up with one tap. A new conversation resumes the unsent
  message last meant for the same agent and project; the others stay listed. They
  last until the app is closed or shows another installation. The previous page
  stays visible, blurred, until the phone is turned (Android 12 and later).
  If Android cannot capture the page or the bitmap has been recycled, the
  conversation opens with its plain background.
- **Conversation**: the conversations button carries the number of items to read;
  the agent's avatar opens the panel and moves while the agent works.

`fil_filtered` (chosen section or `all`) exists only on Android, like the chips it
measures. `fil_project_filtered` (boolean `filtered`) is the same on both. They contain
no title, name or identifier.

## Editing an agent’s identity

On the web, the active field stays visible above the save bar when the portrait
help appears after loading. Android already displays the connection help as soon
as the native editor opens.

## Patchright browser and persistent profiles

In the agent settings (Special powers section / « Pouvoirs spéciaux »), the owner
can enable or remove the managed Patchright browser (`access.browser`). Enabling
it goes through the elevated powers review screen; Android also shows a badge in the
overview. On both web and Android, the same section shows the status of
the agent’s encrypted persistent profile (presence, archive size, whether it is
currently in use) and lets the owner delete it after confirmation when no active
conversation is using it. Deletion emits `agent_browser_profile_deleted` with
only the `had_profile` boolean, without any identifier or browsing data. Both
interfaces describe the browser as letting the agent attempt to solve CAPTCHA
challenges itself with its tools.

The public MCP and `cairn_installation` expose the same operations
(`get_agent_browser_profile`, `delete_agent_browser_profile`, and the
`access.browser` field on `get_agent` / `replace_agent` / `save_agent`) with the
same access controls: an agent granted `cairn_installation` can read and remove
`access.browser` or delete an inactive profile, but can never grant
`access.browser` or widen permissions.

## Pending sent messages

In the thread, both apps display a neutral dashed bubble, a clock icon, and
“Pending” on web or « En attente » on Android. A specific wait (agent, account)
keeps its label. On delivery, the bubble regains its color over 240 ms, the
dashes fade out, and a double check mark appears. If animations are disabled,
the clock stays still and delivery is immediate. For an attachment-only message,
the indicators appear beside the timestamp without framing the file. The
next-turn queue and the delivery states exposed to tools remain unchanged.

## Disk space wait

On web and Android, the conversation title indicates when disk space is being
checked or awaited. Tapping the chevron or the status expands a line beneath the
title showing the machine and the missing amount in GB, or noting that the
calculation is in progress. Tapping the title keeps the conversation menu. Both
the conversation stream and the detail read through both tools expose the same
optional `execution.diskWait` state. The `conversation_disk_wait_opened` event
sends neither the machine nor the amount.

## Compact model picker

In chat and in agent settings, assistant tabs precede a scrollable list. Search
filters models by name, identifier, and connected assistant. It loads the other
catalogs after checking connections. Each result specifies its assistant. The
active model’s settings stay below the list while filtering. Web uses segmented
buttons and Android keeps the native reasoning slider and speed buttons in the
bottom sheet. Both mirror the speeds from the Codex catalog, including Ultra
Fast when available, and flag account-related limits. Both tools already have
the catalogs and the same choices via `list_models`. Search is local. The
`model_picker_opened` event reports only the assistant and the opening context.

## Ember visual identity

Both apps display Cairn’s three sculpted stones. Android uses an adaptive icon
and keeps native text beside the symbol. In the header, the logo background
follows Cairn’s theme even if the system uses the other theme. It transitions
from paper to midnight blue with a subtle halo. On Android, startup and the
adaptive icon follow the phone’s theme. On the web, the tab icon follows
Cairn’s theme. Installed PWA icons stay on a paper background.

The web uses vector lettering. Small notification icons and the monochrome
Android launcher icon reuse the three-stone silhouette.

## Live responses

In both readers, headings pace the reply and table columns keep their width as
new rows arrive. Text appended to a paragraph fades in without replaying the
animation on text already read, including when a link or emphasis closes around
words already displayed. Web respects the reduced-motion preference and Android
follows the system animation setting. Loaded history displays immediately.

Tables in replies keep their headers and first column sticky while scrolling,
with a gradient fade at the edges when more columns remain. A first column that
would take 60% or more of the visible width scrolls with the others on both
platforms. When it stays sticky, web separates it with a shadow and Android with
a gradient that starts after it. A table being written appears with its header
and first complete row: its pipe characters are never shown as a paragraph.
Subsequent rows appear once complete, never half-filled. This holdback applies
to top-level tables starting with `|`, the form produced by agents; a quoted
table or one without a leading pipe displays as it arrives, as before. A
standalone block marker at the end of the stream (`-`, `#`, `=`, `>`, or a
number before its period) waits for the rest of its line, and bracketed text
appears only once it is known whether it is a link, including inside bold text
or a nested list. Open emphases (`*`, `_`, `**`, `__`, `***`, `~~`) are
provisionally closed in reverse opening order, including around inline code; an
escaped character leaves the line as written. A word starting with `_` or `*` at
the end of the stream (`_config.yml`) therefore renders in italics until the end
of its line. An image waits for its full address, an empty checkbox waits for
its text, and a code fence split across two chunks does not add a line to the
code. As in Markdown, emphasis or a link also opens after Unicode punctuation,
an emoji, or Chinese, Japanese, or Korean text, and a bare URL remains an
autolink. After other ASCII punctuation, only a pair (`**GET**/**POST**`)
before a letter or digit opens, never after a closing parenthesis or bracket: a
calculation, path, or regular expression (`(a+b)**2`, `src/*.ts`, `a.*b`) stays
literal while streaming. A spaced horizontal rule (`* * *`) and a link reference
definition (`[1]:`) wait for the rest of their content, and an image waits for
its closing syntax even if its text contains a link. Only the last line is
provisional: emphasis or a link spanning a single line break, a link label that
itself contains brackets, and a lone `~` (often read as “approximately”) display
as they arrive until closed. Cells preserve bold, italic, code, and
strikethrough; a `<br>` breaks the line there and stays a line break in CSV,
copied HTML, and `read_chat_content`. Initial widths account for headers and the
first row, just as after reloading. On a narrow screen, a column boundary falls
on the right edge. Users can highlight a row (also on hover on the web), select
cell text and ask a side question, expand the table in portrait or landscape,
and copy the current data. Copying provides plain-text CSV and an HTML table
that spreadsheets paste into cells. In the expanded table, links follow the same
handling as in the reply. The public MCP and `cairn_installation` accept the
same table index in `read_chat_content` with read access. Copying protects
fields that could be interpreted as formulas; signed numbers and a standalone
hyphen remain values.

The thread scrolls behind the three floating controls of the transparent header.
The title opens its full preview with the project and the link to the
conversation that delegated the task. An arrow flags delegated tasks.

On Android and mobile web, the left button opens search and the conversation
list. On mobile web, the drawer also gives access to the Fil, rules, and
settings. On Android, it is the Fil itself: the same sections, state filters,
project choice (shared with the Fil) and row actions, except that a swipe closes
the list instead of deleting a conversation: a long press still offers to. The
open conversation is
marked « Vous êtes ici » and the four tabs at the bottom. Its sections always
open unfolded, and it does not change the folding saved for the Fil. The right
button opens the conversation panel. On mobile web, a swipe from the
corresponding edge also opens each of these drawers.

On Android, the right edge remains completely available for the Back gesture.
In the thread, a right swipe opens the conversations from almost wherever it starts.
The
drawer follows the finger and stays open if the finger is at least 58 dp to the
right of the starting point on release. Only the middle of the left edge is
reserved for this gesture. Beyond the first 32 dp, tables and other
horizontally scrollable elements take priority, and a running interactive page
keeps its own drags. A mouse drag selects text and never opens them. A horizontal
gesture never switches conversations. Explicitly selecting a row
opens the corresponding thread.

The panel brings together the project, title, status, shortcuts, and reading
tools. Side questions keep their full-screen view on mobile. On large web
screens, the panel stays beside the thread from 520 px high and above 1,200 px
wide. It floats in the right margin without shifting the scrollbar. Messages and
the composer stay centered as long as space allows. On web above 640 px, the
left button hides or re-shows the Fil navigation bar. Android uses modal
drawers that float over the dimmed conversation, also blurred from Android 12.
On web, the panel has three tabs: Overview (thread actions, context, delegated
work and execution), Files and Messages. On Android, the same three are
« Résumé » (shortcuts, context, delegated work, execution and conversation
settings), « Fichiers » and « Messages ». Both clients remove
the conversation full-screen mode. File previews remain unchanged. Permissions
remain those of each action.

Both clients show the project and active subagents. Both list every
artifact in the files tab: web adds access to the gallery; Android filters them by
kind, followed by the files sent in the loaded messages. On phones, both clients group
subagents only if the tabs give access to the whole team. Delegated tasks and
separate teams keep individual entries. The owner can open node settings from
the panel and request a move if a destination is available. On the web,
execution settings replace the panel content and the context gauge opens
detailed measurements. Android keeps native sheets for these details. The
messages view groups requests by day, newest first. Filtering searches the text
or timestamp of loaded messages. Web loads more on request. Android loads older
messages as the end of the list comes near, and on request during a search, after
a failure or after five pages without a message. Both
can jump back to the bottom of the thread. For a recognized GitHub origin, the GitHub link opens the remote
repository. The agent’s local changes remain in its workspace.

Both clients emit `conversation_title_opened`, `conversation_drawer_opened`,
`conversation_panel_opened`, `conversation_prompt_selected`, and
`project_repository_opened` without content. Contracts remain unchanged. The
public MCP and `cairn_installation` already expose the `read_chat_timeline`
cards, published files, project, `get_conversation_placement`,
`configure_conversation_placement`, and `move_to_node` according to permissions.

After scrolling up in the thread, the arrow shows the count of new non-empty
lines in replies, independent of visual line wrapping. The revision stream of
the same tool provides the text and position of additions.

The reader smooths small jumps and hides unfinished Markdown delimiters at the
end of a reply. At the end of the stream it re-reads the original text. On the
web, the conversation scrolls beneath the translucent composer, blurred and
faded toward the bottom. On Android 12 and later, the bottom of the idle thread
scrolls beneath the capsule with a blur. Earlier versions keep an opaque
background. Message actions remain reachable by touch. Step changes crossfade.

A short HTTP or HTTPS link with a simple label, standing alone in its paragraph,
appears as a pill once the paragraph is followed by other content or the reply
ends: while streaming, the last paragraph stays a plain link. Inline links
inside sentences and Cairn files keep their presentation. When scrolled up in
the thread, a dot on the return arrow signals that the reply is still
continuing.

Top-level fenced code blocks display the language name and let users copy the
rendered code without delimiters. Web uses highlight.js, and Android applies
lightweight highlighting to selectable monospace text using the rules editor’s
native lexer, adapted for comments and strings of the declared language (`#` in
Python or shell, `--` in SQL). The arrival fade starts from the text’s own
color (link, quote, code). Diagrams and structured data previews keep their
dedicated controls. As with copying a message, the clipboard is local.
Authorized agents retrieve the reply’s Markdown with `read_chat_timeline` and,
on truncation, `read_chat_content` in both the public MCP and
`cairn_installation`. Permissions remain unchanged.

## Compact wait

On web and Android, grouped waits show the number of received results, the last
awaited task or an error, and the deadline. Tapping the summary opens the list,
reason, and command details. The pause button stays independent. An unavailable
job name is replaced by a short identifier.

GitHub links open the tracked PR or Actions run in a new tab on the web and in
the chosen app on Android. For a workflow, an associated PR appears if GitHub
reports a single one in the repository. Both MCP tools read the same labels,
identifiers, and authorized repositories from `get_chat`
(`chat.execution.wakeup`), with no new authorization.

## Conversation file viewer

An image, video, audio recording, PDF, HTML page, table, Markdown document,
code, or downloadable file opens in the center of the screen. The grid helps
find a file, and the bottom strip switches files without returning to the
conversation. Android’s viewer grid follows the starting panel’s selection and
order. Web groups latest versions and keeps the version picker inside the
viewer.

On an image, pinching or double-tapping zooms in on the targeted area. One
finger then pans the image. At initial scale, a horizontal swipe switches files
and a swipe down closes the viewer. A tap hides or restores the controls. Web
also supports the scroll wheel, arrow keys, `+` and `−`, and `0` to fit.
Android uses the same zoom gestures for PDF pages. Web keeps PDF.js’s zoom
controls.

Published HTML pages execute with their scripts. Web isolates them on the
`CAIRN_BEACON_USERCONTENT_ORIGIN` domain (see
[HTML pages](../../../docs/DELIVERABLES.md#html-pages)); without that setting,
it displays them without scripts or network access. Android does not need that
domain: the WebView serves the page itself with the web loader’s content
security policy as a header (opaque origin, HTTPS resources, no frames loading
another address, and no form submissions), with no JavaScript bridge, cookies,
storage, files, or main-page navigation; reloading serves it again, including
anchors, except after an address change via `history.pushState` (as on web). A
link to another address does nothing on Android, whereas web opens it inside the
page frame. Android executes these pages even without the Beacon setting, in the
deliverables viewer for the open page or inside a reply after explicit
activation. Switching conversations stops execution in the message. HTML
attachments remain script-free. SVG images remain script- and network-free on
both platforms. On Android, if the renderer process is killed, the viewer offers
a retry and keeps the source and save action accessible. Both viewers display
published HTML pages up to 25 MiB and Markdown up to 2 MiB. Beyond that, web
offers download and Android keeps an excerpt. For other code, web keeps its
512 KiB limit and Android its excerpt of 1,048,576 UTF-16 code units. The HTML
source view on web displays at most 524,288 UTF-16 code units and allows copying
the full original text. Android reads the page directly from the cache and
limits the source excerpt to 1,048,576 UTF-16 code units. If the source is
truncated or exceeds 320,000 UTF-16 code units, Android offers to save the file
to avoid exceeding clipboard limits. The same 320,000 UTF-16 code unit limit
applies to « Copier tout le texte » (“Copy all text”) in Markdown. Passage
selection remains available for longer texts.

These interactions are local. The public MCP and `cairn_installation` already
expose versions and bytes via `list_chat_artifacts` and `read_chat_artifact`.
Sharing and deletion keep their permissions.

## Conversation fork

Under each message, **Copy message** (Android: **Copier le message**) copies the
text and **Fork from this message** (Android: **Forker à partir de ce message**)
preselects the cut point. Android shows actions permanently, matching touch web.
On Android, the 16 dp icons each occupy 32 × 32 dp and Compose expands the touch
target around each button. With a mouse and keyboard, actions appear on hover or
focus. Local copying uses the same text as MCP timeline reads.

In options, **Forker** on Android and **Fork conversation** on web open a native
picker of loaded messages. The default selection includes the latest available
exchange. Both clients open the independent copy and use the same operation and
permissions as in [ADR-0098](../../../docs/adr/0098-conversation-forks.md).

## Live sessions

The owner opens sessions from the conversation options on both platforms. Beacon
manages sessions for connected installations. Both interfaces distinguish the
private browser hosted by Beacon from the test browser on the node. They show
when Live is unavailable on Beacon. Listing, opening, stopping, temporary
sharing of a web preview, and revoking are available in both apps. Web opens a
tab and Android opens the system browser to keep isolated origins. Gestures and
takeover happen in this shared viewer. Android offers APK installation from the
file’s options with system confirmation. Web offers its download. The Preview
variant updates from the conversation’s APKs and does not show updates reserved
for the stable version. Tests in `tests/e2e/deliverables.spec.ts` and
`ArtifactPreviewDeviceTest` cover opening, sharing, revoking, and stopping with
a simulated relay. The Android test also intercepts the install request to
verify the file type and the read grant given to the installer. See
[Cairn Live](../../../docs/LIVE.md).

## Media in agent replies (2026-12-12)

Both apps resolve `![description](artifact:<id>)` among the conversation’s
versions on the active installation. Clicking opens the file. A deleted or
unknown version stays flagged as unavailable. Previews reserve their space from
the first render using known dimensions, or 16:9 by default. An animated
indicator fades into the media or an error message with access to the file. Web
adds a shimmer and slight zoom, disabled when reduced motion is requested. The
video action sits inside the frame, at top right or beneath the error message.
It disappears during playback on web. On Android, the entire thumbnail remains
tappable. Web also plays videos inline and replaces failed external images with
links. Android shows the available video thumbnail and opens the native player
on tap. To limit downloads, Android shows a button if an image without a
thumbnail exceeds 10 MiB or uses the SVG format. Published HTML pages of 512 KiB
or less appear in the message with a script- and network-free preview. The play
button on the blurred background launches the page. A ripple reveals the content
from the center unless animations are disabled. Before Android 12, a scrim dims
the background. The stop button restores the preview. The file viewer remains
accessible both during playback and at rest. On web, this control depends on
the configured content domain. A link opens the full file, even beyond this
limit. External images remain links on Android. Inside a table, Android keeps
descriptions in the cells and displays previews immediately below, in reading
order.

## Deleting artifacts (2026-12-12)

The owner can delete one or more files or clear the conversation’s artifacts.
The confirmation specifies that all versions and public links disappear. On web,
**Select files** and **Clear artifacts** are in the gallery, with a trash button
in the viewer. On Android, **Sélectionner** then **Supprimer** removes one or
more files in the grid. **Vider les artifacts** is offered only when every file
is shown, without a search or a kind filter. Old links in messages flag unavailability on both platforms. The
conversation and its attachments remain accessible.

## Conversations without a run log (2026-12-11)

The run log (`RunsScreen`, `/runs`, `/run/{id}`) and the “Clean up worktree” / « Nettoyer le worktree » action (`cleanupRun`, `workspaceCleanedAt`) are removed from web and Android: runs are now an integral part of conversations (`Chat.execution`, `ChatEvent`, `/api/chats/{chatId}/artifacts/{id}`, `POST /api/chats/{chatId}/activity` with `ReadChatActivityInput` / `ChatActivityPage`, and local cache format 5 on Android). The “Run log” / « Journal des exécutions » entries disappear from **Settings** / **Réglages** and settings search, as do “View run” / « Voir l’exécution » from a conversation’s menu. Execution technical details (account used, duration and timestamps, access/isolation/time-limit mode, starting commits, pinned skills, usage, workspace path, conversation and session IDs) move into the conversation details: web opens them in a dedicated sheet (**Technical details**), while Android presents them natively in a collapsible **Détails techniques** section inside **Détails de la conversation**. Active accounts (**Connections** / **Connexions**) and exclusive reservations (**Machines** on both) open the corresponding conversation directly (`activeChatIds`, `ownerChatId`, `pausedChatIds`), and wait cards keep only `task_finished` (without `run_finished`). The public MCP and `cairn_installation` expose the matching conversation-centered operations with the same authorization checks.

## Incompatible native supervisor (2026-12-11)

In **Machines**, the card of each app directly indicates that the
supervisor cannot install the proposed version. The instruction is in English on
web and in French on Android. Re-run the installation command shown by the
manager, then restart `cairn-native-node` when the node is idle. An offline
machine keeps this diagnostic in its details.

## Summarized activity and read-ahead opening (2026-12-10)

Conversations receive tool calls as summaries: a command keeps its
command line, status, exit code and last line of output; a file change its paths and
the lines it adds and removes; a tool call its name and outcome. Both apps render a collapsed step from the summary
alone. Opening a step reads its whole event through the chunked event-content read
and shows the output, diff, arguments or result, after a short loading state, with
**Réessayer** when the read fails. Details read once are kept for the open
conversation. While an opened call still runs, its details are read again as newer
snapshots arrive (at most every 500 ms, letting a read under way finish); the web shows a collapsed call's last output line and size; Android shows them once the step opens, its working indicator naming the running step. A call's start time is its first snapshot (`started_at`), which a summary
may have replaced.

A subagent's steps are no longer part of the conversation history: the history
carries its latest step, which names what it does, and its latest message. Its
steps load when its activity opens (web panel, Android sheet), from
`POST /api/chats/{chatId}/activity` with the subagent's item IDs, and follow it every 2 seconds while
it works, every 10 seconds after a failed read, which shows under the steps already read. Nested subagents appear among these steps and open the same way. Before
its steps load, the engine's tool-use count stands for their number. A step of a
subagent outside the loaded history stays out of the agent's own timeline; an
orphaned subagent message remains readable.

Older pages and the opening window fold each run of at least three finished calls
of an ended turn into one row: **N actions** with what they did
(« 3 commandes · 1 modification de fichier »), counting as one row of its activity
group. Opening it reads the calls and puts them in its place; they are saved with
the conversation like a loaded page. Expanded and collapsed details stay
unrendered until opened on both platforms (Android lists lazily; the web skips
off-screen layout).

Conversations open on a copy read ahead from `GET /api/chats/{id}/opening` when
they have no saved copy: the stream then resumes from its cursor. A saved copy,
even an outdated one, is kept with its loaded pages and reading position. The web reads ahead when the pointer or the focus rests on a Fil row for 150 ms;
moving through the Fil reads nothing ahead. Android has no hover: it reads ahead as a finger lands on a Fil or
conversation-list row. Neighboring conversations stay closed. Reads ahead run one at a
time, a later press abandons an earlier one, and none run offline. Saved copies
from before summarized activity are dropped: the web moves to `cairn-history-v5`,
Android to its snapshot format 4 (then 5 once runs merged into conversations).

## Android system integration (2026-12-24)

Both apps announce the end of a turn (finished, stopped on an error, blocked) to
the last person who wrote in the conversation, unless they read it, stopped it or
wrote again. The rule lives on the server; see [Notifications](../../../docs/chats.md#notifications).
The web notification keeps generic text, since the browser shows what the push
carries. Android reads the conversation itself and shows its content once unlocked.

The rest has no web counterpart, for want of the platform: answering from the
notification, following a working agent in an ongoing notification, receiving
shared text and files, launcher shortcuts and the home screen widget. They use the
same HTTP commands as the screens and add no server capability, so the public MCP
and `cairn_installation` are unchanged.

`conversation_question_answered` carries `source` (`conversation`,
`notification` or, on the web, `home`). Android also emits `conversation_follow_started` and
`quick_entry_opened` with `source` (`widget`, `shortcut` or `share`) and, for a
share, `has_files`. None carries text, names or identifiers.

## Native settings (2026-12-10)

Android has a dedicated settings search, a native notification switch beside the full
**Notifications** screen, and separate pages instead of one long « Paramètres et
accès » screen. The mobile rework above describes where they are now. Role
restrictions (owner vs member) stay aligned with web, the public MCP, and
`cairn_installation`; web keeps its settings column and dedicated pages.

## Runs without triggers or recovery points (2026-12-07)

Every run is a conversation turn, so neither app shows a trigger: the web run
history drops its Trigger column and run details their “Triggered by” fact;
Android drops « Déclenchement ». Recovery points no longer restore runs, so
neither app shows a resumed-from notice in the execution panel, and the offer to
start a fresh agent session after a restoration is gone from both apps, from the
public MCP and from `cairn_installation` (`restart_chat_session`). Worktree
cleanup depends only on the run's managed workspaces in both apps.

## Composer drafts without links (2026-12-07)

The web keeps composer drafts only in account-scoped browser storage and moves
them between the central Beacon and installation subdomains through the opaque
transfer mailbox. It no longer reads draft text from a link (`?draft=`) or
carries it through sign-in. Fil section folding is stored per section. Android
keeps its native draft storage and never accepted draft text in links; public MCP
and `cairn_installation` are unchanged.

## Navigation, Fil, and Settings (2026-11-29)

The Fil lists active conversations in collapsible sections: **À traiter**,
**À lire**, **En cours**, **Prévues**, and **Récentes** (Android labels). Empty
sections are hidden. **Récentes** is collapsed by default, and Android remembers
each section’s state on the device. The web Fil header offers a global
action to mark everything as read; on Android, **À traiter** offers its own when
it holds unread items. The **À lire** section offers a dedicated action for finished results, reusing the
account’s read marks. A delegated conversation stays beneath the conversation
that launched it when both appear in the same section. Screen readers announce
the requester on nested rows on both platforms. Fil search also finds
conversations inside collapsed sections. On mobile, switching conversations
happens by selecting a row in the Fil or the left drawer. On web, the focused
Fil row remains visible when the window shrinks vertically or when **Back to
Cairn** is activated with the keyboard. With a pointer, returning preserves the
scroll position. The open button announces the conversation’s status, including
any account that needs reconnecting, and the preview text when shown. The
preview appears above or below the row on web. On Android, a long press opens
its sheet.

(Android now splits this page in two, see the mobile rework above.) **Atelier**
becomes **Réglages** (**Settings**), with the groups **Espace de
travail**, **Activité**, and **Installation et compte**. Existing destinations
remain accessible according to the installation role. On mobile web, opening a
settings section scrolls back to the top and places focus on the back button
when the origin link disappears. Going back with the keyboard from a compact
section of the agent or MCP editor returns focus to that section in the list. On
web, the **E** shortcut acts on the focused Fil row or on the open conversation
when focus is inside its content. Clicking in the sidebar outside any row leaves
the conversation for that shortcut. Fil updates keep the focused row on screen.
On web, if an open menu’s button scrolls out of view, the menu closes and focus
returns to a visible Fil control. When an agent or MCP editor preview becomes
compact, its heading takes focus if the focused control disappears. Reactivating
a destination with the keyboard in the sidebar places focus inside the page, on
the active tab for **Connections**. The machine list shows usage and agent
columns when list width permits. Android presents these actions and data in its
native screens. On mobile web, **Back to settings** from Beacon returns focus to
**Account** after returning to the installation domain. Returning from account
settings on Beacon preserves the conversation and transfers its drafts across
origins. When session storage is full, browser history preserves the return
destination after reload. If a member’s permissions arrive on return from
Beacon, their text and **Plan first** choice follow the authorized agent whose
field is free. Android settings remain inside the app. On web, closing a rule’s
compact sheet returns focus to its row, to the first visible rule, or to the
list heading if empty. On Android, Fil statuses and **Réglages** summaries use
native theme text colors with at least 4.5:1 contrast in both light and dark
themes. On web, the **Connection** sheet stays open when the viewport width
changes and returns focus to the visible control. Canceling a new conversation
started from the palette returns focus to the field being edited.

Web has an icon rail with, beside it, the column of the current place: the Fil, the
agents, the rules, the Space or the settings. It has no permanent top bar (one still appears as
a fallback when an installation update is required or on a protocol error). In recovery mode, web
restricts this navigation to settings sections and Android shows its recovery
screen. Android keeps its dock on phones and its rail on large screens. Its main
destinations render without a top bar, and settings open on their own screen.
On both platforms, a running or queued conversation waiting on an account stays
in **À traiter** even if its message queue is paused. On a row flagging an
account to reconnect in **À traiter**, Android opens **Connexions** for the
owner and the conversation for a member, whereas web opens the conversation in
both cases.

## Conversation search and organization

Web opens a dialog from the Fil. Android uses the header’s search screen.
Both show local title matches immediately and fetch passages by project,
agent, personal group and source. Quoted phrases match consecutive words
with whitespace folded. Matching ignores case and preserves accents.
Opening an occurrence rechecks the exact revision and highlights its text in
a separate reader. Previous and next move between results, including multiple
matches in one reply. New activity leaves the reading position stable.
Only an explicit read or joining the latest conversation acknowledges activity.

With an empty query, use the same screen to organize conversations across
projects. Both clients support creating, renaming and deleting personal groups,
changing multiple memberships, filtering the queue by attention, unread or
snoozed state, and ordering it by priority, date or title. Membership edits keep
the current filters. On Android, a pending membership edit also leaves a newer
selection or an open passage intact. Both clients lock the group editor while
saving and keep the draft available for retry on failure. Android uses native
selection controls and the date and time pickers. After marking a single
conversation read, snoozing it or lifting its snooze, the next row is selected.
A snooze can end at new activity, when human attention is needed, or when an
existing quota wait ends. A deadline still applies in every case. Deleting a
group keeps its conversations.

## Schedules and Fil (ADR-0094)

Web and Android open **Programmer un agent** (“Schedule an agent”) from Rules.
The form picks the agent, project, brief, and either a five-field cron or a
single date with an IANA time zone. Android uses native date and time pickers and
writes the cron of daily and weekly schedules itself.
Both editors preview the next occurrences of a cron in its time zone; Android does
so without a button. The
detail and the agenda show the next run saved by the server; wide web windows show it
in the week calendar, and what the rule waits for in the list. The form creates a Clock
rule with an overlap condition that the full editor can modify. **Lancer
maintenant** (“Run now”) appears when allowed by the server and opens the
rule’s history. On both platforms, this history opens conversations started by
the rule and those from older mission runs.

The Fil shows the origin of scheduled conversations, blocked outcomes, and
questions. **Reporter jusqu’à** (“Snooze until”), **Rétablir** (“Restore”), and
**Marquer comme lu** (“Mark as read”) apply to the signed-in account. At the
deadline, the reminder rises back into the Fil, including for a paused or
delegated conversation. **Marquer comme lu** on a snoozed row uses the
displayed deadline. Automatic reading when opening the conversation preserves
an upcoming reminder. Mission screens have been removed. The log lets users
inspect a run and open its conversation.

On web and Android, a conversation waiting for automatic resumption—such as a
background job finishing—stays in **Waiting** / **Prévues** without counting in **À lire**
solely because the turn that scheduled the wait succeeded. Questions, failures,
blocked outcomes, and reminders remain visible under their usual rules. The
server applies the same calculation to lists exposed by both MCP interfaces.

Both interfaces use the same operations as the public MCP and
`cairn_installation` to create and trigger a Clock rule. The public MCP
snoozes and marks a conversation read for the account that authorized its
access. These personal actions require an account delegation in
`cairn_installation`.

## Stop during native cleanup (ADR-0087)

During a completed turn's deferred cleanup, web and Android keep Stop available
in the chat composer and run view through the existing authorized actions.
Android also presents its native confirmation from the conversation panel.
Both apps use the retiring attempt's state while a different destination
backend is selected.
Stop pauses the conversation and retains messages written after the turn ended.
Public MCP and `cairn_installation` use the same stop and cancellation actions.

## MCP list, connection page and paste-anything add (2026-11-28)

Web (`Mcps.vue`, `McpPage.vue`, `McpAddDialog.vue`) and Android (`McpsScreen.kt`,
`McpPage.kt`, `McpAddSheet.kt`) share the MCP redesign. The list puts connections that need
someone first (“Needs you”, « À voir ») with the reason and the action that fixes it (sign in, replace the
token, choose a sign-in, retry or test), then the ready ones with their enabled tools, the agents that reach them,
then those turned off; a search narrows it. The web also shows the health and last check of
ready connections in the list and offers All / Needs you / Connected / Off filters; Android
lists them on **Connexions** beside the other kinds, without these filters, and tells the health
and last check on the connection's page. Each connection opens on its own page: header with health, last check,
Test, availability switch and a menu (sign in again, disabled while edits are unsaved so the
saved client and scopes are not used by mistake, remove credentials, delete), an overview
(status banner and its action, enabled tools and agents tiles, endpoint with copy, sign-in and
agents summaries) and the Server, Sign-in, Tools, Agents and Network sections. Tools carry an
explicit policy (every tool including new ones, or only those picked: at most 500, starting from
every tool only when the catalogue has 500 or fewer, with a note and a refused save beyond), a search, enabled/off and
effect filters, effect badges from MCP annotations and family groups with group toggles. Agents
lists who reaches the connection and how many tools (only tools the server still lists count), with a link to each agent's MCP section;
the main agent is shown as always having access. Edits stay in one draft saved with the
connection's revision from an unsaved-changes bar, with the same validation. The draft keeps the
version it started from: a refresh replaces it only while nothing is edited, and saving sends that
version's revision, so a change made elsewhere meanwhile is refused (409) instead of reverted; a
late refresh carrying an older revision is ignored. Editing pauses during a save. Saves in the
same mode preserve older inactive fields that still identify the stored credentials. Tool selections compare as sets, so turning a
tool off and on again leaves nothing to save. Leaving the page with unsaved edits, back or through
a link to an agent, asks before discarding them. A saved variable removed and typed again is replaced, not deleted. Changing the endpoint's
identity (connection type, address, sign-in, OAuth client or scopes, the latter compared as the
server stores them) says, in the Server and Sign-in sections,
which saved credentials it removes and clears any token or client secret typed for the old
endpoint. Removing credentials advances the draft by one revision when it was current. Untouched
saved variables are dropped and entered replacements stay in the draft. A remote connection that
was connected, or that received a new token, is tested again after saving when its sign-in is
ready. Each automatic test is bound to the configuration just saved or added. Test and
sign-in are disabled while the editor has unsaved settings. With current managers, direct
actions also use the displayed revision. Testing a command requires an explicit test or add action.
An explicit empty environment value can be saved. Android asks again for newly
typed values removed from a restored draft. Android keeps edits whose endpoint
or arguments look like credentials in memory across rotation and clears them
when the process ends.

Health follows the same rules on both platforms: OAuth connections without stored tokens
(`signedIn`) or asked to sign in again need a sign-in; a bearer connection
without a token or any other `needs-auth` connection shows
« Identifiants requis » and is fixed in the Connexion section (« Remplacer le jeton » for a
token, « Choisir la connexion » without sign-in), never by an OAuth sign-in; a plain connection
error is retried. An upstream refusal on a bearer connection also offers token settings. Unconnected OAuth
connections without a manual client ID also offer a direct shortcut to OAuth settings on both
platforms so a person can enter a provider-issued client ID if CIMD or automatic registration is
refused, and the Client ID field explains this fallback. The OAuth callback URL is
the connection's, or the installation's (`{beacon}/installations/{id}/mcps/callback`) before any
connection exists. Adding starts from
one field that accepts a URL, a command line or an `mcpServers` / `servers` / `mcp.servers`
configuration, read as strictly as `JSON.parse` (bare words are refused): URLs are probed with `POST /mcps/probe` to prefill the name and pre-select the
detected sign-in, the private-network switch appears for private server or OAuth metadata addresses and blocks
adding until allowed, and adding waits for the probe since the detected sign-in decides what is
saved, for at most 8 seconds: a slow server can then be added with the sign-in chosen, and a
late answer can update the draft until that server's creation is submitted. A URL edited or replaced before its probe is not
probed. URLs with a query or token-shaped path are tested after adding. A probe error is shown even when the server answered, and the private-network switch stays
visible while a new probe runs. A URL or command already used by a connection the list shows gets
a warning that adding it creates a
second connection. Commands get their environment rows. Typed
values stay only while the parsed command, its arguments and its pasted variables are identical
to the last valid ones: rewriting the same command or a temporary syntax error keeps them. Any
other command starts from the values or placeholders in the new paste, so a secret never reaches
a different program. Hand-added rows then keep their names and ask for their values again; one
whose name the new command assigns goes away. In the form, editing a variable that can change
which program runs (`PATH`, `PYTHONPATH`, `UV_INDEX`…) clears the other
typed values too. A row whose typed value was dropped needs one again before adding.
A required pasted variable needs a value until its assignment is removed from the command.
A URL never carries variables. Configurations become a checklist that disables servers
already added (as the list shows them), carrying headers other than `Authorization: Bearer`
(« En-têtes non pris en charge ») or configured for the legacy SSE transport (« SSE non pris en
charge », not probed). Fill in environment values and bearer tokens in the form
and replace placeholders in pasted URLs and command arguments before adding. If a pasted shell
command assigns a variable more than once, its final assignment fills one row. The editable
environment rows must have unique names, and each server needs a name. Private access is explicit: servers
are probed without it, even when they carry a token (probes never send credentials), and those on
a private address or reported private need their own
« Autoriser le réseau privé » switch before adding. A replacement URL needs its own consent,
including when editing a saved connection. A server's last answer keeps that switch in
place while it is probed again. Adding waits until every selected server's
probe has answered, for at most 8 seconds after the latest probe started (a probe started by
allowing private access blocks again), after which slow servers are added
without a detected sign-in (only a server's latest probe counts), and a server whose probe asks for a
token needs one before it is added, then is saved with it. One button adds and
signs in, adds and tests (then opens the page), or adds every chosen server. The
form says that command tests run in the installation manager’s home directory. Tests and OAuth starts use the saved revision. A retry retains its
creation ID and the probe result that informed its settings. Leaving and returning to a
single endpoint after a lost response asks the person to check the list before resubmitting.
The same applies when that endpoint moves between paste formats or gets a new import name.
On Android, if the process
dies with no reply to a create on a credential-bearing endpoint, the sheet asks the person
to check the list before submitting again. A failed sign-in start opens
the created connection's page with the error, and an import acknowledges each successful
stanza separately. The official Slack endpoint requires a registered client ID and the
app's approved user scopes on both clients. Setup errors offer the OAuth settings. The paste parser
(`McpInput.kt`) and connection rules (`McpModel.kt`) mirror `mcp-input.ts` and `mcp-tools.ts`
and are tested case for case, including the suggested names.

Platform differences: Android labels are French (« À voir », « MCP », « MCP désactivés »,
« Lecture seule » / « Écrit » / « Destructif »; the whole-catalogue and leftover tool groups are
« Outils » and « Autres »), while suggested connection names stay identical to the web's. Adding
uses a modal bottom sheet instead of a dialog, and the page uses pushed section screens with a
system back that first returns to the overview, like the agent page. On wide screens, unsaved
edits hide the navigation rail so leaving uses the discard confirmation. OAuth sign-in opens a
Custom Tab and the list or connection page polls the native sign-in until it ends instead of
redirecting the whole page. Android ends the pending sign-in and checks the latest connection list
before showing the result. If the list read fails, Android reports the error and keeps the sign-in
result for the next read. A missing-connection warning can appear right away when the connection
is absent from the cached list. A warning about another MCP stays on the detail page that received
it. After « Ajouter et se connecter » Android opens the new connection's page already waiting for
that sign-in. Both editors use one field per command argument and preserve embedded line breaks.
Both refresh agent grants when opening the MCP list or a
connection, and when opening the Agents section. « Modifier l’accès » opens the agent page directly on its « MCP & outils » section through
an optional `section` route argument. Android keeps the page's draft and the add sheet's choices (name, chosen sign-in, client
ID, scopes, private-network grants, a pasted configuration's selection and names) in saved
state, so they survive process death. Oversized pastes, drafts and serialized choices stay in
memory across rotation. Saved state never holds the tool catalogue or typed
secrets (token, client secret, variable values). Typed secrets are kept in memory only: they
survive a configuration change such as a rotation, not process death, after which they must be
typed again, and a new variable left without its value blocks saving (« À renseigner ») rather
than being saved empty. A restored import still requests a previously typed bearer token
when the server cannot be detected again. The add sheet's pasted text follows the same rule: it is kept in memory
across a configuration change, and in saved state only when a heuristic finds no credential in
it: no `Authorization` token or other header, no non-placeholder environment value or leading
`NAME=value`, no literal environment assignments in command arguments, no value after or attached to a flag whose name mentions a token, key, secret,
password, auth, API or credential or to `--header`/`-H`, no argument holding `Authorization:` or
starting with `Bearer `, no argument or URL path segment shaped like a generated key (20 or more
characters with mixed letters and digits, including JWT and Base64 punctuation), and no URL query, fragment or user info, whether
pasted or given as an argument. The app saves only parsed JSON without unsupported fields,
so raw values dropped by parsing stay in memory. Unreadable text is not kept. A secret of another shape, such as
a short positional argument, is not recognised and may be kept. Identities derived from
recognized credentials use a key held only for the life of the process. After a response is
lost, a reopened add form refreshes the connection list and offers to retry the original
request with the same creation ID, held only in memory. A receipt for an edited or deleted
connection ends the retry and refreshes the list. If the account or installation changes
during an import, outstanding entries stay with the original installation.
If memory is lost, only a marker survives
and the form asks the owner to inspect the list before continuing. The web keeps no draft
across a reload. Imported command arguments must be an array of strings on both clients.
Both clients distinguish a private MCP address from a private OAuth provider, so choosing
a bearer token for a public MCP does not require access to unused OAuth endpoints.
An imported server whose catalogue responds without credentials offers a per-row choice
to add it without OAuth sign-in when the probe also identifies OAuth. A private MCP address
still requires the user to allow private network access for that row.
Both clients inspect at most four pasted servers at a time and identify rows whose
sign-in check was unavailable.
Each row uses the current probe result when its create starts. Retries reuse their
original submitted settings. On Android the raw MCP search text stays in memory.
Without CIMD, a private automatic OAuth registration endpoint prompts for private access
or a registered client ID before an OAuth connection is added. Both the single-URL
form and individual imported server rows support that choice.
Android marks copies of a server URL or command as sensitive to hide the system clipboard preview.
The HTTP API, public MCP and `cairn_installation` provide the probe, tool annotations,
optional creation retry and revision checks, and the committed revision after removing
credentials. All three keep the existing management authorization.

## Conversation waiting states without engine vocabulary (2026-11-28)

Web and Android use a generic pending caption while a turn starts. A missing
coding-agent account or pending steer keeps its specific explanation. From the moment a
message leaves, the working indicator shows the agent thinking ("Main agent is thinking" /
"Main agent réfléchit"), timed from the send. A turn still waiting for a free slot says so
under the indicator only after 4 s ("Waiting for a free slot" / "En attente d’une place
libre"), and the conversation header no longer shows "Queued" / "En attente" for it.
Between steps the indicator says the agent is working, without repeating the last step.
Its title sits centred on the halo; a detail line (the running command, or the lasting wait)
opens under it without changing the row's height. While a reply streams the indicator
steps aside and returns
only after one quiet second. The indicator's row opens and closes its height (260 ms). A row
joining the end of an open conversation rises 10 px from 98.5 % of its size as it fades in
(420 ms, ease-out `cubic-bezier(0.16, 1, 0.3, 1)`; the web also brings it into focus from a
3 px blur). When the server confirms a saved conversation while following the end, newly
appended messages fade from 20% opacity and rise 6 px (6 dp on Android), newest first, over 200 ms
with a 30 ms stagger capped at 90 ms. Web measures visible rows after pinning the end.
Android times lazy rows from confirmation so scrolling cannot replay them. A paused
reader keeps their place. Other rows shown as the conversation opens (its first 700 ms; on Android also after a
return to the foreground), older pages, rows ahead of another row, rows
reached later by scrolling and replaced rows neither move nor fade. A sent message keeps its
row from send to delivery, its arrival continuing as it is delivered. The exclusivity
suspension notice arrives the same way when it joins the end of the conversation, and a row
joining just ahead of it still counts as the end.
A short conversation now starts at the top on both clients (a run's activity still sits at
the bottom): a new conversation's first message rises from the composer to the top (520 ms)
and the reply is written under it. Android opens a conversation it just created on the sent
message instead of the loading outline and its "Connexion…" status. Step summaries say
"Browsed files" / "A parcouru les fichiers" for file listings and drop the "1 step" /
"1 étape" count. Reduced motion (web) keeps rows still; on Android the system animator
duration scale stretches or shortens their motion, and turning animations off keeps them
still. Public MCP and `cairn_installation` are unchanged: these are presentation-only changes.

In an idle conversation the composer rests on one line. Focusing the message or using
the chevron reveals the model and Plan controls. Returning to the transcript folds the
field without discarding text. New conversations, pending work, recovery and attachments
retain their visible controls. The web blurs the feed behind the field with backdrop-filter.
On Android the area around the opaque field is transparent. The history scrolls
behind it without blur or fading, including while the agent works. The field stays
above system gestures and the keyboard, and the last message settles above the controls.
Both clients use the blue message surface, the agent’s initial, and show known step
times. The web keeps copy and fork beside the
reply heading and Android retains the native action row. The disclosure changes only
presentation. Sending, steering, waiting, planning and selecting a model use the existing
UI and tool contracts. Both clients track `conversation_composer_expanded` without
message or agent data.

Sending a message in an open conversation flies the new bubble from the composer's top to its
place (rising and scaling 0.96→1, 420 ms, settle easing) instead of the generic arrival; a new
conversation's first message keeps its rise. While a reply streams, a steady caret follows its
last words (the last paragraph, list item or heading, never code or tables); it is not part of
the text, so it is never selected or copied, and it fades over 160 ms once the reply is
complete. A row added to a streamed table fades in as it rises 4 px/dp (160 ms). The web draws
the caret with a CSS `::after`. Android draws it on the text view's canvas only for agent
replies. Generic Markdown on Android can stream without adding a caret.

Agent steps and activity cards animate only what changes live. Opening or closing the steps
timeline or a card's details animates its height and fade (260 ms) with a rotating chevron. In
an open timeline, the page stays pinned until the reader requests newer steps. When the
new steps extend that page without replacing any rows, they rise and draw their connectors
(420 ms). A visible step that fails shakes its mark twice (260 ms), and one that finishes
pops its mark from 0.6 to 1 on the spring curve. Neither app replays a completion that
happened on a different page.
The folded summary crossfades in place. Diff counts carry a
small green/coral bar of the added share that animates only when the counts change while shown.
On the web the bar sits beside the card's header counts and grows in when counts first appear;
on Android it sits beside DiffView's counts in the details and appears at its final width.

Plans, subagents and waiting groups announce changes they show live. A step that finishes
fills its segment from the left, pops its circle with a spring and then draws its check; a plan
that completes crossfades its header list into a popping check. The plan bar's ring and a
waiting group's k/n ring sweep to their new share (420 ms, settle easing); a subagent that
reports back fades its colour and pops its pill or dot once (0.9→1).

Both clients suppress animations of restored state during the first 700 ms and while catching up with
history. A closing recovery notice immediately stops accepting cancellation. A web notice
interrupted while opening closes from its current height. The question banner and recovery notice open and
close their height with a fade and small rise, the question count crossfades and recovery
attempts recolour; an outcome appearing live settles its warning once with a spring, its
evidence opens and closes and its chevron turns; deliverables joining a rail arrive in a 60 ms
cascade (fade, 8 px/dp rise, 0.97→1), while a new version keeps its card; a rail that first
appears arrives with its row. On Android the read-only question notice's count changes in place.

In all of these, states already finished when shown rest without replay. Reduced motion (web)
turns the motion off; Android follows the system animator duration scale through Compose and
snaps every change when it is 0. Public MCP and `cairn_installation` are unchanged.

## Signal Pur login and MCP OAuth consent (2026-11-26)

For clients using CIMD, both consent screens show the client document's domain
alongside the redirect destination. Android labels it « Domaine de l’assistant » and
web labels it “Client domain”. External MCP connections select CIMD automatically
on both platforms through the shared installation OAuth service. The public MCP
and `cairn_installation` already use the same connection settings operations;
OAuth consent stays with the signed-in person.

Web and Android show the Cairn stones on account sign-in and MCP OAuth authorization,
Google and GitHub with their brand marks, an 8-digit segmented code input with inline
resend cooldown, and styled Beacon HTML pages for native GitHub handover confirmation
and completion.

Android's pages outside the workspace (`AuthScreens.kt`) reach the same sign-in methods as the web's.
What follows is specific to the phone. The web does not remember the last sign-in, propose a
passkey, or resume a change by itself:

- The welcome page keeps the e-mail field at the bottom, with the providers above it. A complete code is sent once on its own; correcting a
  refused one takes a tap, since each try counts. « Coller le code » reads the clipboard only
  when tapped.
- The address and the method of the last sign-in stay on the device after signing out, to
  offer the same way back in. A passkey stays offered beside it. « Autre compte » forgets them. No credential is kept.
- While GitHub is open in the browser, a page waits for it. Its link works once, so
  « Rouvrir GitHub » starts the sign-in over.
- After a sign-in with a code, a passkey is proposed when the server supports them and
  the account has none. « Plus tard » is remembered for that account on the device.
- An account without an installation gets three ways in, which open Beacon in the browser:
  install Cairn, link an installation, or accept an invitation. Sign-in methods,
  notifications and diagnostics are behind the account at the top.
- **Compte et connexion** asks for a proof of identity when a change needs one, then goes on
  with that change. The web asks for the proof beforehand.

MCP OAuth consent (`Authorize.vue` on web and `AuthorizeScreen.kt` on Android) offers the same
decision on both: the client-to-Cairn bridge, a name marked as unverified, the client's domain and
its full redirect destination (`HTTPS` vs local app), the installation with its state, chosen among
those owned when there are several (web defaults to the account's last-used installation and opens consent on Beacon's
`/authorize` page even from a workspace link; Android defaults to its current installation), and the
requested scopes. Android marks both `run` and `manage` as elevated; web marks `run` only. When
`/mcp/oauth/preview` reports `confirmationRequired`, web confirms the identity on the page before
Allow is available; Android asks for it once « Autoriser » is tapped, then records the approval, and
asks again if the proof expired since the preview. That confirmation covers the page, so it
repeats the assistant, the installation, the permissions and the host that gets the answer. Refusing never needs a proof. Android auto-previews
shared authorization links and renders a dedicated post-decision page; web also wraps `McpCallback` and
`PluginOAuthCallback` in a shared Signal transition card while Android surfaces
outbound MCP OAuth progress in a dedicated status card. Account sign-in and MCP
authorization remain Beacon-managed UI actions. As on web, Android now opens a shared
authorization link for any signed-in account; accounts that own no installation see why
Allow is unavailable, and Beacon still enforces ownership. Public MCP and `cairn_installation`
operations and authorization are unchanged.

## Shared diagram engine spec and mirrored modules (2026-11-26)

Web and Android continue to parse and lay out Mermaid flowcharts, state
diagrams, sequence diagrams and pie charts natively with no WebView or
third-party diagram library. Both engines now read their shared limits and
layout constants from `packages/contracts/diagram-spec.json` (generated into
`packages/contracts/generated/diagram-spec.ts` and
`apps/android/app/src/main/java/build/cairn/contracts/DiagramSpec.kt`), and
follow the same mirrored module structure (`apps/web/src/diagram/*.ts` and
`apps/android/app/src/main/java/build/cairn/app/ui/Diagram*.kt`) pinned by
`tests/fixtures/diagrams.json`. No rendering, contract, MCP or
`cairn_installation` behavior changes.

## Side questions in the conversation panel

Both apps put the general question action in the conversation panel. It appears when the agent can answer or the conversation has saved
questions. The row shows pending work, unread answers, failures or the saved
count. A polite live region announces changes even when the panel is closed.
The conversation header and the live working row no longer carry a separate
side-question button.

Side questions fill the screen on Android, on the web up to 640 px wide
and on touch devices up to 1024 px wide. The header and composer stay clear
of system bars and the keyboard while the thread scrolls. Desktop keeps the
floating panel. Back returns to the overview. The thread separates the user's question from the Markdown answer,
keeps the composer available while reading and offers provider details under
the information button. Per-reply counts and text selection still open the
corresponding context. A linked question embeds a tappable excerpt with an arrow
inside its bubble. It shows the selected passage or the beginning of the referenced
reply, falling back to a source label when the reply is outside loaded history.
General questions have no link. Public MCP and `cairn_installation` operations and access
checks are unchanged.

## Installation navigation before draft handoff (2026-11-15)

Web suspends background direct negotiation as soon as installation navigation
begins, including canonical UUID-to-slug redirects after MCP OAuth. Draft
handoff still completes before leaving; a failed handoff restores the current
page's transport. Android uses its existing native installation navigation and
does not load intermediate web documents or transfer drafts across browser
origins. Both apps retain direct connections with relay fallback; public MCP
and `cairn_installation` operations and authorization are unchanged.

## Model picker during catalog loading (2026-11-14)

Web keeps its model-picker button as the pointer target while catalog results
replace a raw model ID with its display name. A click during that update opens
the picker, including the Auto connection choice. Android retains its native
clickable model-picker control, which has no DOM text-target replacement.
Model, reasoning and connection selection remain the same on both platforms;
public MCP and `cairn_installation` operations and authorization are unchanged.

## JavaScript hook rules (ADR-0075)

Web and Android show skipped launches in history and link to the working conversation
when authorized. Three consecutive retained overlaps with the same still-working
conversation flag the agenda and rule detail without stopping the schedule.
Android uses a Compose button and web uses a link.

Web and Android expose the same rules list, search, creator filter,
agent and plugin entry points, rule detail, creator controls, owner emergency
pause, budget reset, duplication, deletion, immutable versions and triggering
history. Both obey the server's allowed actions and history visibility; a
notification for an exhausted rule opens that rule in the selected installation.
The public MCP and `cairn_installation` already expose these operations through
the rule CRUD/catalog/history contracts, preserving their distinct authority.

The agenda orders each active Clock by its server-provided next run, shown
in the device time zone. The week starts on Monday. Pick a day, page by week
or return to all dates. Clocks without a date, event rules and stopped rules
stay visible in their own groups, except that Android moves rules stopped by
their switch to **Toutes** while others run. The agenda never projects future occurrences.
Event and undated rows of the agenda offer the creator switch when allowed. Only a sole
disabled block offers reactivation. Other blocks open the detail for resolution.
Android searches rules from its global search and offers **Créer** beside its first
section; the web agenda, on phones, keeps a stopped filter where Android groups rules by
state. Web retains direct schedule and new-rule shortcuts; its wide windows show the
[week and the list](#web-redesign-third-step-rules-2026-12-25) instead of the agenda. Both retain technical
schedule details in the rule. Public MCP and `cairn_installation` use the shared
`list_hook_rules` fields (trigger, nextRun, blocks, allowed) and the existing
`set_hook_rule_enabled` operation under their respective grants.
`RulesCreationCases`, `rules.spec.ts` and `hook_rules.rs` exercise these paths.

Both editors default to an event handler with a field for its name, description,
trigger, schedule, execution agent and hourly limits. The trigger and the settings
stay readable as JSON, with the allowed targets. A limit that is not a whole number
stays in its field and blocks saving.
Type `cairn.` for method completions in either editor. The body can use payload, event, values, now and awaited cairn calls,
including `ruleConversationWorking()`, `valueEquals(name, expected)` and the
`unlessRuleWorking` option of `startAgent`. Both
editors retain the legacy builder option and show source and saved settings or steps
for each saved version. Both highlight JavaScript in the editor and saved versions
and color the compiled JSON. Web uses Highlight.js and a native textarea. Android
uses color spans in Compose, treating template literals as a single string.
Both fall back to plain text above 64,000 UTF-16 code units. Android also limits
styling to 4,096 spans. The web editor uses native text when any line has
more than 48 highlighting tag boundaries to keep the caret aligned at
fractional zoom. Web also uses plain text for literal nulls and for saved
source containing carriage returns to preserve the
original characters. The stored source, selection and copy operations are unchanged.
Readers can load older versions in pages. Android
compacts large previews and pages long read-only text. Above 320,000 UTF-16
code units the copy button copies only the displayed page.
A rule opened from a plugin or agent uses that context in the starter code.
If the requested agent or hook is unavailable, the starter asks for a replacement.
Both show the helper reference, catalog, validation results, compiled definition
and a preview of recurring Clock dates. Code is checked on the installation
after typing pauses. Only a successful check of the current draft enables save.
The isolated worker can build conditions and actions but cannot invoke a tool.
The service rechecks the exact definition and permissions before writing.
Legacy versions open as JavaScript returning the stored definition. Both apps
compact large definitions and block conversion of unsafe integers to prevent
rounding. The installation refuses to convert a legacy double such as 1.0 to an
integer because that changes its CEL type. For those rules and definitions that exceed the storage limits even
after compaction, both editors direct the user to the structured API.
The schedule shortcut and plugin template installer still create ordinary rules.

A state-only revision change is refreshed while preserving the draft. A newer
saved definition can be reviewed, adopted or explicitly replaced by the draft
as the next version. Both rule editors reuse the same creation UUID with the
latest checked draft, including after native recreation. If the first request
committed, they show that saved version and its compiled steps before offering
to save later edits as a new version. Otherwise they create only the latest
draft. Both clients recognize a committed replacement after
a lost response by comparing source and compiled steps with the saved version.

If edit rights disappear, both retain the draft for copying. Android uses a
short saved-state reference to an encrypted private snapshot scoped to the
account and installation. Saving or explicitly discarding removes that snapshot.
Web confirms navigation or page exit with unsaved edits. Both platforms show
step results, retry counts and resume times in history.

## Search during workspace startup (2026-11-13)

Web registers its existing workspace shortcuts before the initial resource lists
finish loading, so Ctrl+K and Cmd+K open search as soon as the composer is usable.
Closing search keeps the draft and returns focus to the composer. Android keeps
its existing native header search action; it has no web keyboard-listener startup
dependency. Search operations and authorization on public MCP and
`cairn_installation` are unchanged.

## Composer focus for a new conversation

Choosing **New conversation** puts focus in the message field. On the web this
includes the default command in the Ctrl+K or Cmd+K palette, even when it opens
from an existing message field or an empty conversation. Android requests native
input focus as soon as the composer can be edited, without waiting for the page
behind to leave. On wide screens, selecting the rail action again focuses the open draft.
Input focus is local to each app. The public MCP and `cairn_installation` expose
the underlying conversation creation and messaging operations.

## One search button in the Android Fil (2026-11-08)

Android drops the Fil's own filter button (« Filtrer le fil ») and its field,
which duplicated the installation header's search button right above it. That
search finds conversations by title, agent or project, and missions by name,
tags or prompt; a mission result opens the Missions tab, not one of its runs.
The filter matched each Fil row's title, status line, agent and project within
the selected view, so Android no longer narrows a view, finds a row by its
status line (a failure, a waiting question, a required account), finds a mission
run by its agent, or finds a run whose mission is gone. The title row keeps its
height when its read-all action comes and goes. Platform difference: web keeps
the Fil filter beside the title (`/`). Presentation only: no contract, MCP,
`cairn_installation` or stored schema changes.

## Explicit VM/native moves (2026-11-07)

Web and Android label destinations with their backend. Explicit cross-backend
changes now expire the working environment after file-loss confirmation, as
described in the confirmed node changes entry below. History, attachments and
artifacts stay in the same conversation; no disk or engine session follows.
Public MCP and the installation tool share that behavior with either chatId or
runId for backend migration, plus ordinary move_to_node.

## Direct conversation read action in the Fil (2026-11-07)

Conversation rows no longer have an overflow menu on web or Android. Unread
conversations that can be acknowledged show a check button instead: “Mark … as
read” / « Marquer comme lu : … ». One click marks the result read without opening
the conversation; read conversations and work without a read action have no row
button. Web reveals the check on hover or keyboard focus and keeps it visible on
phones. Since 2026-12-23, Android marks a row as read from its long-press sheet,
a TalkBack action or « Tout marquer lu ». Mission menus retain their
existing actions. This changes presentation only: both apps still use the same
account-scoped read operation already exposed by public MCP and
`cairn_installation`; no authorization or contract changes.

## Folded missions and result previews in the Fil (2026-11-06)

Two or more missions in a row that finished as expected and were read fold into
one row: two stacked avatars, “3 missions finished” / « 3 missions terminées »,
their names and the latest time. Tapping it unfolds them on a thread line. A
lone one, a mission with delegated work below it, unread or unfinished work stay
rows, and filtering (web only since 2026-11-08) shows every match
unfolded. Web also unfolds the fold that
holds the work open beside the Fil.

Unread finished work with a result preview can be read without opening it. Web
shows a card beside the row after a short hover (or keyboard focus), on pointers
that hover. The card stays visible while its row has focus or either the row or
card is hovered; Escape dismisses it, including a pending opening. Android opens
a sheet on a long press (with haptic feedback and an
« Aperçu et actions » action label) with an « Ouvrir la conversation » button. The sheet opens fully and scrolls so this
action stays reachable on short screens and with enlarged text. Neither marks the work read.
Android now carries a mission run's `preview`, as web did. Presentation only: no
contract, MCP, `cairn_installation` or stored schema changes.

## Quieter Fil rows (2026-11-06)

Web and Android lead each Fil row with one status mark instead of repeating a
status word: a check for finished conversations, a repeat arrow for finished
missions, and coloured marks for questions (violet), failures (coral), blocked
missions (amber), live work and waits. The status word stays only when the row
needs attention or is not finished; finished rows keep it for screen readers.
Titles take one line; the detail line holds the coding agent's mark and the
context. Rows have no separators. A delegated conversation, or a mission waiting
on its requester, sits right below the work that started it when both are in
the view, on a thread line and without « ↳ Délégué par … » / “Delegated by …”;
otherwise it stays in place and names its requester. Both clients traverse the tree iteratively and show the level and direct requester from the second nested level onward. Web opens the row menu
over the time on hover, and spins the live mark unless reduced motion is set;
Android keeps its row action button and a static live mark. Presentation only:
no contract, MCP, `cairn_installation` or stored schema changes.

Each row now leads with its agent's avatar (portrait or initial), the status
mark in its corner while the row asks for something; finished rows show the
avatar alone. The detail line gives the project, or the agent without one, with
a repeat arrow for missions. The header names the agents at work as a stack of
up to three avatars (“2 at work”), which opens En cours; since 2026-12-23 this stack is web only. The
filter hides behind a search button and unfolds below the title (`/` on web),
staying open while it holds a query; since 2026-11-08 the Fil filter is web
only. À lire / En cours / Tout become a segmented
control whose selection slides between views, with the counts beside each
label. Web orbits a working agent's avatar; Android marks it in the corner.

## Task storage limit (2026-11-04)

Installation owners configure the maximum native disk allowance per conversation
or mission run in Settings → Installation on both platforms. The default is 150
GiB, configurable from 32 to 1,024 GiB. Both use the same revision-guarded HTTP
commands as public MCP and `cairn_installation`; task agents cannot increase it.
The native controller receives the current policy through its authenticated
heartbeat, stops growth requests at the limit and publishes the same cleanup
notice to the agent, web, Android and the run APIs. Workspaces and managed temporary
files count together. Existing larger allowances are preserved without additional
growth or file deletion. Android uses native numeric fields and French labels;
web uses its standard settings form. This does not configure S3 credentials or
change the node's shared storage budget.

## Compact reception and acknowledgement (2026-11-04)

Web and Android show À lire, En cours and Tout as understated native tabs. Rows
keep the title, status, time and context, without truncated result previews or
large action buttons. Read and mission actions live in a row menu; Android also
retains swipe-to-delete for conversations. Answer prompts use violet, errors coral.
Opening synced content while foregrounded acknowledges questions and failed or
finished work, including from a mission's other tabs. Reading changes only the
account's notification state: questions stay unanswered, active work remains in
En cours, and read mission results stay in Tout. Completed delegated conversations
stay consultable with their requester but create no unread notification.
Conversation `readAt` identifies the latest pending question or finished turn;
mission reads retain their observed `finishedAt`, so new work can notify again.
The shared HTTP/public MCP/installation operations expose that timestamp and the
same acknowledgement behavior. Account binding and manage-scope checks are
unchanged; unowned executions are refused. No stored schema or migration changes.

## Native coding-agent configuration

Web and Android expose installation defaults and agent customizations for Codex,
Claude Code, OpenCode and Antigravity. A form and the native text editor share one document,
retain advanced options and comments, show inherited values and offer individual
resets. Both use revision-guarded read, preview and save operations, also available
through public MCP and `cairn_installation` under the same scopes and live authority.
The owner edits configuration; native documents cannot replace Cairn grants,
credentials or transport. Unsupported native plugins are refused before saving.
OpenCode automatically compacts long conversations by default. Both native JSON
editors and both tool interfaces accept a boolean `compaction.auto` preference.
Settings are frozen per message, including
existing conversations, and retained across retries; native process restarts keep
the saved session and workspace. Android uses native fields and French form labels;
web offers keyboard save and a resizable native text editor. The web save actions
occupy a row below the editor scroll area and scroll with the form in very short windows.

Performance diagnostics: web now matches Android's default-on, account-bound,
foreground-only upload, opt-out, local refresh/reset/copy and native sharing where
available, including without a selected installation. Personal account diagnostics
are UI-only, outside installation MCP/agent grants. Both retain the same Beacon
account authorization, 64 KiB request cap, six uploads/minute/account, 256 windows
and 14-day retention. Android retains schema 1, device/heap metadata and native
frame metrics; web uses closed schema 2, frontend source-build identity, browser
family, API outcome/pending counts, JSON/Markdown timings and event-loop/Long Task
observations where supported. Both report the run log and run details as the run
screen. These browser measurements do not represent GPU frames. Web opt-out is shared across Beacon subdomains; Android remains a phone
preference. See ADR-0043. Coverage: model/monitor/uploader/build identity unit tests,
Beacon telemetry integration tests, browser account/settings diagnostics journeys;
existing Android diagnostics tests cover its unchanged native implementation.

## Web deployment recovery (2026-11-02)

An open web tab checks its frontend build on focus, visibility changes and once a
minute while visible. A new build or a failed lazy page load offers an explicit
reload, preserving the requested route, query and fragment. It never refreshes
automatically over unsaved edits. A failed initial page still shows the recovery
notice. This repairs browser asset loading; Android bundles its screens in the
APK and retains its native update flow described in [updates](UPDATES.md).
Public MCP and `cairn_installation` do not load browser assets, so their existing
capabilities and permissions are unchanged. Coverage: web update unit tests and
Chromium/WebKit journeys against production chunks, including a deployment
between two distinct builds.

## Mermaid diagrams in Markdown (2026-10-29)

Both layouts reserve the asymmetric flag notch when sizing multiline node labels.
Group borders share separation constraints across ranks, keeping sibling groups and unrelated nodes outside each other's frames.
Group titles use the reserved space at the physical top in every direction.
Sequence parent frames include the complete drawn bounds of nested frames, including short labels and empty children spanning unused participants.
Nested sequence backgrounds paint parent before child, behind lifelines. The web viewer refreshes its layout when app fonts finish loading; Android measures its bundled typefaces synchronously. Automatic Fit follows that refresh, while manual zoom and pan stay in place.

Both apps draw closed ```` ```mermaid ```` (or `mmd`) fences in chat Markdown as native
diagrams: flowcharts (directions, node shapes, subgraphs, link styles, heads and labels,
`classDef`/`class`/`style`/`linkStyle`, http(s) `click` links, front-matter titles), state
diagrams (start/end, composite states, choice, fork/join, notes), sequence diagrams
(actors, every arrow kind, activations, notes, `loop`/`alt`/`opt`/`par`/`critical`/`break`/`rect`,
`autonumber`, including start/increment values to hundredths, and semicolon-separated steps
including after the header) and pie charts. Encoded semicolons stay in sequence labels. Large pie totals
move to a full-value legend row, with a sum symbol in the center so digits do not cross the ring. Zero-value categories stay in the legend without an arc. Neither app loads Mermaid or a WebView: `diagram.ts` /
`Diagram.kt` parse the same model and `diagram-layout.ts` / `DiagramLayout.kt` compute the
same scene, drawn as SVG on web and on a Compose canvas on Android with one light/dark
palette. A fence stays code until its closing fence arrives, so streaming never flickers;
unsupported types (gantt, class…) keep the code block, and invalid sources show their code
with a short note. State notes stay physically left/right of their target in every direction;
multiple notes stack with reserved space. Notes on composite states or self-transition states
keep readable source. Links between a group and its own descendants, self-transitions on composite states or subgraphs, and concurrent state
regions (`--`), and sequence participant creation/destruction or `box` groups also keep source with an explanation. Subgraphs with a differing local direction keep source unless
an external member link invokes Mermaid's documented parent-direction inheritance
([syntax](https://mermaid.js.org/syntax/flowchart.html#direction-in-subgraphs)). Each drawing has a source toggle, copy and a full-screen viewer with
zoom and pan, including two-finger translation while pinching. Node links remain usable in the card and the full-screen viewer; Cairn file links use the same installation routing and in-app file viewer in both presentations; dragging a
linked node pans without opening it. This is presentation of existing message text, so public MCP and
`cairn_installation` are unchanged: agents already read and write the Mermaid source.

Platform differences: Android shrinks oversized card previews further when their physical dimensions cannot fit Compose constraints; the full scene stays available in the viewer. Web labels in English, Android in French (« Logigramme »,
« Diagramme d’états »…). The web viewer downloads SVG with embedded app fonts and measured line advances, or PNG drawn with the loaded app fonts; Android shares a PNG with a unique URI per export, so an earlier recipient cannot read a later export through its existing grant. Both PNG paths bound the image
to 16 megapixels and 8192 pixels per side. A failed
diagram's source can be hidden on web and is always shown on Android. Android draws a fence
inside a list item or quote at full width, and also draws a fence implicitly closed by the
end of its list item or quote, which the web keeps as code.

Validation: shared corpus `tests/fixtures/diagrams.json` (parsed models and layout
signatures must match exactly) in `apps/web/tests/diagram.test.ts` and `DiagramCorpusTest`;
browser journeys in `tests/e2e/chat-rendering.spec.ts` (Chromium and WebKit);
`DiagramMarkdownTest` on Robolectric and `DiagramDeviceTest` on Android 16 (native drawing
in both themes, closed-fence streaming, source/copy, node links, pinch/pan/double-tap fit,
and a readable PNG shared through FileProvider). The corpus also covers cyclic hierarchies,
long titles, large pie legends and single-participant notes; both platforms check text and
path bounds and a deterministic measurement budget for long labels.

## Project and skill lifecycle through the capability registry (B3, #418)

Both apps use generated Rust contracts and HTTP clients for project source
listing/import, the skill library, bundle/file reads and edits, archive import/export,
deleting skills and source status/update/forget. Web uploads raw blobs; Android uploads bytes selected with
the system document picker. These are the bounded raw transport of
`stage_skill_upload`; both agent tools can stage the same bytes as base64.
Archive exports use revision-pinned 512 KiB chunks on all surfaces, below the tool
result limit. HTTP, public MCP and `cairn_installation` invoke the same registry.
An execution must already hold the source instance grant; installation management
never supplies it and importing never changes project, skill or plugin grants.
Owner-only UI writes and source access remain owner-only. No visual or feature
difference between web and Android is introduced.

## Local disk status (ADR-0083)

Web and Android show local disk usage and integrity and disk-space warnings.
The run's storage mode is `vm-image` for a Firecracker conversation, shown as
“Local VM disk image” / « Image disque locale de la VM », and `native` for a
native one, shown as “checkpoints between turns” / « Sauvegarde entre les
tours ». HTTP, public MCP and `cairn_installation` expose the same local run
storage payload and disk reserve controls.

## Skill suggestion frequency (2026-10-27)

Web and Android prefer frequently invoked skill names in `$` suggestions, within
the existing text relevance groups. Both use server `usageCount` from delivered
messages in the last 1,000 submitted messages and refresh it when opening the menu.
Counts are shared across devices and installation members; no local usage store
or platform difference. Access filtering, project shadowing and unused-skill
tie-breaks remain. Public MCP and `cairn_installation` expose the same counts through
`list_skills`, with their existing authorization checks.

Reference: web commit `2e9868233295af713eede804c7d70b9f514df04b` (v0.21.12).
This audit compares user actions and information, with native Android presentation.
It does not assert pixel equality between a browser and Material components.

## Account access to agents (ADR-0075)

The owner chooses which members may use each agent from a **Who can use it** /
« Qui peut l’utiliser » section of the agent page, on web and Android: the owner row
is fixed (« Toujours »), every member has a switch that applies at once (outside the
profile draft), and the section explains that the agent acts as a role and warns
when the agent manages the whole installation. Members come from the Beacon's
sharing list; the installation keeps, per agent, the accounts allowed in their
current membership. Loading, empty and unavailable states match; the overview row
on Android and the card on the web say « Vous seul » / “Only you” or how many members
may use it, with the first allowed members' emails, or that this is « Indisponible » /
“Unavailable”, and
say it is checking the members while access loads. A new agent is the owner's alone.
Members see the agents they may use when starting or scheduling a conversation.
The Clock editor uses the same creator and agent checks as other hook rules.
Membership or agent access changes are checked when saving a rule and launching it.
The browser sharing journey covers member schedule creation, access changes and
launching a creator's schedule. `RulesCreationCases` covers the native editor on JVM
and Android devices. Both apps label the UTC fallback when their time-zone database
cannot format a schedule's saved zone. Both apps show completed schedule runs in rule
history and open their conversations from the recorded start action.
A conversation they cannot direct shows a read-only notice, a disabled composer and
questions waiting for someone with access. Asking a side question and implementing a proposed plan also require access, including when access is removed while the view is open; retained side-question answers stay readable. Attachments and the assistant picker are
disabled there too. Context compaction is unavailable in the conversation panel. Android dismisses its open compaction confirmation when access is removed;
web disables confirmation. Renaming remains available to these members on both
platforms. Losing access also dismisses an already-open question dialog,
so its answer and withdrawal actions are unavailable. A quota or coding-agent switch
card still says why the conversation stopped, without its actions. Pending invitations
are listed without a switch, and run workspace cleanup is offered only with access to
the run's agent. Both apps offer cleanup for stopped executions with managed
linked Git worktrees, including multi-project and older single-project
executions. It preserves local Git clones, whose branches can hold unique commits.
Cleanup requires that Git can check every managed workspace and
that recovery, scheduled continuation, queued input and questions are resolved.
Both run pages show a pending continuation while the last turn is completed
and offer the stop action. Both apps
reload a member's usable agents every 30 seconds while
shown, when they come back to the foreground and after a refused change. Question
notifications reach only the owner and the members who may answer them. A failed lookup leaves the last confirmed access in place and shows a refresh error.

Platform differences: web labels are English and Android labels French; Android
shows the switches in a Material card list. Per AGENTS.md, giving and removing access
is owner-only on web/Android and excluded from public MCP and `cairn_installation`;
both tool surfaces read it through `list_agent_accounts`. The apps' `GET /usable-agents`
only shapes what a member is offered; it has no tool equivalent because the public MCP
and `cairn_installation` act with the owner's reach. Validation: the
`agent_access` Rust suite, browser `beacon-sharing` journey, web `agent-use` unit
tests, Android `AgentPeopleTest`, `MemberConversationTest` and `AgentPageCases` (JVM
and device), and the Beacon `notifications` suite.

## Node health and fleet summary (2026-10-28)

Both apps summarize the fleet: connected machines on both, with slots in use and
machines needing attention on the web, and the slots free now on Android, where each
card says what its machine needs. Both give each node one health state with a short reason: ready, full,
busy, reserved, paused, updating, setup needed, needs attention, offline or
revoked. Failed updates or privilege changes and an agent's pending privilege
request count as needing attention; a runtime not yet ready without a reported
error, as after a budget change, is getting ready. The built-in runner needs
attention, and leaves the connected count, when its last usable report lags
machines the server reports online by the heartbeat timeout, or stays unchanged
for a minute of device time (it is refreshed on every listing when healthy); a
runner already stale when the page opens is found within a minute, and device
clock offset never matters. A runtime unready without a reported error reads not
ready, then needs attention once successful listings have seen it so for five
minutes. The fleet summary is computed by the shared `fleetSummary` on both
platforms. Native execution switched off with trusted people chosen reads paused;
a built-in runner no agent may use reads setup needed but is not counted as
needing attention. The first blocker wins, in the same order on both platforms
(`nodeHealth` in `packages/contracts/nodes.ts` and `data/Nodes.kt`); the
diagnostics list keeps its reasons, gains the stale-runner one and dates offline
machines with the same server-time reference when one exists (an online machine,
or a runner contact that changed while watched), and with the device clock
otherwise. Free slots and slot totals follow the runtime pool, as placement does.
Both lists show the runtime, the agents (identities and number on web, their number on Android)
and the reported RAM and disk usage with meters, in amounts on web and percentages on Android,
including on phones. Offline machines and
silent runners show their last measurements only in the details, marked as
historical. Web cards open a side panel (Overview, Access, Storage, Settings). Android has a
card per machine, then **Capacité** (slots free now, machines in contact, delays) and
**Révoquées**. A card opens the machine's page: its state with slots, memory and disk
against their limits, its reservation, **Réglages** (new work, configuration, storage,
old disks), the agents allowed there, its native rights and its technical details. Switching
the runtime and revoking are in the page's menu. The new-work switch saves at once and
leaves trusted people and native execution as they are. Adding a machine is a page of its own:
name and isolation first, then the command and the one-time code.
Health is derived from the existing `list_nodes` inventory,
already returned by public MCP and `cairn_installation`; no capability, grant or
command changes.

## Node priority drag and drop

Both apps let owners drag a node priority handle onto another row, then save the
agent's draft as before. Up/down buttons remain available for keyboard and
accessibility use; cancelling a drag leaves the draft unchanged. Web handles use
pointer capture for mouse, pen and touch; Android handles use native drag gestures.
This changes the presentation of existing ordered `nodePriorities`, already
editable through public MCP and `cairn_installation`; grants and placement rules
are unchanged.

## Quota waits in the Fil

Automatic quota waits, including admission waits and exhausted accounts, appear
with scheduled resumptions for conversations and missions on both clients. Web
shows “Waiting for quota”; Android shows « En attente de quota ». No reset date is
promised: undated waits follow dated resumptions and display availability rather
than a countdown. Questions, failures, pauses and exclusive suspensions retain
their existing priority. The conversation list now includes `accountWaitReason`
and `accountRequired` in HTTP, public MCP and `cairn_installation`; existing grants
are unchanged. Validation: Signal presentation tests, browser Fil quota journey,
and Android Signal journey.

On a saved Codex quota failure, the web and Android cards explain that Resume
can use another available Codex account. Both keep the same session and route
the request through normal account selection, as does `resume_chat` in public MCP
and `cairn_installation`. Switching coding agents remains a separate action.

For a manual stopped-chat resume, both clients keep an untouched blank model as
inherited, including when only speed changes. `preserveModel` distinguishes that
request from the existing empty-model request that resolves to the catalog
default. A failed turn that stopped before any process launched returns a
person's message to them instead (ADR-0091), and resuming it is refused; messages
from rules, agents and plugins are held behind a pause. Web keeps its picker dialog; Android uses a Material
bottom sheet.

## Feature map

Automatic agent placement: both apps offer VM only, native only and automatic
placement, with an ordered node preference list per agent (move up/down, remove,
add an authorized node). Preferences do not grant access; unavailable preferred
nodes fall back to other authorized capacity. Existing conversations retain their
environment until explicit migration. Web uses English buttons; Android uses
French Material controls. Public MCP and `cairn_installation` expose the same
generated `access.backend` and `nodePriorities` through agent create/replace.

Native disk capacity: web and Android show the same `list_nodes` disk-accounting
breakdown of local usage, unused disk allocations and host free space.
Both show cumulative bytes newly deduplicated since controller startup on supported
pools and an estimate of free slots covered by 8 GiB allowances before staging.
Public and installation MCP expose both optional values through list_nodes.
Android uses French Material text; web uses an English capacity section.
Both explain overlapping figures. VM nodes omit the breakdown.
In queued conversations both clients display the manager's `accountWaitReason`
verbatim for capacity waits, including the node, limiting resource and any
measured disk shortfall in decimal GB.
The public MCP and built-in installation tool return the same inventory fields.

| Area | Native Android implementation | Validation |
| --- | --- | --- |
| Installation subdomain | When enabled, Settings → Installation → Web address and Android’s Réglages → Adresse web let only the owner change the Beacon slug. Both explain redirects and browser draft storage. Web opens the new origin. Android also offers the editor on its offline and update-required screen, updates its selection in place and keeps using the canonical Beacon origin and UUID for requests. Like renaming the installation, this requires a Beacon account session outside public MCP and `cairn_installation` grants. | Beacon `installation_hosts`, web `beacon-location`, Chromium/WebKit `installation-subdomains`, shared JVM and device `CairnAccountCases` |
| Beacon account actions | Sign-in methods, MCP authorizations and notification devices stay in web and Android with their existing account proofs and native presentation; the account's devices and history, its deletion, invitations and members are managed on the web. Per the owner arbitration (#395), they are outside public MCP / `cairn_installation` parity. Both apps retain generated account method calls and models; the response now contains only `methods`. Account reads stay at Beacon independently of installation transport. See `docs/BEACON-CAPABILITIES.md`. | Shared Rust/TS/Kotlin contract corpus, Beacon account/security tests, both tool catalogue exclusion tests, browser account/provider journeys, `NativeAccountCases` on JVM/device |
| Typed project lifecycle (#402) | Web and Android use the Rust-generated project model, settings and clients for listing, creating, replacing with the expected revision and deleting. Both keep the editor open on a conflict, preserve creation identities across uncertain responses and retain plugin import as a separate operation. HTTP owner writes, public MCP read/manage scopes and live installation grants remain unchanged. Platform difference: web dialog in English; native Material editor in French. | Backend projects, project_workspaces, creation_retries, http, agent_grants and installation_mcp; generated Rust/TS/Kotlin corpus; workspace/UI project browser flows and ResourceSaveCases on JVM/device. |
| Relational agent permissions (#404) | Both apps retain the generated permission/settings/preview contracts from A2 and the same owner review, expected-revision conflict and native presentation. Null means all resources; empty lists mean none. Nodes and plugin screens show read-only lists projected from the authoritative relations. Resource technical settings cannot overwrite exclusivity. Public MCP and `cairn_installation` use the same profile commands and retain explicit refusals for permission expansion and sensitive owner approvals. No agent confirmation flow is added. | `agent_grants`, `plugin_agents`, `native_nodes`, `exclusive`, `discord`, `installation_mcp`; shared contract corpus, agent access browser journeys and AgentPage/AgentEditing JVM/device cases. |
| Typed node inventory and enrollment (#410) | Both apps consume the Rust-generated inventory, capabilities, budgets, configuration revision, enrollment, storage policy and native privilege contracts. A stale configuration keeps the editor open; heartbeat observations retain its revision. All storage policy fields are editable in both apps. A saved policy is applied to the node at once; when the node does not confirm it, it retries on health updates, with the same saved-but-unconfirmed error in both apps. HTTP, public MCP and `cairn_installation` use the same command registry. Machine credentials, certificate pinning, single-use codes, current native owner proofs and backend identity remain unchanged. Web keeps English dialogs; Android keeps French Material editors. Placement, reservations and publications remain at their A10/A11 boundaries. | `nodes`, `native_nodes`, `relay_startup`, Beacon `node_channel`, both tool parity suites, Rust/TS/Kotlin node corpus, node browser journeys and `NodePlacementCases` on JVM/device. |
| Activity pages | Both apps show one summary per consecutive run of tools in chat and open the last 30 steps. This also applies to the inline web subagent preview. Android opens the full subagent sheet directly, as before. Previous and newer pages keep a reading anchor as calls arrive. Each read step opens up to 30 detail cards. Android uses French Material buttons and reuses unchanged call presentations. Public MCP and `cairn_installation` already page the same activity via `read_chat_activity` with read access. | TimelineTest, HistoryScrollDeviceTest, activity tests, live and chat browser journeys, installation_mcp |
| Compressed conversation history | Web and Android negotiate HTTP compression through the relay and gzip on the direct DataChannel; both direct clients decode gzip and retain the 8 MB decoded-response limit. Older browsers without DecompressionStream request identity. History windows share a 256 KiB gzip event budget, at most 1,000 events, and a 4 MiB decoded ceiling; a single oversized event remains whole for cursor progress. The opening window counts 300 summarized events or five user messages, and forward batches 100 summarized events, within their raw-byte limits (see Summarized activity). Public MCP and cairn_installation read complete events through read_chat_history, retaining their existing bounded previews and chunked full-content reads, and opened activity through read_chat_activity. SSE stays uncompressed so live events arrive promptly; direct streaming paths, including shared and private artifact files and their JSON errors, request identity; the installation also forces identity on direct streams. Both readers retain a visible row's offset when older pages arrive; web corrects missed native anchoring after a large prepend, Android retains its lazy-list item key and offset. | Web direct-transport tests; Android DirectTransportTest; backend live, relay, mcps and installation_mcp suites; browser/network qualification. |
| Typed events and history (#407) | Both apps use Rust-generated durable event and history-page models; run windows use the generated `readRunHistory` GET client. UI windows carry summarized activity whose details are read when opened (see Summarized activity); tool windows use bounded previews with full chunked content available. Connection-local text deltas, durable cursor/history revisions, encrypted caches, backwards pages and native presentation stay unchanged. Public MCP and `cairn_installation` share typed forward pages, explicit complete/truncated event previews, full digest-pinned UTF-8 reads and the backwards-window capability. Chat/wait/artifact payload interpretation remains with C1–C4 and its owning conversion tickets. | Shared Rust/TS/Kotlin corpus; live, durability, store_notifications, worker, mcps, installation_mcp and chat_process; browser live/reconnection/history journeys and Android live/cache/paging JVM/device journeys. |
| Typed run actions (#406) | Web and Android use generated run, retry and snapshot models and generated queue/retry/cancel/cleanup calls. Resume retains the same run, chat history, session, workspace, attachments and checkpoint generation; retry creates a new run. A stopped chat resume may select model and reasoning from the saved provider, plus Codex speed, while requiring the current run and turn identities. The picker tracks an explicit model-default or effort choice separately from its raw value, so untouched inherited blanks stay blank and a same-model default choice can replace a saved effort. Model, provider, route, draft and saved-turn changes clear stale intent; speed changes do not. Both pickers submit the effective displayed speed: if a saved Codex tier is no longer offered, they show and submit Standard. At the API, empty Codex speed inherits the saved request, while explicit `standard` selects Standard; non-Codex speed remains empty. Web uses a picker dialog and radio chips; Android uses a native Material bottom sheet and filter chips. Public MCP and `cairn_installation` dispatch matching run/chat resume operations with their existing grants and identity checks. Cleanup keeps the existing retained-disk and dirty-worktree refusals. | Shared run/chat contract corpus and `chat_resume_selection_keeps_saved_identity_and_reaches_the_worker_plan`; web same-provider resume journey in `tests/e2e/chats.spec.ts`; Android `BackgroundWaitCases.savedCodexQuotaResumeUsesExplicitSameModelDefaultEffort`, `savedCodexQuotaResumeKeepsExplicitEffortOverModelDefault` and `savedCodexQuotaResumeClearsDefaultIntentWhenReturningToConversationModel` on JVM/device |
| Native continuation after manager restart | Web and Android use the same server recovery status while the node checks saved delivery. Both keep the existing Stop and pause controls and show the existing failure when the adapter cannot verify the session. No new client action or state. |
| Automatic agent recovery | Both clients show a local countdown, five-attempt progress, expandable reason and cancel action in conversation and run views. Web uses English and Android French. Cancelling pauses the conversation or stops the run through existing authorized actions, also available to agents as `stop_chat`. Startup recovery preserves the pending message and workspace; account and fencing waits take precedence. | `run_retry` policy and worker restart/startup/budget/cancellation tests; countdown/cancel browser journeys; shared `RetryNoticeCases` on JVM and device |
| Node privilege mode | Web node details show Native protected / Native administrator and a preview dialog; Android uses Natif protégé / Natif administrateur and a native Material sheet. Both preview affected agents, conversations, rules and trusted people, explain real host sudo, controlled interruptions and root's cooperative limits, require owner confirmation, and display effective mode separately from pending/applied/failed state. A node without a privilege report displays an unconfirmed effective mode. Each affected rule appears once even when it can start multiple affected agents. Both retain files/history and explain that returning to protected does not clean or restore the machine. Agent permission and node trust editors explain administrative host access; all-node/future grants require a node review. Conversation execution details distinguish the last attempt's mode from the node's confirmed mode, show pending/failed confirmation and blocked placement, and refresh the observed state while open without replacing unsaved placement choices. Both native removal commands delete Cairn-owned sudo policies before the account; protected startup removes owned rules for its username across older UID filenames. Public MCP and `cairn_installation` share `change_native_node_mode` and list observable state; delegated elevation requests await owner review. | Native backend and shared MCP admission regressions, browser node-mode flow, shared Compose node-mode cases and disposable native-runtime CI. |
| Graphics card for agent browsers | A native node lends its graphics card to agent browsers unless its switch is off. Web shows "Use the graphics card for agent browsers" in the native section of Configure machine; Android shows « GPU pour les navigateurs » in the same place of its editor. The switch is on by default (`browserGpuDisabled` is false) and hidden for a VM node. HTTP, public MCP and `cairn_installation` accept it in `update_node` and keep the current choice when it is omitted. | `worker/launch_tests.rs`, `browser-mcp.test.mjs`, `installation_mcp`, `nodes.spec.ts`, `NodesTest`, `NodePlacementCases` |
| Codex speed | Both clients show a Speed / « Vitesse » row in the chosen Codex model's card of the shared picker: the inherited default (agent's or conversation's speed, otherwise Standard: Cairn never claims Codex's catalog default, which its app server does not apply), Standard and each tier the catalog lists for that model, named and described with Codex's own words plus a link to OpenAI's usage rates; a tier not every signed-in account confirms says so. The speed is kept across model and reasoning changes, cleared when switching to Claude Code or OpenCode (which say they have no speed setting), saved on agents, sent with each message, restored when editing a queued message and shown on queued messages. A speed the chosen model lacks is flagged and never claimed by the trigger; before each turn the run checks the speed against its Codex process model list, and the conversation shows a notice when the turn runs at Standard (“This turn runs at Standard speed” / « Ce tour passe en vitesse Standard »), when Codex cannot confirm the speed (“Speed not confirmed for this turn” / « Vitesse non confirmée pour ce tour »), or when Codex lists it and the turn asks for it (“Selected speed requested for this turn” / « Vitesse choisie demandée pour ce tour »), once per message and outcome; the picker label says a speed not every account confirms is requested, and queued messages and the Android agent overview always call a faster speed requested (“Fast speed requested” / « vitesse Fast demandée »). Android uses Material filter chips in its bottom sheet and a gauge vector; web uses radio chips in its dialog and the Lucide gauge icon. No parity difference beyond presentation; the same values reach the public MCP and `cairn_installation` (`list_models`, agent and message `speed`). | `SpeedsTest`, `ModelPickerTest.speedIsKeptAcrossModelsAndOnlyClaimedWhereCodexOffersIt`, `EngineStatusTest` / web `engine-status.test.ts` Standard-speed notice, web `speeds.test.ts`, `agent-access.test.ts`, `models.spec.ts` speed journey, backend `codex`, `chat_process` and `installation_mcp` speed tests |
| Agent diagnostics | Both clients show the agent process's stderr as an “Agent diagnostic” / « Diagnostic de l’agent » step with its text as written in a code block, The installation removes styling as a stream, including across long fragments. The installation no longer adds the agent process's own `cairn_performance` records to the run: it writes them to its log. | `ActivityPresentationTest`, web `activity.test.ts`, worker output tests |
| Conversation opening and compact streams | The conversation list arrives whole once per connection. Subsequent batches carry changes in `chatChanges`. The stream carries the conversation’s run in its own field. Both clients request gzip event streams on the direct DataChannel (`x-cairn-stream-encoding: gzip`) and decode each flushed chunk as it arrives; relay SSE stays uncompressed. Every saved conversation shows at once: an outdated one says « Updating… » / « Actualisation… » immediately, a current one only after a second. A conversation never saved opens on the outline of a conversation under the header the Fil names (web after 200 ms). Saved conversations no longer store the list or the duplicated run; both caches hold up to 60 conversations within 20 MiB. A conversation that leaves the server's list loses its saved copy on both platforms, with the session's saved run logs (a run does not name its conversation), and is never saved again while the page or app is open; against a list another web tab saved, the web spares a conversation created within 10 seconds of the newest one the server lists (server clock), a case Android, with one list stream, does not have. Platform differences: the web saves the list once apart from conversations, Android keeps it in its list stream's saved copy; the web reads a saved conversation from storage when a Fil row is hovered, focused or pressed, Android reads it when the page opens. Android opens a conversation stream only for the selected chat. Public MCP and `cairn_installation` are unchanged: they read conversations and history through their existing operations, not live streams. | Backend `compact_streams_send_the_list_once_then_only_changed_conversations` and `relay::stream_encoding_tests`; web `live-state`, `history-cache`, `use-live-run`, `live-connection` and `direct-transport` tests, `chat-switch.spec.ts`; Android `LiveTest`, `HistoryCacheTest`, `DirectTransportTest`, `SavedConversationJourneyTest` and `SavedConversationDeviceTest` |
| Server timeline: messages, run cycle, errors and retries (C1) | Both clients render the Rust-generated timeline cards from live batches, history pages and their saved history (cache v2): user messages, replies (with their provider), failures with Cairn's automatic retries, intermediate engine errors, reconnects and their recovery, the engine's own retries, usage limits, engine notices, speed and account notices, background tasks, diagnostics and run statuses. Neither app folds these events any more; the server also tracks the current background wait, its uninterrupted start and task IDs for the subagent bar, including when its card predates the recent window. The conversation shows the cards the server marks prominent, omits replies that only repeat a failure, and the run log keeps every card. Web words them in English, Android in French. A streaming reply receives only its appended text. Public MCP and `cairn_installation` read the same cards with `read_chat_timeline`. Android shows a message's delivery time, web its send time, as before. | Rust `timeline` reducer/migration/corpus tests; web `activity`, `engine-status`, `chat-quota`, `live-timeline` tests; Android `TimelineTest`, `EngineStatusTest`, `LiveTest`; `installation_mcp`/`mcps` timeline reads; live suites |
| Gmail plugin icon | Both clients render the Gmail mark in white on red from the shared plugin manifest on plugin lists and detail pages. Android uses a native vector; web uses inline SVG. | Chromium/mobile WebKit `gmail-plugin` journey checks the normalized catalog and rendered logo |
| Gmail publishing guidance | The shared manifest separates branding from audience/publishing status. Both clients explain the seven-day limit conditionally for External apps in Testing, personal-use publication with Google's warning/user cap, and the Internal app exemption from the Testing limit. | Gmail browser journey checks the conditional warning and Audience link; native clients render the same manifest checklist |
| Plugin setup validation and reuse | Editing a setting removes an error for its previous value even when the field does not request form refresh; save still validates on the installation. Presets refresh every changed `refresh` field in order. Shared configurations with secrets remain individually selectable even when visible labels match, and missing optional secrets do not prevent reuse. Both clients follow these same rules with native controls. | Shared `plugin-setup.json` source cases, `PluginsCases.ordinaryFieldsClearStaleErrorsAndPresetsRefreshDependentChoices`, browser TOML package journey, backend optional-secret reuse regression |
| Navigation | Web uses an icon rail on desktop (New conversation, Fil, Agents, Rules, Space, Search, Settings, account) with, beside it, the column of the current place (the collapsible Fil and the installation switcher, the agents, the Space with its All/Plugins/MCP servers tabs in Connections, or the settings sections) and a phone dock (Fil / Rules / Settings / New conversation). Android uses a Fil / Agents / Règles / Espace dock with a new-conversation field on those four pages (rail with a new-conversation button on large windows), an Espace page for what agents work with, which leads to one Connexions page for accounts, plugins and MCP servers and to Réglages, and universal search with direct actions; no workspace-owner decorations. | Workspace and Signal journeys; device review; browser plugin journey |
| Conversation backend migration | Both clients offer an explicit destination and confirmation after the agent profile switches Linux backend. The same fil, history and durable files remain; the next message starts a fresh engine session. Progress and retry errors survive closing the screen. Web uses English copy and Android French Material controls. Public MCP and `cairn_installation` expose the same preview/mutation with live management/native grants. | S3 VM/native roundtrip and interrupted restore tests; MCP authorization regression; Chromium/WebKit migration journey; `NodePlacementCases.backendMigrationRequiresConfirmationAndFollowsItsCompletion` on JVM/device |
| Conversation retention | Owner setting shared with web. Both apps support a delay of 7 days by default, custom whole days or 0 to disable automatic cleanup, and a background disk reserve of 0–65535 GiB per native node, with a default of 64 GiB and 0 disabling the reserve. Confirmation explains irreversible working-environment expiration, including early expiration before work is queued with a positive reserve, while retaining history, uploaded attachments, all artifact versions and shared links. Both clients mark each recorded expiration with an hourglass divider in the conversation, like context compaction. A fork that expires before its first run keeps the marker from the chat timestamp. Earlier publications stay above the divider even when the agent stopped before replying. Until work resumes, the divider also explains that the next message keeps history and unpushed changes are lost. Any cleanup retry appears separately. The next message starts a fresh environment with preserved history and an agent warning. An expired conversation can explicitly confirm a backend change to an empty environment with the same authorization checks. Both clients explain the loss of old working files. Explicit deletion still erases the conversation. Android uses French native text, inputs and dialogs. Web uses Settings → Installation. Android keeps native spacing and shapes. | Backend lifecycle and MCP parity tests, settings browser journey, `ConversationRetentionTest` / `ConversationRetentionDeviceTest`, backend-change browser and shared node-placement JVM/device journeys |
| Typed conversations and messages (A7) | Both apps replace handwritten chat/message/execution/context and quota-option models with Rust-generated contracts and retain their native composers, queues, steering, confirmations and timeline presentation. Message identities persist through direct/relay retries; editing keeps an omitted Codex speed. Pause/stop/resume, compaction, mission conversion, slugs, irreversible deletion, retention and delegated conversations retain their behavior. Public MCP and `cairn_installation` use the same typed commands and redacted reads; tool message pages are bounded, while the apps keep their full frames. Retention policy commands are available to authorized management agents; Beacon account actions remain UI-only. | Shared conversation contract corpus; `chat_process`, `mission_chat`, `conversation_lifecycle`, `creation_retries`, `live`, `installation_mcp`, storage notification and delegation regressions; existing chat browser/device journeys |
| Conversations | Fil home grouped by what needs the user, live work, conversations waiting to resume and recent conversations; one card per scheduled wait in the conversation, placed at the end of the turn that scheduled it, its reason clamped to three lines until expanded; conversation drawer with search (web: date groups; Android: the Fil's sections and filters), accessible from the left button, or by a swipe from the edge on the web and from almost anywhere in the thread on Android; agent and project chosen directly on screen for a new conversation (agent cards and project chips on web and Android). Both retain the current project when the newly selected agent can still use it. | Chat and Signal journeys; browser layout and conversation scope; device switching/search |
| Delegated tasks | An agent with « Délégation de tâches » / “Give work to other agents” (Droits élevés / Elevated rights, reviewed as a power, removal listed as a reduction) hands tasks to conversations on other coding agents and models. The requester's history shows them as one team card, each row with its coding agent's mark, followed through the delegated conversation's live state (working, question, reported, stopped, failed, deleted); opening a row opens that conversation. A delegated conversation shows « ↳ Délégué par … » / “Delegated by …” in the Fil, title preview and conversation panel, with links to the requester in both conversation surfaces. | `SubagentsTest`, `AgentEditingTest`; web `subagents.test.ts`, `signal.test.ts`, `agent-access.test.ts` |
| Coding agent of the latest turn | Both clients mark each Fil conversation and mission with the brand of the coding agent (Codex, Claude Code, OpenCode, Antigravity) that ran its latest turn, which a message may switch from the agent's own; the web conversation panel shows the same brand on its avatar. Android names the provider in the accessible title. The installation reports it as `provider` on conversations and mission run summaries, and the public MCP and `cairn_installation` `list_chats` summaries include it. Web places the mark before the project in the row's detail line; Android places it at the start of the row's subtitle line. | Backend `chats_and_run_summaries_show_the_coding_agent_of_the_latest_turn`; web `signal.test.ts`; `SignalPresentationTest` |
| Context usage and compaction | Both clients show the latest context occupancy reported by the coding agent: tokens of the latest model request against the model window, the cache share, and whether it is an estimate. A missing window or report stays "window unknown" / "unavailable"; nothing is derived from cumulative usage. Both clients show a divider for Codex and Claude Code compactions and for requested Antigravity ACP compactions. Earlier messages stay visible. Antigravity sessions requiring stream-json cannot compact. A divider whose turn fails or whose run stops before the coding agent confirms it shows as failed or stopped, never as completed. **Compact context** / « Compacter » asks for confirmation, then starts a compaction as its own execution, never as a message. It is available only when the conversation is idle after a successful turn with a saved session. Otherwise the installation's reason is shown; Android shows it as sent by the server. OpenCode compacts automatically by default without a manual action or divider. Both clients show usage in the conversation panel. Compaction is under Actions on web and beside the context gauge (« Compacter ») on Android. Android also shows details in « Détails de la conversation ». Public MCP and `cairn_installation` expose `contextUsage`/`compaction` on chat summaries and the `compact_chat` operation. | Backend `context_usage`, `chats::tests`, adapter fixtures (`chat_process`, `claude`), `installation_mcp` parity; web `context-usage.test.ts` and Chromium `chats-lifecycle.spec.ts` context journeys; `ContextUsageTest`, `ContextCompactionJourneyTest` |
| Scheduled messages | Agent settings offer Autonomous (the default, including existing agents), Ask first or Disabled. Android lists these options in Advanced. This controls new agent-initiated follow-ups. Manual scheduling and pending messages remain available. In an existing chat, the calendar button schedules text once in the device time zone. Both composers offer one hour, 24 hours, seven days and a custom date and time. Android uses a bottom sheet with independent native date and time pickers. Web uses a local date-time field. Confirm or dismiss agent suggestions, edit the text and deadline, send now, cancel or expand the list above the composer. Confirmed times link to the conversation in the Rules calendar. Android groups messages separately by date in the week view, desktop web places them in the hourly grid. | Backend `chats::followups`, `installation_mcp`, `project_workspaces` and journeys in `agent-access.spec.ts`, `chats-lifecycle.spec.ts` and `rules-android.spec.ts` |
| Conversation goals (ADR-0107) | Both composers read `/goal <objective>`, `/goal pause`, `/goal resume` and `/goal clear`, and explain the command while it is written. A goal bar above the composer shows the state and objective, opens the full objective, the agent's reason and the turns used, and offers Pause/Resume and Clear. The history marks each automatic turn with a divider. Reading without access to the agent allows pausing and clearing only. Public MCP and `cairn_installation` offer `send_chat_message` with `goal` and `update_chat_goal`. | Backend `chats::goals`, `goals_match_public_mcp_and_installation_tools`; web `goal.test.ts`, goal journey in `chats-lifecycle.spec.ts`; Android `GoalTest`, `GoalJourneyTest`, `ComposerStateTest` |
| Conversation deletion (ADR-0041, ADR-0096) | Neither app has a trash view, a trash command or a restore action: the conversation list shows active conversations only. Deleting is confirmed and irreversible on both — web: the list's Delete button or Delete conversation under Actions, then « Delete now » in “Delete conversation?”; Android: a swipe in the Fil, or a long press there or in the conversation drawer, then « Supprimer définitivement ? » / « Confirmer ». A conversation opened while it is deleted or being purged (`deleted` / `purging`) shows only the irreversible-deletion notice (web “Permanently deleting conversation…”, Android « Suppression définitive en cours… »: it cannot be restored, its messages and working files are being removed) with any cleanup error. Drafts of a deleted conversation are dropped as soon as either lifecycle is observed, whoever deleted it: web checks conversations it keeps drafts for when they leave the list, Android when it shows the conversation (its drafts live only as long as the app). | Web `chat-list.test.ts`, Chromium `chats-lifecycle.spec.ts` (deletion clears drafts); `MemberConversationTest`, `ConversationLifecycleCases` |
| Quiet conversation header | Desktop web switches conversations through workspace search (Ctrl+K / Cmd+K), without a title chevron. Web search holds its displayed results through a pointer gesture so live regrouping cannot dismiss a pressed action; releasing away still cancels it. Android search keeps native keyed result items and its separate new-conversation action. New conversation actions (the workspace button, C, the palette action and its draft suggestion) start fresh even after an uncertain first send on the same route; late creation, upload, send and error responses stay with the originating composition, preserving a newer draft and its submission state. The centered floating title sits between the conversation navigation and panel buttons. On web and Android 12+, the blur behind the controls fades to transparent at the bottom of the header. Older Android versions and software rendering use a matching background fade. Both clients show the title, requester link, agent, status and context in the panel. Android shortens a title beyond three lines there, and shows it whole in **Détails de la conversation**. Web keeps status announcements live without repeating countdowns. Android labels the title with the current state for TalkBack. Web retains Delete conversation under Actions. Android keeps its follow, pause, run and stop actions in the panel’s « Résumé » tab and deletes from the list. Each client keeps its existing status precedence: Android names a pause before a failed or interrupted response and an exclusive suspension before a quota wait, so a paused conversation whose last run failed reads « En pause » on Android and Failed on web, which names a quota wait first and a failure before a pause. | Web `run-status.test.ts`, `context-usage.test.ts`, Chromium `chats-lifecycle.spec.ts` (compact toolbar, phone header, deletion, context at 16 % and 88 %) and `chats-waits-and-teams.spec.ts` (durable waits), `nodes.spec.ts` placement journey; `ConversationPresentationTest`, `ContextCompactionJourneyTest`, `BackgroundWaitCases`, `UnifiedHeaderCases`, `ChatJourneyTest`, `SignalJourneyTest` |
| Renaming a conversation | Both clients rename the open conversation from the conversation panel (web **Rename conversation**, Android « Renommer »), in a form prefilled and selected with the current title that says Cairn will stop naming the conversation automatically (web: a dialog; Android: a bottom sheet, the platform's form surface, as for adding an account). The title is trimmed and kept within 90 characters, counted in characters (Unicode code points) like the installation, without control characters; saving is unavailable while it is blank, too long (the field keeps the text and says the limit and the current length under it) or the same as the conversation's current title, and a longer existing title stays editable. When saving, both clients read the conversation (`GET /chats/{chatId}`) and send `PUT /chats/{chatId}` with its current revision, so nothing that happens meanwhile blocks the rename: a message, a turn, an automatic title or a rename elsewhere. A title that changed since the form opened, shown live or found by that read, is never replaced unseen: the form keeps the field as typed, names the new title (« The title changed to “X” meanwhile; saving replaces it. ») and the next save replaces it. The installation refuses a stale revision; a revision that moved between that read and the rename is read once more, and a second refusal (« This conversation changed. Reload before renaming. ») is shown in the form without closing it; web returns focus to the field, and an earlier error is not shown again on reopening. The installation also marks the title as the person's: neither the first message nor automatic title evaluation replaces it again, and an evaluation in flight is discarded. The live stream updates the header, the Fil and other devices. Public MCP and `cairn_installation` expose the same `rename_chat` operation (`manage` scope) with the same effect. | Backend `chat_titles::a_manual_title_ends_automatic_titles_for_good`, `installation_mcp::chats_and_plugins::a_renamed_conversation_keeps_its_title_through_its_first_message` on both MCP endpoints; web `conversation-contracts.test.ts`, Chromium `chats-lifecycle.spec.ts` rename journey (desktop dropdown, a turn while the dialog is open, a rename elsewhere while it is open and a title found changed when saving, each named then replaced, a moved revision read once more, a second refusal with focus back in the field, phone sheet); `ContextCompactionJourneyTest` (length explained, a title found changed when saving named without `PUT`, then replaced, a second refusal reported after one more read, error not shown again, trimmed `PUT` at the current revision) |
| Plan turns | Both clients offer a Plan toggle in the composer (web “Plan” button, Android “Plan” filter chip), unavailable to enable for OpenCode (Antigravity plan turns are read-only, without a shell, and refused in a repository that defines Antigravity hooks or MCP servers); selected/restored Plan stays selected and blocks sending on an incompatible engine until the user chooses Codex, Claude Code or Antigravity, or explicitly turns Plan off; queued and delivered plan requests carry a Plan badge (web) / « Plan · » time label and « Plan · aucune modification » queue note (Android); the latest proposed plan shows as a card with **Implement** / **Implémenter**, which queues an ordinary message in the same conversation. Both clients disable this approval while the agent is still working or another request is queued or sending, so approving an older card cannot approve a future revision; Implement also sends the displayed proposal event identity and conversation revision, checked atomically by the shared manager send transaction. A stale approval is refused and refreshed on both clients; uncertain retries retain the same approval and message ID; Both clients offer approval only for the latest completed root proposal; a newer unfinished proposal, including an empty start, invalidates the previous approval. Approval freshness follows persisted completion and user-event order, independently of the folded row position or loading older history. Completed proposals also retain their authored request ID through Claude receipts and Codex history replay: restoring old content after a later clarification never renews approval. Both clients and the common transaction enforce this boundary. Older receipts without an authored request ID retain their content. Approval requires a fresh proposal, including for single-request receipts. Both clients fold receipt/history replays by run, native item and authored request across turn boundaries, retaining the first presentation key and latest completed source ID. Distinct authored requests remain separate; older events without request identity fold only within their turn. Child proposals remain attributed subagent activity on both clients, never the conversation Implement target, even when the spawning event is outside loaded history. A plan request never steers a running turn. The installation enforces the read-only boundary (engine sandbox, no connected third-party MCP servers during Plan, restricted `cairn_workspace` and `cairn_installation`) for every client, including public MCP and `cairn_installation` (`send_chat_message` with `plan: true`). Web uses English copy, Android French Material controls. Draft restoration preserves Plan across navigation/reload on both clients; web installation-origin transfer carries the text and its Plan choice together. HTTP queued edits apply explicit Plan on/off and retain it when omitted. | `chats.rs` plan unit tests; Claude/Codex fixture plan-turn tests; workspace and installation MCP plan-turn tests; `activity.test.ts`; `PlanTurnJourneyTest`; HTTP edit regression; browser Plan/draft journeys; draft-transfer tests |
| Composer | Native expanding text field, attachments, model/reasoning controls, preserved drafts when switching chats, send/queue/steer/stop, IME insets. Web transfers drafts between installation origins with the saved Plan choice. Android keeps drafts in the app. | Chat journey; device keyboard and enlarged text |
| Attachments | ＋ opens the attach sheet (recent photos, camera, photo picker, files). The draft shows a horizontal tray: image thumbnails and file cards with a coloured type badge and the name shortened in the middle, upload progress per file, upload failures retried on the next send, and refused files (over 10 MB, or 40 MB per message) that block sending until removed. Sent and queued messages show their files above the bubble: an image mosaic (+N beyond four), document cards picturing a PDF's first page or a text file's opening lines, and one-line cards with page or line counts. Tapping opens a full-screen viewer that pages through the message's files with a filmstrip; a long press saves, shares, copies an image or attaches the file again. The file families, their colours and the server `?preview` / `?summary` endpoints are shared with the web (`apps/web/src/attachments.ts`) | `AttachmentPresentationTest` mirrors the web family table; `AttachmentViewsTest`; `ImagePasteCases` |
| Claude Code default model | Both clients name the default model in its choice when known, using the resolved identifier if the CLI cache and description are absent. The saved choice stays empty (follow Claude Code), including after selecting another model and returning to default. Web uses an English menu and Android a French native sheet. | Claude catalog metadata regression; Claude browser journeys; shared `ModelPickerCases` on JVM/device |
| OpenCode Go usage | Both clients show the rolling, weekly and monthly quota percentages and provider reset times in account details. The shared backend accepts the current nested Go response and the original flat response. Auto skips a currently exhausted subscription and retries it after capacity returns. When the provider reports Use balance, the setting remains read-only and is explained in English on web and French on Android; it can allow paid Zen credits after Go limits. The current endpoint omits this setting. Other API-key providers retain unavailable usage. | OpenCode Go HTTP/account selection tests, OpenCode browser quota journey, shared `OpenCodeGoUsageCases` on JVM/device |
| OpenCode model access | Web and Android keep the current conversation’s model and reasoning after opening/reloading; catalog explains provider access checks and labels provider defaults. A regional Privacy refusal offers OpenCode settings, retry in the same session, or a new conversation while preserving the failed one. Both clients show the shared admission reason for an incompatible model connection instead of a quota card; delegated tasks reject unavailable routes before creating a conversation. Android uses French native controls and Custom Tabs. | OpenCode browser journeys; shared ChatProvider cases on JVM/device; pinned-native session resume and startup deadline/cancellation tests |
| Fallback model of an agent (ADR-0111) | An agent can name a second coding agent, model, reasoning and speed below its model, off by default. Both clients propose another connected coding agent that the agent’s access allows first (never OpenCode, whose model must be chosen by name), refuse the same model twice or an unnamed one of the same coding agent, show the fallback in the agent’s summary (“then Codex” / « puis Codex ») and remove it by saving a null provider. While the turn moves, both say **Switching to the fallback model…** / **Passage au modèle de secours…** and keep another model already chosen for the next message. A conversation on its fallback says so above the composer with the reason; **Return to Codex** / **Revenir** selects the first model as it ran for the next message, focuses the composer, then the notice says where the next message goes. A wait whose fallback cannot run either gives both reasons, the fallback’s in French on Android. The step that announces the move is server text, in English on both. A turn that stops only to move has not ended: neither client counts it as finished, and following it on Android goes on. Both send `fallback_agent` with the saved agent and `conversation_fallback_left`. HTTP, public MCP and `cairn_installation` read and save the same field. | `agent-access.test.ts`, `chat-fallback.test.ts`, `chat-quota.test.ts`, `chat-quota-recovery.test.ts`, browser journey in `claude.spec.ts`; `AgentEditingTest`, `ChatFallbackTest`, `AgentPageCases`, `ChatProviderCases`; server tests in `conversation_lifecycle/fallback.rs` and `worker/background_jobs.rs` |
| Coding agents without an account | The model catalog reports `connected` for an enabled, signed-in account or a usable legacy Codex host login. HTTP, public MCP and `cairn_installation` share the catalog, and `task_models` reports the same status. Both clients treat a failed availability lookup as a failed check. Both clients check connections independently of model discovery before offering a new choice. They keep the saved assistant and model visible when its connection goes away. The compact row names the unavailable assistants and links owners to Connections. Web opens a new tab and keeps the draft in its original tab. Android opens Connections above the draft so Back restores it. | `models.spec.ts`, `ModelPickerCases` on JVM and Android 16, and the backend `list_models` parity test |
| Model picker ordering and merged defaults | Codex preserves its native newest-first `model/list` ordering with the default first, OpenCode sorts versions newest-first within each family, and Claude Code reads `defaultReasoningEffort` from `state.thinking_by_model`, `runtime.default_effort` and `Recommended`/`Default` badges. Both web and Android promote the active default model to the top as a single card (merging Claude's `default` and matching family alias without hiding distinct non-default aliases) instead of duplicating it, offer a discreet follow-default toggle (ON by default) in agent settings to choose between following the default and pinning the concrete model (including Claude's `[1m]` `resolvedModel` when unaliased), and merge known default reasoning and speed values directly into the real options instead of separate default chips (retaining a selectable default speed chip when an inherited non-standard speed is not offered by the selected model). When a model's default reasoning is unknown, web keeps one `Default` chip and Android places `Par défaut` at stop 0 of the slider rather than highlighting the lowest effort. Both label `persistent` (`Persistent` / `Persistant`). Public MCP and `cairn_installation` return the same ordered `list_models` catalogs with unchanged contracts and authorization. | Backend `codex.rs` (`models_are_paginated_cached_and_keep_last_known_options_when_codex_is_down`), `opencode_runtime::tests`, `claude_session::tests`; Android `ModelPickerCases`, `ModelPickerTest`, `BackgroundWaitCases`, `ChatProviderCases`, `ChatJourneyCases`; browser `models.spec.ts`, `chats.spec.ts`, `claude.spec.ts`, `opencode.spec.ts`, `antigravity.spec.ts` |
| Antigravity coding agent (ADR-0090) | Both clients list Antigravity (Google’s `agy`, Gemini mark from Simple Icons) beside Codex, Claude Code and OpenCode in Connections (Space → Connections on web, Settings on a phone; Espace → Connexions on Android), the coding-agent pickers, coding-agent native defaults (Settings → Installation → Coding agent defaults on web; Réglages → Agents de code → Antigravity on Android) and conversation brands. An account connects in one of three ways: a Gemini API key; Google Cloud credentials (service-account or `authorized_user` JSON pasted or picked from a file, optional project and region, sent as one JSON string `{"credentials","project","location"}` in the account key, a blank project/region left to the server, which defaults the region to `global`); or the owner’s own Google account, shown with a notice that Google’s Antigravity terms allow it but forbid sharing one account’s access between several people, which follows the Claude-style Google link and pasted authorization code without a confirmation step. Key and credential accounts replace their key or credentials; a Google account reconnects by signing in again directly. The owner can check an active Google account’s quota with the existing Connections usage button. Web summaries show the Gemini Models five-hour and weekly bars with their periods and percentages when available; an Android row gives the same two percentages in its line of text and keeps the bars for the account's page. Both account details show the remaining percentage and reset time by model group, flagging stale readings and failures. Agents with installation management access can read the latest snapshot through either MCP interface. Key and Google Cloud usage remains in the provider dashboards. Quota snapshots are informational, and accounts keep the user’s order like OpenCode, the agent requires YOLO access (server rule), the model picker allows no model (the leased account kind's default then runs) and offers reasoning levels but no speed, the account row shows a Google account's email, Plan turns and side questions are available, and the native form labels `enableTerminalSandbox` and Antigravity’s managed settings. Android shows the three connection kinds as native radio cards in the shared account sheet, French copy, and coding-agent tiles two per row; it does not call the account-providers endpoint for Antigravity since its kinds are fixed. | `AccountsJourneyTest` (Gemini key, Google Cloud composition, Google notice/sign-in/reconnect), `AntigravityAccountsTest`, `ModelPickerTest.antigravityChoosesAModelWithReasoningAndNoSpeed`, `SpeedsTest`, `AccountsDeviceTest.antigravityGoogleQuotaAppearsAfterAnExplicitRefresh`, Chromium and WebKit `tests/e2e/antigravity.spec.ts` |
| Delivery | Initial send and initiating run message appear in transcript; only waiting follow-ups appear in queue, held behind a scheduled wait; acknowledgements deduplicate optimistic messages; submission retries retain their UUID only for the same chat, queued-message edit and content, and starting a new conversation clears the attempt and its error (Android already scopes its key by chat/edit; its errors are an app-wide dismissible notice cleared by the next action); question responses use the same server privacy redaction for HTTP/MCP and SSE, including queued/sending secret replies and answer maps | Six presentation regressions; existing message/network cases |
| Delivery receipts and recovery | Implementation approvals require a fresh review of the current plan and only offer dismissal. Web and Android label pending steering and foreground Claude subagents, then show the acknowledging agent on the message. A queued conversation waiting for a node explains automatic recovery. “Delivery unconfirmed” / « Livraison non confirmée » shows text and attachments, including image-only requests. Resend queues one copy with all its files and settings. Dismiss hides the shared notice. Neither changes the draft or lifts a pause. Returned drafts remain author-only. | Both MCP endpoints and the apps use `resolve_chat_delivery`. Covered by `chats-lifecycle.spec.ts`, `chat-attachments.spec.ts`, `ConversationPresentationTest`, `ImagePasteCases` and `installation_mcp`. |
| Failed turns and steering (ADR-0091) | A failed, interrupted or stopped turn no longer leaves a paused queue to resume: the messages a person wrote that it never delivered come back to that person's composer only (`returnedTo`), ahead of any draft, with their attachments, and are withdrawn from the conversation by their author only; messages from rules and agents, answers and messages the agent may have received stay queued behind a pause. The server's `turnReturned` decides whether the quota card and the OpenCode retry are offered; the restored composer keeps the message's plan request and agent choices. The next message starts a new turn; a turn whose message came back cannot be replayed, and saving an edit keeps a queued message's mode. After a Stop or failure, the next message resumes an empty paused queue; a queue paused after a successful turn keeps holding messages, and a waiting message is sent rather than replaying the stopped turn. While the agent works, the main send button steers the turn (“Send now” / « Envoyer maintenant ») and a clock button queues for the next turn (“Send after this turn” / « Envoyer après ce tour »; web also Alt+Enter); a message changing the coding agent, model, reasoning or speed, or a plan request during a turn that can change files, is queued instead. Web uses English, Android French; no other difference. Public MCP and `cairn_installation` send and steer with the same commands; a returned message is withdrawn only by its author, from the apps or the public MCP they authorized. | Backend `chats` settle, held and withdrawal tests and `hook_rule_conversations` failure gate; web `chat-delivery.test.ts` (returned messages, restored composer, resume on send) and `chats-lifecycle.spec.ts` stop journey; Android `ConversationPresentationTest` (same helpers), `ChatJourneyCases`, `ConversationLifecycleCases` |
| Queue and questions | Withdraw an obsolete question without answering (web: “No longer needed”; Android: “Ce n’est plus utile”); an explicit completed outcome (reported only to clear an earlier blocked report, ADR-0099) removes pending prompts on both clients, and a turn ending without an outcome or scheduled wait removes those asked in earlier turns (plan turns keep them); ordinary turn boundaries and coding-agent changes preserve common questionnaires. Agent tools list and withdraw questions in the current conversation. Queue strip next to the composer (first follow-up visible, expandable), pause/resume, edit/remove/steer, single/multiple choices with optional bounds, selection counts with guidance for missing/excess choices, unsupported legacy option formats held with an installation-update explanation and withdrawal available, independently retained comments or text-only/private answers, visible recommendations without preselection, immutable submitted answers with readable labels and comments in conversation history; common async questionnaires persist across turns/provider changes and retire on an explicit completed outcome | Chat journey; `QuestionWithdrawalTest` / `QuestionWithdrawalDeviceTest` (withdrawal and multiple-choice/comment submission); web `questionnaire.spec.ts`; network/Compose suite |
| Side questions | While Claude Code, Codex or Antigravity works on a reply, ask a general question from the conversation panel even before the first reply, or ask about a passage selected in an agent reply (web: a floating “Ask about selection” button; Android: “Demander à côté” in the native text-selection menu, per Markdown block). Replies carry no per-reply ask action; a reply's question count reopens its questions, and asking from that filtered panel is about the whole reply by default. Claude answers from its current context, denying requested tools, beside the running turn; the question never steers it, joins the queue or enters the history. Both apps disclose that operator-managed hooks may run before a denied Claude tool call and have side effects, that Codex answers in a single reply and fails the question rather than run a tool it attempts (an enabled web search can still run, read-only, on OpenAI’s servers), and that Antigravity answers from the conversation recorded up to its last finished step. The thread floats on desktop and fills the screen on mobile. Tapping the excerpt inside a question returns to the original reply. Each reply retains its count and the conversation panel shows pending and unread status. Both apps let the user switch a reply-focused draft to a general question while keeping its text. Both apps identify the reply by its stored event when native item IDs repeat, and preserve the focused reply when asking another question. An open reply-filtered panel follows later snapshots of that same reply, including questions anchored by agent tools to a newer snapshot, without following a reused item ID in a later attempt. It marks only its visible answers as read. Pending questions can be withdrawn. OpenCode conversations never offer the action, nor do Claude Code releases before 2.1.308 or Codex releases before 0.172.0 (ADR-0093), nor does a reply that is starting, stopping or compacting, or a conversation between replies; the panel, when earlier questions open it, says why. Answers and failures are announced to screen readers (web live regions, Android polite live regions). Platform difference: the web shows the server's `sideQuestionReason`; Android words the same reason in French from the server's `sideQuestionUnavailable` code; a refused ask or withdrawal (too many waiting questions, a reply that just ended) shows the server's error text, as other server errors do. When an excerpt targets a reply outside the loaded history, the panel reopens on it and says so. Public MCP and `cairn_installation` expose `list_chat_side_questions`, `ask_chat_side_question` and `cancel_chat_side_question`. | Backend `side_questions` unit tests, Claude adapter side-question tests, installation MCP side-question regression; Codex adapter side-question tests, `native_side_questions` CLI qualification; Chromium/WebKit `side-questions.spec.ts`; `SideQuestionTest` / `SideQuestionDeviceTest`; `MarkdownSideQuestionTest` |
| Subagents | Subagents started together form a team card in the conversation and the run log (state, current step or report, elapsed time); each opens its full activity (prompt, steps, report, nested teams) in a sheet with one tab per teammate; the conversation panel lists working subagents. The open panel replaces the working indicator when the agent only waits for them. A queued message no longer moves the controls during a press. The press opens on release when it ends over the visible control where it was pressed or where it is now, within the platform's touch tolerance (on the web 16 px for touch and pen and 1 px for a mouse, whose coordinates WebKit truncates; on Android the minimum touch target, plus touch slop around where it was pressed). The web decides every mouse press on release, and a touch or pen press on release only when its control moved or no longer lies under the release point (a chip that shrinks lets its neighbour slide under the finger); an unmoved touch or pen tap stays the browser's own click, as before, unless the control moves or another control slides under the release point before that click arrives, when the web opens the activity itself (WebKit may instead send no click at all, so that tap opens nothing, as before). After a release it decides, it ignores the mouse events and click the browser then sends to whatever moved under the pointer; Android replaces Compose's tap on the drawn control, which cancels as soon as the finger leaves the moved control, with one that behaves as Compose's tap while the control's origin stays put (even if it resizes or the row clips it differently) and, once it moved, cancels only when the finger leaves both the visible control's touch target where it is now and the area within touch slop of where it was pressed, judging the release by that same rule; it keeps the Surface's keyboard and accessibility activation; a press that starts in a chip's minimum touch-target band, outside its drawn edge, keeps Compose's tap. A swipe on the chip row scrolls it and a tap that stops its fling opens nothing on either client; the web recognises that tap as a touch or pen press within 100 ms of the row's last scroll and leaves it to the browser, which sends no click (observed in Chromium; WebKit and Firefox unverified) | `SubagentsTest` mirrors the web subagent cases; `SubagentViewsTest`; `SubagentJourneyTest` / `SubagentDeviceTest`; web `press.test.ts`; browser subagent drawer journeys (moved mouse press in Chromium and WebKit; a click just inside a chip's edge in WebKit; in Chromium, a held touch, a drifting tap and a shift between release and the browser's tap; WebKit touch, Firefox and pen are not automated) |
| Claude Code engine status | Claude Code reports its own API retries (`engine.retry`), the subscription usage limit (`provider.limit`) and its warnings (`engine.notice`, CLI 2.1.283 and later). None is a failure or a Cairn wait. The conversation shows the latest retry as a neutral notice (web “Claude Code is retrying the request · attempt N/M” with reason, HTTP status and delay; Android « Claude Code relance la requête · tentative N/M ») until the agent's reply streams, a tool (a subagent among them) starts or the turn completes, when the run log marks it recovered (web “Recovered”, Android « Rétablie »); a retry Claude Code gave up on, or whose execution is stopped, interrupted, failed by the runner or replaced by a new attempt, leaves the conversation without being marked recovered; a limit warning, a limit covered by extra usage, or a limit that stops requests shows its window and reset time in the reader's time until the limit no longer applies, its reset time passes, or its execution ends or fails (a new attempt, perhaps on another account, reports its own); a limit that stops the turn fails it with `usage_limit_reached` and its reset, which the usage banner shows when the provider's wording gives none; warning and suggestion notices, and notices that stop the turn, show in the conversation, others only in the run log. A resumed Claude subagent keeps its row, steps and identity, reads “resumed” / « relancé », and shows its new report; resumed by a later execution, it shows as a new row of that execution, marked resumed. Public MCP and `cairn_installation` return the same events through `read_chat_history`. These events exist only for Claude Code; Codex and OpenCode keep their own reconnect notices. | Web `engine-status.test.ts`, `subagents.test.ts`; Android `EngineStatusTest`, `SubagentsTest`, `EngineStatusViewsTest` / `EngineStatusDeviceTest`; backend `claude.rs` engine/limit/resumed-subagent fixtures, worker persistence and MCP `get_run` tests |
| Agent plan | The plan Codex, Claude Code and OpenCode keep while they work (one `todo_list` item whatever its source) shows as a card where the agent first wrote it, kept current and folded once finished; each later change leaves a line naming the steps finished, started, added or dropped; while the agent follows the current request's plan, a bar above the composer shows its progress and the step in progress, and opens the whole plan with its explanation | `AgentPlanTest` mirrors `agent-plan.test.ts`; `PlanViewsTest`; browser plan journeys in `chats-waits-and-teams.spec.ts` |
| Completion | Completion is implicit: no outcome below a completed reply (ADR-0099); a blocked report shows its reason below the final reply with expandable evidence and attribution; routine session rows hidden in chat; failures remain visible | Presentation/activity cases; device evidence expansion |
| Creation retries | Agents and local projects retain the acquired ID before any refresh step. Agent and project creation forms keep one UUID and the original POST payload across an uncertain response; retries recover the created record before applying edited fields with PUT. Save, uncertain-creation, latest-changes, token and reload failures have distinct feedback (English on web, French on Android), agents included: a replayed agent creation whose follow-up update fails reads « Agent enregistré, mais les dernières modifications n’ont pas été enregistrées. Réessayez. » with the server's detail, and a failed workspace reload after an agent save reads « Agent enregistré, mais le rechargement a échoué. Réessayez. » (saving again only reloads) instead of being swallowed; an edit rejected on a resource opened for editing reads as a plain save failure. A failed save brings its message into view. Web scrolls the alert above the sticky actions. The native Material editor clears field focus on Save and returns to the message at the top after a failure, even when a retry repeats the same message. A plugin project import retains the selected item and stores the returned project before refresh. | Shared `ResourceSaveCases` (projects) and `AgentPageCases` (agents created on their page) on JVM/device; browser creation retry journeys; backend creation replay tests |
| Automatic retry | Conversation and run detail count down the shared `Run.retry.nextAttemptAt` locally each second, rounding up and showing “Retrying now” at expiry. Antigravity model capacity and rate limits use the same bounded retry flow with the provider delay when available. Confirmed quota resets and Antigravity request refusals have distinct recovery notices in both clients. | `ConversationPresentationTest`, `RetryNoticeCases` JVM/device, web `run-retry.test.ts` and retry browser journey |
| Conversation failures | Both clients show one failure notice per failure with the provider's reason. A repeated reason (also when the final failed status gives it again) adds no notice, nor does the adapter's generic “Conversation interrupted.” after a turn failure (after a mere error report it shows that the turn ended), and an adapter's report of a stop Cairn requested (“Conversation stopped.”, “Claude execution stopped.”, “OpenCode execution stopped.”) leaves only the cancelled or interrupted status; a final status with a reason not shown yet (a time limit, a stopped process) shows it as its detail. When Cairn schedules an automatic retry, the failure notice stops reading as an error (web's warning style, Android's neutral notice) and is titled “Temporary error — automatic retry N/M” on web and « Erreur temporaire — nouvelle tentative automatique N/M » on Android; the next attempt's notice with the same reason replaces it, ending as “The agent ran into an error after N automatic retries” / « L’agent a rencontré une erreur après N nouvelles tentatives automatiques ». If the run ends or is stopped during the wait, the notice reads as the failure again. An agent reply that only repeats the failure (Claude Code's API errors) folds into it. The countdown stays in the waiting notice, and the failed-run banner above the composer hides once its reason shows as a notice. A turn's reconnect attempts, with or without the provider's retry flag, share one connection notice showing the latest, which the failure ending the turn replaces; a connection notice hidden after work continued does not stand for later failures. Run diagnostics keep the final status, without repeating a reason already reported. | Web `activity.test.ts` and chat browser journeys; Android `TimelineTest`, `ConversationPresentationTest`, `RetryNoticeCases` JVM/device |
| Runs | Conversation/result/files, history, stop/retry/resume, errors/account waiting, usage, snapshots, project source revision, workspace cleanup guard | Workspace journey; history/scroll regressions |
| Agents | Every permission is set on the agent's page (web `/agents/:id`, Android full-screen destination `agents/{id}`, also used for creation): tabs Activity / Access / Settings on the web, Activité / Accès / Réglages on Android, with effective summaries, state chips and « N points à vérifier »; pushed sections for projects, skills (name + scope label), MCP connections and tools, Secrets & plugins (GitHub accounts are plugin instances there), nodes, execution mode, special powers, identity, engine and advanced. « Tous, y compris futurs » / « Choisir » lists with search from 8 items (choosing starts with no project, skill, MCP connection or tool selected, and with every current node), filters, counts and « Retirer » for missing targets. One draft with the « N modifications non enregistrées · Annuler · Enregistrer » bar, Back confirmation, review dialog (`POST /agents/{id}/preview`) listing the same additions (exclusive reservation, installation management, plugin/1Password grant) and reductions (projects, skills, MCP connections or « Tous » turned into a choice, MCP tools restricted, stricter execution mode, node execution, exclusive reservation, plugin/1Password grant, installation management) as the web, interrupted work and delegation reapproval (preselected only for delegations this save suspends; one `alreadySuspended` by an earlier change stays unchecked with « Déjà suspendu par une modification précédente. Ne le réapprouvez qu’après avoir vérifié ses accès actuels. »), inline errors, 409 « Recharger » rebasing the draft on the newest version (settings left untouched take the newer value, including the time limit field; selections — projects, skills, MCP connections and tools per connection, nodes, exclusive reservations, plugin grants — merge entry by entry: the newer entries without those removed in the draft, plus those added, a switch between « Tous » and a choice keeping whichever side made it; tool choices of deleted connections are dropped; machines and plugin instances are fetched again; an edited limit is kept). A new agent starts restricted: no projects, skills, MCP connections or tools, the current runner only, no installation management, exclusivity or plugins; sandbox YOLO (server defaults for existing agents are unchanged). GitHub accounts are ordinary plugin instances granted in « Secrets & plugins »; multiple instances may have full or selected access, with at most one explicitly chosen run-credential supplier per package. Removing the supplier does not choose a replacement. MCP tool choices of connections no longer granted stay in the draft (granting the connection again restores its restriction) and are left out of the save body (all kept with « Toutes »). While the machine list is loading or failed, node, exclusivity and powers summaries read « Non chargé » and node controls stay disabled. A missing skill is reported once skills have loaded, even when none exist. Work the preview reports as stopped is reviewed even without a listed reduction (« Accès modifié. … »); MCP tools chosen on a connection granted in the same edit are not a restriction. Both clients require `POST /agents/{id}/preview`; a failed or unavailable preview leaves edits unsaved and reports the error. The MCP section always offers « Toutes, y compris futures » / « Choisir », even before any connection exists (the empty state shows under « Choisir »); unticking a connection keeps its tool choices in the draft, and tool choices of deleted connections are never sent (the connection list is read again on « Recharger »). After a failed re-read on « Recharger », « Secrets & plugins » becomes unknown/read-only rather than showing the earlier state. A switch of execution backend on either side of a « Recharger » keeps that side's node lists whole (the owner's first); native → VM is listed as removing « exécution native ». Web agent cards show « Exécution native » and « Exclusivité » only where it takes effect. Platform difference: the web agent list summarises access and names plugin packages for owners; the Android list shows what each agent does. Dismissing the configuration of a newly enrolled native node cancels the « Qui peut utiliser » step; only a saved configuration continues to it. Platform difference: the unsaved-changes count is one per changed setting on Android, one per changed entry on the web. If the machine list fails to load, node access (including « Exécution native sur l’hôte ») is read-only with « Réessayer », the held run permissions and exclusive reservations are listed by id, and access is never restricted from an empty list; run permissions on nodes that are gone, revoked or of the other execution backend are listed as removable « Introuvable » / « Indisponible » rows and raised in « points à vérifier »; a native agent without a node cannot be saved (« Choisissez au moins une node native : l’exécution native ne s’applique jamais à toutes les nodes. »); likewise, if the plugin catalog fails to load, « Secrets & plugins » is read-only with « Réessayer », the held instance ids are listed, grants are kept as they are and none is reported missing. « Points à vérifier » list a selected project that no longer exists, a missing skill, a disabled MCP connection the agent holds (one by one or through « Toutes »), inactive exclusive reservations, missing, unavailable or disabled plugin instances and suspended delegations. The review opens for a power or secret added, work the preview says stops, a delegation this save suspends; a delegation already suspended by an earlier change does not open it alone. Reordered MCP tool choices are not a change. A created agent's recovery update sends the revision returned by its creation, so a concurrent change shows the conflict instead of being overwritten. Web agent cards show a short access summary | `AgentEditingTest` (draft, summaries, review, rebase including the time limit, new-agent draft, omitted empty grants, unavailable held grants); shared `AgentPageCases` on Robolectric (`AgentPageTest`) and device (`AgentPageDeviceTest`); `InstallationAccessCases` |
| Gmail and GitHub webhook setup | Both apps use the same connection setup fields and dashboard blocks. Gmail shows the Pub/Sub URL and watch status. GitHub lists repositories, their verification status and the URL and signing secret action for the signed-in installation owner. Agent and public MCP requests can read status and refresh it through plugin management. | Beacon `provider_webhooks` relay integration and the shared native plugin panel renderers |
| Agent plugin grant recovery | Web and Android list tool, command and hook contributions for explicit per-instance grants; this configures access to a hook contribution, not the no-code editor that authors hooks. During a 409 reload the grant editor is disabled. Saved resource roots whose types are no longer declared by a contribution are shown as stale and fail closed; owners can remove them, with the final root removal clearly making the contribution unrestricted. | Browser `contribution grants use resource ancestry, review, conflicts and explicit credential suppliers`; Android `AgentPageCases.removedResourceTypeIsShownAsStaleUntilItsRestrictionIsRemoved` and `AgentPageCases.pluginGrantEditorIsDisabledWhileConflictReloadReadsGrants` on Robolectric/device |
| Plugin grant review context | Before saving plugin grants, both apps review which plugin access changes and what those grants allow. A new agent starts without plugin access until its owner selects contributions. Full instance revocation uses the reduction warning on both clients and still requires confirmation. Instructions appear as a grant only when Rust `str::trim` would retain text; web and Android use Rust's Unicode whitespace set, including U+0085 and excluding U+001C–U+001F. These screens configure plugin rights only; no-code hook rules are configured separately. | Web plugin-grants unit tests, Android `PluginGrantsTest`, backend `agent_grants`, browser `contribution grants use resource ancestry, review, conflicts and explicit credential suppliers`, Android `AgentPageCases` on Robolectric/device |
| Typed agent contracts (#403) | Both editors use generated profile/settings/permissions, complete revision-checked create/replace and read-only preview commands, creation retry identities, and generated avatar configuration/generation/upload calls. No visual redesign. Explicit nulls preserve all-resource selections; unknown providers fail decoding. Unsaved profiles never request a portrait. Native owner confirmations stay in the review command; agents cannot broaden their own grants. | Shared agent wire corpus (Rust/TS/Kotlin), `AgentEditingTest`, `AgentPageCases` JVM/device, web agent access/avatar journeys, both MCP interfaces |
| Main agent | Projects, skills and MCP are shown as locked « 🔒 Fixé » rows, with a short notice and the explanation behind its "i"; nodes, exclusive reservations, 1Password/plugins, installation management, execution mode, model and advanced settings stay editable. Android no longer offers restrictions the server rejects | `AgentPageCases.mainAgentShowsFixedAccessAndKeepsItsEditableGrants` |
| Old node disks | Both apps confirm permanent deletion, recover progress by operation ID after a connection loss, show processed disks, released MiB, refusals and pending retries, then close the dialog. Web also shows a notification. Automatic cleanup runs on the manager. |
| Nodes and exclusive reservations | Every node supports the same exclusive grants and reservation display/release on web and Android. Native and automatic agents can hold native grants; execution-backend mismatches remain refused. Public MCP and `cairn_installation` share the same profile grants and capability projection, with owner-only grant changes. Native CPU suspension affects managed cgroups; external host applications and GPU allocations continue, and administrator enforcement is cooperative. Execution and « Réserver en exclusivité » are granted per node on the agent page (`access.nodes`, and the live grant `exclusiveNodes` at the agent's top level, outside `access`); exclusivity needs execution, and turning execution off removes it. A machine's page (Android) and machine panel (web) list who can run there and who can reserve it, read-only, with « Gérer » opening the agents; « Configurer » no longer edits or sends `exclusiveAgents`. After enrolling a machine, a single last step « Qui peut utiliser « X » ? » (« Plus tard » / « Terminer ») calls `PUT /nodes/{id}/agents` with `{ agentIds, add: true }`: only the newly chosen agents are sent and granted, never revoking anyone; agents already allowed on that machine are shown checked and locked (« Déjà autorisé sur cette machine »), and agents allowed on every node are not sent. Nothing is sent when no agent is newly chosen. New agents default to Firecracker. The « Qui peut utiliser » step lists agents of another backend disabled with the reason (the server refuses them); a newly enrolled native node is configured first (native execution, trusted people), then opens the same add-only step offering native agents. A node's « Passer en natif » / « Passer en VM » (web “Switch to native” / “Switch to VM”) action pre-fills the add-machine step with its name and the other backend (no backend choice), runs the usual configuration and agent steps for the new node, then offers « Retirer l’ancien runtime VM/natif ? » / “Retire the previous Firecracker VM/native process runtime?” (both usually share the machine name, so both dialogs name the previous and the new runtime): it lists agents granted the previous node by name, explains that pinned and preferred conversations return to automatic placement while conversations keep their backend, shows the previous runtime's uninstall command, and revokes with `releasePlacements`. The enrollment assigns the replacement identity before connection, so concurrent enrollments cannot advance this switch. The same setup and retirement controls are available through public Cairn MCP and `cairn_installation` (`list_nodes`, `list_native_callers`, `create_node_enrollment`, `update_node`, `update_node_storage`, `revoke_node`), with management scopes and revocable installation grants. Android uses French Material toggles on nodes; web uses a backend selector and checkbox rows. Firecracker remains the default. | Native policy/lease tests; native browser and Compose cases (`NodePlacementCases`, `AgentPageCases`, `AgentEditingTest`); device validation recorded in PR |
| Adding a machine without an address | Both clients create the enrollment without an address by default; the returned command (`…/install/node.sh` with the installation ID, backend and manager certificate pin) installs the node gateway, which Beacon introduces to the manager: no address, certificate or open port. Both explain that the machine connects directly when the networks allow it and that otherwise its traffic, conversation disks included, transits Cairn's servers encrypted end to end, and offer an optional direct manager address (web « Connect directly instead » disclosure, Android « Se connecter directement plutôt » button) sent as `managerUrl` only when filled. Uninstall commands also remove the gateway once no other Cairn runtime remains on the machine. Both native uninstall commands refuse removal while migrated XFS pool units remain installed and direct the operator to the native-node removal procedure. The public MCP and `cairn_installation` `create_node_enrollment` behave the same (`route: beacon` without `managerUrl`). | Beacon `node_channel` tests (real Beacon, installation and gateway); `nodes` enrollment tests; Chromium beacon installation journey; Android device validation pending |
| Projects | Remote branch or committed local snapshot, path and base branch, starting revision in run details | Contract decoding; form/API comparison |
| Skills and MCPs | Skill content/files, scopes and validation (both open a skill on its rendered instructions, with its source, file count and size there rather than in the list; Android puts its files and, for owners, the agents that receive it in two other tabs), MCP configuration/authentication/discovery/tool restrictions | Existing API and MCP/Compose cases; form/API comparison |
| Account/installation scope cleanup | Android centralizes streams, read markers, drafts, notification scope and session cleanup in a private ViewModel transition. Same account/installation/role/CSRF preserves cached history and files; changing any clears them. Beacon outages retain a restorable session. When the last access is removed, the page of an account without an installation now hosts the snackbar, so the access-change and account notices appear there (web reports an inaccessible installation inline). Further empty installation lists on Android preserve the notice and let the user cancel a pending GitHub link. Web behavior is unchanged. | `SignInScreensTest`, `ScopeTransitionTest`; shared `CairnAccountCases` HTTP 403 journey in JVM/device wrappers; `OlderPagesScopeTest` API/page cancellation; web `api-connection.test.ts` |
| Connections and access | OAuth, Codex and Claude Code accounts/usage, token grants, authorization, logout and encrypted sessions | Existing network/authorization/cache suite |
| Plugins | Instance and panel forms share defaults on opening, typed numbers, omitted blank text/numbers, explicit false/empty choices, exact choice identifiers (including admitted whitespace), hidden declared values and no secret prefilling. Text trimming and secret blankness on both clients follow existing Kotlin `Char.isWhitespace` (Java WhiteSpace/SpaceChar union): U+001C–U+001F are blank; U+0085 and U+FEFF remain meaningful. Instance secrets are trimmed; nonblank action secrets retain raw bytes. Shared boundary corpus checks the actual Kotlin/JDK runtime and both production helpers; server instance control rejection remains independent. Required selects use null/empty missingness, including whitespace-only option IDs, while required text still uses blankness. Unchanged returned forms retain drafts; changed form definitions reset their controls on both clients. Web centralizes these rules in `plugin-form-values.ts`; Android retains native controls and the existing `formValue`/`pluginSettings` contract, with a shared JSON scenario corpus (`PluginFormValuesTest`). Shared server admission rejects inconsistent manifest constraints/defaults (text cap 10,000; secret cap 16,384); package upload uses the web file selector and the Android native folder picker; both review the same validated manifest. A package with no usable version shows its stored version errors in review, and its page offers that review on both clients. Catalogue, instances, manifest-driven settings and secrets, read-only agent grants (set on agent pages), version/file review and approval, declarative panels/actions/tests, native Discord setup and delegation/access/activity, 1Password instances (a Permissions step with the owner-only « Create items and edit fields » switch; the agent page's 1Password note says writing needs that switch, and the "i" beside it that nothing is deleted); JSON/TOML manifest review and package-owned program check/install/restore (native folder uploads on Android) | `PluginsJourneyTest`, shared `PluginsCases` / `PluginsDeviceTest`; browser plugin journeys |
| Typed plugin instances (A12) | Web and Android use generated instance/configuration, form and sign-in models and the same generated typed management command. Existing native presentation, OAuth account binding, shared setup, initial additive owner grants, people approval/removal, test/panel/action, pause/delete/disconnect and visible errors remain equivalent. Replacements carry the instance revision; agents keep the explicit grant/native-authority refusal. Public views omit credentials and internal authority. | Shared plugin Rust/TS/Kotlin corpus; plugin browser journeys; `PluginsCases` / `PluginsDeviceTest`; backend plugins, plugin_agents, Discord, Gmail, program installers and live-revocation scenarios |
| Typed plugin packages and preparation (A13) | Both apps consume the generated catalog, manifest, setup, package, program and operation contracts. Package upload selects files on web and a directory with Android’s system picker; cancellation is inert. Approval, activation and program check/install/restore retain asynchronous polling and the same owner checks. No visual redesign. | Shared package wire corpus (Rust/TS/Kotlin); `PluginPackagesTest`; `PluginsCases.packageUploadUsesTheNativeFolderPickerAndCancellationIsInert`; browser package/program journeys; backend cancellation, concurrency and live-revocation cases |
| Plugin device sign-in | A package whose credential declares `deviceFlow` (GitHub) offers sign-in in the instance editor beside the token field, which stays available: start, show the user code (copyable), open `verificationUriComplete` or `verificationUri`, poll every 2 s (404 = expired), cancel; the form handler and the save then send `credentialFlow`, never a token. Platform difference: Android shows the code in large monospace with a native copy button and opens the page in a Custom Tab; leaving the editor or pasting a token cancels an unfinished sign-in. | `PluginsCases` device sign-in cases on JVM/device; web plugin unit tests and plugin journey; backend `github_plugin` device-flow test |
| Plugin OAuth accounts | Manifest-declared authorization-code sign-in with PKCE, client settings/secrets, a copyable central Beacon callback URL shared by all installations, browser consent, polling, verified mailbox identity, reconnect and disconnect. OAuth instances hide the manual token/device-code fields. Several accounts have separate instance grants. Android uses Custom Tabs and native copy controls; the callback is completed by the authenticated web page. Public MCP and the opted-in installation tool provide the same account lifecycle without returning credentials. | Shared `PluginsCases.oauthAccountsUseTheSameEditorWithoutATokenOrDeviceCode`; Chromium/mobile WebKit `gmail-plugin` journeys; backend `gmail_plugin`, central multi-installation OAuth relay and installation MCP grant tests |
| Plugin setup assistant | Instance creation and editing follow the setup the installation resolves (`setup` on each catalog package and version). Each step shows « Étape N sur M », its title and description, the choice to reuse a shared step (« Réutiliser la configuration de … » with the short client ID in monospace, preselected for a new instance; « En configurer une nouvelle ») sending `sharedFrom` to the form, sign-in and save without the secret reaching the app, the checklist (ticks, link buttons that tick their task, the callback URL with a copy button), the warning, the step's fields with presets as radio cards (« Permissions personnalisées, réglées ci-dessous. » and an « Affiner » section open while no preset matches) and « Risque faible / moyen / élevé » pills on switches, the credential (token, or sign-in labelled with the step title, « Se reconnecter » when editing, « Se connecter avec un autre compte » once signed in; « Connecté. » or, on the last step, « Connecté. Enregistrez pour garder ce … »), the package's form view where the web shows it, the delegation (every agent can be chosen: « Accès large » / “Broad access” on agents that can manage the installation or open several projects, and for « Tout le monde » also write, use MCP connections or plugins, with a warning naming what the chosen agent lets these people do, including grants to the edited instance and draft grants on the agents step; an agent with one project answers in it, a broader one outside projects) and, for a new instance, the agents to grant (`agentIds` only when ticked; an agent holding another instance of a package with `files`/`git` run credentials is disabled with « Utilise … »; editing stays read-only with « Gérer sur les fiches agents › »). Name and « Active » come on the last step (every step when editing); `nameFrom` names a new instance after the verified value unless the owner typed a name. The footer says what the step still needs, with « Annuler »/« Retour », « Suivant » (editing) and « Continuer »/« Enregistrer »; steps after the first incomplete one can't be opened for a new instance. A package with no step gets one « Détails » step. The plugin page without instances shows the summary, effort pill, numbered steps (« Une fois » for shared ones) and « Commencer la configuration »; until the first instance exists, the web catalogue shows the effort pill and the Android row says it in its line of text (« Se connecter », « Coller un jeton », « Votre propre app »). Platform differences: steps are a horizontal rail under the top bar and the actions a bottom bar; system Back goes to the previous step before closing; host-written step titles are shown in French (« Réglages », « Se connecter avec … », « Qui peut lui parler », « Détails ») while titles, checklists and presets written by a package stay in its language; the save button reads « Enregistrer » without the instance noun. | `PluginSetupTest` on the shared `tests/fixtures/plugin-setup.json` corpus (resolved steps, presets, sources); `PluginDelegationTest` and web `plugin-delegation` unit tests on the warning; shared `PluginsCases` (Gmail reuse/presets/sign-in/naming/grants, 1Password checklist and grants, GitHub-style one account per agent, Discord, OAuth and device sign-in through the steps) on JVM and device; web `plugin-setup` unit tests and browser plugin journeys; backend `gmail_plugin` shared-setup test |
| Plugin projects | Project creation offers the server folder or each plugin project source (`projectSources` of active packages with an enabled instance), then an instance when there are several, then a picker (`GET /plugins/{id}/projects`) with badges, default branch, update date, client-side search loading further pages, imported rows disabled, and `POST /projects/import`. Platform difference: Android picks the source and instance from native dropdowns. | `PluginProjectPickerTest`, `ResourceSaveCases`; web picker unit tests and project import journey; backend `github_plugin` import test |
| Plugin skill sources | Skill import offers Archive or a plugin skill source: source (and instance when there are several), the source's fields drawn with the plugin settings renderer, optional folder, candidate folders. Sources show label, folder, short version and a link when the plugin gives one; status lists the latest version, message and date; update sends `{ version, base }`. Platform difference: Android chooses the source from a dropdown, the web from segments. | `SkillBundlesTest`, `SkillWorkbenchCases`; web skill unit tests and skill journey; backend skills tests |
| Plugin waits | Both clients use the plugin’s waiting and result displays, with generic fallbacks. For GitHub, a validated repository and target also enable direct PR and Actions links. Android uses French interface text and the system link handler. | `ChatWaitTest`, `BackgroundWaitCases`, web wait tests and backend `wait_for` tests |
| Notices | Errors, waits and account requests beside the work share one notice: a quiet card whose tinted icon carries the tone (info, warning, danger), with the text in the regular text color rather than filled in red or yellow. Web's `UiNotice` backs `UiAlert` (danger, `role=alert`), activity notices and the conversation and run wait notices; Android's `Notice` backs `ErrorNotice`, the conversation wait notice and the run's failure and wait notices, clamping long text until tapped. | Web unit and browser journeys asserting the alerts' text and roles; Android suites asserting « Masquer l’erreur » and the wait reasons |
| Grouped waits | Active waits show a compact result count, pending work or a problem, and the deadline. Expand to see the `all` or `any` rule, the reason and ten conditions per page. Each row shows its status and any job details, delegated conversation or GitHub links. The first result for `any` is marked and unneeded rows dim. Paused and historical groups retain the mode chip and segmented meter. The list folds after resumption. | Web `chat-wait.test.ts`, `chat-wait-card.test.ts`, `ChatWaitTest`, `WaitGroupViewsTest`, `BackgroundWaitCases` and backend `wait_for::groups` |
| Time waits | The single `wait_for` tool supports durations and dates; both apps show timer countdowns and distinguish a completed time (`Scheduled time reached` / `Échéance atteinte`) from an external condition timeout. Historical `sleep` events remain readable. | `ChatWaitTest`, `BackgroundWaitCases`; web wait unit tests and scheduled-wait browser journeys |
| Artifacts | Authenticated previews, versions, groups, images/PDF/Markdown, save/share and deep links from replies | Chat journey; artifact and link gesture regressions |
| Reading | Wrapped long text/URLs, selectable native Markdown, history pagination, stable reading anchors during drag/streaming, jump to latest. Android measures and restores the initial position before exposing its lazy history, then positions followed snapshots during the same layout to avoid replaying older positions. Web keeps its existing scroll anchoring. | Markdown/history suite; `HistoryFollowCases` on JVM/device; `ScrollResumeTest` checks initial and cached openings frame by frame |
| Chat rendering work | Same transcript, links, tables, selection and event identity on both clients. Web retains unchanged Markdown DOM blocks and code highlighting; timestamps retain native locale/zone formatting and refresh their context on every reader render. Android retains its native lazy reader and Markdown block cache; connection recovery excludes message presentations, including large streamed answers. Neither client truncates or splits long paragraphs to obtain a timing gain. | `message-times.test.ts`, `highlight-cache.test.ts`, Chromium/WebKit `chat-rendering.spec.ts`; Android `TimelineTest` and opt-in `ChatRenderingBenchmarkDeviceTest`; `docs/CONVERSATION-OPENING.md` |
| Live catch-up | Following the latest output, a resume past a backlog longer than one page reopens on the recent window; older messages load on scroll. When the newest window reaches back to the saved cursor (a backlog of replaced text snapshots), the reader receives only what it lacks and keeps its history and position. Reading older messages keeps the complete replay and the reading position. Oversized timeline cards are fetched in checked chunks before the page or cursor is accepted on both platforms. Stored backlog pages and the opening page bypass the live coalescing delay | Backend recent-window, compacted-resume, cached-resume, reconnect, oversized-card and history/reset tests; web connection test; Android `LiveTest`, `LargeTimelineTest`, `LargeTimelineDeviceTest`, `ScrollResumeTest` and `RecentWindowResumeTest` |
| Opening a conversation | The previous conversation leaves at once. Every saved copy opens immediately and resumes the stream from its cursor (it still shows without a connection); one the Fil shows as outdated (another turn, work in progress or a later change) says « Updating… » / « Actualisation… » at once, a current one only when revalidating takes more than a second. A conversation never saved opens on an outline of a conversation until the stream's first snapshot, which shows in one piece. Android rechecks saved conversations when explicitly selected. The header names the conversation from the Fil meanwhile. Android follows the conversation list on its own stream beside every conversation; a browser tab asks the conversation's stream to carry it (`list=1`), keeping one stream per tab within the account's stream capacity, and uses the list stream elsewhere | `chat-switch.spec.ts` (switch frames, slow and outdated opens); `SavedConversationTest`, `SavedConversationCases` on JVM/device and the existing Android cache/resume suites; `docs/CONVERSATION-OPENING.md` |
| History cache persistence | Both readers retain recent conversations and restore the reading position. Android uses one coalescing cache writer per reader so persistence does not delay later received snapshots, drains pending state on exit and rejects invalidated or superseded work. Saved conversations hold their own history only (no list, no duplicated run) and up to 60 fit; Android names saved run logs with a session prefix and web uses the `cairn-history-v5` database. Both clients discard earlier history and reading positions on upgrade and rebuild the cache when opened online. Android rejects previous snapshots on read. The web removes the old database on first use and when clearing the cache. After a rollback, the previous client can recreate its own cache. A saved conversation the Fil no longer lists says it is updating until its stream answers. The web keeps its saved list out of the conversation count. | `CacheRefreshCases` on JVM/device, `HistoryCacheWriterTest`, `HistoryCacheTest`; `docs/CONVERSATION-OPENING.md` |
| Connection loss | A lost connection is a quiet notice that leaves on its own. Android probes the selected installation, reloads after any current action finishes and cancels old recovery when switching installations. The web shares recovery probes separately for Beacon account calls and installation calls, and retries safe HTTP reads; failed writes get a short toast and are never replayed. Local file failures and genuine application errors keep an actionable notice. Web stream errors also clear on recovery. Connection and failed-action feedback stay visible in fixed areas of active dialogs on both platforms | Android shared `ConnectionLostCases` on JVM/device, API transport/local-I/O regression; web API recovery suite and settings browser journey |
| Appearance | Android-specific « Signal » palette since 0.32.0 (paper/ink with the Cairn blue accent, coral for attention), agent/project identity colours, light/dark/system themes, font scaling, touch-sized labelled actions | Native captures; large-text/keyboard device checks |

Validation results are recorded in `../VALIDATION.md`; entries above identify the
coverage used, not a claim that every production account/provider was exercised.

## Platform equivalents

- File browsing uses matching left/right chevrons on both clients (including web
  PDF pagination and attachment browsing). Web uses Lucide chevrons; Android uses
  its shared outline icons and keeps text buttons for PDF pages. Back-to-parent
  actions retain their back arrows. This is a presentation change to existing
  navigation; public MCP and `cairn_installation` capabilities are unchanged.

- Quota exhaustion appears once as an inline conversation card on both clients.
  The compact neutral surface uses a small amber marker, a short status and a
  prominent alternative-agent action; account management and technical details
  are secondary. Spending limits remain distinct in the title, and any announced
  reset remains visible. Both clients show the initial alternatives check and
  refresh choices every five seconds while quota blocks the conversation (one
  second during switching, two seconds after a failed read). A temporarily empty
  or failed options response no longer requires reopening the conversation.
  These are presentation and read-refresh changes: the existing
  `get_chat_coding_agent_options` and `switch_chat_coding_agent` public MCP and
  installation tools retain the same availability and authorization checks.
  It folds the current quota's assistant echo, failed-turn notice and failed-status
  notice, while the run activity retains its diagnostics. Recovered quota
  interruptions stay hidden in the chat after account rotation or manual resume.
  Later admission waits do not reuse a recovered turn’s error or announced reset.
  The card distinguishes
  spending from usage limits, keeps any announced reset time and zone without
  inventing a date, and offers account management to owners. An active account
  wait promises automatic recovery even while the follow-up queue is paused;
  an older failed execution offers manual resume. Available alternatives appear as
  “Continue with Codex / Claude Code / OpenCode” buttons. A switch stops the previous
  execution and resumes the same pending message with bounded conversation history
  and preserved files; a pending switch survives a manager restart and can be stopped.
  Android uses native Material
  controls and French copy; web uses its existing English copy and a native HTML
  disclosure for technical details.
  Coverage: `chat-quota.test.ts`, the Claude spend-limit browser journey,
  `ConversationPresentationTest`, and shared `BackgroundWaitCases` on JVM/device.

- Navigation uses Android system Back, bottom sheets and a navigation rail on wide
  windows. Chat and run readers hide the global phone navigation to maximize room.
- The access and settings of an agent are sections that each open as a pushed screen on
  every window size; on the web the access cards open theirs in the same page. System Back
  closes a section, then asks before discarding unsaved changes (web: route guard and
  `beforeunload`).
- On wide web screens, the column beside the rail lists the settings sections while Settings is open, and the Space while its pages are, with the tabs All, Plugins and MCP servers in Connections. Android selects Espace from the dock or rail and opens Réglages from it, with each destination pushed as its own screen.
- The web shell offers **Skip to main content** and moves focus into the page
  when a rail link or New conversation is activated by keyboard.
  Keyboard entry to Connections starts at the active tab. On phones, **Back to settings**
  returns keyboard focus to the Connections link.
- Web moves focus to the corresponding control when switching between the sidebar
  and phone layouts. Cancelling a search command that would discard a draft returns
  focus to the editor. Closing the Fil filter or losing a focused Fil header action
  returns focus to the filter button. Web includes the requester's name in the
  accessible description of nested Fil rows. The compact MCP Overview follows its
  visual order when tabbing. Android uses its native navigation and accessibility focus.
- A subagent's activity opens in a bottom sheet on every window size, where the wide web
  layout shows a side panel. A team row opens that sheet directly instead of expanding inline.
- The plan bar opens the whole plan in a bottom sheet, where the web shows it in a popover
  above the bar.
- Android document/photo pickers and system share/save/selection replace browser
  upload/download/clipboard controls. External OAuth uses Custom Tabs.
- Attachments: the attach sheet lists recent photos from the device (asked for only when the
  user taps the tile; Android 14 limited access is supported), which browsers cannot offer; the
  web menu has Photos, Camera and Files. File actions use a long press on Android and a ⋯ menu
  on the web. Message images keep a fixed mosaic size on Android so the history does not move
  while pictures load. A single image on the web keeps its proportions; the installation records
  each new image's displayed size at upload, so the web reserves that box before it loads (older
  uploads without a size still size themselves when they load). Both viewers zoom images: pinch and pan on Android; an
  actual-size toggle with scrolling on the web. Web sharing prepares the original
  while the menu or viewer is open, then enables Share for a fresh user gesture.
  Both apps fetch original attachments through the authenticated binary stream
  route, including files up to the 10 MiB attachment limit when using Beacon.
  Thumbnail formats follow platform decoders: SVGs have a placeholder on Android
  and open in its full-screen viewer; browsers may show placeholders for HEIC.
- Installing a plugin package uses the native system folder picker on Android
  and file selection on web. Reviewing files and versions, approving packages,
  the instance setup assistant and configuring Discord are native on Android.
- Foreground updates use SSE. Background question, end-of-turn and execution
  notifications use account-level native push through Firebase on Android and Web
  Push in the browser. Android rechecks the account and installation access before
  displaying a push.
- Drafts survive in-app conversation switching; sensitive attachments remain in
  app storage and are cleared with session logout/forget. No draft is uploaded
  before the user sends it.

## Test data and privacy

Device UI captures use a local MockWebServer fixture, synthetic messages and
example.test links. They do not contain production conversations or credentials.


### Immediate wait results (#255)

Web and Android read `chat.wait_ready.payload.immediate` and the reason recorded
with the result. Text is presentation only; historical text markers and observations
encoded in text are no longer interpreted. Both replay the structured wait cases
in `tests/fixtures/activity-events.json` with the existing native presentation.

### Older history pages (#263)

Both clients reject pages from a replaced history or stream epoch, keep accepted
pages through subsequent emissions/reconnects, and persist the combined displayed
snapshot. Android extracts these rules into the pure `OlderPages` class while the
web keeps them in `useLiveRun`.
Android also cancels a page request when its path/API Compose scope is disposed;
the web guards application with its connection generation. The lifecycle stream
resume adapters remain in place. `OlderPagesTest`, the `LiveTest` reconnect probe
and `OlderPagesScopeTest` cover the Android rules and scope/cache interactions.

The two clients fetch older pages at different moments. Android keeps its
three-screen buffer from the start: its lazy list composes only the rows on screen,
so a page arriving above costs little. The web renders the whole history, so it
fetches what the view shows when a conversation opens (more only while the history
is too short to scroll) and keeps the same three-screen buffer once the reader
scrolls up. Its « Loading history… » banner then appears only for a reader waiting
at the start. Both keep the reader's text in place as a page arrives: Compose by
row key, the browser by scroll anchoring, with the previous manual offset at the
very top (where browsers do not anchor) and in engines without anchoring.

The paging status matches the web's `role="status"` banner on small screens: like
its 90% width, the Android pill keeps a 12 dp margin from the screen edges, wraps
the error beside a whole « Réessayer » label, and becomes a rounded rectangle when
large text wraps. It is a polite live region for accessibility services. At
normal text size the pills keep their single-line capsule look and heights.
`pagingErrorFitsANarrowScreenWithLargeText` checks a 320 dp width at 150% text.

Native Linux conversations keep local directories. VM conversations keep local ext4 images. Both apps show storage pressure and allow same-node resume.

VM nodes no longer expose a FUSE capability or diagnostic. Web removes its stale
FUSE message; Android already has no FUSE field or message. Both use the existing
execution-readiness, KVM and storage diagnostics, and the same node capability
payload is returned by public MCP and `cairn_installation`. Both apps show the
supervisor update instruction alongside any remaining privilege or budget warning.

## Refactor campaign: current clients and protocols (2026-10-25)

Web and Android consume structured event payloads and installation-resolved plugin
setup. They no longer interpret payload-less tool/message events, JSON stored in
event text, historical wait markers, resource-based agent grants or old API save
forms. Agent previews and current grant APIs are required. Removed Android polling
workers and old web cache cleanup have no replacement migration. The relay accepts
only version 5; direct authorization accepts only version 4 and DataChannel
envelopes only version 1. The installation sends an `update_required` control frame
before closing a peer with an incompatible envelope or channel label. Both clients
stop ordinary requests and live streams on a protocol mismatch and display an
update-required message in the workspace.
Android also presents Beacon’s `updateRequired` installation status, as the web does.
Update the app, Beacon and installation together.
Network fallback from direct transport to the relay remains available. Current
activity and plugin presentation is unchanged; there is no platform difference or
new UI/MCP/installation-tool capability.

### MCP typed contracts (#415)

Web and Android use the generated MCP settings, view and nine operation clients.
Both replace complete settings with the current revision, preserve omitted secret
changes, select tools, test, disconnect, delete and cancel pending OAuth at the
server. Web redirects in its authenticated browser session; Android opens a Custom
Tab, then polls the session-bound native callback. Android cancellation now calls
the same server cancellation operation instead of only stopping its local poll.
If the user has left the initiating view, a late sign-in response leaves the
current view in place. Android can finish the handoff after rotation on the same
navigation entry.
Public MCP and `cairn_installation` share the registry and policy. Begin returns a
human management URL for agents; status never consumes another session's callback.
PKCE, refresh and private-network/metadata protection remain in the existing
protocol implementations. The shared corpus qualifies Rust/TS/Kotlin; browser MCP
journeys and `McpJourneyCases` (JVM/device) cover the clients.
Both apps can start explicit OAuth when MCP discovery is public and only some
tools require authorization. Both forms can use verified OAuth metadata while
anonymous legacy initialization is pending. Test connection can still read the
anonymous catalog for a connection configured with no authentication.


A15 account contracts: Connections on web and Android use generated Rust account,
usage, sign-in and command models. Renaming, pause and parallel limits send complete
settings with the current revision, and a stale save reports its conflict before
reload. Native sheets, usage windows, device-code/browser steps and OpenCode order
are preserved. Both tools expose the same registry with account policies; agents
never obtain human sign-in challenges or credential-management authority from an
installation grant. Existing AccountsJourneyTest / AccountsDeviceTest and browser
accounts/OpenCode/Claude journeys qualify the corresponding native presentations.

Manual account refresh retains the authenticated owner policy on both apps: it can
refresh credentials and redeem a banked reset. Agent tools expose the same operation
with an explicit human-required refusal; automatic usage remains readable.

B2 (#417): all 11 account operations use the shared registry and its generated
clients, including key providers, ordering, and refresh. The
Codex/Claude/OpenCode catalogs replace both apps’ manual models with the
generated Rust contracts; native presentation and choices are preserved.
Capabilities absent from a provider return `unsupported`. The public MCP and
`cairn_installation` read the same catalogs and an
`accountId/provider/state/phase` status view for a sign-in already started by
the owner, without URL or code. Sign-in, key replacement, code entry,
cancellation, deletion, and manual refresh return `humanRequired` to agents; the
apps retain their owner proof. No one-time owner confirmation flow is added.


A8 (#409): questionnaires, private answers, single/grouped waits, and lineage
use the generated Rust contracts on web and Android. Management reply and
cancellation use the generated clients; management cancellation and workspace
withdrawal of the current run keep their separate authorizations. Secret fields
remain absent from public views after submission. Wait and delegation cards keep
their native presentation and existing rendering; presentation adapters read the
typed observations without a timeline redesign.

Attachment quota reservations (D2): both apps retain the generated A7 attachment
model, binary upload endpoint, previews, retries and existing presentation. Limits
remain 10 MiB/file, 40 MiB/message, 200 MiB/conversation and eight files/message.
No platform difference or client error mapping changes; HTTP, both management
tools and plugin imports share the reservation writer.

Personal read state and installation settings (B4, #419): both apps mark Fil items
read and snooze conversations with the generated `markRead` and `snoozeChat` calls.
Read marks keep the finish of the work seen and each account keeps its own state.
Settings and the audit list use `getInstallationSettings` and
`listAudit`. Web keeps English copy and Android French Material controls; the web
audit list shows 20 actions while Android shows the 100 returned entries with their
details, as before. Personal state follows the account that authorized a public
grant; executions without an account delegation are refused and see no personal
state.

Local conversation disks (ADR-0083): both apps remove the owner's S3 configuration
and probe section. HTTP, public MCP and `cairn_installation` also remove
`get_storage_settings`, `save_storage_settings` and `check_storage`, including their
generated clients and schemas. The per-task storage limit and node disk reserve remain
available with their existing authorization. Both apps also remove the clean disk
cache budget, synchronization interval and lag threshold from node storage editors
and summaries. Installation runtime settings retain only disconnection and shutdown
deadlines; publication interval/cache and capacity-wait controls are removed.
`get_node_runtime_settings` and `save_node_runtime_settings` share the typed HTTP
contract and live authorization on public MCP and `cairn_installation`. No platform difference:
web retains the installation settings sections and Android the native settings
panels surrounding the removed section. Browser and native Compose settings
journeys cover the retained task limit and absence of S3 controls.

B3 preparations (project source pages/import, skill import/source status/update)
use the same bounded manager operations on web, Android and both tools. The apps
keep their existing busy states while generated calls poll the result; failures
retain their HTTP status, including revision conflicts. Tools receive an operation
id and use `get_plugin_operation`/`cancel_plugin_operation`. No layout change.

Plan requests retain their badge for attachment-only messages on both clients. Native Plan, approval, stale rejection and attachment-only journeys share cases between Robolectric and instrumentation; device qualification executes `PlanTurnDeviceTest`.

Both clients display historical Plan proposals that lack a request ID. A fresh
proposal is required for approval on Web, Android, HTTP, public MCP and
`cairn_installation`.

Large Plan proposals: both clients resolve bounded event references with checksum-bound content chunks before applying stream/history cursors. Full proposal text, reviewed identity and root/child attribution remain available; no shortened notice is used as an approvable plan.

Submission authority is captured from the originating draft before asynchronous preparation. Web cancels a not-yet-submitted send when navigation changes its conversation during creation/upload; Android already captures the Plan argument and original request at invocation. Neither platform borrows another conversation’s draft to decide ordinary versus Plan execution.

A10 (#411): conversation placement read/configuration, movement and exclusive
reservation release use the same Rust-generated models and clients in both apps.
Web keeps its existing chips/dialogs; Android keeps its native placement sheet and
node cards. Omitted movement tags retain existing conversation constraints. No new
visual flow or platform-specific capability is introduced. HTTP, public MCP and
`cairn_installation` share the placement capability registry and current scopes;
execution-scoped exclusivity still requires the owner's existing agent grant.

Confirmed node changes expire the working environment on web, Android, public
MCP, `cairn_installation` and the agent workspace. Each operation requires the
new `discardWorkingFiles: true` confirmation while an environment exists; backend
migration's existing `confirm: true` is separate. Web shows the English loss
warning in its Move, migration and both revoke dialogs; Android shows « Les fichiers
de travail de cette conversation seront perdus. L’historique, les pièces jointes et
les artefacts sont conservés. » and adds a native `Confirm` after selecting a move
destination. No write is sent on opening or cancelling a confirmation. Already
expired environments select their next backend/node without that loss warning.
Both expiration notices allow causes other than inactivity. Revocation expires
every environment on the node; releasing placement choices remains separate.
The first admission waits for capacity on the chosen node while authorized;
queued messages and waits preserve their continuation. Files and
engine sessions are never transferred across nodes. Platform difference: English
web dialogs and French Material sheets/confirmations. Validation: node/backend
migration HTTP/MCP tests, `nodes.spec.ts`, shared `NodePlacementCases` on JVM/device.

Execution allowances use the generated ExecutionResources model in both apps,
including native disk allowances of 0/116/120 MiB after reserves. Configured node
budgets keep their separate generated NodeResources model and 128 MiB minimum.

The generated exclusive-status object envelope is shared by Rust, TS and Kotlin;
run-scoped MCP status returns `reservations` in the existing order. This protocol
shape correction adds no app interaction or platform difference.

## A16 — deliverable metadata and skill provenance

Web and Android use the generated Rust `Deliverable` contract for conversation
files. Existing galleries, version selection, preview/download,
owner sharing/revocation and member copy of existing public links retain their
native presentation. Skill source contracts were already generated by B3; their
SQL conversion preserves the import/update/detach lifecycle and bundle files.
Public MCP and `cairn_installation` provide `list_chat_artifacts`,
`read_chat_artifact` and `set_chat_artifact_visibility`. Reads
retain bounded chunks and checksums; execution grants remain revocable. No visual
redesign or Beacon account capability is added.

### Agent contribution grants (ADR-0075 D, #513)

Both agent pages edit per-instance full access (including future contributions) or
selected tools, commands, hooks, instructions, conditions, project/skill sources
and run credentials. Searchable resource pickers use the resource listing and
resolution APIs, show readable type hierarchies (« Servers › Channels ») and
resolved root paths (« Team › #support ») with pagination, and retain selected
roots across searches/types (« N/100 ressources »). Roots
cover descendants; other types remain unrestricted. Web embeds the picker; Android
uses a native scrollable Material dialog. Both explain immediate effects,
full-only shared setup reuse, project-bounded waits, and credentials voiding tool
resource restrictions.

No technical identifier is shown. A contribution reads as its manifest description
(trimmed), else its humanised name (`_`/`-` as spaces, first letter uppercased);
run credentials and instructions read « Identifiants de run » / « Instructions ».
A French kind tag replaces the raw kind (Outil, Commande, Événement, Condition,
Source de projets, Source de skills, Identifiants, Instructions). Resource types
read as their description, else their humanised name; an unresolved root falls
back to « type · id ». Stale warnings and the review use the same labels.
Platform note: Android labels project/skill sources by description, then title,
then humanised name.

The review lists one structured line per changed instance: « Package · Instance »,
a short « avant → après » (« Aucun accès », « Accès complet », « N contributions »)
and folded « Détails » with one bullet per granted contribution (« label (tag) :
toutes les ressources » or its resolved roots) plus the immediate-effect sentence.
Run credential supplier changes read « Identifiants de run » with « avant → après »
and the existing warning. The beneficiaries block (« Ces nouveaux droits
s’appliquent à : … ») stays at the top, above the scrolling changes, and the save
button is a filled primary button.

The credential supplier is explicit, at most one instance per package. Selecting
the credentials contribution selects its supplier; moving it removes the previous
selected credentials contribution but retains other contributions. Revoking it
never selects a replacement automatically. Both keep changes in the agent-page
draft, include them in sensitive review, and support discard, revision conflicts,
reload and retry after a profile save followed by a failed grant save. Profile
settings and contribution grants use their existing separate revision-checked
APIs; a successful profile save remains saved if the grant save fails.
An explicitly checked bot reapproval also sends the revision-checked profile
request when only grants changed; leaving it unchecked never reapproves it.
Warnings use all draft grant instance IDs, including selected contributions;
locally revoking access removes its warning without widening the full-only profile
compatibility list.
Tapping the active native access mode leaves contributions, resource roots and
the credential supplier intact, matching reselecting the current web option.
Conflict reload retains a resource restriction for every type still restricted
on both sides; removing different roots cannot silently free that type. Grant
equality ignores JSON field insertion order and selection ordering, so
undoing a local edit still accepts a concurrent reduction during reload. Resource
listings and ancestry resolutions share four client preparation slots across all
pickers, including selected-root labels. Temporary capacity failures retry with
bounded backoff. A failed path keeps resolved choices and selected roots visible;
unconfirmed choices stay disabled until the owner retries successfully.

Public MCP already reads/replaces these grants and lists/resolves resources;
`cairn_installation` retains read/reduce-only authority. Grant editing keeps its
existing authorization. Both sensitive reviews warn that anyone able to use the
agent can exercise its permissions through it, and name those people (#534). The no-code
hook rules editor is absent from this change; selecting a hook grant only controls
which events may be delivered. No account management capability is added. Coverage:
`plugin-grants.test.ts`, the agent-access and isolated agent-grants browser
journeys, and native `PluginGrantsTest` / shared agent-page JVM and device cases.

## Fil avatar activity badge

Android runs the same comet around the avatar as in a conversation, only while the
agent is actually working. Queued and exclusively suspended work stays still, and finished work has
no badge. The Compose animation follows the system animation scale. Web already
animates the working avatar's orbit (with its reduced-motion fallback). Status
labels and all action/tool interfaces are unchanged. Shared JVM/device
`FilAttentionCases.avatarLoaderAnimatesOnlyWhileWorking` compares rendered frames
and checks that queuing stops the animation and completion removes the badge.

## Installation opt-in for chat Plan mode

Web and Android installation settings let the owner enable or disable new Plan
requests. New and existing installations default to disabled until explicitly
enabled. Both composers follow the live installation policy. A restored Plan draft
stays blocked until Plan is enabled or the user explicitly turns its Plan choice
off; it is never silently sent as an ordinary request. Accepted queued requests,
active turns and their questionnaire answers retain their Plan boundary. The public
MCP and `cairn_installation` expose the same revision-guarded setting with read/manage
authorization. Web uses an English switch button; Android uses a native French switch.

### Scheduled wait placement with delayed engine events

Web and Android keep a scheduled wait after the final replies of its turn even
when the engine reports `turn.started` after wait registration. Streaming and
reloaded history use the same order; resolved waits remain before resumed replies.
The wait commands, cancellation and public MCP/agent tool contracts are unchanged.
`chat-wait.test.ts`, `ChatWaitTest`, the scheduled-wait browser journeys and
`BackgroundWaitCases` cover this ordering on both platforms.

### Local conversation disk reporting (ADR-0083)

Web and Android show local disk usage. Neither app shows S3 publication
age/errors, overdue remote sync, or space reclaimable by evicting an inactive
environment. The node and run responses used by public MCP and
`cairn_installation` expose the same local accounting and omit the obsolete
backup view. Android
uses native French labels; web uses its execution panel and node capacity details.
Both apps describe the native filesystem prerequisite. Public MCP and `cairn_installation` expose the same node capability payload.

Node storage settings hold only the free disk reserve in both apps, public MCP and
`cairn_installation`; the shared memory cache field is gone from editors and
summaries. The execution machine panel names only the states nodes report: waiting
for a compatible node, updating the node, a full disk and a paused storage check
(`storage-observation`). Old disk cleanup describes disks of deleted
conversations or of conversations now running on another machine. Android
localizes only the node alert kind the manager raises (`waiting`); web shows the
manager's text.

## Expiring conversation links

Owners can create, inspect, replace and revoke an unlisted live conversation link from
conversation options on web and Android. Expiration is one of 1 hour, 1 day (the
default), 7 days or 30 days, or any other whole number of hours from 1 to 720. Web
offers it in a dialog and copies the link; Android offers it in a bottom sheet and uses
the native share sheet.
Recipients need no account. The link opens the same read-only page in the browser
whichever client created it: messages and files look as they do in a web conversation,
with every published artifact version. It disables indexing and caching. Expiration,
revocation and conversation deletion deny both history and files. The same management operations
are available through public MCP and cairn_installation with management authority.

Rule budget alerts (ADR-0075 F): web and Android display an installation-level
alert only for its creator. Android rechecks the active account and current rule
state before displaying it. Both open the installation inbox; ticket I supplies
the rules detail and editor navigation. No conversation is fabricated for alerts.

Rule engine limits (ADR-0075 F): the Rust-generated web and Android catalog models
share the 1,000-item and 16 MiB event-data limits across unresolved admissions and
active triggerings. The server grants one action at a time per rule and shares
executor slots between rules after each action. There is no platform difference.

Rule editor recovery on Android retains at most 32 encrypted snapshots of up to 4 MiB each for seven days, swept on store creation and editor scope changes. Snapshot keys and authenticated encryption bind the account, installation and editor session. A failed load after Android recreation leaves the restored draft visible for copying, with a retry before saving. Web recovery uses the current editor session draft.

## Background job waits

Web and Android identify a `job_finished` wait as background work and show its
exit status, elapsed duration and bounded log tail. Both use the same durable
wait observation and retain pause/stop behavior. No platform-only control is
introduced.

When a wait's result arrives while the turn that scheduled it never ends, both
cards follow the conversation's `waitResume`: "Ready to resume · waiting for the
current turn to end" / « Prêt à reprendre · fin du tour en cours attendue », then,
after 10 minutes without progress (60 after the engine announced background tasks),
"The previous turn is blocking the resume" /
« Le tour précédent bloque la reprise » with an explicit "Stop it and resume" /
« L’arrêter et reprendre » action calling `resumeChatWait`. The conversation panel reads
"Wait blocked" / « Attente bloquée ». Both apps show the state to readers and offer
the action to people who can direct the conversation's agent. Both keep lost
environments and recorded wait results visible while paused. An accepted resume
stays visible while the queue is paused and continues when the queue resumes.
Follow-ups stay in the editable queue while the prior turn is stopping or the
wait's environment was retired.
Both cards retain the original deadline result and show an authorized job
receipt recorded afterwards on the retired wait.
They keep the Stop-and-resume controls visible when Cairn records a ready
observation while the previous turn still runs.
Both histories use the wakeup ID to keep the result and the resumed wait in one
card when the result changes or the original wait event is outside the page.
Both move dialogs
explain that a pending wait from an unfinished turn stays in the conversation.
Public MCP and `cairn_installation` expose
the same `resume_chat_wait` operation. No platform difference.

## Product analytics (PostHog)

Web and Android send explicit PostHog usage events through Beacon's first-party proxy
(`/api/account/analytics/posthog/...`) when `CAIRN_BEACON_POSTHOG_KEY` is configured on
Beacon; self-hosted installations never contact PostHog directly. Both apps identify
signed-in users by Cairn account ID and email, emit matching `snake_case` event names and
closed screen names without conversation content, prompts, titles, raw URLs or secrets, and
reset identity on sign-out. Both apps provide a device-level opt-out toggle next to
performance diagnostics (`cairn_analytics` cookie/localStorage on web, DataStore preference
and `X-Cairn-Analytics-Opt-Out` header on Android), which Beacon also honors on server-side
events. This preference is UI-only and excluded from public MCP and `cairn_installation`.
Web uses the bundled `posthog-js/no-external` SDK (no external scripts, no autocapture, no
session replay, `localStorage` persistence); Android batches events directly over OkHttp
using PostHog's `/batch/` wire protocol.

Both clients correlate acknowledged composer sends with the matching synchronized
execution. The installation records per-turn times in its timeline checkpoint,
including when neither app is open. The first dispatch starts the execution clock.
Retries of the same input keep that start. A top-level item marks first activity.
The first nonblank agent text or completed top-level plan for the input marks
first text. Child replies and failure echoes are excluded.

The apps emit `conversation_run_finished` on the first observed terminal state
(`succeeded`, `failed`, `cancelled` or `interrupted`). Filter on
`timing_source=server` and group by `coding_agent`. All values are milliseconds.

| Property | Server interval |
| --- | --- |
| `queue_ms` | Acceptance to worker dispatch, including time held in the queue |
| `first_activity_ms` | Dispatch to first activity, when observed |
| `first_text_ms` | Dispatch to first text, when observed |
| `execution_ms` | Dispatch to completion, including preparation and retries |
| `total_ms` | Acceptance to completion |

With a measured reply, `conversation_first_response_received.latency_ms` is
`queue_ms + first_text_ms`. A terminal state without server timing (including an
older installation) has `timing_source=unavailable` and omits durations and
`responded`. Neither app estimates from a replayed card. The server calculation
survives restarts, while analytics delivery requires the sending client to
observe completion. Its in-memory tracker keeps up to 128 message IDs to
deduplicate retries and clears on opt-out, account change or sign-out. Missed
completions and steering without a separate execution may be absent.

On route changes both apps report the previous route, connection loss and
installation availability. Web also reports document visibility. Web bounds
recovery and availability probes at ten seconds and tolerates one failed Beacon
poll. An explicit offline reply takes effect immediately. Android retains its
native OkHttp deadlines. JVM tests use explicit fixtures even for APKs configured
with a distribution Beacon origin.
