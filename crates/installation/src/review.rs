//! Private, bounded Git comparisons. Workload output supplies the patch only.
//! The manager resolves the account, turn, project and delivery authority itself.
mod attempts;
mod capture;
mod drafts;
mod guide;

use crate::{
    config::id,
    error::{Error, Result, required},
    project_workspaces, run_output,
    service::{Service, allowed, policy},
    store::Db,
    validation::text,
};
pub(crate) use attempts::{claimed, opened, prepare, unstarted};
use cairn_contracts::{ConversationLifecycle, ReviewFile, ReviewLine, ReviewRevision};
pub use capture::Capture;
pub(crate) use capture::projects;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(crate) const SCHEMA: &str = include_str!("review/schema.sql");

fn same_checkout(a: &cairn_contracts::Project, b: &cairn_contracts::Project) -> bool {
    a.id == b.id
        && a.settings.path == b.settings.path
        && a.settings.source_mode == b.settings.source_mode
        && a.settings.base_branch == b.settings.base_branch
        && a.origin == b.origin
        && a.source == b.source
}

fn matches_grant(current: &cairn_contracts::Project, granted: &Value) -> bool {
    serde_json::from_value(granted.clone()).is_ok_and(|prior| same_checkout(current, &prior))
}

// Project settings use a new revision for every save, even a description edit.
// Only rebind the immediately preceding registration, in the same transaction.
pub(crate) fn project_updated(
    db: &Db<'_>,
    prior: &cairn_contracts::Project,
    current: &cairn_contracts::Project,
) -> Result<()> {
    let project = current.id.to_string();
    if !same_checkout(prior, current) {
        // Marks are scoped by project ID. The other tables have an explicit
        // registration revision, which stops matching after replacement.
        db.0.execute("DELETE FROM review_marks WHERE project=?", [project])?;
        return Ok(());
    }

    for table in ["review_revisions", "review_batches", "review_baselines"] {
        db.0.execute(
            &format!(
                "UPDATE {table} SET project_revision=? WHERE project=? AND project_revision=?"
            ),
            params![current.revision, project, prior.revision],
        )?;
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CapturedLine {
    #[serde(flatten)]
    line: ReviewLine,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    old_occurrence: Option<i32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    old_unique: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    new_unique: bool,
}

impl std::ops::Deref for CapturedLine {
    type Target = ReviewLine;

    fn deref(&self) -> &ReviewLine {
        &self.line
    }
}

#[derive(Deserialize)]
struct Change {
    #[serde(flatten)]
    file: ReviewFile,
    fingerprint: String,
    lines: Vec<CapturedLine>,
}

#[derive(Deserialize)]
struct Comparison {
    #[serde(default)]
    kind: String,
    head: Option<String>,
    base: Option<String>,
    warnings: Vec<String>,
    files: Vec<Change>,
}

fn invalid() -> Error {
    Error::bad("Invalid review snapshot.")
}

fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 256
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".." | ".git"))
}

fn validate(view: &Comparison) -> Result<()> {
    for oid in view.base.iter().chain(&view.head) {
        if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid());
        }
    }
    if view.files.len() > 400
        || view.warnings.len() > 16
        || view.warnings.iter().map(String::len).sum::<usize>() > 2048
        || (!view.files.is_empty() && (view.head.is_none() || view.base.is_none()))
    {
        return Err(invalid());
    }

    for change in &view.files {
        let file = &change.file;
        if !valid_path(&file.path)
            || file.old_path.as_ref().is_some_and(|p| !valid_path(p))
            || file
                .old_mode
                .iter()
                .chain(&file.new_mode)
                .any(|mode| !matches!(mode.as_str(), "100644" | "100755" | "120000" | "160000"))
            || !matches!(
                file.kind.as_str(),
                "modified" | "added" | "deleted" | "renamed" | "conflict"
            )
            || change.fingerprint.len() != 64
            || !change.fingerprint.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid());
        }
        let mut previous = [0, 0];
        for line in &change.lines {
            if (line.old_line.is_none() && line.new_line.is_none()) || line.text.len() > 8192 {
                return Err(invalid());
            }
            for (last, number) in previous.iter_mut().zip([line.old_line, line.new_line]) {
                if let Some(number) = number {
                    if number <= *last {
                        return Err(invalid());
                    }
                    *last = number;
                }
            }
        }
    }
    Ok(())
}

