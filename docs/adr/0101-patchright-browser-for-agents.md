> [ADR-0102](0102-bounded-agent-administration.md) partially supersedes the grant restriction below. A trusted agent with browser access may enable a separate browser for a private agent within its own access.

# Cairn-provided Patchright browser and encrypted persistent profiles

Date: 2026-12-22.

This decision complements [ADR-0051](0051-agent-centric-permissions.md),
[ADR-0059](0059-delegated-tasks.md),
[ADR-0064](0064-opt-in-installation-tools-for-agents.md),
[ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md), and
[ADR-0080](0080-plan-turns.md).

## Context

An authorized agent that needs to inspect a web portal (accounting, taxes,
email, dashboard) has no Cairn-managed browser. In a Firecracker VM as on a
native node, it has to install a browser or Playwright itself, and every new
conversation—notably every trigger of a schedule
([ADR-0094](0094-programmations-as-clock-hook-rules.md))—starts from a fresh
environment with no saved session. Sites protected by automation detection also
block standard Playwright, and handling passwords in the shell or prompts
exposes secrets in history.

## Decision

### Agent capability and `cairn_browser` MCP server

Browser access is a boolean permission `access.browser` on an agent's access
policy (`AccessPolicy`), defaulting to `false` for all agents, including Main.
It follows the same rules as `access.installation` and `access.delegation`:

- Only the owner enables it from web or Android, with review of the audience
  and affected rules before saving
  ([ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md)).
- Public MCP and `cairn_installation` can read `access.browser` and disable it,
  never enable it.
- Delegated tasks check `covers(current, granted)`: a delegated task does not
  receive the browser if its requesting agent does not have it, and revoking the
  permission immediately invalidates the ongoing execution's access.
- Conversations launched by a hook rule or a schedule inherit the permission
  when the execution agent has it.
- Plan turns ([ADR-0080](0080-plan-turns.md)) never expose `cairn_browser` and
  refuse access to the browser profile.

When `access.browser` is `true` outside a plan turn, Cairn automatically injects
the stdio MCP server `cairn_browser` into the MCP configuration of all coding
agents (Codex, Claude Code, OpenCode, Antigravity), launched in the
conversation's environment via `cairn browser-mcp`. The browser thus
runs inside the conversation's Firecracker VM or native enclave—never on the
manager process—and uses the execution's authenticated local channel
(`CAIRN_MCP_ORIGIN` + `CAIRN_MCP_RUN_TOKEN`, relayed over vsock in a VM and over
a local socket on a native node).

### Availability and pinned versions

Patchright (a Chromium-focused fork of Playwright) and Google Chrome are
pinned and qualified like the other tools described in
[CLI-UPDATES.md](../CLI-UPDATES.md):

- `scripts/release/cli-updates.mjs build-versions` resolves the exact version of
  `patchright` on npm (`PATCHRIGHT_VERSION`), exposed in the image as
  `APP_PATCHRIGHT_VERSION`, published in `/health` (`tools.patchright`), and
  recorded in release evidence (`image.json`).
- The same command resolves the current stable Google Chrome from Google's APT
  index: version, package URL and SHA-256 (`CHROME_VERSION`, `CHROME_URL`,
  `CHROME_SHA256`), recorded like Patchright's (`APP_CHROME_VERSION`,
  `tools.chrome`).
- The `Dockerfile` installs `patchright@${PATCHRIGHT_VERSION}`, the MCP server
  (`deploy/browser/`), and Chrome (extracted from the verified package into
  `chrome/`, without its launcher, updater or APT source) in
  `/opt/cairn-browser` at the `runtime` stage, inherited by the Firecracker root
  disk (`guest`) and the final image. No execution downloads a browser on the fly.
- For native nodes, a second content-addressed bundle
  `/opt/cairn-native-browser.zip` is built into the image and served at
  `/internal/nodes/native-browser` (native supervisor protocol v4). It stays
  separate from `/opt/cairn-native-tools.zip` to preserve its 1.5 GiB budget and
  to let native nodes reuse the browser cache across releases when Patchright and
  Chrome have not changed. The supervisor (`native-host.py`) verifies its SHA-256 digest
  and inventory, and `systemd.rs` mounts it read-only at `/opt/cairn-browser`.

### A real Chrome window on a virtual screen

Explicit owner decision. Sites protected by automation detection refused the
earlier headless Chromium, whose user agent announces `HeadlessChrome`:

