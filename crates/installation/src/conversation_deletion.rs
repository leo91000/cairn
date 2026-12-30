//! Retryable conversation deletion and disk cleanup. No archival or data export.
pub(crate) mod retired;

use crate::{
    environment_expiration::Retirement,
    error::{Error, Result},
    service::Service,
    store::Db,
    validation::text,
};
use serde_json::{Value, json};
use std::path::Path;

async fn remove(path: &Path) -> Result<()> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(meta) if meta.is_dir() => tokio::fs::remove_dir_all(path).await?,
        Ok(_) => tokio::fs::remove_file(path).await?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn forget_deleted_disk(db: &Db<'_>, run: &str, node: &str, disk: &str) -> Result<()> {
    // An already upgraded installation may have admitted a replacement while
    // the broken retirement still named its old run.
    db.0.execute(
        "DELETE FROM records WHERE kind='node-volumes' AND id=?1
         AND coalesce(json_extract(data,'$.legacyRunId'),?2)=?3",
        [&format!("{run}:{node}"), run, disk],
    )?;
    Ok(())
}

async fn disk_on(
    s: &Service,
    run: &str,
    destination: Option<&str>,
    isolated: bool,
    retirement: Option<&Retirement>,
) -> Result<()> {
    let orphan = retirement.is_some_and(|entry| entry.legacy_run_id.as_deref() == Some(run));
    let disk = retirement.map_or(run, Retirement::physical_id);
    let stale_cleanup = retirement.is_some_and(|entry| entry.stale_disk);
    let retirement = retirement.map(|entry| entry.id.as_str());
    let base = match destination {
        Some(node) if node != crate::nodes::LOCAL_NODE_ID => format!(
            "{}/internal/execution/{node}",
            s.config.public_url.trim_end_matches('/')
        ),
        Some(_) => s.config.runner_url.clone(),
        None => crate::nodes::transport::url(s, run).await?,
    };
    if base.is_empty() {
        if isolated || retirement.is_some() {
            return Err(Error::unavailable("The VM node is unavailable."));
        }
        return Ok(());
    }
    let credential = crate::execution::secret(&s.config.data_dir, "runner-secret").await?;
    let checkpoint = s.store.checkpoint_boundary(run).await?.unwrap_or_default();
    let node = destination
        .or(checkpoint["nodeId"].as_str())
        .unwrap_or(crate::nodes::LOCAL_NODE_ID);
    let body = match retirement {
        Some(id) => json!({ "retirementId": id }),
        None => json!({ "permanentlyDeleted": true }),
    };
    let purge = retirement.is_none();
    let retirement_id = retirement.map(str::to_owned);
    let tracked_purge = {
        let (run, node, retirement) = (run.to_owned(), node.to_owned(), retirement_id.clone());
        s.store
            .transaction(move |db| {
                crate::nodes::capacity_release::begin_disk_deletion(
                    db,
                    &run,
                    &node,
                    retirement.as_deref(),
                )?;
                Ok(purge && crate::nodes::capacity_release::begin_purge_release(db, &run, &node)?)
            })
            .await?
    };
    let response = s
        .http
        .post(format!("{base}/disks/{disk}/delete"))
        .bearer_auth(&credential)
        .json(&body)
        .timeout(std::time::Duration::from_secs(7200))
        .send()
        .await
        .map_err(|_| Error::unavailable("Workspace transfer interrupted."))?;
    if !response.status().is_success() {
        return Err(Error::unavailable(
            "Workspace transfer failed or the agent has not stopped yet.",
        ));
    }
    let value: Value = response.json().await.map_err(Error::internal)?;
    if let Some(id) = retirement
        && (value["retirementId"].as_str() != Some(id) || value["deleted"] != true)
    {
        return Err(Error::unavailable(
            "The node did not acknowledge durable disk retirement. The conversation's disk remains fenced.",
        ));
    }
    if tracked_purge && value["deleted"] != true {
        return Err(Error::unavailable(
            "The node did not acknowledge the deleted disk.",
        ));
    }
    let acknowledged = value["deleted"] == true;
    let stamp = serde_json::from_value(value["poolStamp"].clone()).ok();
    let (run, node, disk) = (run.to_owned(), node.to_owned(), disk.to_owned());
    s.store
        .transaction(move |db| {
            if stale_cleanup
                && let Some(volume) = db.get("node-volumes", &format!("{run}:{node}"))?
            {
                db.audit(
                    "node.stale-disk.reclaimed",
                    &json!({
                        "nodeId": node,
                        "runId": run,
                        "diskMiB": volume["diskMiB"],
                        "retirementId": retirement_id,
                    }),
                )?;
            }
            forget_deleted_disk(db, &run, &node, &disk)?;
            if !acknowledged {
                return Ok(());
            }
            if orphan {
                crate::nodes::capacity_release::finish_orphan_purge(db, &run, &node)?;
            }
            if purge {
                crate::nodes::capacity_release::finish_purge_release(
                    db,
                    &run,
                    &node,
                    stamp.as_ref(),
                )
            } else {
                crate::nodes::capacity_release::finish_disk_deletion(
                    db,
                    &run,
                    &node,
                    retirement_id.as_deref(),
                    stamp.as_ref(),
                )
            }
        })
        .await
}