fn comparisons(mut payload: Value, secrets: &[String]) -> Result<Vec<Comparison>> {
    let mut views =
        serde_json::from_value::<Option<Vec<Comparison>>>(payload["comparisons"].take())?
            .unwrap_or_default();
    if views.len() > 3
        || views
            .iter()
            .any(|v| !matches!(v.kind.as_str(), "branch" | "commit" | "local"))
    {
        return Err(invalid());
    }
    let mut net: Comparison = serde_json::from_value(payload)?;
    net.kind = "turn".into();
    // A missing comparison supersedes the last successful one too. Otherwise
    // a failed checkout could still offer an older guide as current.
    for kind in ["local", "branch", "commit"] {
        if !views.iter().any(|v| v.kind == kind) {
            views.push(Comparison {
                kind: kind.into(),
                base: None,
                head: None,
                files: vec![],
                warnings: vec!["This comparison could not be verified during capture.".into()],
            });
        }
    }
    if views.len() != 3 {
        return Err(invalid());
    }
    views.reverse();
    views.push(net);
    // Validate typed fields independently. A configured value such as
    // "local" or a port number must not rewrite a kind, mode or fingerprint.
    // Still protect credential-sized values embedded in public commit IDs.
    let oid_secrets: Vec<_> = secrets.iter().filter(|s| s.len() >= 8).cloned().collect();
    let visible_path = |path: &str| {
        !path.contains("[redacted]")
            && !path
                .split('/')
                .any(|part| crate::delegation::snapshot::private_component(part.as_bytes()))
            && run_output::redact(path, secrets) == path
    };
    for view in &mut views {
        validate(view)?;
        if view
            .base
            .iter()
            .chain(&view.head)
            .any(|oid| run_output::redact(oid, &oid_secrets) != *oid)
        {
            view.base = None;
            view.head = None;
            view.files.clear();
            view.warnings = vec!["Commit identifiers were redacted.".into()];
            continue;
        }
        for warning in &mut view.warnings {
            *warning = run_output::redact(warning, secrets);
        }
        // Redaction can expand otherwise legal lines or turn distinct
        // filenames into the same path. Never expose a partial secret or
        // let one unaddressable file discard the whole turn.
        let count = view.files.len();
        view.files.retain(|change| {
            visible_path(&change.file.path)
                && change.file.old_path.as_deref().is_none_or(visible_path)
        });
        if view.files.len() != count {
            view.warnings
                .push("Files with private or redacted paths were omitted.".into());
        }
        if view.warnings.len() > 16 || view.warnings.iter().map(String::len).sum::<usize>() > 2048 {
            view.warnings = vec!["Some capture warnings were omitted after redaction.".into()];
        }
        for change in &mut view.files {
            for line in &mut change.lines {
                line.line.text = run_output::redact(&line.text, secrets);
            }
            if let Some(first) = change.lines.iter().position(|line| line.text.len() > 8192) {
                change.lines.truncate(first);
                change.file.truncated = true;
            }
        }
    }

    Ok(views)
}

