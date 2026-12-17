# Cairn Desktop · GPUI preview

Cairn Desktop draws the application with GPUI. It connects to Beacon by HTTPS,
uses the signed-in person's permissions and reaches installations through the
Beacon relay. It has no WebView. Sign-in consent and isolated Live viewers open
in the system browser.

## Run

For the Linux archive, extract the directory and run `./cairn-desktop` from it.
The supplied x86-64 build uses glibc 2.44, XCB and xkbcommon including its X11
library. Use a graphical session with a working GPU driver. On older distributions
build from source with the system's development headers.

To build from the Cairn repository with rustup, run the following from the root.

```sh
cd apps/desktop
cargo run --release --locked
```

This directory pins its own Rust version. The server and desktop have separate
workspaces and lockfiles. The binary embeds the web brand icon, the Android client's
DM Sans and Manrope fonts, Lucide icons from GPUI Kit and the generated
contracts. Include the font licenses from `apps/android/app/src/main/assets/licenses`
and GPUI Kit's Lucide notice when redistributing the binary. No Node or web server is needed on the desktop.

The default Beacon is `https://cairn.build`. Set `CAIRN_BEACON_ORIGIN` to a
trusted Beacon origin to use another deployment. HTTP is allowed for loopback
development only. For example, with a local Beacon on port 4311, use
`CAIRN_BEACON_ORIGIN=http://localhost:4311 ./cairn-desktop`.

Sign in by email code. Google and GitHub sign-in require a Beacon deployment
that includes the desktop OAuth changes and migration
`202612170001_desktop_oauth.sql`. Beacon runs migrations on startup. Confirm
the provider identity in the browser you launched from the app. Existing web
sign-in and Android's Google Credential Manager flow are unchanged.

Sessions live in memory by default. **Settings → Account → Save session**
stores the current Beacon session in the system keychain. **Resume saved
session** checks that session with the same Beacon. Sign out to revoke the
session and remove the saved entry. Conversation drafts stay in memory while
you switch between chats in the same installation.

## Use the client

- **Fil** filters active conversations by title, preview, agent, project and
  status. Use Ctrl+K to focus the filter and Ctrl+N to start a conversation.
- Pick an agent and project from the new conversation header or composer.
  Sending the first message creates the conversation. The plus button adds
  files. Open the model control to select Plan mode or specify model,
  reasoning, speed and provider in that order.
  Ctrl+Enter sends, Ctrl+Shift+Enter queues. Use Command on macOS.
- The Fil stays in the sidebar. Open the conversation menu (•••) to toggle
  **Follow**, which refreshes the conversation every five seconds. Turn it off to read
  earlier history. **Activity** shows the event log. **Options** includes
  rename, sharing, questions, history and delivery actions. Copy or fork
  from an individual message by hovering over it. Files can be saved, and common image and text
  formats have a preview up to 10 MiB.
- **Rules → Schedule** starts with a disabled weekday schedule. Review
  the cron expression, time zone, two agent selections and prompt. Save the
  rule and enable it separately when ready.
- Open Settings from the sidebar footer. Select a resource row for its actions
  or use the page menu for additional tools. Changes require a
  second confirmation. Some advanced inputs such as lists, grants and
  multi-step rules use JSON. For access lists, `[]` grants nothing and
  `null` grants all current and future resources. New agents start with
  empty project, skill and MCP grants.
- **Settings → Notifications → Turn on** checks for new unread activity in the selected
  installation every 15 seconds. The system notification omits message text.
  The operating system controls delivery.

## Coverage and remaining differences

The route catalog comes from the same Rust exporter as the web and Android
clients. From the repository root, `pnpm generate:contracts` updates
`packages/contracts/generated/desktop.json` and the schemas. The desktop
tests check that every generated request can be constructed. Individual forms
still need end-to-end testing against the server with the relevant roles,
providers and plugins.

This preview lacks native passkeys, background push when closed, direct
WebRTC transport, continuous event streaming, the visual rule editor and
inline playback of audio, video, diagrams and PDFs. Use file downloads for
external viewing. Some settings, plugin and account operations expose
structured data and identifiers. The full web and Android journeys have
not all been ported or verified. Linux x86-64 is the tested platform.

## Validate

Run these commands from `apps/desktop`.

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --release --locked
```

For a manual smoke test, point the client at a disposable Beacon with an online
installation and test mail delivery. Sign in, open the Fil, select an agent
and project, send a message, wait for the response and fork it. Switch themes.
Save a disabled schedule, reopen Rules and verify the schedule is listed.
Sign out and check that the workspace is no longer visible.
