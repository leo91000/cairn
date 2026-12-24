# Working in this repository

- **English only (golden rule).** Write all documentation, ADRs, code comments,
  commit messages, pull request titles and bodies, and release notes in English.
  Only localized app UI resources or explicitly requested user-facing translations
  may use another language.
- Keep changes focused on the requested behavior. Preserve existing contracts and
  use the tests around the affected code to check them.
- For storage behavior changes, include reproducible read/write measurements in
  the PR description against a reference: encoded bytes, cold/warm read latency,
  write latency, CPU, workload and host conditions. Commit no measurement artifacts.
  See [storage measurement guidance](docs/JOURNAL-RECOVERY.md#qualification).
  Distinguish local measurements from production network latency.
- Keep the web and Android apps at feature parity: a user-facing feature added or changed in
  `apps/web` ships in `apps/android` in the same change, and vice versa. Use native
  presentation, and record the feature and any platform difference in
  [web parity](apps/android/docs/WEB-PARITY.md).
- Instrument meaningful user-facing features and Beacon lifecycle flows with PostHog
  product analytics events whenever it makes sense for understanding adoption, journeys
  or failures:
  - Emit matching `snake_case` (`object_verb`) event names across `apps/web/src/analytics.ts`,
    `apps/android/app/src/main/java/build/cairn/app/analytics/Analytics.kt`, and
    `crates/beacon/src/posthog.rs`, registering new web event names in `AnalyticsEventName`.
  - Keep properties structured and privacy-safe (fixed enums, booleans, counts, provider or
    plugin IDs). Never send conversation content, prompts, titles, messages, repository names,
    raw resource IDs or installation slugs in URLs, or secrets.
  - Always respect the user's analytics opt-out (`cairn_analytics` / `product_analytics` /
    `analytics_allowed`), keep ingestion routed through Beacon's first-party proxy when
    `CAIRN_BEACON_POSTHOG_KEY` is configured, and never have self-hosted `crates/installation`
    phone home directly to PostHog.
- Every capability available through the web or Android UI must also be available
  through the public Cairn MCP and the built-in `cairn_installation` tool for agents
  granted installation access. When adding or changing a UI capability, update
  both tool interfaces in the same change, preserve their authorization checks,
  and verify equivalent behavior across the UI, public MCP and agent tool.
  Beacon-managed Cairn account actions (sessions, sign-in methods, invitations,
  members, MCP authorizations and notification devices) are UI-only: keep web/Android
  parity, but exclude them from public MCP and `cairn_installation`. They act on a
  person's Cairn account, whose authority an installation grant does not confer.
  Giving and removing account access to agents is owner-only on web/Android and
  excluded from public MCP and `cairn_installation`. Saving installation storage
  credentials likewise requires the human owner in the apps: both tools list the
  operation and receive an explicit refusal, and no surface returns the keys. Read
  marks and set-aside outcomes belong to the calling Cairn account: a public grant
  acts for the account that authorized it, and an execution without an account
  delegation is refused rather than acting as the owner. Through `cairn_installation`,
  agents may read and reduce grants. Only an agent with the separate, owner-only
  administration grant in an eligible direct owner conversation may widen a
  private agent's grants within its own effective access
  ([ADR-0102](docs/adr/0102-bounded-agent-administration.md)). Neither MCP may
  change this power. Agents may turn a plugin
  setting declared `ownerOnly` off, never on, and never change an instance's credential
  while one is on; they write hook rules only for one person, in a conversation that
  meets every provenance condition of ADR-0075, never in tasks or missions; they never touch another account's rule, never
  lift an owner's emergency pause or an exhausted budget, and only deactivate rules
  for an account while one of its rules is so blocked, and never reduce a grant used
  by a rule of another current account (owner or member), or of any account outside
  such a conversation
  ([ADR-0075](docs/adr/0075-plugin-hooks-rules-and-scoped-grants.md)).
- Separate logical steps with blank lines. Give complex expressions descriptive
  intermediate names when that makes the flow easier to follow. Avoid arbitrary
  function-size limits or extracting helpers solely to reduce line counts.
- Format `json!` and `tokio::select!` bodies explicitly: rustfmt may leave them
  untouched. Keep object fields and select branches easy to scan.
- Run `pnpm lint:fix` for Rust and web code; run `pnpm format:android` for Kotlin.
  See [formatting setup](docs/FORMATTING.md) for the pinned tools.
- Validate Rust/web changes with `pnpm check`, `pnpm test:backend`, and
  `cargo clippy --locked --workspace --all-targets -- -D warnings` as applicable.
  Use the backend test launcher to isolate tests from live agent credentials.
  For Android, run `./gradlew spotlessCheck testDebugUnitTest lintDebug` from
  `apps/android/`; UI behavior changes also need the relevant browser or device tests.

## PR validation and failures

- **Keep PR validation local.** Never add automatic CI for pull requests,
  branch pushes or scheduled test runs, or require GitHub checks for merge.
  Reserve hosted validation for version tags and explicitly requested manual
  qualifications. Keep the engine watch manual.
- Before every PR and merge, read [PR validation](docs/agents/pr-validation.md).
  Map the changed behavior, indirect dependants and shared contracts to tests.
  Run every affected suite locally, choosing broader coverage when uncertain.
  Record the tested commit, commands, results and any missing coverage in the PR.
  Before merge, verify the branch includes the latest main, rerun affected checks
  after corrections or base updates and get independent review of test coverage.
  Missing required validation blocks merge.
- Own every validation failure, including failures reproduced on the PR base.
  Fix a focused defect in this PR. For a separate repair, start a delegated task
  or sub-agent with explicit instructions to create another PR, apply
  `review-until-clean`, validate and merge automatically. Link both PRs and track
  the repair through verified merge; an issue or promised follow-up is insufficient.
  Merge a prerequisite repair first, update this branch and rerun the failed checks.
  Report unavailable infrastructure or delegation as a blocker; never count an
  unexecuted, skipped or flaky check as passed.

## Agent skills

### Issue tracker

Issues and specs live in GitHub Issues for `leo91000/cairn`. See `docs/agents/issue-tracker.md`.

### Domain docs

Single-context: `CONTEXT.md` and `docs/adr/` at the repo root. See `docs/agents/domain.md`.