pub(crate) async fn record(
    s: &Service,
    chat: &str,
    frame: &Value,
    status: &str,
    secrets: &[String],
) -> Result<Option<crate::chats::github::Branch>> {
    let chat = chat.to_owned();
    if frame["status"] == "baseline" {
        let frame = frame.clone();
        return s
            .store
            .transaction(move |db| attempts::remember(db, &chat, &frame))
            .await
            .map(|()| None);
    }
    let turn = text(frame, "turnId").to_owned();
    let project = text(frame, "projectId").to_owned();
    let opened = frame["opened"] == true;
    if turn.is_empty() || !matches!(status, "partial" | "completed" | "failed" | "interrupted") {
        return Err(invalid());
    }
    let status = status.to_owned();
    let fingerprint = text(&frame["capture"], "branchFingerprint").to_owned();
    let views = comparisons(frame["capture"].clone(), secrets)?;

    s.store
        .transaction(move |db| {
            let run = required(db.run(&chat)?, "Conversation not found.")?;
            if run["chatExecution"]["messageId"] != turn {
                return Err(invalid());
            }
            let granted = project_workspaces::catalog(&run)
                .into_iter()
                .find(|p| p["id"] == project)
                .ok_or_else(invalid)?;
            let workspace = run["workspaces"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|entry| entry["projectId"] == project && entry["kind"] != "copy")
                .ok_or_else(invalid)?;
            let current = db.project(&project)?.ok_or_else(invalid)?;
            if !matches_grant(&current, &granted) {
                return Err(invalid());
            }
            let mut branch = None;
            for mut view in views {
                if opened
                    && view.kind == "turn"
                    && workspace["revision"].as_str() != view.base.as_deref()
                {
                    view.files.clear();
                    view.base = None;
                    view.warnings
                        .push("The initial checkout could not be verified.".into());
                }
                if status == "completed"
                    && view.kind == "turn"
                    && !view.files.is_empty()
                    && fingerprint.len() == 64
                    && fingerprint.bytes().all(|b| b.is_ascii_hexdigit())
                    && let Some(head) = &view.head
                {
                    branch = Some(crate::chats::github::Branch {
                        project: project.clone(),
                        head: head.clone(),
                        fingerprint: fingerprint.clone(),
                    });
                }
                save(db, &chat, &turn, &current, &status, view)?;
            }
            prune(db, &chat)?;
            Ok(branch)
        })
        .await
}

