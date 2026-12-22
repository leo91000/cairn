# Skills

A skill is a directory under `.agents/skills/<name>/`, in the installation
home (`global` scope) or in a project (scope = project id). `SKILL.md` holds the
YAML frontmatter (`name`, `description`) and the instructions. Every other file
in the directory is a supporting file: references, templates, scripts, images.
Runs receive the whole directory. Names starting with `.` are not part of a
skill: Cairn neither lists nor delivers them.

## Manual invocation

Set the YAML boolean `disable-model-invocation` to `true` for a skill that
only a person should start.

```markdown
---
name: release
description: Publish a release.
disable-model-invocation: true
---
Read the release checklist before publishing.
```

The skill stays in the library and in the web and Android `$` suggestions.
Type `$release` in the first message, a follow-up or a steering message.
Cairn gives the agent the path to the frozen `SKILL.md` for that request.
Mentions in code, escaped mentions and messages from agents or rules do
not invoke a manual skill. In a questionnaire reply only the comments you
write can invoke one. With `false` or no field, the agent can still
select the skill by its description.

This controls discovery and invocation. It does not restrict filesystem
access or erase information from earlier messages.

## Limits

| Limit | Value |
| --- | --- |
| `SKILL.md` | 100 KB, UTF-8 |
| Supporting file | 4 MiB |
| Skill total | 16 MiB |
| Files per skill | 500 |
| Path | 240 bytes, at most 8 segments; no segment starts with `.` |
| Staged upload | 5 MiB |
| Imported archive | 5 MiB compressed |

`GET /skills/:scope/:name/bundle` returns these values in `limits`; clients read
them instead of hard-coding them.

A file is **text** when it is valid UTF-8 without NUL bytes. A file is
**executable** when any execute bit is set. Cairn writes executables `0700`
and other files `0600`. When a write does not specify `executable`, a new file
is executable when it starts with `#!`, and an existing file keeps its mode.

## Revisions

The **revision** of a skill is a BLAKE3 hash over its sorted paths, modes and
contents. Edits send the revision they started from as `base`. A different
current revision returns `409` so that two editors do not overwrite each other.

## API

All routes are installation API routes. Members may read skills; only the owner
writes, imports and uses the source routes, which read a plugin's skill source
through one of the owner's instances.

### `GET /skills`

Each listing item adds `files`, `bytes` and `executables` (counts over the
whole directory) and `source` (see below, or `null`).

`usageCount` counts delivered messages invoking `$name` among the installation's
last 1,000 submitted chat messages. Each name counts once per message; code,
unknown names, queued and cancelled messages do not count. Counts follow the
token name across global and project scopes and are shared by installation
members. They are computed from existing history, with no new stored counters;
deleting a conversation removes its contribution. The public MCP and built-in
`cairn_installation` operation `list_skills` return the same counts.

Web and Android refresh the catalog when opening `$` suggestions. Within each
text relevance group, higher usage wins, followed by the existing length/name
tie-breaks. An empty query therefore shows the most frequently invoked skills
first, while an exact name still beats a popular partial match. Unused skills
keep the existing ordering, and access filtering and project shadowing still apply.

### `GET /skills/:scope/:name/bundle`

```json
{
  "scope": "global",
  "name": "review",
  "revision": "4f1c…",
  "files": [
    { "path": "SKILL.md", "size": 812, "executable": false, "text": true },
    { "path": "scripts/check.sh", "size": 210, "executable": true, "text": true },
    { "path": "assets/logo.png", "size": 5120, "executable": false, "text": false }
  ],
  "limits": { "fileBytes": 4194304, "bundleBytes": 16777216, "files": 500, "uploadBytes": 5242880 },
  "source": null
}
```

### `GET /skills/:scope/:name/file?path=…`

`{ "content": "…", "encoding": "utf-8" | "base64", "size": 210, "executable": true }`.
Text files use `utf-8`; other files use `base64`.

### `PUT /skills/:scope/:name/file`

Writes one small file immediately: `{ "path", "content", "encoding"?, "executable"? }`.
Kept for older clients. New editors use the batch below.

### `POST /skills/uploads`

