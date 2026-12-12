# Cairn Live

Live is opt-in. The installation owner opens **Chat details → Live sessions**
on the web or **Options de la conversation → Sessions Live** on Android.
Ask the agent to start a session, then refresh the list. Opening launches a
separate tab or the system browser. The agent can continue working on a web
preview while you use it.

| Session | Where it runs | What to expect |
| --- | --- | --- |
| Web | Project's development server | HTTP, server-sent events and WebSocket updates, including HMR. Use test data. |
| Browser | Disposable sandboxed Chromium on the Live host | Watch, take exclusive control, then explicitly return control or close to end. |
| Android | Disposable emulator on the execution node | Tap, swipe, type basic Latin text, switch theme, rotate, resize, simulate GPS and capture a screenshot. |

## Boundaries

Allocate one Live host to one installation. Treat it and its TLS terminator
as trusted. The service processes screen contents and input. Use a dedicated
non-root account, Chromium sandbox support, no mounted workload directories,
no cloud instance credentials and a separate network from execution nodes.
Deny browser access to local services, metadata, private networks and other
tenants at the network boundary. A run with native administrator privileges
must never be on the Live or manager host. Configure CPU, bandwidth, request
and memory limits at the service and ingress. Do not enable this on a shared
development host with sensitive loopback services.

Only enable agents trusted to serve their own development servers and interact
with disposable emulators. The worker dials one fixed IPv4 loopback port per
web session. It cannot verify the process occupying that port. Use a private
network namespace per execution, such as a separate guest. Never target a
database, debugger or administrative endpoint. Android uses an explicit
emulator serial, never a USB device. The agent retains access to its own
emulator and development server throughout.

For a login, check the remote address and use **Take control** before typing.
Agent snapshots and input are denied during control. A disappearing controller
ends the session. Returning control lets the agent act as the signed-in user.
Only use trusted sites and accounts suitable for delegation. The site itself
and the Live host can see the data. A remote browser cannot directly use a
phone's local passkeys. There is no persistent profile or recording. Capture
downloads a local image which the user can choose to attach to a message.

A session lasts at most 30 minutes and ends when its supervised worker
disconnects, including on environment shutdown. The manager issues a single-use
entry link valid for 45 seconds. The browser exchanges the fragment for a
host-only, Secure, HttpOnly cookie. Access lasts at most five minutes from
exchange. Account authority is verified at issuance. A Beacon logout does
not synchronously invalidate an already exchanged cookie. Use **Stop** to
disconnect everyone immediately. **Share** explicitly grants one visitor
access to a web preview, including writes, for at most five minutes from
issuance. **Revoke access** cancels all current web visitors and invalidates
outstanding links. It cannot undo writes or remove downloaded data.

## Installation

1. Reserve a dedicated registrable domain, separate from Beacon, the manager
   and other services. Point its apex and wildcard at a TLS reverse proxy.
   Preserve Host and Origin. Forward the apex and wildcard to loopback port
   8787 with WebSocket upgrades and streaming enabled. Disable buffering,
   caches and request logging. Never route the management listener through
   the public proxy.
2. On the isolated Live machine, install Python 3.11 or newer, Chromium
   runtime libraries and the files under `live/`. In a virtual environment,
   run `python -m pip install -r live/requirements.txt` and
   `python -m playwright install chromium`. Run `python live/gateway.py`
   supervised as the dedicated user. Provide `CAIRN_LIVE_DOMAIN` as a bare
   lowercase DNS name and `CAIRN_LIVE_KEY` as a unique random secret of at
   least 32 bytes through service secret injection. Never give it to a node.
3. Connect the manager to port 8788 via a private authenticated TLS proxy.
   Configure `CAIRN_LIVE_MANAGER` with that full HTTPS URL ending in
   `/manage`, `CAIRN_LIVE_KEY_FILE` with the manager-only file containing
   the same key, and `CAIRN_LIVE_AGENTS` with comma-separated agent IDs.
   Plain HTTP works only on 127.0.0.1 for a local transport or fixture.
   The gateway holds state in memory. Restarting it closes all sessions.
4. Provide Python 3.11+ with aiohttp 3.14.5 on the execution PATH.
   The manager embeds the connector in the supervised job. No inbound
   connection or Live management key is needed on the execution node.
   For Android, provide Android SDK platform-tools, an AVD, an emulator and
   access to KVM on a suitable disposable node. Check `emulator -accel-check`.
   Use a dedicated ADB server and a fresh emulator per execution.

WebRTC carries controller video when ICE can connect directly. WebSocket
frames over TLS remain available for observers and as a fallback. This path
is independent of the Beacon DataChannel. Only the development server's
selected HTTP headers are forwarded. The proxy strips cookies, authorization
and worker scripts to isolate previews. Apps requiring server-side login,
cross-origin requests, service workers, or hard-coded localhost URLs need a
test configuration. Use relative URLs, same-origin sockets and a development
proxy for a second API service. Bodies are limited to 4 MiB. Live supports
up to four sessions per conversation, sixteen per gateway, three display
viewers and twenty-four concurrent HTTP or WebSocket streams per preview.

## Agents

The workspace tool `live_session` uses the caller's conversation and an
allowlisted, writable execution. Start the server or emulator first using
`start_job`. Examples of separate tool inputs follow.

```jsonl
{"action":"create","kind":"web","title":"Dashboard","port":5173}
{"action":"create","kind":"browser","title":"Review a form"}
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
can use browser events outside human control. Never share a link without
explicit authorization. These tools do not launch shell commands.

For Cairn itself run `./gradlew :app:assemblePreview` from `apps/android`.
Publish `app/build/outputs/apk/preview/app-preview.apk` as a private
conversation artifact. The application ID is `build.cairn.app.preview`.
Keep the same development signing key for updates. On Android select the
file and **Installer l’APK** in its options, then confirm in Android. The
web client offers the same file for download. Only install reviewed builds.
A watched APK on the emulator is reinstalled when its modification time changes.

## Local qualification

Run `python -m unittest discover -s live -v` in the gateway environment.
OpenSSL generates a loopback-only certificate for the interactive viewer test.
Set `LIVE_TEST_EMULATOR` to an expendable emulator serial and optionally
`LIVE_TEST_APK` to a test APK to include the device test. The browser journey
in `tests/e2e/deliverables.spec.ts` covers an unconfigured installation.