/// Retires a disk that no longer belongs to the conversation's environment.
pub async fn discard_stale_disk(s: &Service, run: &str, node: &str) -> Result<()> {
    s.retire_stale_disk(run, node).await
}

/// A permanently revoked machine can never acknowledge local disk erasure: its disk
/// references are released instead.
async fn forget_revoked_disk(s: &Service, run: &str, node: &str, disk: &str) -> Result<bool> {
    let revoked = node != crate::nodes::LOCAL_NODE_ID
        && s.store
            .node_boundary(node)
            .await?
            .is_some_and(|record| record["revoked"] == true);
    if revoked {
        let (run_id, node_id, disk) = (run.to_owned(), node.to_owned(), disk.to_owned());
        s.store
            .transaction(move |db| {
                forget_deleted_disk(db, &run_id, &node_id, &disk)?;
                if db.0.changes() != 0 {
                    db.audit(
                        "node.disk.forgotten",
                        &json!({
                            "nodeId": node_id,
                            "runId": run_id,
                            "remoteErasureConfirmed": false,
                        }),
                    )?;
                }
                crate::nodes::capacity_release::forget_purge_release(db, &run_id, &node_id)
            })
            .await?;
        tracing::info!(
            run,
            node,
            remote_erasure_confirmed = false,
            "Released retired disk references on a permanently revoked node"
        );
    }
    Ok(revoked)
}

/// Irreversible conversation deletion must also release its published data when
/// a permanently revoked machine can never acknowledge local disk erasure.
async fn delete_disk_for_purge(s: &Service, run: &str, destination: Option<&str>) -> Result<()> {
    let checkpoint = crate::nodes::checkpoint(s, run).await?;
    let node = destination
        .or(checkpoint["nodeId"].as_str())
        .unwrap_or(crate::nodes::LOCAL_NODE_ID);
    if forget_revoked_disk(s, run, node, run).await? {
        return Ok(());
    }
    let isolated = s.store.run(run).await?["isolated"] == true;
    disk_on(s, run, destination, isolated, None).await
}

/// Deletes the disk an expired environment left on `node`, once its execution is fenced.
pub(crate) async fn delete_retired_disk(
    s: &Service,
    retirement: &Retirement,
    node: &str,
) -> Result<()> {
    let run = &retirement.run_id;
    if forget_revoked_disk(s, run, node, retirement.physical_id()).await? {
        return Ok(());
    }
    let record = s.store.node_boundary(node).await?;
    if retirement.stale_disk
        && node != crate::nodes::LOCAL_NODE_ID
        && !record
            .as_ref()
            .is_some_and(crate::nodes::stale_cleanup_reachable)
    {
        return Err(Error::unavailable(
            "Old disk cleanup will retry when the node reconnects.",
        ));
    }
    let native = record
        .as_ref()
        .is_some_and(crate::native::policy::node_native);
    let request_timeout = if native {
        crate::nodes::NATIVE_DISK_DELETE_REQUEST_TIMEOUT
    } else {
        std::time::Duration::from_secs(10)
    };

    tokio::time::timeout(
        request_timeout,
        disk_on(s, run, Some(node), retirement.isolated, Some(retirement)),
    )
    .await
    .map_err(|_| {
        Error::unavailable("The retired disk deletion will retry when its node responds.")
    })?
}