Stages one file before a batch or an import. The request body is the raw file
(`Content-Type: application/octet-stream`, at most 5 MiB); the response is
`{ "id": "…", "size": 5120 }`. An upload is consumed by the batch or import
that uses it and expires after one hour.

### `POST /skills/:scope/:name/bundle`

Applies every change at once, then validates the result and swaps it in. The
skill never shows a partial save.

```json
{
  "base": "4f1c…",
  "changes": [
    { "op": "write", "path": "SKILL.md", "content": "---\nname: review\n…" },
    { "op": "write", "path": "scripts/check.sh", "content": "#!/bin/sh\n…", "executable": true },
    { "op": "write", "path": "assets/logo.png", "upload": "<upload id>" },
    { "op": "write", "path": "assets/icon.png", "content": "<base64>", "encoding": "base64" },
    { "op": "move", "from": "notes.md", "to": "references/notes.md" },
    { "op": "mode", "path": "scripts/run.py", "executable": true },
    { "op": "delete", "path": "old.md" }
  ]
}
```

- `base: null` creates the skill; it fails with `409` when the name exists.
- Changes apply in order. `delete` and `move` act on files; a folder is renamed
  or removed by sending one change per file. Empty folders disappear.
- The result must contain a valid `SKILL.md` whose `name` equals `:name`, and
  stay within the limits.
  Existing files over the supporting-file limit can be kept or moved without
  rewriting them. An already over-limit total or file count may be reduced or
  kept unchanged; a save cannot grow it further beyond that base.
- Atomic batch JSON requests allow up to the relay's 8 MB ceiling so large folder
  moves and staged-file references fit. Other JSON routes retain their 150 KB limit.
  Clients keep small text files inline and stage binary or larger files with
  `POST /skills/uploads`, targeting a 120 KB inline payload where possible.
- The response describes the version this save committed (as `GET …/bundle`)
  plus `description`, even if another save immediately follows.

### `POST /skills/:scope/import`

Imports a new skill from an archive or from a plugin's skill source (such as a
GitHub repository). The skill name comes from
the `SKILL.md` frontmatter; an existing name returns `409`.

From a staged `.zip` or `.skill` upload:

```json
{ "source": "archive", "upload": "<upload id>", "path": "optional/folder" }
```

From a plugin's skill source, with the location fields it declares (for GitHub,
`repository` — `owner/repo` or its address — and `ref`, the default branch when
empty) and an optional instance (else the first enabled one):

```json
{ "source": "plugin", "pluginId": "github", "skillSource": "repository", "location": { "repository": "owner/repo", "ref": "main" }, "folder": "skills/review" }
```

The skill folder is `path` (`folder` for plugin sources, or the one the location
names), or the only folder containing a `SKILL.md`, or the archive's single
top-level folder. When several skill folders match, nothing is
imported and the response lists them so the user can choose:

```json
{ "imported": null, "candidates": ["skills/review", "skills/triage"] }
```

On success: `{ "imported": <bundle>, "candidates": [] }`. Files whose names
start with `.` and `__MACOSX/` entries are skipped. Plugin sources download with
the instance's credential, so private repositories work when its account can read
them.

### `GET /skills/:scope/:name/archive?offset=0&revision=…`

Exports a `.zip` whose single top-level folder is the skill. A response carries
at most 512 KiB of decoded archive bytes:

`{ "filename": "review.zip", "revision": "4f1c…", "size": 9123, "offset": 0, "content": "<base64>" }`

Clients repeat the request with `offset += decoded length` and the same
`revision` until `offset == size`. A changed skill returns `409`.

### Plugin source

A skill imported from a plugin's skill source records its **source**:

```json
{
  "pluginId": "github",
  "source": "repository",
  "instance": "1f0c…",
  "label": "owner/repo",
  "location": { "repository": "owner/repo", "ref": "main" },
  "url": "https://github.com/owner/repo/tree/main",
  "folder": "skills/review",
  "version": "9b1e…",
  "importedAt": 1791976037271,
  "modified": false
}
```