- `cairn_browser` launches Google Chrome with `headless: false` and
  `viewport: null`, as Patchright recommends. Its window is drawn on a private
  Xvfb screen (1440×900) that starts and stops with each Chrome, even when the MCP server is
  killed. Access requires
  a random cookie stored in a `0700` directory; TCP is disabled.
- Nothing appears on a personal computer used as a native node: Chrome receives
  that private `DISPLAY`, no Wayland socket and no session bus (which would
  deliver web notifications to the desktop), and is muted.
- The screen's display number is drawn far above those of a desktop. A native unit
  shares the machine's abstract sockets, so a number the desktop uses would take
  over the person's own X applications.
- Only two switches are added to Patchright's own, plus one for a graphics card
  (below). `--password-store=basic`, which Patchright also passes, is explicit
  because the profile moves between machines and a desktop keyring would make its
  cookies unreadable. `--mute-audio` keeps speakers silent. The profile places the window over the whole screen, since no
  window manager can maximize it; popups keep the size their page asks for.
  Desktop Chrome already isolates sites, so `--site-per-process` is no longer
  passed: a cross-site frame that blocks its thread does not freeze the main page.
- Chrome's own dialogs would be invisible and hold the tab, or crash Chrome when
  the machine cannot draw them. They are settled in advance, as a browser without
  a window does:
  - Profile preferences turn printing off, download PDF files, refuse permission
    requests (notifications, location, clipboard, devices), screen sharing,
    payment applications and file dialogs. File choosers go to `browser_upload` only.
  - HTTP authentication (Basic, Digest, NTLM) is off, so its request is an ordinary
    401 page. Accepted limit: such sites cannot be opened, even by a link or script
    that carries the credentials (`browser_navigate` already refused those URLs).
    Answering only the dialog would mean intercepting every request, and would
    still miss the first page of a new tab, which would then hang.
  - DevTools commands decline passkeys, digital wallets and the browser's account
    chooser (FedCM). They use one session kept for the life of the page, because
    detaching any session cancels the passkey setting.
  - A link, a form or a server redirect to an application (`zoommtg:`, `slack:`,
    `mailto:`) is cancelled and the page stays. The profile also blocks these
    addresses, for the first page of a new tab.
- Chrome shows only a placeholder for a PDF inside a page. Its response is made a
  download before Chrome reads it (DevTools `Fetch`, documents only), so nothing is
  requested twice. When DevTools does not see that response (a service worker
  answered, the page generated the file, or it is in an `<embed>`), the file is
  found after the action, from the placeholder or the element, and read again.
- Chrome exits with its last tab, which would sign the agent out of sites that use
  session cookies: closing the last tab leaves a blank one, and those cookies are
  also kept for a page that closes the last tab itself.
- Chrome slows down a tab that stays behind another. The active tab returns to the
  front after an action opens one.
- Without Xvfb (possible on a native node), Chrome runs headless and
  `browser_navigate` returns `displayWarning` with the reason. An update never
  removes a node's browser because of a missing package.
- This makes the browser an ordinary one; it does not forge fingerprints. The
  machine's IP address stays visible, as does software rendering where no graphics
  card is used, and a site may still present a challenge.

### Graphics card on native nodes

Explicit owner decision. A virtual screen has no graphics card, so Chrome draws on the
processor, where one 3D page can take several cores. A native node lends its card
instead, unless its switch is off:

- `browserGpuDisabled` belongs to the node's configuration, off by default, on web,
  Android and MCP (`update_node`, which keeps the current choice when it is omitted).
  It applies from the next turn. Cairn passes `CAIRN_BROWSER_GPU=1` to `cairn_browser`
  only for a run on a native node whose switch leaves the card available, so VMs keep
  software rendering.
- One switch is added to Chrome: `--use-angle=gl-egl`. EGL draws on a card that no
  screen is attached to, and works with Chrome's sandbox.
- `lib/graphics.mjs` proposes only what the account can open: the system's default card
  (a render node in `/dev/dri`), then the NVIDIA driver by name, then software. The
  default is the integrated chip on a laptop that pairs one with NVIDIA's own driver,
  the only pair tested. Mesa chooses between two cards it both drives.
- Each card is tested on the browser that will be used. Chrome must start within 30
  seconds, instead of Patchright's three minutes; the card must then name a hardware
  renderer and draw one surface, within 10 seconds. Otherwise that Chrome closes, and is
  ended if it still holds the profile 2 seconds later (at once when it never finished
  starting). The next choice then starts on the same screen; the reason goes to standard
  error. A refused card is not tried again by the same browser server.
