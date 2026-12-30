# Cairn Live

When the Beacon operator enables Live, claimed installations discover it automatically.
The installation owner opens **Chat details → Live sessions**
on the web or **Panneau de la conversation → Résumé → Sessions Live** on Android.
Ask the agent to start a session, then refresh the list. Opening launches a
separate tab or the system browser. The agent can continue working on a web
preview while you use it.

| Session | Where it runs | What to expect |
| --- | --- | --- |
| Web | Project's development server | HTTP, server-sent events and WebSocket updates, including HMR. Use test data. |
| Private browser | Disposable sandboxed Chromium on Beacon's isolated Live host | Watch, take exclusive control, then explicitly return control or close to end. |
| Node browser | Disposable Chromium on the execution node | Use a project running on localhost. The agent can observe that node, so use test data only. |
| Android | Disposable emulator on the execution node | Tap, swipe, type basic Latin text, switch theme, rotate, resize, simulate GPS and capture a screenshot. |

## How Beacon routes Live sessions

```text
Web / Android / MCP ── installation permissions ── manager
                                                    │ claimed identity
                                                    ▼
                                                  Beacon
                                                    │ private control
                                                    ▼
Browser ── https://<id>.cairnlive.dev ── isolated Live relay
                                                    ▲
Execution node ── outbound WSS, one producer ticket ─┘
```

The manager calls `/api/relay/{installation}/live` on its existing Beacon.
The installation and Beacon share the typed operations in
`crates/protocol/src/live.rs`. Session lifetime and exclusive control live
in `live/sessions.py`. The viewer supervises input and display together in
`live/viewer.py`.
An authenticated GET advertises availability. A POST carries a conversation
operation. Beacon verifies the machine credential against the current owner
and checks that the same installation tunnel is online. It checks the owner's
identity for human requests. The manager still enforces the local conversation,
workspace execution and MCP permissions. Beacon generates the session ID, the
producer ticket, the entry tickets and the public URLs.

Each tunnel gets a new random scope. The isolated relay accepts management
requests only from Beacon and matches the scope, chat and session together.
It never receives the installation bearer or a Beacon cookie. The worker
receives only its session address and a single-use ticket valid for 60 seconds.
Beacon renews each live session every ten seconds. Changing the tunnel,
detaching the installation or rotating its credential stops the old sessions.
If Beacon disappears abruptly, the relay expires them after 30 seconds without
renewal. Reconnecting never reattaches old sessions. Start a new session.

## Boundaries

The Beacon operator runs one isolated Live relay for the connected installations.
The relay and its TLS terminator are trusted with visitor input and screen
contents. Beacon processes control messages, including agent browser input and
requested snapshots. The video stream and web traffic stay on the separate
Live endpoint. A relay restart ends all sessions. The relay holds sessions
in memory, with no database or access to the Beacon Postgres instance.

Use a dedicated non-root service account and Chromium sandbox support on a
separate host or VM with its own network. Never mount project directories,
Docker sockets, cloud credentials, Beacon secrets or installation volumes.
Keep agents with host administrator privileges off this host and its
hypervisor. Deny browser access to local services, metadata, private networks
and other tenants at the network boundary. Restrict the control endpoint
to Beacon. Apply CPU, bandwidth, request and memory limits at the service
and ingress. These deployment controls are the operator's responsibility.

Only enable agents trusted to serve their own development servers and interact
with disposable emulators. The worker dials one fixed IPv4 loopback port per
web session. It cannot verify the process occupying that port. Use a private
network namespace per execution, such as a separate guest. Never target a
database, debugger or administrative endpoint. Android uses an explicit
emulator serial, never a USB device. The agent retains access to its own
emulator and development server throughout.

For a login, choose **Private browser on Beacon**, check the remote address and use **Take control** before typing.
Agent snapshots and input are denied during control. If the controller
disconnects or its display stops updating due to a capture error, the relay
ends the session. If a browser or emulator command is interrupted before
acknowledgement, the session ends to prevent a delayed action during takeover.
Returning control lets the agent act as the signed-in user.
New tabs and sign-in popups become the active display until they close.
Only use trusted sites and accounts suitable for delegation. The site itself
and the Live host can see the data. A remote browser cannot directly use a
phone's local passkeys. There is no persistent profile or recording. Capture
downloads a local image which the user can choose to attach to a message.