The plugin resolves the location to its latest `version` and lists files; Cairn
downloads and compares them (see [skill sources](PLUGINS.md#skill-sources)). A
removed instance falls back to another enabled instance of the plugin.

`modified` is true when the skill changed in Cairn since its import or last
update.

- `GET /skills/:scope/:name/source` checks the location for a newer version:
  `{ "source", "latest": { "version", "message", "date" }, "current": bool, "changes": [...] }`.
  Each change is `{ "path", "status": "added" | "removed" | "modified", "binary": bool, "lines"?: [{ "kind": "context" | "added" | "removed" | "gap", "text" }] }`.
  The diff shows upstream changes between the recorded version and the latest one,
  with three lines of context; a `gap` line such as "12 unchanged lines" stands
  for the rest.
  Text diffs are omitted for files over 2,000 lines.
- `POST /skills/:scope/:name/source/update` with `{ "version", "base" }` replaces
  the skill with that version's files. Local edits are lost; clients warn when
  `modified` is true. If the source was detached, deleted or reimported while
  its files were downloading, the update returns `409` before replacing files.
- `DELETE /skills/:scope/:name/source` keeps the files and forgets the source.

## Follow a project's base branch

For remote projects with interdependent skills, an installation operator can
opt the whole project into a read-only catalog from Git. Without this setting
Cairn keeps reading the registered directory. That checkout can age even when
new runs clone fresh code. A plugin source suits an independently updated,
editable folder. It excludes hidden folders and cannot reproduce an entire
`.agents` tree across separate imports.

Only opt in if everyone who can land changes on the base branch is trusted to
change agent instructions and executable scripts. Review the shared resources
as well. All members who can read the skill catalog will see these instructions.
An agent with access to all skills receives new names automatically. Agents with
an explicit list keep that list, so grant the siblings a skill needs.

1. From `list_projects`, verify the project UUID, `sourceMode: remote`, HTTPS
   `origin` and protected `baseBranch`. Ensure the installation can fetch that
   private repository using its existing project credentials. Git must support
   shallow fetches by object ID. Blob filtering avoids downloading unrelated files.
2. Inventory `list_skills` with that UUID as `scope`. Review local changes and
   export anything to keep. For each Cairn-only extension, review all its files
   and take the exact `revision` from `read_skill` without a path. Migrate
   same-name changes upstream first. In a wrapper, use sibling paths such as
   `../release/SKILL.md` and grant both names. Check for bundled duplicates
   before pinning. Installed copies remain intact but hidden.
3. As the installation user, place the following JSON under
   `DATA_DIR/project-skills/<project UUID>.json` using a private directory
   (0700), file (0600) and atomic rename. Keep this directory outside all
   workspaces. Replace the example values. Omit `local` for a pure Git catalog.

   ```json
   {
     "origin": "https://github.com/owner/project.git",
     "baseBranch": "main",
     "local": { "release-wrapper": "<approved bundle revision>" }
   }
   ```

4. Verify `list_skills` shows `repository:<UUID>/<commit>/skills/<name>/SKILL.md`
   for the expected names. Compare the commit with the remote base ref. Start
   a fresh conversation and check sibling and shared links. Existing runs and
   conversations retain their snapshots. To roll back, move the policy file
   outside the directory and check the reactivated local versions before use.

Each catalog read and new snapshot resolves the exact remote
`refs/heads/<baseBranch>` via the installation's project fetch credentials.
Cairn reuses a private tree for the same commit and policy. A refresh reads
raw Git blobs without checking out files, executing filters or consulting the
run's branch. It verifies local extensions against their pins when building the
tree. The project id, origin and branch must match the operator's policy.
A failed lookup, missing branch, invalid policy, local collision or failed
refresh stops a scoped read or new snapshot that needs this project. There
is no fallback to previous copies. Refresh has a 60-second timeout and runs
outside the scheduler tick. An unscoped listing allows five seconds for
remote refresh and reports unavailable catalogs as invalid entries with no
content. A fetch already in progress can finish warming the private tree.
A retry still verifies the remote commit. Follow-ups and wakeups reuse the
original repository selection, even if it was empty. Restoring a shared
workspace refreshes the installed tree if local skill revisions changed.
A manual skill keeps its frozen revision while its original source remains
selected. A refresh can move the copy when the order of skills changes.
An isolated workspace retains its original paths. Cairn lists and invokes
only selected revisions already installed there. Start a fresh conversation
to use a newly added skill immediately.

One frozen bundle per project and selection contains the granted
`skills/<name>/` directories and shared `references/`, `scripts/` and `lib/`
under a common root. Each selected skill grants **all** shared resources.
Keep private files out of these directories. Bundle limits apply to the
whole tree with paths relative to `.agents/`. Use regular files and keep
manifests directly under `skills/<name>/`. Hidden entries are skipped.
Per-skill reads and ZIP exports still cover only that skill directory.
The plugin `source` stays null. Writes, imports and plugin updates for that
project are refused on HTTP and both MCP interfaces. To update a pinned
extension, temporarily disable tracking during maintenance, save and review
the extension, then update the pin and restore the policy. Global skills
are independent.

## MCP tools

The owner's MCP clients (management scopes, see [MCP](MCP.md)) use the same
operations. Agents' run-scoped installation tools do not manage skills.
Tools: `list_skills`, `read_skill` (a skill's files, or one file with `path`),
`save_skill` (only `SKILL.md`) and `edit_skill_files` (a batch, as
`POST …/bundle`, with inline content).

## Runs

When a run or conversation is created, Cairn freezes each selected skill into
a content-addressed bundle under the data directory and records its revision in
the run snapshot. The run installs exactly that bundle, so later edits do not
change queued or restarted runs. Modes are preserved: scripts stay executable
inside the VM. Shared runs also receive a separate working copy under their run
directory, so scripts that write supporting resources leave the canonical bundle
intact. Re-preparing a shared run refreshes that copy from its recorded revision.

Completed bundles are retained regardless of inactivity: an old queued run or
dormant conversation can still reference them. Cleanup must establish that all
snapshot references have been released before reclaiming a bundle; there is no
automatic collection of completed bundles yet. A missing or malformed recorded
revision stops preparation with an error. Reads and saves share a lock so an export or
freeze sees one complete saved version.

The prompt lists automatically available skills by name, description and
`SKILL.md` path. The agent reads the instructions and supporting files on use.
Cairn keeps manual skills out of this list for Codex, Claude Code, OpenCode
and Antigravity. Isolated homes keep their copies under the hidden
`~/.agents/skills/.manual/` directory, inside the same frozen skills mount.
A linked repository bundle with a manual skill moves there as a unit so
sibling references still work. Cairn continues to list its automatic skills
with their installed paths. OpenCode and Antigravity use private homes for
native discovery.

[Codex](https://developers.openai.com/codex/skills/) also supports
`policy.allow_implicit_invocation: false` in `agents/openai.yaml`. Cairn
leaves that file intact. It disables native discovery of manual copies
through [Codex configuration](https://developers.openai.com/codex/config-reference/)
so shared homes and older prepared paths are covered too. Cairn handles
the explicit mention itself.

Every coding-agent execution uses the chat protocol and receives this prompt
once, in its instructions.
Isolated runs list skill paths inside the run and include the
[plugin instructions](PLUGINS.md) of their agent. Scheduled conversations support
questions and [durable waits](WAIT-FOR.md). Cairn prefixes the first scheduled
brief with plain text so a leading slash stays part of the brief. Recovery uses
the resume prompt. Codex also lists the skills under `~/.agents/skills`.

Claude Code and OpenCode apply the instructions again at every launch.
[Codex 0.166.0](https://github.com/openai/codex/blob/rust-v0.166.0/codex-rs/app-server/src/request_processors/thread_processor.rs)
reloads an idle unsubscribed thread when resumed with instruction overrides;
older versions can retain its initial instructions. When a migrated
conversation reuses an old Codex thread, Cairn repeats the interactive rule on
that thread. A fresh session receives it in the instructions.

## Screens

| Web | Android |
| --- | --- |
| ![Skills library](screenshots/skills/web-library.png) | ![Workbench](screenshots/skills/android-workbench.png) |
| ![Workbench](screenshots/skills/web-workbench.png) | ![Source update](screenshots/skills/android-source-update.png) |
| ![Source update](screenshots/skills/web-source-update.png) | |
