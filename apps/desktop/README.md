# Cairn Desktop · GPUI preview

Cairn Desktop draws the application with GPUI, without a WebView. The client
uses Beacon for account and installation requests. The Fil and conversation
open a continuous event stream through Beacon while a WebRTC data channel
negotiates. A direct stream uses the same protocol and patched RTC crates as
the installation. If the network changes, the reader can return to the relay
with a fresh snapshot. Mutations stay on HTTPS to avoid duplicate sends.
OAuth consent and isolated Live viewers open in the system browser.

## Run

For the Linux archive, extract the directory and run `./cairn-desktop` from it.
The supplied x86-64 build uses glibc 2.44, XCB, xkbcommon including its X11
library, libudev and GStreamer 1.x with its app library. Use a graphical session
with a working GPU driver. On older distributions build from source with the
system's development headers.

For media, install GStreamer base, good, bad and libav plugins and Poppler's
`pdftocairo`. These also provide the decoders for the media tests. On Debian
or Ubuntu the relevant packages include `libudev-dev`,
`libgstreamer1.0-dev`, `libgstreamer-plugins-base1.0-dev`,
`gstreamer1.0-plugins-base`, `gstreamer1.0-plugins-good`,
`gstreamer1.0-plugins-bad`, `gstreamer1.0-libav` and `poppler-utils`.

To build from the Cairn repository with rustup, run the following from the root.

```sh
cd apps/desktop
cargo run --release --locked
```

This directory pins its own Rust version. The server and desktop have separate
workspaces and lockfiles. The binary embeds the web brand icon, the Android client's
DM Sans and Manrope fonts, Lucide icons from GPUI Kit and the generated
contracts. The four provider marks in `assets/` come from the web client's
Simple Icons collection (CC0 1.0 via Iconify, version 16.30.0). Include the font licenses from `apps/android/app/src/main/assets/licenses`
and GPUI Kit's Lucide notice when redistributing the binary. No Node or web server is needed on the desktop.

The default Beacon is `https://cairn.build`. Set `CAIRN_BEACON_ORIGIN` to a
trusted Beacon origin to use another deployment. HTTP is allowed for loopback
development only. For example, with a local Beacon on port 4311, use
`CAIRN_BEACON_ORIGIN=http://localhost:4311 ./cairn-desktop`.

Sign in by email code or a USB FIDO2 security key. Passkeys require a Beacon
hostname and a discoverable credential with user verification. Use **Settings →
Account** to confirm your identity and register a key. PIN prompts go to the
local authenticator. The desktop does not use a browser's synced passkey store.

Google and GitHub sign-in require a Beacon deployment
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

- The **Fil** groups conversations under Needs you, Unread, Running,
  Waiting and Recent. Ctrl+K focuses the filter. Ctrl+N starts a conversation.
- Pick an agent and project from the new conversation header or composer.
  Sending the first message creates the conversation. The plus button adds
  files. Select the model name to choose a coding agent, model, reasoning
  level, Codex speed or OpenCode connection. Search appears above six visible
  models. Escape closes the picker. Changes to a running agent apply to the
  next turn. The Plan button appears beside the model when enabled.
  Type `$` for skills available to the agent in the project.
  Ctrl+Enter sends, Ctrl+Shift+Enter queues. Use Command on macOS.
- **Settings → Agents** uses the same picker to edit an agent’s defaults.
  Connect accounts under **Settings → Coding agents**.
- The conversation menu (•••) includes Follow, rename, sharing, questions,
  history and delivery actions. Reading earlier history pauses Follow.
  The Fil keeps updating. Hover over a message to copy or fork it.
- Select Preview on a file to view images or text up to 10 MiB. The client
  downloads audio, video and PDFs up to 512 MiB to private temporary files,
  removed when the preview closes. Audio and video have play, pause and seek
  controls. PDFs render one page at a time. Choose **View diagram** on a
  Mermaid or mmd code fence to render it locally.
- **Rules → Schedule** starts with a disabled weekday schedule. Choose a clock,
  Cairn or plugin trigger and an execution agent. Add and reorder actions,
  conditions, waits and loops. **Use JavaScript** switches an empty step list
  to a handler. Validate with the installation, review and save the rule,
  then enable it separately when ready.
- In Settings, choose a resource row for its actions or use the page menu.
  Agent access controls distinguish an empty list from all current and future
  resources. New agents start with empty project, skill and MCP grants.
- **Settings → Notifications → Turn on** keeps a listener running after
  closing the window. It watches the selected installation while the session
  remains valid. System notifications omit message text. Click the notification
  to reopen the app. Quit via Ctrl+Q or the notification's Quit action.
  No notification is delivered after the process has quit.

## Coverage and remaining differences

The route catalog comes from the same Rust exporter as the web and Android
clients. From the repository root, `pnpm generate:contracts` updates
`packages/contracts/generated/desktop.json` and the schemas. The desktop
tests check that every generated request can be constructed. Individual forms
still need end-to-end testing against the server with the relevant roles,
providers and plugins.

Linux x86-64 is the tested platform. Advanced plugin inputs, rule payloads
and some account operations still expose JSON and identifiers. The desktop
uses its own Mermaid renderer and native file previews. Layout, supported
media codecs, passkey providers and notification delivery vary by platform.
The full web and Android journey matrix has not been verified.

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