- A driver error never costs Chrome its sandbox: a card is tried without it only when
  Chrome says the machine has no usable sandbox.
- Measured on one laptop (Intel integrated chip and NVIDIA RTX 4080): a 3D page took
  about 70% to 90% of a core instead of 240%, and up to 10 cores in a longer pass.
  Ordinary pages, scrolling and screenshots cost the same. AMD uses the same Mesa path
  but was not measured.
- Accepted limit: on that laptop the WebGL Aquarium sample was entirely blue on 4 of 57
  loads with a card, Intel or NVIDIA, and on none of 23 in software. The cause is
  unknown and a test at startup cannot see it. The switch exists for this.
- Vulkan (`--use-angle=vulkan`) was refused: it drew some three.js scenes entirely
  black every time.

### Encrypted persistent profiles

Each agent has at most one persistent browser profile, shared by its
conversations (manual or rule-triggered), following the principle that an agent
carries a role ([ADR-0051](0051-agent-centric-permissions.md),
[ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md)):

- The manager stores the compressed archive (`CAIRNBP1` + gzip, capped at
  64 MiB compressed) encrypted at rest by `Vault` (AES-256-GCM with associated
  data bound to `browser-profile:<agent_id>`) in immutable revision-indexed
  files `<data_dir>/browser-profiles/<agent_id>.<revision>.enc` (permissions
  `0700`/`0600`), and only its non-sensitive metadata in the SQLite table
  `agent_browser_profiles` (`revision`, `size_bytes`, `updated_at`,
  `last_used_at`). No cookies, tokens, URLs, or page content are stored in
  metadata, logged, or sent to metrics.
- An exclusive per-agent lease binds profile access to a single active execution
  at a time to prevent concurrent corruption of Chrome's SQLite databases;
  leases are renewed and verified live via `heartbeat` before every browser
  operation (and revoked contexts are closed immediately), and released on clean
  close, expiration, or run revocation.
- In the conversation environment, `cairn_browser` requires a valid Cairn run
  token (`CAIRN_MCP_ORIGIN` and `CAIRN_MCP_RUN_TOKEN`), decompresses the profile
  only into a verified private RAM temporary directory (`tmpfs`/`ramfs` on
  `/dev/shm/cairn-browser-profile-*`, mode `0700`, refused otherwise rather than
  writing to persistent disk, and excluded from `publish_artifact`), launches
  Chrome in a persistent context, archives on sync only the useful session
  files (excluding caches, crashpads, preinstalled web app icons, and `Singleton*` locks), sends the
  encrypted archive back to the manager on `/browser-profile`, and immediately
  deletes the temporary directory.
- Cross-agent delegation never crosses the boundary of another agent's browser
  profile: an agent may delegate a task with `access.browser` only to itself
  (same profile) or to an agent without browser access.
- Deleting the agent, including by merging it into another agent, deletes its
  encrypted profile files: they are set aside before the database deletion,
  which fails if that is impossible, restored if it does not succeed, and then
  erased; any leftover from a disk error is cleaned up on the next startup;
  disabling `access.browser` blocks all access without erasing the profile until
  the user explicitly deletes it.

### Credentials, limits, and defaults