fn save(
    db: &Db<'_>,
    chat: &str,
    turn: &str,
    project: &cairn_contracts::Project,
    status: &str,
    view: Comparison,
) -> Result<()> {
    let project_id = project.id.to_string();
    let metadata = ReviewRevision {
        revision: id(),
        turn_id: turn.into(),
        project_id: project_id.clone(),
        project_name: project.settings.name.clone(),
        kind: view.kind,
        created_at: chrono::Utc::now().to_rfc3339(),
        status: status.into(),
        base: view.base,
        head: view.head,
        warnings: view.warnings,
        count: view.files.len() as u32,
    };
    let provisional = status == "partial";
    let verified = metadata.base.is_some() && metadata.head.is_some();
    if !verified {
        db.0.execute(
            "DELETE FROM review_revisions WHERE chat=? AND project=? AND kind=?
             AND json_extract(metadata,'$.turnId')=? AND json_extract(metadata,'$.status')='partial'
             AND (json_extract(metadata,'$.base') IS NULL OR json_extract(metadata,'$.head') IS NULL)",
            params![chat, project_id, metadata.kind, turn],
        )?;
        if provisional && db.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM review_revisions WHERE chat=? AND project=? AND kind=?
             AND json_extract(metadata,'$.turnId')=? AND json_extract(metadata,'$.status')='partial')",
            params![chat, project_id, metadata.kind, turn], |row| row.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        let retained = db.0.execute(
            "UPDATE review_revisions SET metadata=json_set(metadata,
                 '$.status',?5,'$.warnings[#]','Final comparison unavailable. Showing an earlier sample.')
             WHERE chat=?1 AND project=?2 AND kind=?3 AND json_extract(metadata,'$.turnId')=?4
             AND json_extract(metadata,'$.status')='partial' AND json_extract(metadata,'$.base') IS NOT NULL",
            params![chat, project_id, metadata.kind, turn, status],
        )?;
        if retained > 0 {
            return Ok(());
        }
    }
    let mut saved = serde_json::to_value(&metadata)?;
    saved["provisional"] = provisional.into();
    db.0.execute(
        "INSERT INTO review_revisions VALUES(?,?,?,?,?,?)",
        params![
            metadata.revision,
            chat,
            project_id,
            project.revision,
            metadata.kind,
            serde_json::to_string(&saved)?
        ],
    )?;
    let mut insert =
        db.0.prepare_cached("INSERT INTO review_files VALUES(?,?,?,?,?,?)")?;
    for change in view.files {
        let mut hash = Sha256::new();
        hash.update(change.fingerprint);
        hash.update(change.file.path.as_bytes());
        let fingerprint = format!("{:x}", hash.finalize());
        // The entire before/after pair authenticates a draft anchor. A
        // read mark follows the visible text patch, even when upstream
        // edits elsewhere in either blob change the anchor fingerprint.
        // For mode-only changes and exact renames, the complete patch is
        // just the metadata. Missing expected text still needs exact blobs.
        let file = serde_json::to_string(&change.file)?;
        let missing_text =
            change.lines.is_empty() && (change.file.added > 0 || change.file.removed > 0);
        let patch = if change.file.binary
            || change.file.truncated
            || change.file.kind == "conflict"
            || missing_text
            || change
                .lines
                .iter()
                .any(|line| line.text.contains("[redacted]"))
        {
            fingerprint.clone()
        } else {
            let mut digest = Sha256::new();
            digest.update(file.as_bytes());
            // Preserve hunk boundaries and sides, but ignore line offsets.
            // Rebasing onto an upstream insertion can shift every hunk.
            let mut next_old = None;
            let mut next_new = None;
            for line in &change.lines {
                let boundary = line
                    .old_line
                    .zip(next_old)
                    .is_some_and(|(n, next)| n != next)
                    || line
                        .new_line
                        .zip(next_new)
                        .is_some_and(|(n, next)| n != next);
                digest.update(serde_json::to_vec(&(
                    boundary,
                    line.old_occurrence.unwrap_or_default(),
                    line.old_line.is_some(),
                    line.new_line.is_some(),
                    &line.text,
                ))?);
                if let Some(n) = line.old_line {
                    next_old = n.checked_add(1);
                }
                if let Some(n) = line.new_line {
                    next_new = n.checked_add(1);
                }
            }
            format!("{:x}", digest.finalize())
        };
        let patch = link_read_patch(
            db,
            chat,
            &project_id,
            &change.file.path,
            &fingerprint,
            patch,
        )?;
        insert.execute(params![
            metadata.revision,
            change.file.path,
            fingerprint,
            patch,
            file,
            serde_json::to_string(&change.lines)?,
        ])?;
    }
    // A provisional view may be the only complete preview of these
    // blobs. Link read identities before retiring that view.
    if verified {
        db.0.execute(
            "DELETE FROM review_revisions WHERE chat=? AND project=? AND kind=?
             AND json_extract(metadata,'$.turnId')=? AND json_extract(metadata,'$.status')='partial'
             AND revision<>?",
            params![chat, project_id, metadata.kind, turn, metadata.revision],
        )?;
    }
    Ok(())
}