A session lasts at most 30 minutes and ends when its supervised worker
disconnects, including on environment shutdown. Beacon issues a single-use
entry link valid for 45 seconds. The browser exchanges the fragment for a
host-only, Secure, HttpOnly cookie. Access lasts at most five minutes from
exchange. Account authority is verified at issuance. A Beacon logout does
not synchronously invalidate an already exchanged cookie. Use **Stop** to
disconnect everyone immediately. **Share** explicitly grants one visitor
access to a web preview, including writes, for at most five minutes from
issuance. **Revoke access** cancels all current web visitors and invalidates
outstanding links. It cannot undo writes or remove downloaded data.

## Capturing visual context

The Live session list can request an image of a browser or disposable
emulator for the current draft. This action is unavailable during exclusive
control. The image travels through the installation and Beacon. Inspect it
locally before attaching a flattened copy. A Web session serves HTTP and has
no rendered screen. Use a node browser to show a development server in Live.

Browser snapshots can include up to 160 visible element rectangles in the
top document, smallest first. Their coordinates refer to the captured pixels.
Moving or replacing an element later never retargets the annotation. Scrolling
or a navigation during capture may leave only the image. Select the area
manually for moving content, frames and emulators. Geometry excludes selectors,
element text and addresses. The image itself can still contain sensitive data.
Switching a browser viewport resizes the active tab and may trigger reflow.
It leaves the browser's user agent and input devices unchanged.

## Beacon operator setup

Configure this once per Beacon deployment. Installation owners do not need a
DNS zone, ingress server, shared secret or inbound port. An older installation
needs an update to discover Live. An unconfigured Beacon keeps Live off.

1. Reserve a dedicated registrable domain separate from the account site,
   for example `cairnlive.dev`. Point the apex and wildcard at a TLS reverse
   proxy with a certificate for both. Preserve Host and Origin and support
   WebSocket upgrades and SSE. Forward the apex and wildcard to the Live
   relay's loopback port 8787. Disable buffering, caching and request logging.
   Never route the management listener through the public proxy.
2. On the isolated machine, install Python 3.11+, Chromium runtime libraries
   and the `live/` directory. In a virtual environment run
   `python -m pip install -r live/requirements.txt` and
   `python -m playwright install chromium`. Run `python live/gateway.py`
   supervised as the dedicated user. Use one relay process per deployment.
3. Set the following values with service secret injection. The production
   and development Beacon Compose files pass these settings to Beacon.
   Supply the same domain and key to the isolated relay.

| Setting | Recipients | Value |
| --- | --- | --- |
| `CAIRN_BEACON_LIVE_DOMAIN` | Beacon and relay | Bare lowercase DNS name of the dedicated site |
| `CAIRN_BEACON_LIVE_ORIGIN` | Beacon only | Private HTTPS origin whose `/manage` path forwards to relay loopback port 8788. HTTP is allowed only on loopback. |
| `CAIRN_BEACON_LIVE_KEY` | Beacon and relay | Unique random secret, at least 32 random bytes encoded as hex |

Leave all three values empty to disable Live. Partial configuration prevents
Beacon startup. The old per-installation Live manager URL and key file are
unused. Remove them when upgrading. Never give the control key to a node.
Rotate the shared key on both services together, ending current sessions.

## Installation and node requirements

The main agent can use Live in writable execution turns by default when
Beacon offers it. An explicit `CAIRN_LIVE_AGENTS` on the manager replaces
that default with the comma-separated trusted agent IDs. An explicitly empty
value disables it for all workspace agents. Planning and read-only turns
cannot start sessions. Use a private execution environment for each agent.

The manager embeds the connector in a supervised job. The launcher checks
`/usr/bin/python3` first so project shims cannot mask the guest image's
bundled aiohttp. It also checks `python3` on PATH if needed. Native execution
environments need Python 3.11+ with aiohttp available in isolated mode
(`python3 -I`), for example in a virtual environment on PATH. The optional node browser also needs
Python Playwright and its Chromium installation on the execution node.
For Android, provide Android SDK platform-tools, an AVD, an emulator and KVM
on a suitable disposable node. Check `emulator -accel-check`. Use a dedicated
ADB server and a fresh emulator per execution.

WebRTC carries controller video when ICE can connect directly. WebSocket
frames over TLS remain available for observers and as a fallback. This path
is independent of the Beacon DataChannel. Only the development server's
selected HTTP headers are forwarded. The proxy strips cookies, authorization
and worker scripts to isolate previews. Apps requiring server-side login,
cross-origin requests, service workers, or hard-coded localhost URLs need a
test configuration. Use relative URLs, same-origin sockets and a development
proxy for a second API service. Bodies are limited to 4 MiB. Live supports
up to four sessions per conversation, eight per installation and 64 per
relay. Private Chromium instances are limited to two per installation and
eight per relay. Each session allows three display viewers or 24 concurrent
HTTP or WebSocket streams. The connector waits for credit on each response
stream independently, so a slow download leaves other requests free to progress.

