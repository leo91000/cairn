# PR validation

## Before opening or merging a PR

1. Read the complete diff against the current merge base. Map changed behavior to callers, indirect dependants, shared contracts, and regression suites.
2. Execute the affected suites locally (`pnpm validate:pr`). Fix formatting with `pnpm lint:fix`.
3. Resolve every failure before merge. Validate the final committed source and record the tested commit, commands, results, and any unexecuted checks in the PR description.

## Shared local and GitHub commands

`pnpm validate:pr` runs the core suites: `quality`, `contracts`, `rust`, and `backend`.
`pnpm validate:pr all` also runs the Playwright `browser` suite.

| Suite | Coverage |
| --- | --- |
| `quality` | ESLint, rustfmt, Vitest regression tests, `vue-tsc` typecheck, Vite web build, and Python guest Docker service tests. |
| `contracts` | TypeScript contract regeneration without a diff (`pnpm check:contracts`) and installation schema checks. |
| `rust` | Workspace Clippy on every target with warnings denied. |
| `backend` | Workspace Rust tests and doctests via the isolated backend launcher (`pnpm test:backend`). |
| `browser` | Builds fixture binaries and web app, then runs the Playwright suite (`pnpm test:e2e`). |

## GitHub responsibilities

- `PR validation` (`.github/workflows/pr.yaml`) runs on every PR and push to `main`: `quality` always, and `contracts` when shared contracts or Rust inputs change.
- `Quality and container` (`.github/workflows/ci.yaml`) runs nightly, on manual dispatch, and on version tags.