/// Keep the same read identity for every preview of a blob pair. A complete
/// patch can arrive before or after a truncated view. Drafts continue to use
/// the exact blobs and coordinates stored in each immutable comparison.
fn link_read_patch(
    db: &Db<'_>,
    chat: &str,
    project: &str,
    path: &str,
    fingerprint: &str,
    patch: String,
) -> Result<String> {
    let mut query = db.0.prepare_cached(
        "SELECT f.revision, f.patch FROM review_revisions r
         JOIN review_files f USING(revision)
         WHERE r.chat=? AND r.project=? AND f.path=? AND f.fingerprint=? AND f.patch<>?",
    )?;
    let matches = query
        .query_map(params![chat, project, path, fingerprint, patch], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if patch == fingerprint {
        return Ok(matches.into_iter().next().map_or(patch, |(_, known)| known));
    }

    for (revision, prior) in matches {
        if prior == fingerprint {
            db.0.execute(
                "UPDATE review_files SET patch=? WHERE revision=? AND path=?",
                params![patch, revision, path],
            )?;
        }
    }
    db.0.prepare_cached(
        "UPDATE review_marks SET patch=?1
         WHERE chat=?2 AND project=?3 AND fingerprint=?4 AND patch=?4",
    )?
    .execute(params![patch, chat, project, fingerprint])?;
    Ok(patch)
}

/// A hard stop can preclude the adapter's last frame. Preserve its last
/// useful sample, but never allow that sample to authorize sending or a guide.
pub(crate) fn settle(db: &Db<'_>, chat: &str, status: cairn_contracts::RunStatus) -> Result<()> {
    let outcome = if status == cairn_contracts::RunStatus::Succeeded {
        "completed"
    } else {
        status.as_str()
    };
    // Finalization and output failures can supersede an adapter's success.
    db.0.execute(
        "UPDATE review_revisions SET metadata=json_set(metadata,'$.status',?2)
         WHERE rowid IN (SELECT MAX(rowid) FROM review_revisions
            WHERE chat=?1 AND json_extract(metadata,'$.turnId')=(
                SELECT json_extract(boundary,'$.chatExecution.messageId')
                FROM conversation_executions WHERE chat_id=?1
            ) GROUP BY project,kind)
         AND json_extract(metadata,'$.status') NOT IN ('partial',?2)",
        params![chat, outcome],
    )?;
    db.0.execute(
        "UPDATE review_revisions SET metadata=json_set(metadata,
             '$.status',?2,'$.warnings[#]','Final comparison unavailable. Any displayed patch is an earlier sample.')
         WHERE chat=?1 AND json_extract(metadata,'$.status')='partial'",
        params![chat, outcome],
    )?;
    Ok(())
}

fn prune(db: &Db<'_>, chat: &str) -> Result<()> {
    db.0.execute(
        "DELETE FROM review_revisions WHERE rowid IN
        (SELECT rowid FROM review_revisions WHERE chat=? ORDER BY rowid DESC LIMIT -1 OFFSET 128)",
        [chat],
    )?;
    db.0.execute(
        "WITH retained AS (
             SELECT f.fingerprint, f.patch FROM review_files f
             JOIN review_revisions r USING(revision) WHERE r.chat=?1
         )
         DELETE FROM review_marks WHERE chat=?1
             AND fingerprint NOT IN (SELECT fingerprint FROM retained)
             AND patch NOT IN (SELECT patch FROM retained)",
        [chat],
    )?;
    Ok(())
}

struct Selection {
    revision: ReviewRevision,
    project_revision: String,
    latest: bool,
}

fn revisions(db: &Db<'_>, chat: &str) -> Result<Vec<Selection>> {
    let conversation = required(db.conversation(chat)?, "Conversation not found.")?;
    if conversation.lifecycle != ConversationLifecycle::Active {
        return Err(Error::conflict("This conversation has been deleted."));
    }
    let agent = required(
        db.agent_snapshot(&conversation.agent_id)?,
        "Agent not found.",
    )?;
    let scope = policy(&agent);
    let mut query = db.0.prepare_cached(
        "SELECT r.metadata, r.project_revision, json_extract(r.metadata,'$.provisional'), p.name
         FROM review_revisions r
         JOIN projects p ON p.id=r.project AND p.revision=r.project_revision
         WHERE r.chat=? ORDER BY r.rowid DESC",
    )?;
    let mut rows = query.query([chat])?;
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let mut revision: ReviewRevision = serde_json::from_str(&row.get::<_, String>(0)?)?;
        revision.project_name = row.get(3)?;
        if allowed(&scope["projects"], &revision.project_id) {
            let newest = seen.insert((revision.project_id.clone(), revision.kind.clone()));
            let latest = newest && !row.get::<_, bool>(2)?;
            result.push(Selection {
                revision,
                project_revision: row.get(1)?,
                latest,
            });
        }
    }
    Ok(result)
}