- **Input (`browser_fill`)**: explicit owner decision. A single input tool,
  `browser_fill`, takes exactly one source, `value` or `secret`; both or neither
  return a clear error. `browser_fill_secret` is removed with no alias, and this
  decision supersedes the initial "credentials by reference only" requirement.
  - `value` is plaintext, accepted in any field: password, one-time code
    (`one-time-code` field, or a code split across several single-character
    fields, which `browser_press` can also type character by character), and
    credit card. No input is refused based on the field's type or name, in
    either `browser_fill` or `browser_press`. Sensitive-field detection is now
    used only for masking snapshots and screenshots.
  - `secret` is read by the MCP server, typed directly into the page, added to
    the in-memory masking filter, and never returned to the model or logged. Two
    sources, exactly one at a time. 1Password:
    `{ reference: "op://vault/item/field", accountId? }`, read via
    `/plugin-command` with the execution token; `accountId` is optional when the
    agent has only one authorized account, otherwise the error lists the
    available accounts.
    `op://vault/item/one-time password?attribute=otp` passes through unchanged to
    `op read`, which returns the current TOTP code, never the seed. Local file:
    `{ file, key? }`; with `key`, the variable from a `.env`-style file,
    otherwise the entire file without its trailing newline. Regular file of at
    most 64 KiB; files inside the browser profile and transfer folders are
    refused as for `browser_upload`; errors never quote the content.
  - Agent instructions ask them to use `secret` whenever a credential is in
    1Password or a file, rather than extracting its value to pass in `value`.
    This is guidance, not a block.
  - A two-factor code screen is not a CAPTCHA and does not trigger a
    human-verification report.
  - A review finding that a plaintext value can be typed into any field,
    including password, one-time code, or card, is not a defect: this is the
    intended behavior.
  - Two limitations are accepted by the owner and are not defects. Secrets
    shorter than three characters are not masked in results: masking values that
    short would corrupt output. Files read by `secret.file` and `browser_upload`
    are checked by path (regular file, size, outside the profile), with no
    descriptor traversal or intermediate copy against concurrent replacement:
    the agent already has access to those files. Finally, a one-time code typed
    via `secret` into a masked field may remain readable when the site also
    displays it digit by digit in separate elements (snapshot text, screenshot):
    masking those secondary displays is a follow-up, not a blocking defect.
- **CAPTCHA and human verification**: explicit owner decision. `cairn_browser`
  detects known challenges (Cloudflare Turnstile, reCAPTCHA, hCaptcha, DataDome,
  Arkose/FunCaptcha, Altcha, AWS WAF, human verification pages) and reports them
  in `humanVerification` without blocking interaction or refusing their widgets
  or frames. `browser_snapshot` and the `browser_click`, `browser_fill`,
  `browser_select`, `browser_press`, `browser_wait`, and `browser_upload`
  actions also cover elements in child frames (including CAPTCHA iframes), and
  `browser_screenshot` lets the agent inspect visual challenges. Child-frame
  elements are targeted by snapshot ref: CSS selectors stay on the main page, so
  a value can never land in a third-party frame that happens to match first.
  Only `browser_wait` also searches visible frames by selector. Hidden frames
  are skipped unless `includeHidden` is set, child-frame elements carry a
  sanitized `frameUrl`, frame text is delimited and labelled, and element and
  text quotas are reserved for frames with `truncated` reported when output was
  cut. DOM traversal is limited to the light DOM: shadow roots, even open ones,
  are not traversed. The agent attempts to solve the challenge autonomously
  with these tools; it asks the person (`cairn_workspace.ask_questions`) and
  reports a blockage (`cairn_workspace.report_outcome`) only if the challenge
  remains genuinely blocked after trying, or if a passkey prompt appears, which
  is not a CAPTCHA.
- **No console logs**: Patchright disables the CDP domain `Console.enable`.
  `cairn_browser` never listens to the `console` event and exposes no console
  log tool; verification goes through the DOM (`browser_snapshot`), the network
  log stripped of sensitive headers (`browser_network`, without `Cookie`,
  `Set-Cookie`, `Authorization`, API keys, or response bodies), and page errors
  (`browser_page_errors`). Reading the page goes through `browser_snapshot`
  (visible text and interactive elements, sensitive values masked) and
  `browser_evaluate`.
