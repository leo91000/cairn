# Working in this repository

- Keep changes focused on the requested behavior. Preserve existing contracts and
  use the tests around the affected code to check them.
- For storage behavior changes, include reproducible read/write measurements in
  the PR description against a reference: encoded bytes, cold/warm read latency,
  write latency, CPU, workload and host conditions. Commit no measurement artifacts.
  See [storage measurement guidance](docs/JOURNAL-RECOVERY.md#qualification).
  Distinguish local measurements from production network latency.

## Golden rule — feature parity

- Ship every user-facing feature added or changed in any client on **all three**
  in the same change: web (`apps/web`), mobile (`apps/android`) and desktop
  (`apps/desktop`, GPUI). Preserve the same actions, results and permissions.
  Adapt presentation and input to each platform. Verify the affected journeys
  in each client and record coverage and platform differences in the
  [parity log](apps/android/docs/WEB-PARITY.md).
- Every capability available in any of the three clients must also be available
  through the public Cairn MCP and the built-in `cairn_installation` tool for agents
  granted installation access. When adding or changing a UI capability, update
  both tool interfaces in the same change, preserve their authorization checks,
  and verify equivalent behavior across the UI, public MCP and agent tool.
  Beacon-managed Cairn account actions (sessions, sign-in methods, invitations,
  members, MCP authorizations and notification devices) are UI-only: keep parity across
  all clients, but exclude them from public MCP and `cairn_installation`. They act on a
  person's Cairn account, whose authority an installation grant does not confer.
  Giving and removing account access to agents is owner-only in all clients and
  excluded from public MCP and `cairn_installation`. Saving installation storage
  credentials likewise requires the human owner in the apps: both tools list the
  operation and receive an explicit refusal, and no surface returns the keys. Read
  marks and set-aside outcomes belong to the calling Cairn account: a public grant
  acts for the account that authorized it, and an execution without an account
  delegation is refused rather than acting as the owner. Through `cairn_installation`,
  agents may read and reduce agent grants but never widen them; they may turn a plugin
  setting declared `ownerOnly` off, never on, and never change an instance's credential
  while one is on; they write hook rules only for one person, in a conversation that
  meets every provenance condition of ADR-0075, never in tasks or missions; they never touch another account's rule, never
  lift an owner's emergency pause or an exhausted budget, and only deactivate rules
  for an account while one of its rules is so blocked, and never reduce a grant used
  by a rule of another current account (owner or member), or of any account outside
  such a conversation
  ([ADR-0075](docs/adr/0075-plugin-hooks-rules-and-scoped-grants.md)).

## Implementation and validation

- Separate logical steps with blank lines. Give complex expressions descriptive
  intermediate names when that makes the flow easier to follow. Avoid arbitrary
  function-size limits or extracting helpers solely to reduce line counts.
- Format `json!` and `tokio::select!` bodies explicitly: rustfmt may leave them
  untouched. Keep object fields and select branches easy to scan.
- Run `pnpm lint:fix` for Rust and web code; run `pnpm format:android` for Kotlin.
  See [formatting setup](docs/FORMATTING.md) for the pinned tools.
- Validate Rust/web changes with `pnpm check`, `pnpm test:backend`, and
  `cargo clippy --locked --workspace --all-targets -- -D warnings` as applicable.
  For the standalone GPUI workspace, run `cargo fmt --check`, `cargo test --locked`
  and `cargo clippy --locked --all-targets -- -D warnings` from `apps/desktop`.
  Use the backend test launcher to isolate tests from live agent credentials.
  For Android, run `./gradlew spotlessCheck testDebugUnitTest lintDebug` from
  `apps/android/`; UI behavior changes also need the relevant browser or device tests.

## PR validation and failures

- Before every PR and merge, read [PR validation](docs/agents/pr-validation.md).
  Map the changed behavior, indirect dependants and shared contracts to tests;
  run every affected suite locally, choosing broader coverage when uncertain.
  The short GitHub checks supplement this work. Record the tested commit,
  commands, results and any missing coverage in the PR description, and rerun
  affected checks after the final correction or base update.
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