fn select(db: &Db<'_>, args: &Value) -> Result<Selection> {
    revisions(db, text(args, "chatId"))?
        .into_iter()
        .find(|entry| args["revision"] == entry.revision.revision)
        .ok_or_else(|| Error::not_found("Review unavailable. Refresh the list of revisions."))
}

impl Selection {
    fn require_current(&self) -> Result<()> {
        if !self.latest
            || self.revision.status == "partial"
            || self.revision.base.is_none()
            || self.revision.head.is_none()
        {
            return Err(Error::conflict("Choose the latest verified revision."));
        }
        Ok(())
    }

    fn files(&self, db: &Db<'_>, chat: &str, account: Option<&str>) -> Result<Vec<ReviewFile>> {
        let mut query = db.0.prepare_cached(
            "SELECT f.metadata, EXISTS (
                 SELECT 1 FROM review_marks m
                 WHERE m.chat=?1 AND m.project=?2 AND m.account=?3 AND m.fingerprint=f.fingerprint
                 UNION ALL
                 SELECT 1 FROM review_marks m
                 WHERE m.chat=?1 AND m.project=?2 AND m.account=?3 AND m.patch=f.patch
             ) FROM review_files f WHERE f.revision=?4 ORDER BY f.path",
        )?;
        let mut rows = query.query(params![
            chat,
            self.revision.project_id,
            account,
            self.revision.revision
        ])?;
        let mut files = Vec::new();
        while let Some(row) = rows.next()? {
            let mut file: ReviewFile = serde_json::from_str(&row.get::<_, String>(0)?)?;
            file.read = row.get(1)?;
            files.push(file);
        }
        Ok(files)
    }

    fn lines(&self, db: &Db<'_>, path: &str) -> Result<Vec<CapturedLine>> {
        let lines =
            db.0.query_row(
                "SELECT lines FROM review_files WHERE revision=? AND path=?",
                params![self.revision.revision, path],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .ok_or_else(|| Error::not_found("File not found in this revision."))?;
        Ok(serde_json::from_str(&lines)?)
    }
}

pub(crate) fn read(db: &Db<'_>, args: &Value, account: Option<&str>) -> Result<Value> {
    let chat = text(args, "chatId");
    if args["action"] == "list" {
        let items = revisions(db, chat)?
            .into_iter()
            .map(|item| item.revision)
            .collect::<Vec<_>>();
        return Ok(json!({ "revisions": items }));
    }
    let selection = select(db, args)?;
    match text(args, "action") {
        "open" => selection.open(db, chat, account),
        "file" => {
            let lines = selection.lines(db, text(args, "path"))?;
            let start = args["offset"].as_u64().unwrap_or_default() as usize;
            if start > lines.len() {
                return Err(Error::bad("Invalid diff offset."));
            }
            let mut end = start;
            let mut bytes = 0;
            for line in lines[start..].iter().take(200) {
                bytes += serde_json::to_vec(line)?.len() + 1;
                if bytes > 64 * 1024 {
                    break;
                }
                end += 1;
            }
            let visible: Vec<_> = lines[start..end].iter().map(|row| &row.line).collect();
            let mut page = json!({ "lines": visible });
            if end < lines.len() {
                page["nextOffset"] = end.into();
            }
            Ok(page)
        }
        "guide" => selection.guide(db, chat, account),
        _ => Err(invalid()),
    }
}

pub(crate) fn update(
    db: &Db<'_>,
    args: &Value,
    account: &str,
    origin: &crate::native::policy::Origin,
) -> Result<Value> {
    let selection = select(db, args)?;
    let chat = text(args, "chatId");
    selection.edit(db, chat, args, account, origin)?;
    selection.open(db, chat, Some(account))
}

#[cfg(test)]
mod tests;