fn purge_nodes(db: &Db<'_>, run: &str) -> Result<Vec<String>> {
    let mut nodes = crate::environment_expiration::retiring_nodes(db, run)?;
    for volume in db.json_rows(
        "SELECT data FROM records
         WHERE kind='node-volumes' AND json_extract(data, '$.runId')=?1 ORDER BY updated_at DESC",
        [run],
    )? {
        let node = text(&volume, "nodeId").to_owned();
        if !nodes.contains(&node) {
            nodes.push(node);
        }
    }
    for node in crate::nodes::capacity_release::pending_purge_nodes(db, run)? {
        if !nodes.contains(&node) {
            nodes.push(node);
        }
    }
    Ok(nodes)
}

/// Register all known native targets in the transaction that claims the purge.
pub(crate) fn fence_purge_nodes(db: &Db<'_>, run: &Value) -> Result<()> {
    let run_id = text(run, "chatId");
    let mut nodes = purge_nodes(db, run_id)?;
    if nodes.is_empty() && run["environmentExpired"] != true {
        let checkpoint = crate::nodes::db_checkpoint(db, run_id)?;
        nodes.push(
            checkpoint["nodeId"]
                .as_str()
                .unwrap_or(crate::nodes::LOCAL_NODE_ID)
                .to_owned(),
        );
    }
    for node in nodes {
        crate::nodes::capacity_release::begin_purge_release(db, run_id, &node)?;
    }
    Ok(())
}

async fn delete_disks(s: &Service, run: &str) -> Result<()> {
    if run.is_empty() {
        return Ok(());
    }
    let run_id = run.to_owned();
    let nodes = s.store.read(move |db| purge_nodes(db, &run_id)).await?;
    if nodes.is_empty() {
        let cid = run.to_owned();
        if s.store
            .read(move |db| db.run(&cid))
            .await?
            .is_none_or(|run| run["environmentExpired"] == true)
        {
            return Ok(());
        }
        return delete_disk_for_purge(s, run, None).await;
    }
    for node in nodes {
        delete_disk_for_purge(s, run, Some(&node)).await?;
    }
    Ok(())
}

async fn remove_worktree(project: &Path, target: &Path) -> Result<()> {
    let status = tokio::process::Command::new("git")
        .arg("-C")
        .arg(project)
        .args(["worktree", "remove", "--force", "--"])
        .arg(target)
        .env_clear()
        .envs(std::env::vars().filter(|(key, _)| !crate::process::storage_key(key)))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .status()
        .await?;
    if !status.success() {
        return Err(Error::unavailable(
            "Unable to detach a conversation worktree; cleanup will retry.",
        ));
    }
    Ok(())
}

fn array(value: &Value) -> Vec<Value> {
    value.as_array().cloned().unwrap_or_default()
}

async fn detach_worktrees(s: &Service, chat: &Value) -> Result<()> {
    let chat_id = text(chat, "id");
    let run = s
        .store
        .read({
            let id = chat_id.to_owned();
            move |db| db.run(&id)
        })
        .await?
        .unwrap_or(Value::Null);
    let workspaces = array(&run["workspaces"]);
    let projects = crate::service::run_projects(&run);
    detach_retired_worktrees(s, chat_id, &workspaces, &projects).await
}

/// Detaches the worktrees an environment used, from the identities captured with it.
pub(crate) async fn detach_retired_worktrees(
    s: &Service,
    run_id: &str,
    workspaces: &[Value],
    projects: &[Value],
) -> Result<()> {
    let root = s.config.data_dir.join("runs").join(run_id);
    for workspace in workspaces.iter().filter(|w| w["kind"] == "worktree") {
        let target = Path::new(text(workspace, "path"));
        if !target.is_dir() {
            continue;
        }
        if !target.starts_with(&root) || tokio::fs::canonicalize(target).await? != target {
            return Err(Error::bad("Invalid conversation worktree path."));
        }
        let Some(project) = projects.iter().find(|p| p["id"] == workspace["projectId"]) else {
            continue;
        };
        let project = Path::new(text(project, "path"));
        if project.is_dir() {
            remove_worktree(project, target).await?;
        }
    }
    Ok(())
}