## Agents

The workspace tool `live_session` uses the caller's conversation and an
authorized, writable execution. Start the server or emulator first using
`start_job`. Examples of separate tool inputs follow.

```jsonl
{"action":"create","kind":"web","title":"Dashboard","port":5173}
{"action":"create","kind":"browser","title":"Review a form"}
{"action":"create","kind":"nodeBrowser","title":"Local project"}
{"action":"create","kind":"android","title":"Checkout","serial":"emulator-5554","apk":"/workspace/app-preview.apk"}
```

Check readiness with `{"action":"list"}`. Use `input` with a browser ID and
an event like `{"action":"navigate","url":"https://example.org/"}`, or
`frame` with that ID for an image. Ask the person to open Live through
`ask_questions` when needed. Use existing job waits to keep the environment
active. Use `stop` with the ID to disconnect the connector. Other jobs,
including the development server and emulator, have their own lifetime.

Public MCP and `cairn_installation` expose `manage_live_session` with
`manage` authority. Supply `chatId`, `action` and the session `id` except
for `list`. Operations include `open`, `share`, `revoke`, `stop`, `frame`
and `input`. Only a human viewer can open the interactive display. A tool
can request a bounded base64 JPEG or send input to a browser or disposable
emulator outside human control. Snapshots retain the original coordinate system
and use at most 360,000 bytes before base64 encoding. Android accepts taps, swipes, basic Latin text,
keys, rotation, theme, GPS and screen size. For example, use
`"event": {"action":"key","key":"Home"}` with `input`.
Never share a link without
explicit authorization. These tools do not launch shell commands.

To resize a browser, send `input` with
`"event": {"action":"viewport","size":"phone"}`. Sizes are `phone` (390 × 844),
`tablet` (768 × 1024) and `desktop` (1280 × 800). Restart older node browsers
after upgrading the installation to use resizing and element geometry.

A fresh `frame` or `input` returns `jpeg`, an opaque `reference` and optional
`elements`. Each element gives `x`, `y`, `width` and `height` as fractions
of the image dimensions, relative to the top left. For an annotated copy use
`frame` with its reference and one to 32 rectangles in the same coordinates.

```json
{
  "reference": "<reference returned with the frame>",
  "marks": [
    { "action": "redact", "x": 0, "y": 0, "width": 1, "height": 0.1 },
    { "action": "box", "x": 0.3, "y": 0.2, "width": 0.4, "height": 0.2 }
  ]
}
```

Pass this object as `event`. The response contains only `annotated: true`
and a flattened `jpeg`. Use a `crop` rectangle to keep a region of the
image. The last crop applies after every other mark, so all coordinates
always refer to the original screen. The relay keeps the two latest requested images in
session memory. Takeover, revocation or session end clears the references.
A reference cannot authorize input or cross sessions, chats or installations.
An expired reference fails without capturing a replacement. Redaction protects
the copy you choose to share. It cannot remove a previous frame from an agent
or requester that already received it.

For Cairn itself, build from `apps/android` using the fixed HTTPS origin of
your Beacon. See [Android configuration](../apps/android/README.md#build-and-connect).
An unset origin leaves the app unable to sign in.

```sh
CAIRN_BEACON_ORIGIN=https://cairn.build ./gradlew :app:assemblePreview
```

Publish `app/build/outputs/apk/preview/app-preview.apk` as a private
conversation artifact. The application ID is `build.cairn.app.preview`.
Preview skips automatic and manual checks for stable release APKs.
Deliver new Preview builds through the conversation.
Keep the same development signing key for updates. On Android select the
file and **Installer l’APK** in its options, then confirm in Android. The
web client offers the same file for download. Only install reviewed builds.
The emulator and node browser become ready once the first frame arrives.
The APK watcher waits for a stable file and keeps streaming the previous build
while a replacement is missing or being installed. After three failed attempts
for one replacement it waits for a new build.

## Local qualification

Run `python -m unittest discover -s live -v` in the gateway environment.
OpenSSL generates a loopback-only certificate for the interactive viewer test.
Set `LIVE_TEST_EMULATOR` to an expendable emulator serial and optionally
`LIVE_TEST_APK` to a test APK to include the device test. The browser journey
in `tests/e2e/deliverables.spec.ts` covers a disabled Beacon and preview management
with a simulated endpoint. With a disposable Postgres database, run
`pnpm test:backend --workspace --test live_sessions --test installation_mcp live`
to check discovery, owner access, both MCP transports and tunnel revocation.
