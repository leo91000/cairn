//! Establish currentness on the manager before a provider can edit the checkout.
//! A fresh attempt for the same message must still compare to the first baseline.
use super::*;

fn reserve(
    db: &Db<'_>,
    chat: &str,
    turn: &str,
    project: &cairn_contracts::Project,
    opened: Option<&str>,
) -> Result<Value> {
    let project_id = project.id.to_string();
    let previous =
        db.0.query_row(
            "SELECT snapshot, turn, digest FROM review_baselines
         WHERE chat=? AND project=? AND project_revision=?",
            params![chat, project_id, project.revision],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;

    for view in comparisons(
        json!({
            "files": [],
            "warnings": ["No verified turn comparison has arrived."],
        }),
        &[],
    )? {
        save(db, chat, turn, project, "partial", view)?;
    }
    prune(db, chat)?;

    if let Some((key, prior_turn, digest)) = &previous
        && prior_turn == turn
    {
        // Null means the worker has never committed a launch. A replacement
        // preparation can safely collect the first sample in that case.
        let verified = digest.as_deref().map(|value| {
            if value.starts_with("pending:") {
                ""
            } else {
                value
            }
        });
        return Ok(json!({ "key": key, "digest": verified }));
    }
    let key = id();
    db.0.execute(
        "INSERT OR REPLACE INTO review_baselines VALUES(?,?,?,?,?,?)",
        params![
            chat,
            project_id,
            project.revision,
            turn,
            key,
            opened.map(|oid| format!("opened:{oid}"))
        ],
    )?;
    Ok(json!({ "key": key, "previous": previous.map(|entry| entry.0) }))
}

pub(crate) fn opened(db: &Db<'_>, run: &Value, entry: &Value) -> Result<()> {
    let turn = text(&run["chatExecution"], "messageId");
    if entry["kind"] != "copy"
        && !turn.is_empty()
        && !crate::chats::planning(run)
        && !crate::chats::is_compaction(run)
        && let Some(project) = db.project(text(entry, "projectId"))?
    {
        reserve(
            db,
            text(run, "chatId"),
            turn,
            &project,
            Some(text(entry, "revision")),
        )?;
    }
    Ok(())
}

pub(crate) async fn prepare(s: &Service, chat: &str, plan: &mut Value) -> Result<()> {
    let Some(mut projects) = plan
        .get("reviewProjects")
        .and_then(Value::as_array)
        .cloned()
    else {
        return Ok(());
    };
    let chat = chat.to_owned();
    let turn = text(&plan["execution"], "messageId").to_owned();
    plan["reviewProjects"] = s
        .store
        .transaction(move |db| {
            let run = required(db.run(&chat)?, "Conversation not found.")?;
            if run["chatExecution"]["messageId"] != turn {
                return Err(invalid());
            }
            let catalog = project_workspaces::catalog(&run);
            for entry in &mut projects {
                let project_id = text(entry, "projectId");
                if run["workspaces"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|w| w["projectId"] == project_id && w["kind"] != "copy")
                    && let Some(project) = db.project(project_id)?
                    && catalog
                        .iter()
                        .any(|p| p["id"] == project_id && matches_grant(&project, p))
                {
                    entry["baseline"] = reserve(db, &chat, &turn, &project, None)?;
                }
            }
            Ok(Value::Array(projects))
        })
        .await?;
    Ok(())
}

/// Keep the dispatch identity until its baseline is authenticated. Only a
/// proved refusal of that same dispatch can restore eligibility for capture.
pub(crate) fn claimed(db: &Db<'_>, chat: &str, attempt: &str) -> Result<()> {
    db.0.execute(
        "UPDATE review_baselines SET digest=?1 WHERE chat=?2 AND digest IS NULL",
        params![format!("pending:{attempt}"), chat],
    )?;
    Ok(())
}

pub(crate) fn unstarted(db: &Db<'_>, chat: &str, attempt: &str) -> Result<()> {
    db.0.execute(
        "UPDATE review_baselines SET digest=NULL WHERE chat=?1 AND digest=?2",
        params![chat, format!("pending:{attempt}")],
    )?;
    Ok(())
}

pub(super) fn remember(db: &Db<'_>, chat: &str, frame: &Value) -> Result<()> {
    let digest = text(frame, "digest");
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    db.0.execute(
        "UPDATE review_baselines SET digest=?1 WHERE chat=?2 AND project=?3 AND turn=?4
         AND snapshot=?5 AND digest GLOB 'pending:*'",
        params![
            digest,
            chat,
            text(frame, "projectId"),
            text(frame, "turnId"),
            text(frame, "key")
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[tokio::test]
    async fn opening_a_copy_does_not_consume_review_history() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let project = super::super::tests::fixture(db)?;
                let run = json!({"chatId": "chat", "chatExecution": {"messageId": "turn"}});
                let mut entry = json!({"projectId": project.id, "kind": "copy"});
                opened(db, &run, &entry)?;
                assert!(revisions(db, "chat")?.is_empty());
                entry["kind"] = "clone".into();
                opened(db, &run, &entry)?;
                assert_eq!(revisions(db, "chat")?.len(), 4);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn starting_an_attempt_retires_old_guides_and_retries_reuse_the_first_digest() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let project = super::super::tests::fixture(db)?;
                let previous = super::super::tests::snapshot(db, &project, vec![])?;
                let plan = reserve(db, "chat", "turn", &project, None)?;
                assert!(
                    read(
                        db,
                        &json!({
                            "chatId": "chat", "revision": previous, "action": "guide",
                        }),
                        None
                    )
                    .is_err()
                );
                let prepared_again = reserve(db, "chat", "turn", &project, None)?;
                assert_eq!(prepared_again["key"], plan["key"]);
                assert!(prepared_again["digest"].is_null());
                claimed(db, "chat", "first")?;
                unstarted(db, "chat", "first")?;
                assert!(reserve(db, "chat", "turn", &project, None)?["digest"].is_null());
                claimed(db, "chat", "second")?;
                unstarted(db, "chat", "first")?;
                let uncertain = reserve(db, "chat", "turn", &project, None)?;
                assert_eq!(uncertain["digest"], "");
                let frame = json!({
                    "projectId": project.id.to_string(),
                    "turnId": "turn",
                    "key": plan["key"],
                    "digest": "1".repeat(64),
                });
                remember(db, "chat", &frame)?;
                unstarted(db, "chat", "second")?;
                settle(db, "chat", cairn_contracts::RunStatus::Interrupted)?;
                let entries = revisions(db, "chat")?;
                assert_eq!(entries.len(), 5);
                assert_eq!(entries[0].revision.status, "interrupted");
                assert!(entries.iter().all(|e| e.require_current().is_err()));
                let retry = reserve(db, "chat", "turn", &project, None)?;
                assert_eq!(retry["key"], plan["key"]);
                assert_eq!(retry["digest"], frame["digest"]);
                let next = reserve(db, "chat", "next", &project, None)?;
                assert_ne!(next["key"], retry["key"]);
                assert_eq!(next["previous"], retry["key"]);
                Ok(())
            })
            .await
            .unwrap();
    }
}