/// Removes the manager's working files of a run.
pub(crate) async fn remove_run_files(s: &Service, run: &str) -> Result<()> {
    if run.is_empty() {
        return Ok(());
    }
    remove(&s.config.data_dir.join("runs").join(run)).await
}

async fn files(s: &Service, chat: &Value) -> Result<()> {
    let chat_id = text(chat, "id");
    detach_worktrees(s, chat).await?;
    let id_owned = chat_id.to_owned();
    for (workspaces, projects) in s
        .store
        .read(move |db| crate::environment_expiration::detached_worktrees(db, &id_owned))
        .await?
    {
        detach_retired_worktrees(s, chat_id, &workspaces, &projects).await?;
    }
    remove_run_files(s, chat_id).await?;
    crate::validation::uuid(chat_id)?;
    remove(&crate::delegation::snapshot::directory(&s.config).join(chat_id)).await?;
    s.attachments
        .purge(
            &s.store,
            &s.config.data_dir.join("chat-attachments"),
            chat_id,
        )
        .await?;
    for artifact in s.store.artifacts(Some(chat_id)).await? {
        let id = &artifact.id;
        crate::validation::uuid(id)?;
        for name in [id.to_owned(), format!("{id}.jpg")] {
            remove(&s.config.data_dir.join("artifacts").join(name)).await?;
        }
    }
    Ok(())
}

/// Deletes every record of a conversation and its run.
fn forget(db: &Db<'_>, cid: &str, run: &str) -> Result<()> {
    for prefix in ["secret-request", "secret-use", "secret-used"] {
        let key = format!("{prefix}:{cid}:");
        db.0.execute(
            "DELETE FROM kv WHERE key>=?1 AND key<?2",
            rusqlite::params![key, format!("{key}\u{10ffff}")],
        )?;
    }
    let [side_questions, open_side_questions, used_side_questions] =
        crate::chats::side_question_prefixes(cid);
    for prefix in [side_questions, open_side_questions] {
        for (key, _) in db.keys(&prefix)? {
            db.delete(&key)?;
        }
    }
    // The lifetime identity ledger has only opaque membership markers, never
    // public tokens. Erase its indexed range without loading/parsing every row
    // into a Rust collection. SQLite still performs work proportional to rows.
    db.0.execute(
        "DELETE FROM kv WHERE key>=?1 AND key<?2",
        rusqlite::params![
            used_side_questions,
            format!("{used_side_questions}\u{10ffff}")
        ],
    )?;
    // Older installations can still have private notes, proposals and receipts.
    // Include both the conversation's records and its agent's notes in other chats.
    for prefix in [
        "reply-notebook",
        "reply-action",
        "reply-action-id",
        "reply-proposal",
        "reply-plugin-read",
    ] {
        let start = format!("{prefix}:{cid}:");
        db.0.execute(
            "DELETE FROM kv WHERE key >= ?1 AND key < ?2",
            rusqlite::params![start, format!("{start}\u{10ffff}")],
        )?;
    }
    let agent = crate::auth::digest(&format!("agent:{cid}"));
    db.0.execute(
        "DELETE FROM kv WHERE key >= 'reply-notebook:' AND key < 'reply-notebook;' \
         AND (instr(key, ?1) > 0 OR instr(key, ?2) > 0)",
        rusqlite::params![format!(":private:{agent}:"), format!(":receipt:{agent}:")],
    )?;
    // Physical purge already fenced execution and deleted/forgot every disk.
    // Retire admission that never reached checkpoint publication as well.
    for attempt in db
        .attempts()?
        .into_iter()
        .filter(|attempt| attempt.run_id == run && !attempt.released)
    {
        crate::nodes::placement::release_in(db, &attempt.id)?;
    }
    db.delete_checkpoint(run)?;
    crate::environment_expiration::forget_in(db, run)?;
    for key in [
        format!("turn-speed:{run}"),
        format!("turn-returned:{run}"),
        format!("turn-settled:{run}"),
        format!("environment-control-failure:{run}"),
        crate::worker::idle::marker(run),
        format!("chat-error:{cid}"),
        crate::delegation::snapshot::key(cid),
        crate::delegation::tree::key(cid),
        crate::delegation::comparison::key(cid),
        crate::delegation::comparison::trial_key(cid),
        crate::delegation::comparison::result_key(cid),
        crate::chats::held_answers_key(cid),
    ]
    .into_iter()
    .chain(crate::chat_titles::keys(cid))
    {
        db.delete(&key)?;
    }
    crate::conversation_lifecycle::remove_pending_notifications(db, cid, run)?;
    db.revoke_mcp_run(run)?;
    db.0.execute(
        "DELETE FROM kv WHERE key IN (SELECT 'message-returned:'||id FROM chat_messages WHERE chat_id=?1)
                        OR key IN (SELECT 'message-approval:'||id FROM chat_messages WHERE chat_id=?1)
                        OR key IN (SELECT 'message-plugin-person:'||id FROM chat_messages WHERE chat_id=?1)
                        OR key IN (SELECT 'delivery-resolved:'||id FROM chat_messages WHERE chat_id=?1)
                        OR key IN (SELECT 'retained-followup:'||id FROM chat_messages WHERE chat_id=?1)",
        [cid],
    )?;
    db.0.execute("DELETE FROM chat_messages WHERE chat_id=?", [cid])?;
    db.remove_conversation(cid)?;
    db.audit("chat.purged", &json!({ "id": cid }))
}

