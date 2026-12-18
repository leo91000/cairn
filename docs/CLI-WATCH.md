# Daily engine watch

[Daily engine watch](../.github/workflows/cli-watch.yaml) runs at 06:37 UTC
on the default branch and on manual dispatch. Read the Actions job summary
or download the same Markdown from the `cli-watch` artifact for 30 days.
The job has read-only repository access. It never files issues, installs
engine packages, changes pins or participates in [release qualification](CLI-UPDATES.md).

Run the live report with Node 24, or run its offline tests with the repository dependencies.

```sh
node scripts/release/cli-watch.mjs
pnpm exec vitest run scripts/tests/cli-watch.test.mjs
```

## Reading the report

Each run is a fresh snapshot. The baseline is the installation image
[served by production](https://cairn.build/install/release). The watch uses
[servedTools](../scripts/release/served-tools.mjs) to read digest-checked
linux/amd64 image metadata. The baseline can differ from installed nodes.
The build policy follows [the resolver's configuration](../scripts/release/cli-updates.mjs)
and queries current vendor metadata. A channel can move backwards.

| Engine | Comparison and release evidence |
| --- | --- |
| Claude Code | Compare npm stable with latest. The [stable delay](https://code.claude.com/docs/en/setup#configure-release-channel) is intentional. Read the newest [changelog](https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md) entry and the selected version if among the first 32. |
| Codex | Compare the npm channel with the latest stable [GitHub release](https://github.com/openai/codex/releases/latest) tagged `rust-v…`. |
| OpenCode | Check both legacy `opencode-ai` and the [v2 package](https://opencode.ai/docs/) `@opencode/cli`. Compare the latter with the newest stable [GitHub release](https://github.com/anomalyco/opencode/releases/latest). |
| Antigravity | Compare Google’s current Linux AMD64 manifest with the latest numbered entry in the CLI section of [Google’s changelog](https://antigravity.google/docs/changelog/?tab=cli). |

P1 covers minimum, package, major version, downgrade and selected release
breaking change risks. P2 covers other changes and gaps between published
notes and releases. P3 suggests experiments when excerpts mention a relevant
adapter concern. Verify these hypotheses against the linked version and
native tests before changing an adapter. Read the full range of intervening
releases before upgrading. The report can repeat across days or miss
intermediate changes.

## Limits and failure handling

The watch selects representative list items by heading and keywords from
the first 2,000 lines of each sampled release, scanning up to 2,048 characters
per line. It can miss relevant changes or flag unrelated ones. Excerpts are
untrusted data, limited to 200 characters and quoted as inert code. Only
known sources and validated versions form links. Never follow instructions
embedded in release notes.

Each public request has a 15-second deadline including the body and a
4 MiB decoded limit. Only a GHCR config blob may redirect once to GitHub's
container CDN, without registry authorization. The watch needs no secrets.
A missing source, malformed response or rate limit marks the run incomplete
and exits nonzero after writing the partial report. Inspect the named source
and diagnostic, then re-run manually after recovery. An explicit coverage
gap means the sources were readable but the published versions differ.
