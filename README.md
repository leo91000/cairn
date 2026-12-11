# Cairn

Cairn runs Codex and Claude Code agents on machines you own, driven from the
responsive web PWA. Each installation keeps its conversations, projects, secrets
and agent workspaces on its own disk, and agents execute in private Firecracker
microVMs. Schedules keep running when your laptop is off.

Beacon, the hosted service at [cairn.build](https://cairn.build), provides Cairn
accounts, the web interface, and relayed access to every installation of an
account without keeping the agents' work.

![Workspace overview](docs/screenshots/overview-desktop.png)

## What it does

- Choose Light, Dark, or System appearance, with a saved browser preference and automatic device changes.
- Create agent profiles with model, reasoning, instructions and time limits.
- Register project directories; run agents in private Firecracker microVMs with persistent workspaces.
- Schedule daily, weekly, or custom cron tasks with timezone previews and overlap protection.
- Follow runs, inspect results and original instructions, cancel, retry, archive tasks, and clean up reviewed worktrees.
- Edit global and project `.agents/skills`, including supporting files and Markdown previews. In chats, type `$` to pick a skill with autocomplete.
- Connect multiple ChatGPT accounts through Codex device sign-in. Runs select available capacity automatically, resume across account exhaustion, and show live usage and reset windows.
- Connect GitHub accounts through the bundled GitHub plugin and grant them to agents. See [GitHub](docs/PLUGINS.md#github).
- Store 1Password service account tokens and explicitly grant each agent read/write access.
- Add remote and command MCP servers from the UI, sign in with OAuth on any device, discover tools, and choose each agent's connections and tool access.
- Expose scoped tools through a **stateless MCP 2026-07-28** endpoint with OAuth, PKCE, refresh rotation, and revocation.

An installation belongs to the Cairn account that claimed it; its owner can invite
members. Your credentials, projects, task instructions, and run history stay on
your installation. Inactive conversations are deleted after 7 days by default
(configurable in settings).

## Run with Docker

The production runner requires a Linux x86-64 host with KVM. Docker deploys the
manager and trusted VM controller; agents execute inside Firecracker microVMs.

```sh
cp .env.example .env
# Configure CAIRN_BEACON_ORIGIN for Beacon.
revision=$(git rev-parse --verify HEAD) \
  && versions=$(node scripts/release/cli-updates.mjs build-versions) \
  && node -e 'for (const [key, value] of Object.entries(JSON.parse(process.argv[1]))) console.log(`--build-arg=${key.includes("-") ? key.replace("-", "_").toUpperCase() : `${key.toUpperCase()}_VERSION`}=${value}`)' "$versions" \
  | xargs docker compose build --build-arg "VCS_REF=$revision" \
  && docker compose up -d
# Approve the printed device code in the beacon app.
docker compose exec manager cairn claim
docker compose restart manager
```

## Develop with pnpm 12

Use Node.js 24.12+ and **pnpm 12.3.4** (pinned in `package.json`).
Install Rust through rustup; `rust-toolchain.toml` pins the compiler and checks.

```sh
pnpm install --frozen-lockfile
pnpm generate:contracts
pnpm build
docker compose -f deploy/beacon/compose.yaml up
```

`pnpm install` installs a pre-commit hook that runs `pnpm lint:fix` across Rust
and web code, followed by `cargo check` and Clippy with warnings denied.
See [formatting and readability](docs/FORMATTING.md) for setup and commands.

```sh
pnpm generate:contracts          # Generate TypeScript contracts under packages/contracts/generated/
pnpm check                       # ESLint, rustfmt, types, JS tests and frontend build
pnpm test:backend                # Native backend integration and migration tests
cargo clippy --locked --workspace --all-targets -- -D warnings
pnpm validate:pr                 # Full local PR validation (quality, contracts, rust, backend)
pnpm build:backend               # Optimized native production binary
pnpm lint:fix                    # ESLint fixes and Rust formatting
```

Use `pnpm test:backend` inside a coding-agent environment: the test launcher clears
inherited authentication sockets and credential overrides.

## Operations and boundaries

- Run **one application process per data volume**. SQLite persists the queue and sessions.
- One active run per task, one executing run per project, and 1–4 global workers.
- After downtime, schedules catch up once. Active conversations resume automatically with their saved workspace and remaining timeout.
- Event output is bounded per run and expires after 30 days for finished runs; audit entries expire after 90 days.
- [Security](SECURITY.md) · [Plugins](docs/PLUGINS.md) · [Native nodes](docs/NATIVE-NODES.md) · [Skills](docs/SKILLS.md)