pub async fn purge(s: &Service, chat: Value) -> Result<()> {
    let _retirement = s.worker.retirement_cleanup.lock().await;
    let _previews = crate::artifacts::preview::JOBS
        .acquire()
        .await
        .map_err(Error::internal)?;
    let cid = text(&chat, "id").to_owned();
    if let Some(run) = s
        .store
        .read({
            let cid = cid.clone();
            move |db| db.run(&cid)
        })
        .await?
    {
        s.accounts.recover_run(s, &run).await?;
    }
    s.purge_legacy_environments(&cid).await?;
    delete_disks(s, &cid).await?;
    s.purge_retired_resources(&cid).await?;
    files(s, &chat).await?;
    s.store.transaction(move |db| forget(db, &cid, &cid)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn completed_purge_releases_admission_missing_from_the_checkpoint() {
        use crate::{attempt_fixture::DbAttemptFixture, run_fixture::DbRunFixture};
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store.transaction(|db| {
            db.save_conversation_boundary(&json!({ "id": "chat" }))?;
            db.add_run_fixture(&json!({ "chatId": "chat", "status": "succeeded", "createdAt": 0 }))?;
            db.put_attempt_fixture(&json!({ "id": "unpublished", "runId": "chat", "diskMaterialized": true, "released": false }))?;
            forget(db, "chat", "chat")?;
            assert!(db.run("chat")?.is_none());
            assert_eq!(db.attempt_fixture("unpublished")?.unwrap()["released"], true);
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn forgetting_retired_identities_does_not_decode_the_lifetime_ledger() {
        use crate::run_fixture::DbRunFixture;
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.add_run_fixture(&json!({
                    "id": "run",
                    "taskId": "chat",
                    "status": "succeeded",
                    "createdAt": 0,
                }))?;
                db.save_conversation_boundary(&json!({ "id": "chat", "runId": "run" }))?;
                let [_, _, used] = crate::chats::side_question_prefixes("chat");
                for index in 0..512 {
                    db.set(&format!("{used}{index}"), &json!(true), None)?;
                }
                // Erasure needs only this namespace's keys, not its boolean payloads.
                // A malformed opaque sentinel catches implementations that load/decode
                // the entire lifetime ledger before removing its first record.
                db.0.execute(
                    "INSERT INTO kv VALUES(?, 'not-json', NULL)",
                    [format!("{used}opaque")],
                )?;
                db.set(&format!("{used}expired"), &json!(true), Some(0))?;
                let neighbor = "chat-side-question-used:chat-other:retired";
                db.set(neighbor, &json!(true), None)?;
                forget(db, "chat", "run")?;
                let remaining: i64 = db.0.query_row(
                    "SELECT COUNT(*) FROM kv WHERE key>=?1 AND key<?2",
                    rusqlite::params![used, format!("{used}\u{10ffff}")],
                    |row| row.get(0),
                )?;
                assert_eq!(remaining, 0);
                assert_eq!(db.kv(neighbor)?, Some(json!(true)));
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn forgetting_a_conversation_removes_its_run_records() {
        use crate::run_fixture::DbRunFixture;
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.add_run_fixture(&json!({ "id": "run", "taskId": "chat", "status": "succeeded", "createdAt": 0 }))?;
                db.save_conversation_boundary(&json!({ "id": "chat", "runId": "run" }))?;
                let note = format!("reply-notebook:elsewhere:private:{}:block", crate::auth::digest("agent:chat"));
                let keys = [
                    note.as_str(),
                    "reply-notebook:chat:revision",
                    "reply-proposal:chat:proposal",
                    "turn-speed:run",
                    "turn-returned:run",
                    "turn-settled:run",
                    "chat-error:chat",
                    "chat-title-pending:chat",
                    "chat-title-checked:chat",
                    "chat-title-manual:chat",
                ];
                for key in keys {
                    db.set(key, &json!({ "messageId": "message" }), None)?;
                }
                // A message returned to its author keeps its mark until the conversation goes.
                db.put_message(&json!({
                    "id": "returned",
                    "chatId": "chat",
                    "text": "Back",
                    "status": "cancelled",
                    "createdAt": 1,
                }))?;
                db.set("message-returned:returned", &json!("alice"), None)?;
                db.set("message-returned:elsewhere", &json!("alice"), None)?;
                db.set("reply-notebook:elsewhere:revision", &json!(3), None)?;
                db.set("push-outbox:chat", &json!({ "chatId": "chat" }), None)?;
                db.set("turn-notice:run", &json!({ "runId": "run" }), None)?;
                db.set("turn-notice:other", &json!({ "runId": "other" }), None)?;

                forget(db, "chat", "run")?;
                assert!(db.kv("push-outbox:chat")?.is_none());
                assert!(db.kv("turn-notice:run")?.is_none());
                assert!(db.kv("turn-notice:other")?.is_some());
                assert_eq!(db.kv("reply-notebook:elsewhere:revision")?, Some(json!(3)));
                for key in keys {
                    assert!(db.kv(key)?.is_none(), "{key}");
                }
                assert!(db.kv("message-returned:returned")?.is_none());
                assert_eq!(db.kv("message-returned:elsewhere")?, Some(json!("alice")));
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[cfg(test)]
mod retirement_tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[tokio::test]
    async fn a_purge_acknowledgement_and_disk_metadata_change_commit_together() {
        use crate::{node_fixture::DbNodeFixture, run_fixture::DbRunFixture};

        let app = axum::Router::new().fallback(|| async {
            axum::Json(json!({
                "deleted": true,
                "poolStamp": {"bootId": "fixture", "bootMs": 4},
            }))
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::common::config(root.path());
        config.runner_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let service = Service::new(config).await.unwrap();
        let run = crate::config::id();
        let node = crate::nodes::LOCAL_NODE_ID;
        let run_id = run.clone();
        service.store.transaction(move |db| {
            db.put_node_fixture(&json!({"id": node, "capabilities": {"backend": "native"}}))?;
            db.add_run_fixture(&json!({
                "id": run_id, "taskId": crate::config::id(), "status": "succeeded", "createdAt": 0,
            }))?;
            db.put("node-volumes", &json!({
                "id": format!("{run_id}:{node}"), "runId": run_id, "nodeId": node, "materialized": true,
            }))?;
            db.0.execute_batch(
                "CREATE TEMP TRIGGER fail_purge_release BEFORE DELETE ON records
                 WHEN OLD.kind='native-capacity-purge-releases'
                 BEGIN SELECT RAISE(ABORT,'synthetic persistence failure'); END;",
            )?;
            Ok(())
        }).await.unwrap();

        assert!(
            disk_on(&service, &run, Some(node), false, None)
                .await
                .is_err()
        );
        let run_id = run.clone();
        service
            .store
            .transaction(move |db| {
                let volume = format!("{run_id}:{node}");
                assert!(db.get("node-volumes", &volume)?.is_some());
                assert_eq!(purge_nodes(db, &run_id)?, [node]);
                db.0.execute_batch("DROP TRIGGER fail_purge_release")?;
                db.remove("node-volumes", &volume)?;
                assert_eq!(purge_nodes(db, &run_id)?, [node]);
                Ok(())
            })
            .await
            .unwrap();
        delete_disks(&service, &run).await.unwrap();
        service
            .store
            .read(move |db| {
                assert!(purge_nodes(db, &run)?.is_empty());
                Ok(())
            })
            .await
            .unwrap();

        service.shutdown.cancel();
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn native_retired_disk_accepts_a_slow_durable_acknowledgement() {
        use std::time::Duration;

        let node = crate::config::id();
        let run = crate::config::id();
        let retirement = crate::config::id();
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let (request_seen, release_response) = (entered.clone(), release.clone());
        let app = axum::Router::new().route(
            &format!("/internal/execution/{node}/disks/{run}/delete"),
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let (entered, release) = (request_seen.clone(), release_response.clone());
                async move {
                    entered.notify_one();
                    release.notified().await;
                    axum::Json(json!({ "deleted": true, "retirementId": body["retirementId"] }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::common::config(root.path());
        config.public_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let service = Service::new(config).await.unwrap();
        let fixture_node = cairn_contracts::ExecutionNode {
            id: cairn_contracts::NodeId(uuid::Uuid::parse_str(&node).unwrap()),
            name: "Native fixture".into(),
            revision: crate::config::id(),
            capabilities: cairn_contracts::NodeCapabilities {
                backend: cairn_contracts::NodeBackend::Native,
                ..Default::default()
            },
            limits: cairn_contracts::NodeResources {
                cpu: 1,
                memory_mi_b: 1024,
                disk_mi_b: 1024,
            },
            ..Default::default()
        };
        service
            .store
            .save_node_boundary(serde_json::to_value(fixture_node).unwrap())
            .await
            .unwrap();
        let volume = json!({ "id": format!("{run}:{node}"), "runId": run, "nodeId": node });
        let volume_id = text(&volume, "id").to_owned();
        service
            .store
            .write(move |db| db.put("node-volumes", &volume))
            .await
            .unwrap();

        let worker = service.clone();
        let pending = tokio::spawn(async move {
            let retirement = Retirement {
                id: retirement,
                run_id: run,
                isolated: true,
                ..Default::default()
            };
            delete_retired_disk(&worker, &retirement, &node).await
        });
        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(45)).await;
        tokio::time::resume();
        release.notify_one();
        pending.await.unwrap().unwrap();
        assert!(
            service
                .store
                .get("node-volumes", &volume_id)
                .await
                .unwrap()
                .is_none()
        );
        service.shutdown.cancel();
        server.abort();
    }

    #[tokio::test]
    async fn retired_disk_requires_the_exact_durable_acknowledgement() {
        let requests = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let count = Arc::new(AtomicUsize::new(0));
        let observed = requests.clone();
        let app = axum::Router::new().fallback(move |axum::Json(body): axum::Json<Value>| {
            let (count, observed) = (count.clone(), observed.clone());
            async move {
                observed.lock().await.push(body.clone());
                let reply = match count.fetch_add(1, Ordering::SeqCst) {
                    0 => json!({ "deleted": true }),
                    1 => json!({ "deleted": true, "retirementId": crate::config::id() }),
                    2 => json!({ "deleted": false, "retirementId": body["retirementId"] }),
                    _ => json!({ "deleted": true, "retirementId": body["retirementId"] }),
                };
                axum::Json(reply)
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::common::config(root.path());
        config.runner_url = origin;
        let service = Service::new(config).await.unwrap();
        let run = crate::config::id();
        let retirement = Retirement {
            id: crate::config::id(),
            run_id: run.clone(),
            ..Default::default()
        };
        let node = crate::nodes::LOCAL_NODE_ID;
        let volume = json!({ "id": format!("{run}:{node}"), "runId": run, "nodeId": node });
        let volume_id = text(&volume, "id").to_owned();
        service
            .store
            .write(move |db| db.put("node-volumes", &volume))
            .await
            .unwrap();
        for _ in 0..3 {
            assert!(
                delete_retired_disk(&service, &retirement, node)
                    .await
                    .is_err()
            );
            assert!(
                service
                    .store
                    .get("node-volumes", &volume_id)
                    .await
                    .unwrap()
                    .is_some()
            );
        }
        delete_retired_disk(&service, &retirement, node)
            .await
            .unwrap();
        assert!(
            service
                .store
                .get("node-volumes", &volume_id)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            *requests.lock().await,
            vec![json!({ "retirementId": retirement.id }); 4]
        );
        server.abort();
        let _ = server.await;
    }
}