- **Arbitrary JavaScript (`browser_evaluate`)**: explicit owner decision, taken
  with full awareness of the risk. The tool runs arbitrary JavaScript provided
  by the agent in the current page—an expression or function, synchronous or
  `async`—and returns the JSON-serialized result. It goes through Patchright's
  DevTools protocol (indirect `eval` in the isolated world by default, or in the
  main world with `world: "main"` to read the page's global variables) and
  therefore works under strict CSP without `'unsafe-eval'`. This script can read
  and modify the DOM, cookies accessible to the page (`document.cookie`,
  excluding `HttpOnly`), `localStorage`, and `sessionStorage`. This trade-off is
  accepted: there is deliberately no API denylist and no script analysis. The
  only controls specific to this tool are checking the browser permission (lease
  and `heartbeat`) before the call, masking known secrets (values entered via
  `browser_fill` with `secret`) in the result before truncation, a result size
  limit (`maxLength`, at most 200,000 characters), and a duration limit
  (`timeoutMs`, at most 60 s). On timeout, a synchronous loop blocking the page
  is interrupted (`Runtime.terminateExecution` on a DevTools session opened
  before the call); timers, requests, and promises the script already started
  continue in the page, which the tool description notes. Agent instructions
  ask them never to copy cookies, storage, or tokens into their replies. Other
  protections (profile encryption, per-agent permissions, revocation, and plan
  turns) remain unchanged; CAPTCHA handling follows the autonomous-solving
  decision above. A review finding that `browser_evaluate` reads page content or
  storage is not a defect: this is the intended behavior.
  The old `browser_query` tool (structured DOM query without `eval`) is removed
  with no alias: `browser_snapshot` and `browser_evaluate` cover its uses.
- **Tabs and save**: an action that opens a tab (popup, `target="_blank"`,
  `window.open`) reports it in its result (`newTabs`: index, sanitized URL,
  title) without changing the active tab; the agent switches with
  `browser_tabs`. If the active tab closes during the action (login popup), the
  result reports it (`activeTabClosed`) and focus returns to the opener tab.
  `browser_save_session` closes and relaunches Chrome to flush SQLite journals,
  then reopens all HTTP(S) tabs in the same order with the same active tab;
  unsaved page state (in-progress forms, `sessionStorage`, scroll position,
  per-tab history) is lost, which the tool description notes. Session cookies
  (without an expiration date), which Chrome clears on close, are preserved in
  the encrypted profile and restored on the next launch, like a browser's
  session resume.
- **Downloads and uploads**: Chrome accepts downloads. An action that
  triggers one—link, attachment, tab opened for download, direct navigation to a
  file, or a PDF displayed by the browser instead of downloaded—waits for it to
  finish (60 s, then `browser_downloads` allows waiting longer) and returns in
  `downloads` the path, name, and size of the file, or its error. Files are
  copied into a private folder readable by the agent
  (`CAIRN_BROWSER_DOWNLOAD_DIR`, default `<tmp>/cairn-browser-downloads`, mode
  `0700`/`0600`) under a sanitized and uniquified base name (`name (1).pdf`),
  limited to 256 MiB and 10 minutes each. They stay outside the persistent
  profile and are never published automatically as artifacts. `browser_upload`
  attaches up to 20 local files (100 MiB each, 250 MiB total) to a file input,
  or to a button that opens the file picker, and refuses files from the browser
  profile. These tools fall under the existing `access.browser` permission, with
  no extra permission or screen.
- **Default tool**: when `access.browser` is active outside a plan turn, Cairn's
  system instructions designate `cairn_browser` as the default browser.

### Surface parity

Activation per agent (`access.browser`), reading the profile state
(`get_agent_browser_profile` / `GET /api/agents/{id}/browser-profile`), and
deleting it (`delete_agent_browser_profile` /
`DELETE /api/agents/{id}/browser-profile`) exist with the same access controls
on web, Android ([WEB-PARITY.md](../../apps/android/docs/WEB-PARITY.md)), public
MCP, and `cairn_installation`. Deletion emits the PostHog event
`agent_browser_profile_deleted` with no agent identifier or session content.

## Rejected alternatives

- **Manager-side Luau plugin**: Luau plugins run on the manager host to talk to
  external services; running Chrome on the manager would weaken conversation
  isolation and would not cover isolated VM or native node executions.
- **Globally installed binary without access control**: would bypass the
  per-agent permission model ([ADR-0051](0051-agent-centric-permissions.md)),
  plan turns, and delegated task checks.
- **Baking Chrome into `/opt/cairn-native-tools.zip`**: would push the
  engine bundle over its 1.5 GiB budget and force re-downloading Chrome on
  every code agent update.
- **Per-rule profile only**: would prevent opening a manual conversation with
  the same agent to sign in once (password, 2FA, or passkey) before the rule's
  automatic runs.

## Consequences

- Authorized agents immediately have Patchright + Google Chrome in Firecracker VMs
  and on native nodes, with no runtime download and encrypted session replay
  between conversations.
- An agent with `access.browser` can read, via `browser_evaluate`, non-`HttpOnly`
  cookies and web storage of the sites where its profile is signed in. Granting
  the browser therefore amounts to entrusting those sessions to the agent; this
  is why the permission remains owner-only and goes through audience review.
- Native nodes must upgrade their supervisor to protocol v4 to receive
  `/opt/cairn-native-browser.zip`; the manager reports the existing
  incompatibility on the node until upgrade.
- Chrome's system libraries are already installed in the Docker image; on
  native nodes, they rely on the Linux host, like the other native tools.
