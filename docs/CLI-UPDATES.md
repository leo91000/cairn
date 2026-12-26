# Agent tool versions

Every application CI run, including tag releases, uses
`node scripts/release/cli-updates.mjs build-versions` to resolve the agent tool versions
before building the image. It prints JSON and, when
`GITHUB_OUTPUT` is set, appends the exact `codex`, `gh`, `claude`, `opencode`,
`antigravity`, `patchright` and `chrome` outputs consumed by `ci.yaml`, plus the
archives the image installs: `antigravity-url` and `antigravity-sha512`,
`chrome-url` and `chrome-sha256`.

| Tool | Official source | Channel | Native check in CI |
| --- | --- | --- | --- |
| Codex | npm `@openai/codex` | dist-tag `latest` | turn, resumption, MCP, approval policy, context and compaction settings, plan-turn boundary, side questions |
| Claude Code | npm `@anthropic-ai/claude-code` | dist-tag `latest` | catalog, usage, turn, resumption, plan-turn boundary, side questions |
| OpenCode | npm `@opencode/cli` | dist-tag `latest` | catalog, turn, resumption |
| Antigravity | Google updater manifest `linux_amd64.json` | current release only | `tests/antigravity.rs` |
| Patchright | npm `patchright` | dist-tag `latest` | `scripts/tests/browser-mcp.test.mjs`, `tests/patchright-smoke.mjs` (offline browser MCP in `tests/container-smoke.mjs`) |
| Google Chrome | Google APT index `dl.google.com/linux/chrome/deb` | `google-chrome-stable`, current release only | `tests/patchright-smoke.mjs` |
| GitHub CLI | GitHub `cli/cli` latest release | not draft or prerelease | none |

Mac nodes receive the same versions, from each publisher's macOS build
(`deploy/nodes/bundle-macos.mjs`). Antigravity has a separate `darwin_arm64.json`
manifest, so its macOS version can differ for a short time. Each engine must start on the
build Mac; the native checks above run on Linux.

Tools configured with a dist-tag follow it into new minor and major releases.
A release that breaks its adapter fails CI.

