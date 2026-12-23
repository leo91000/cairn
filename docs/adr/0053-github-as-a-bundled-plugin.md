> Status: Partially superseded by [ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md): the one-instance-per-package limit now applies only to run credentials, received alone or via full access; other contributions from the same package can come from multiple instances. The rule "an agent open to everyone does not have GitHub", already lifted by [ADR-0068](0068-owner-chosen-agents-for-bot-delegation.md), is moot without external delegation.

# GitHub becomes a plugin bundled with Cairn

Date: 2026-10-20.

## Finding

GitHub was hardcoded in the installation in six places: the shared connection
(the server's `gh` login, obtained via `gh auth login`), each agent's
dedicated token (stored in plaintext in `kv`), agents' `access.github` right,
project import from a repository, `wait_for` conditions (`github_workflow`,
`github_pr_checks`), and skill import from a repository. Everything went
through the server's `gh` binary. No other service could offer these features,
and an external package could not do what GitHub did.

## Decision

GitHub is the bundled package `plugins/github/`, written in Luau like Discord
and 1Password. The installation no longer contains GitHub code; it offers
generic plugin APIs that any package can declare:

- **Device sign-in** (`credential.deviceFlow`): the host runs the OAuth 2.0
  device authorization flow (RFC 8628) for the owner, displays the code, and
  keeps the token in memory until the instance is saved (`credentialFlow`).
  Neither the browser nor the script sees the token. Pasting a token remains
  possible. GitHub uses leo91000's "Cairn installations" OAuth App (public
  client ID, device flow enabled, non-expiring tokens).
- **Run credentials** (`runCredentials`): home files (`{{credential}}`,
  `{{secrets.X}}`, `{{settings.X}}` templates), Git credentials per HTTPS
  prefix in a Cairn-owned `credential-store` file
  (`~/.config/cairn/git-credentials`), and commit identity. The host writes
  them for agents that hold an instance, on every run preparation and resume;
  a revoked grant clears the files it wrote, and the end of the run deletes
  them. The same credentials serve host Git fetches: first the instance that
  imported the project, then the agent's, then any instance serving the
  remote. An SSH remote switches to HTTPS only if an instance serves it. An
  agent holds at most one instance per package that declares run credentials.
- **Secret patterns** (`secretPatterns`): token formats masked in run output.
- **Project sources** (`projectSources`, `projects` handler): the package
  lists and resolves; Cairn clones using the instance's credentials and saves
  the project with its source (`{ pluginId, source, instance, id }`).
- **Conditions** (`conditions`, `condition` handler): their type is
  `<plugin>_<name>`, so `github_workflow` and `github_pr_checks` keep their
  names. Cairn holds the durable wait, checks the grant and project, schedules
  observations, and resumes the conversation; the package only reports whether
  the condition is met and supplies display text (`display`). The Luau port of
  required checks replicates the Rust logic identically.
- **Skill sources** (`skillSources`, `skills` handler): the package resolves
  a location into a version and lists files in a folder; Cairn downloads from
  the declared hosts with the instance's credential, picks the folder, and
  compares versions.

`access.github` disappears: a GitHub account is a plugin instance granted on
the agent's page (ADR 0051). The rule "the shared connection requires all
projects" also disappears: the owner chooses the account or token (a
fine-grained token limits repositories). The rule "an agent open to everyone
does not have GitHub" is covered by the rule forbidding any plugin grant to
that agent.

Beacon's "Sign in with GitHub" remains: it is a way to sign in to a Cairn
account, unrelated to the installation.

## Consequences

- Revoking a GitHub grant no longer interrupts queued work (plugin grants are
  live); an in-flight GitHub wait ends as `unavailable` instead of pausing the
  conversation.
- The web and Android clients no longer have a GitHub screen: sign-in happens
  on the plugin instance's page, project and skill imports go through plugin
  sources, and waits display the package's text.
- `gh` remains a tool provided to runs (VM image, native nodes); the server no
  longer uses it. The package writes its `hosts.yml` for authorized agents.
- Shared runs without a VM (local development without `RUNNER_URL`) do not
  receive run credentials: they use the server's environment.
