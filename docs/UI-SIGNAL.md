# « Signal » web interface

The web and Android apps share three places, a common accent, and motion for
agents at work.

## Places

- **Fil** (`/`) groups active conversations into five collapsible sections:
  **Needs you**, **Unread**, **Running**, **Waiting** and **Recent** (collapsed by
  default, with the open conversation kept visible). On wide screens it lives inside
  the single workspace sidebar beside the open conversation.
- **Rules** (`/rules`) contains hook rules and their histories. **Schedule an agent**
  creates a rule that uses the Clock to start a conversation.
- **Settings** (`/settings`, `/atelier` redirects here) holds agents, projects,
  skills, **Integrations** (Connections, Plugins, MCPs), nodes, installation,
  account and the sensitive zone. On wide screens it replaces the workspace sidebar
  with the settings sidebar (**Back to Cairn** returns to the workspace); on phones
  it opens as its own grouped screen (including the run journal).

Desktop and tablet use one workspace sidebar with the installation switcher,
**New conversation**, **Search**, **Rules**, **Runs**, the Fil, and a footer with
the account menu and **Settings** (a fallback topbar appears only when an
installation update is required or a protocol error occurs). Phones use a floating
dock (**Fil**, **Rules**, **Settings**, plus **New conversation**) that hides
while reading a conversation, a run or a settings section. Conversations opened
from the Fil return to it.

## Keyboard

| Keys | Action |
| --- | --- |
| ⌘K / Ctrl+K | Search for conversations, agents, projects, skills, places, and commands |
| C | New conversation |
| G then F / R / S | Fil / Rules / Settings (`G then A` stays as a legacy alias for Settings) |
| J / K, Enter, E, / | Move in the Fil, open, mark finished work as read, filter |
| R, Esc | Reply in the open conversation, leave the field |
| Enter, Shift+Enter, Alt+Enter | Send (steering while the agent works), new line, queue for the next turn |
| ? | Shortcut sheet |

Single keys never fire while typing or while a dialog is open (`apps/web/src/shortcuts.ts`).

## Unread work

The Fil highlights unread results in **Unread** and unread failures, blocked
outcomes or pending questions in **Needs you** for the signed-in account. A
conversation started by a rule stays quiet until someone participates or the
conversation needs attention. The row action **Mark as read** and the **E**
shortcut on a focused Fil row or in the open conversation acknowledge one
conversation. **Mark read** on **Unread** and **Mark all as read** acknowledge
multiple conversations.

Read marks live on the installation per account. The generated `mark_read`
operation at `POST /api/reads` takes items shaped as
`{ target: { kind: "chat", chatId }, finishedAt }`, up to 200 at a time. The
conversation list and its stream carry the account's `unread`, `readAt` and
`preview` values. Public MCP uses the account that authorized the grant.

**Snooze until…** gives a conversation a per-account reminder. Its deadline
or **Restore** returns it to attention. Later activity clears a snooze tied
to an older observation. Android follows the same behavior with native
controls. Both clients mark a synchronized conversation read when it is open
and visible.

## Motion

`apps/web/src/styles/signal.css` holds the shared primitives:

- **Souffle** (`WorkingIndicator.vue`): a breathing halo, a light sweep across the
  step in progress (with its command) and the elapsed time to the second. It is
  announced politely. `workingStep` ignores earlier turns and session notices and
  never presents a failed step as running.
- **Veille** (`WorkingIndicator.vue`): when the agent finished responding and only
  waits for its background tasks (`turn.waiting`), a slow dashed ring replaces the
  breath, the tasks appear as pills, the time counts from the start of the wait and
  the conversation header reads « Background task ». `backgroundWait` ends the wait
  as soon as the agent acts again, the tasks finish or the user writes.
- **Live avatars** (`AgentAvatar.vue`): a comet arc orbits working agents; it
  overflows the avatar so rows stay aligned. In the conversation header the ring
  replaces any "Working" label. Queued and paused work keeps a static badge.
- Fil rows enter, leave and reorder with FLIP transitions; places rise in; the
  palette and shortcut sheet spring open; cards lift on hover.

`prefers-reduced-motion` stops every animation and transition.

## Evidence

`apps/web/tests/signal.test.ts` covers grouping, unread work, working steps, elapsed times and the
identity colours shared with Android. `crates/installation/tests/reads.rs` covers read marks per
account, previews and the live list. `tests/e2e/unread.spec.ts` reads finished work on the desktop
and the phone; `FilUnreadJourneyTest` covers the Android Fil. `tests/e2e/signal.spec.ts` drives the real
server across Fil sections and badges, keyboard shortcuts, the palette,
conversation reminders, and full-screen phone reading. The schedule journeys
in `tests/e2e/task-focus.spec.ts` cover rule creation and Run now.