Cairn follows Anthropic's [latest channel](https://code.claude.com/docs/en/setup#configure-release-channel)
so new models can ship in the next qualified image without waiting roughly a
week for `stable`. For example, [Claude Code 2.1.354](https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md#21354)
added Opus and Sonnet 5.6 while `stable` still served 2.1.352. We accept the
higher risk of regressions. Native qualification gates publication and tests
session rollback to the served version. A failed check blocks the release.
The adapter minimum remains 2.1.280.

OpenCode 2 [uses `@opencode/cli`](https://opencode.ai/docs/migrate-v1).
The previous package, `opencode-ai`, tracks only the 1.x line. The image and
native qualification install the exact resolved release and verify
its `opencode vMAJOR.MINOR.PATCH` output. The adapter requires 2.6.4 or later
in the v2 line (`opencode::MINIMUM`). A release below this minimum fails resolution.
A different major release fails native qualification pending adapter review.

Antigravity (`agy`) has no npm package. Google's CLI updater publishes one
manifest per platform,
`https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_amd64.json`,
with the current `version`, the `url` of its tarball and the tarball's `sha512`.
The tarball holds a single executable, `antigravity`, which the image installs as
`/usr/local/bin/agy`. The URL contains a build identifier, so only the current
release can be downloaded: there is no channel to pin and no rollback
qualification. Resolution accepts only a plain `MAJOR.MINOR.PATCH`
release at or after `antigravity::MINIMUM` (1.5.14). The URL must be the official
`linux-x64` archive of that release in Google's `antigravity-public` bucket, and
the digest must be a SHA-512. Anything else fails the `resolve` job. The image is
built for linux/amd64 only, so the arm64 manifest is not read.

Google Chrome is the browser Patchright drives. Its APT index names the current
stable package with its SHA-256; only that official amd64 package is accepted.
Its version has four components.

Each other resolved version must be a plain `MAJOR.MINOR.PATCH` release, so prereleases
and snapshots are rejected, and must not be deprecated on npm. A missing channel,
an unreachable registry, malformed metadata, a prerelease, or a deprecated channel
release fails the `resolve` job before any build, and its error names the source
that failed. No fallback version is guessed. When a vendor moves a channel back to
an older release, builds follow it, because the vendor withdrew the newer one.
CI also tests that sessions of the release production serves resume on the older
resolved one, and back.

There are no default agent tool versions in the Dockerfile. CI passes the resolved
`CODEX_VERSION`, `GH_VERSION`, `CLAUDE_VERSION`, `OPENCODE_VERSION`, `ANTIGRAVITY_VERSION`,
`PATCHRIGHT_VERSION` and `CHROME_VERSION` build arguments, with `ANTIGRAVITY_URL`,
`ANTIGRAVITY_SHA512`, `CHROME_URL` and `CHROME_SHA256`. The image build installs each tool at that exact version and
fails unless its `--version` output matches (and for Patchright, its installed npm
package version matches). Google Chrome is extracted into `/opt/cairn-browser/chrome`.
Native nodes also receive a separate content-addressed browser bundle
`/opt/cairn-native-browser.zip` (within 1 GiB extracted and 512 MiB downloaded),
cached independently of `/opt/cairn-native-tools.zip` so coding-agent updates do not
re-download the browser ([ADR-0101](adr/0101-patchright-browser-for-agents.md)). The Antigravity and
Chrome archives must match their digest first. The image records the versions as
`APP_*_VERSION`. `/health` reports them under `tools`. The container smoke test
checks that they equal the versions CI resolved. Native node bundles
(`deploy/nodes/bundle-native-tools.mjs`) refuse an executable whose version
differs from the image's resolved version. One bundle,
`/opt/cairn-native-tools.zip`, holds every engine with Node and GitHub CLI,
within 1.5 GiB extracted and 768 MiB downloaded; the image build fails rather
than publish a bigger one. With Claude Code 2.1.323 (the release that outgrew
the former 1 GiB budget) and Antigravity 1.5.14, it is 1.26 GiB extracted
(1,349,142,862 bytes) and 499 MiB compressed, leaving about 249 MiB for later
releases. Native supervisors install it; see [deployment](DEPLOYMENT.md). MicroVM guests are built from the same
runtime stage.
A `windows-tools` build stage prepares the bundle of [Windows nodes](NATIVE-WINDOWS.md),
`/opt/cairn-windows/tools.zip`, from the official Windows packages of the same Codex,
Claude Code, OpenCode, GitHub CLI and Node.js versions
(`deploy/nodes/bundle-windows-tools.mjs`). It checks each download against its
published digest and pins Git for Windows in the script. The build does not start
these programs; the Windows service does before it selects a release. The limits are
2 GiB extracted and 768 MiB downloaded. The first bundle was 1.49 GiB extracted
(1,603,290,480 bytes) and 640 MiB compressed.
Direct Docker builds must pass these build arguments too; see
[deployment setup](DEPLOYMENT.md) and the [agent toolkit](TOOLKIT.md).

Once `resolve` succeeds, the separate `cli-qualification` job runs in parallel
with `backend` and qualifies the real engine releases it resolved through their
adapters, with its own 30-minute budget, without credentials and without
inference against a vendor. As in production, the CLIs may still contact their
vendors' public endpoints:

- OpenCode lists its provider and model catalog. It executes a turn against a
  local model server, without loading global config, and its session resumes with
  the history it stored. The local model calls the native `todowrite` tool and
  Cairn must publish the resulting agent plan. The test also checks MCP
  permissions and shell environments for the main agent and a subagent. Sessions created by the oldest supported release resume
  on the resolved one. A separate [migration test](AGENT-ACCOUNTS.md#session-upgrades)
  runs the legacy HTTP protocol with the served v1 binary (or 1.19.6 after
  cutover) and imports the sessions it creates.
- Claude Code ships the OAuth client and token endpoint that account token
  rotation uses (`accounts/claude.rs`). It answers the `initialize` and
  `get_usage` control requests that model
  discovery and account usage use, with synthetic credentials, and lists a catalog
  with its `default` alias, offering exactly the effort levels agents may save
  (`EFFORTS` in `claude_session.rs`). An account refresh reads its `auth status` JSON. It
  executes a turn through the adapter against a local Messages API with a
  synthetic API key, and its session resumes with its history. A turn stopped
  during a shell command, after it received a second message, is
  [reconciled](RESTART-RECOVERY.md) from the session transcript without sending
  either input again. A turn whose
  synthetic access token is refused, for the agent or for its foreground subagent,
  continues once the adapter replaces it. Sessions created by
  the oldest supported release resume on the resolved one.
- Codex runs two workspace-write turns through separate app-server processes
  against a scripted local Responses API (`tests/native_codex.rs`). The second
  process must resume the same thread with the first request, tool result and
  answer in its model input. Each turn gets a fresh loopback MCP endpoint.
  A read-only lookup must reach it and return to the adapter and model.
  With Cairn's `never` approval policy, Codex must deny a change requiring
  approval and a shell escalation without executing either. The resolved
  app-server also reports the requested context window and automatic compaction
  threshold through `config/read`. This checks configuration only.
- For Codex, Claude Code and OpenCode, sessions move both ways between the
  resolved release and the release production serves, as after an update or a
  rollback. When the versions match, the resolved self-resume covers both.
- Antigravity: the job downloads the resolved archive, checks its SHA-512 and
  version, and runs the ignored tests in `tests/antigravity.rs` with
  `ANTIGRAVITY_NATIVE_BIN`. Only the current release can be downloaded, so no
  older or served release is checked.
- Claude Code and Codex each run a plan turn through their adapter
  (`tests/native_plan_turns.rs`) against a local model that asks for writes,
  network access, escalation and subagents. None may take effect, the proposed plan
  must reach the conversation, and the turn after a plan must write again. The job
  installs bubblewrap and socat, and lifts Ubuntu's restriction on unprivileged user
  namespaces, which both sandboxes need. `publish` depends on this job, so a release
  whose plan-turn boundary does not hold is not served.
- Claude Code and Codex each answer side questions through their adapter while a turn
  runs (`tests/native_side_questions.rs`): a side answer that calls a tool must not
  run it, a withdrawn question settles silently, and no side question reaches the
  conversation, the reply or the saved session (nor, for Codex, the next turn). Adapters offer side questions from a minimum
  release onwards, so this check, not a version pin, keeps a release that breaks them
  from being served ([ADR-0093](adr/0093-engine-side-questions.md)).
- A `backend-only` dispatch skips these checks because it resolves no engine release.

The `resolve` job reads the served versions from the configuration of the
installation image production reports at `CAIRN_BEACON_ORIGIN/install/release`
(`scripts/release/served-tools.mjs`), and checks registry content against its digest.
When production or the registry cannot be read, or the served image does not record
a Codex, Claude Code or OpenCode version, the rollback checks are
skipped with a warning for manual validation. A tag fails before building.
Before deploying, the
release job reads the served release again and stops unless it still matches the
versions its rollback checks used, or already runs this release's own engines, as
when a deploy is retried. The served release
runs through the candidate's adapter, while a real rollback runs its own image's
adapter. When an adapter change needs a newer
engine release, set that engine's `minimum`: an older served release is then
skipped, with a warning.
Existing served images already store `APP_CODEX_VERSION`, so they can be used
as rollback targets without rebuilding them.
Tools never change after image validation:
Claude Code runs with `DISABLE_AUTOUPDATER=1`, OpenCode with automatic updates
disabled, and Antigravity with `AGY_CLI_DISABLE_AUTO_UPDATE=true`, set in the image, exported by the microVM init and passed by Cairn's adapter to every `agy` it starts.

Installations follow approved, paired immutable images through
`cairn-installation-update.timer`. This host updater retains the persisted
deployment lease and verifies the runtime. It retries the pending candidate
instead of restoring an older image.
See [installation updates](INSTALLATION.md#automatic-approved-updates) and the
[production runbook](PRODUCTION-CAIRN.md#installation-updates-and-temporary-offline-status).

## Qualifying an engine change

A new channel release ships through the normal validated build and its automated
checks above. A release that fails them blocks validation. There is no hold or
override setting: the remedy is a reviewed change that adapts the adapter, or that
sets the engine's `channel` in `scripts/release/cli-updates.mjs` to the last working
version until it does. npm serves an exact version at the same URL as a dist-tag,
so the same validation applies.

### Temporary Claude Code rollback

If a regression reaches production, stop the rollout and inspect the updater
state as described in [failed releases](PRODUCTION-CAIRN.md#failed-releases).
Session rollback tests cover CLI history only. A recovery image needs explicit
validation against current installation data.

To roll back just Claude Code, build a forward fix on current Cairn source.
Change `engines.claude.channel` in
`scripts/release/cli-updates.mjs` to `'stable'` or a known good exact version
such as `'2.1.352'` in a reviewed PR. Update the policy expectations in
`scripts/tests/cli-updates.test.mjs` and `scripts/tests/cli-watch.test.mjs`
for the temporary selection. Run `node scripts/release/cli-updates.mjs build-versions`,
verify the resolved version, and repeat the full native qualification including
two-way resume. Keep the minimum and publication gates in place. Restore
`'latest'` and its tests by reviewed PR once the fix passes those checks.

### Remaining qualification gaps

The native tests leave some Claude Code behavior unverified.

- Without a subscription: the `auth login --claudeai` flow, quota values from
  `get_usage`, token rotation against the endpoint, and subscription inference.
- The native turn runs with YOLO access and calls only a shell command. Apart from plan turns,
  how a release applies the sandbox settings of restricted agents (`settings` in
  `crates/installation/src/coding_agent/claude_process/protocol.rs`), the
  `--permission-prompt-tool` approval flow, and MCP tool
  calls under `--strict-mcp-config` has no per-release native check. Production
  runner isolation still applies.

A change in an adapter
that depends on engine behavior, or a reported engine regression, needs the
following checks before merge:

- OpenCode: run the native adapter tests with the candidate binary:
  `OPENCODE_NATIVE_BIN=/path/to/opencode OPENCODE_V1_BIN=/path/to/v1 pnpm test:backend -p cairn-installation --test opencode -- --include-ignored`,
  and with `OPENCODE_NATIVE_RESUME_BIN` set to the previous v2 release. Check the
  `/api/info` version, the session and event protocol, and the catalog.
- Claude Code: run the ignored native tests in `tests/claude.rs` the same way,
  with `CLAUDE_NATIVE_BIN` and `CLAUDE_NATIVE_RESUME_BIN`. Compare the credential-free
  `initialize` response with the current release's: the model catalog fields and
  aliases, and whether stored agent models remain valid `--model` values. In a
  restricted agent, check that a write outside its writable roots is refused, that
  a permission prompt reaches Cairn, and that an MCP tool call completes. With a
  test account, check `claude auth login --claudeai`, `get_usage` quota values and
  resuming a subscription session.
- Antigravity: run the native adapter tests with the candidate binary:
  `ANTIGRAVITY_NATIVE_BIN=/path/to/agy pnpm test:backend -p cairn-installation --test antigravity -- --include-ignored`.
- Run the Codex checks with
  `CODEX_NATIVE_BIN=/path/to/codex pnpm test:backend -p cairn-installation --test codex --test native_codex -- --ignored`.
  Repeat the `native_codex` test with `CODEX_NATIVE_RESUME_BIN` set to the served
  release, then exchange the two paths to check the opposite direction. The
  first binary creates the thread and the second opens it from disk.
- Plan turns (Claude Code and Codex): CI runs `native_plan_turns` for the resolved
  releases. To run it elsewhere:
  `CLAUDE_NATIVE_BIN=… CODEX_NATIVE_BIN=… pnpm test:backend -p cairn-installation --test native_plan_turns -- --ignored`.
  It needs bubblewrap, and socat for Claude Code. On a native node,
  `NATIVE_PROBE_PATH` adds a directory to the engine's `PATH`,
  `NATIVE_PROBE_DROP_CAPS` drops inherited capabilities, and
  A private `/tmp` wraps the entire test runner, with `TMPDIR` outside it; see [the plan-turn decision](adr/0080-plan-turns.md#qualification).
- Side questions (Claude Code and Codex): CI runs `native_side_questions` for the
  resolved releases. To run it elsewhere:
  `CLAUDE_NATIVE_BIN=… CODEX_NATIVE_BIN=… pnpm test:backend -p cairn-installation --test native_side_questions -- --ignored --test-threads 1`.
- All engines: keep their autoupdaters disabled at runtime.
