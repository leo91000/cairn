//! Retryable conversation deletion and disk cleanup. No archival or data export.
pub(crate) mod retired;

use crate::{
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

/// Forgets the grants named in a prune reply, or all grants after deletion.
fn forget_disk_grants(db: &Db<'_>, run: &str, node: &str, retired: Option<&[Value]>) -> Result<()> {
    for grant in db.list("node-disk-grants")? {
        if grant["runId"] == run
            && grant["nodeId"] == node
            && retired.is_none_or(|ids| ids.contains(&grant["id"]))
        {
            db.remove("node-disk-grants", text(&grant, "id"))?;
        }
    }
    Ok(())
}

fn forget_deleted_disk(db: &Db<'_>, run: &str, node: &str) -> Result<()> {
    forget_disk_grants(db, run, node, None)?;
    db.remove("node-volumes", &format!("{run}:{node}"))
}

fn local_retirement_key(s: &Service) -> String {
    format!(
        "local-retirement-protocol-v2:{}",
        crate::auth::digest(&s.config.runner_url)
    )
}

/// A verified upgrade fences the bundled controller's old unqualified mutations.
/// Keep that proof while it is offline; remote conversations need not wait for it.
pub(crate) async fn ensure_local_retirement_protocol(s: &Service) -> Result<()> {
    if s.config.runner_url.is_empty()
        || s.store.kv(&local_retirement_key(s)).await? == Some(json!(true))
    {
        return Ok(());
    }
    require_retirement_protocol(s, crate::nodes::LOCAL_NODE_ID).await
}

/// A legacy controller may execute an ignored body after the HTTP caller times
/// out. Check support before sending a destructive request, and still verify ACKs.
pub(crate) async fn require_retirement_protocol(s: &Service, node: &str) -> Result<()> {
    let base = if node == crate::nodes::LOCAL_NODE_ID {
        s.config.runner_url.clone()
    } else {
        crate::nodes::controller_url(s, node)
    };
    if base.is_empty() {
        return Err(Error::unavailable("The execution node is unavailable."));
    }
    let response = s
        .http
        .get(format!("{base}/health"))
        .bearer_auth(crate::execution::secret(&s.config.data_dir, "runner-secret").await?)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| {
            Error::unavailable("The execution node's retirement protocol is unavailable.")
        })?;
    if !response.status().is_success() {
        return Err(Error::unavailable(
            "The execution node's retirement protocol is unavailable.",
        ));
    }
    let health: Value = response.json().await.map_err(Error::internal)?;
    let supported = health["diskRetirementProtocol"] == crate::storage::retirement::PROTOCOL;
    if node == crate::nodes::LOCAL_NODE_ID {
        s.store
            .set(&local_retirement_key(s), json!(supported), None)
            .await?;
    }
    if !supported {
        return Err(Error::unavailable(
            "Upgrade the execution node before admitting a fresh working environment.",
        ));
    }
    Ok(())
}

async fn disk(s: &Service, run: &str, action: &str, destination: Option<&str>) -> Result<()> {
    if run.is_empty() {
        return Ok(());
    }
    let isolated = s.store.run(run).await?["isolated"] == true;
    disk_on(s, run, action, destination, isolated, None).await
}

#[derive(Clone, Copy)]
struct RetirementBatch<'a> {
    id: &'a str,
    attempts: &'a [String],
    last: bool,
}

async fn disk_on(
    s: &Service,
    run: &str,
    action: &str,
    destination: Option<&str>,
    isolated: bool,
    retirement: Option<RetirementBatch<'_>>,
) -> Result<()> {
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
    if retirement.is_some() {
        require_retirement_protocol(s, node).await?;
    }
    let body = match retirement {
        Some(batch) => json!({ "retirementId": batch.id, "attempts": batch.attempts }),
        None if action == "delete" => json!({ "permanentlyDeleted": true }),
        None => json!({}),
    };
    let purge = retirement.is_none() && action == "delete";
    let retirement_id = retirement.map(|batch| batch.id.to_owned());
    let tracked_purge = if action == "delete" {
        let (run, node, retirement) = (run.to_owned(), node.to_owned(), retirement_id.clone());
        s.store
            .transaction(move |db| {
                crate::environment_expiration::begin_disk_deletion(
                    db,
                    &run,
                    &node,
                    retirement.as_deref(),
                )?;
                Ok(purge && crate::environment_expiration::begin_purge_release(db, &run, &node)?)
            })
            .await?
    } else {
        false
    };
    let response = s
        .http
        .post(format!("{base}/disks/{run}/{action}"))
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
    if let Some(batch) = retirement {
        if value["retirementId"].as_str() != Some(batch.id) || value["deleted"] != true {
            return Err(Error::unavailable(
                "The node did not acknowledge durable disk retirement. Upgrade the node before reusing this conversation's disk.",
            ));
        }
        // One fence covers the disk and all captured attempts. A report
        // between controller requests could still include a partial unlink.
        if !batch.last {
            let (run, node, retirement) = (run.to_owned(), node.to_owned(), batch.id.to_owned());
            return s
                .store
                .transaction(move |db| {
                    crate::environment_expiration::set_background_deletion_in_flight(
                        db,
                        &run,
                        &node,
                        Some(&retirement),
                        false,
                    )
                })
                .await;
        }
    }
    if tracked_purge && value["deleted"] != true {
        return Err(Error::unavailable(
            "The node did not acknowledge the deleted disk.",
        ));
    }
    if action == "delete" {
        let acknowledged = value["deleted"] == true;
        let stamp = serde_json::from_value(value["poolStamp"].clone()).ok();
        let (run, node) = (run.to_owned(), node.to_owned());
        s.store
            .transaction(move |db| {
                forget_deleted_disk(db, &run, &node)?;
                if !acknowledged {
                    return Ok(());
                }
                if purge {
                    crate::environment_expiration::finish_purge_release(
                        db,
                        &run,
                        &node,
                        stamp.as_ref(),
                    )
                } else {
                    crate::environment_expiration::finish_disk_deletion(
                        db,
                        &run,
                        &node,
                        retirement_id.as_deref(),
                        stamp.as_ref(),
                    )
                }
            })
            .await?;
    } else if action == "prune" {
        let retired = value["retiredGrants"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let (run, node) = (run.to_owned(), node.to_owned());
        s.store
            .transaction(move |db| forget_disk_grants(db, &run, &node, Some(&retired)))
            .await?;
    }
    Ok(())
}

/// Frees an old disk left on a node: the whole disk of a conversation that now runs
/// elsewhere, or only the older copies kept beside a conversation's current disk.
pub async fn discard_stale_disk(s: &Service, run: &str, node: &str, whole: bool) -> Result<()> {
    if whole {
        return s.retire_stale_disk(run, node).await;
    }
    disk(s, run, "prune", Some(node)).await?;
    let id = format!("{run}:{node}");
    s.store
        .transaction(move |db| {
            if let Some(mut volume) = db.get("node-volumes", &id)?
                && let Some(active) = volume["activeDiskMiB"].as_u64()
            {
                volume["diskMiB"] = active.into();
                db.put("node-volumes", &volume)?;
            }
            Ok(())
        })
        .await?;
    Ok(())
}

/// A permanently revoked machine can never acknowledge local disk erasure: its disk
/// references are released instead.
async fn forget_revoked_disk(s: &Service, run: &str, node: &str) -> Result<bool> {
    let revoked = node != crate::nodes::LOCAL_NODE_ID
        && s.store
            .node_boundary(node)
            .await?
            .is_some_and(|record| record["revoked"] == true);
    if revoked {
        let (run_id, node_id) = (run.to_owned(), node.to_owned());
        s.store
            .transaction(move |db| {
                forget_deleted_disk(db, &run_id, &node_id)?;
                crate::environment_expiration::forget_purge_release(db, &run_id, &node_id)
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
    if run.is_empty() {
        return Ok(());
    }
    let checkpoint = crate::nodes::checkpoint(s, run).await?;
    let node = destination
        .or(checkpoint["nodeId"].as_str())
        .unwrap_or(crate::nodes::LOCAL_NODE_ID);
    if forget_revoked_disk(s, run, node).await? {
        return Ok(());
    }
    disk(s, run, "delete", destination).await
}

/// Deletes the disk an expired environment left on `node`, once its execution is fenced.
pub(crate) async fn delete_retired_disk(
    s: &Service,
    run: &str,
    node: &str,
    isolated: bool,
    retirement: &str,
    attempts: &[String],
) -> Result<()> {
    if forget_revoked_disk(s, run, node).await? {
        return Ok(());
    }
    let native = s
        .store
        .node_boundary(node)
        .await?
        .as_ref()
        .is_some_and(crate::native::policy::node_native);
    let request_timeout = if native {
        crate::nodes::NATIVE_DISK_DELETE_REQUEST_TIMEOUT
    } else {
        std::time::Duration::from_secs(10)
    };
    let batches: Vec<&[String]> = if attempts.is_empty() {
        vec![&[]]
    } else {
        attempts
            .chunks(crate::storage::retirement::MAX_ATTEMPTS)
            .collect()
    };
    let batch_count = batches.len();
    for (index, batch) in batches.into_iter().enumerate() {
        tokio::time::timeout(
            request_timeout,
            disk_on(
                s,
                run,
                "delete",
                Some(node),
                isolated,
                Some(RetirementBatch {
                    id: retirement,
                    attempts: batch,
                    last: index + 1 == batch_count,
                }),
            ),
        )
        .await
        .map_err(|_| {
            Error::unavailable("The retired disk deletion will retry when its node responds.")
        })??;
    }
    Ok(())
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
    for node in crate::environment_expiration::pending_purge_nodes(db, run)? {
        if !nodes.contains(&node) {
            nodes.push(node);
        }
    }
    Ok(nodes)
}

/// Register all known native targets in the transaction that claims the purge.
pub(crate) fn fence_purge_nodes(db: &Db<'_>, run: &Value) -> Result<()> {
    let run_id = text(run, "id");
    let mut nodes = purge_nodes(db, run_id)?;
    if nodes.is_empty() && run["environmentState"] != "expired" {
        let checkpoint = crate::nodes::db_checkpoint(db, run_id)?;
        nodes.push(
            checkpoint["nodeId"]
                .as_str()
                .unwrap_or(crate::nodes::LOCAL_NODE_ID)
                .to_owned(),
        );
    }
    for node in nodes {
        crate::environment_expiration::begin_purge_release(db, run_id, &node)?;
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
        if s.store.run(run).await?["environmentState"] == "expired" {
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
    let run_id = text(chat, "runId");
    let run = if run_id.is_empty() {
        Value::Null
    } else {
        s.store.run(run_id).await?
    };
    let workspaces = array(&run["workspaces"]);
    let projects = crate::service::run_projects(&run);
    detach_retired_worktrees(s, run_id, &workspaces, &projects).await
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
    let run = text(chat, "runId");
    detach_worktrees(s, chat).await?;
    let run_id = run.to_owned();
    for (workspaces, projects) in s
        .store
        .read(move |db| crate::environment_expiration::detached_worktrees(db, &run_id))
        .await?
    {
        detach_retired_worktrees(s, run, &workspaces, &projects).await?;
    }
    remove_run_files(s, run).await?;
    let chat_id = text(chat, "id");
    crate::validation::uuid(chat_id)?;
    remove(&crate::delegation::snapshot::directory(&s.config).join(chat_id)).await?;
    s.attachments
        .purge(
            &s.store,
            &s.config.data_dir.join("chat-attachments"),
            text(chat, "id"),
        )
        .await?;
    for artifact in s.store.artifacts(Some(run)).await? {
        let id = &artifact.id;
        crate::validation::uuid(id)?;
        for name in [id.to_owned(), format!("{id}.jpg")] {
            remove(&s.config.data_dir.join("artifacts").join(name)).await?;
        }
    }
    Ok(())
}

/// Deletes every record of a conversation and its run, including share tokens.
fn forget(db: &Db<'_>, cid: &str, run: &str) -> Result<()> {
    let [side_questions, open_side_questions, used_side_questions] =
        crate::chats::side_question_prefixes(cid);
    for prefix in [side_questions, open_side_questions] {
        for (key, value) in db.keys(&prefix)? {
            if let Some(token) = value["publicToken"].as_str() {
                db.delete(&format!("artifact-share:{token}"))?;
            }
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
        format!("chat-error:{cid}"),
        crate::delegation::snapshot::key(cid),
    ]
    .into_iter()
    .chain(crate::chat_titles::keys(cid))
    {
        db.delete(&key)?;
    }
    for prefix in ["push-outbox:"] {
        for (key, value) in db.keys(prefix)? {
            if value["runId"] == run || value["chatId"] == cid {
                db.delete(&key)?;
            }
        }
    }
    db.revoke_mcp_run(run)?;
    db.0.execute(
        "DELETE FROM kv WHERE key IN (SELECT 'message-returned:'||id FROM chat_messages WHERE chat_id=?1)
                        OR key IN (SELECT 'retained-followup:'||id FROM chat_messages WHERE chat_id=?1)",
        [cid],
    )?;
    db.0.execute("DELETE FROM chat_messages WHERE chat_id=?", [cid])?;
    db.0.execute("DELETE FROM runs WHERE id=?", [run])?;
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
    let run = text(&chat, "runId").to_owned();
    if !run.is_empty() {
        s.accounts.recover_run(s, &s.store.run(&run).await?).await?;
    }
    delete_disks(s, &run).await?;
    retire_disk_metadata(s, &run).await?;
    s.purge_retired_resources(&run).await?;
    files(s, &chat).await?;
    s.store.transaction(move |db| forget(db, &cid, &run)).await
}

/// Forget retired disk metadata locally.
pub(crate) async fn retire_disk_metadata(s: &Service, run: &str) -> Result<()> {
    if run.is_empty() {
        return Ok(());
    }
    crate::validation::uuid(run)?;
    remove(&s.config.data_dir.join("node-backups").join(run)).await?;

    let run = run.to_owned();
    s.store
        .transaction(move |db| {
            for point in db.node_backups_for_run(&run)? {
                db.remove("node-backups", text(&point, "id"))?;
            }

            for grant in db.list("node-disk-grants")? {
                if grant["runId"] == run {
                    db.remove("node-disk-grants", text(&grant, "id"))?;
                }
            }

            Ok(())
        })
        .await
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
            db.add_run_fixture(&json!({ "id": "run", "taskId": "chat", "status": "succeeded", "createdAt": 0 }), None)?;
            db.save_conversation_boundary(&json!({ "id": "chat", "runId": "run" }))?;
            db.put_attempt_fixture(&json!({ "id": "unpublished", "runId": "run", "diskMaterialized": true, "released": false }))?;
            forget(db, "chat", "run")?;
            assert!(db.run("run")?.is_none());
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
                db.add_run_fixture(
                    &json!({
                        "id": "run",
                        "taskId": "chat",
                        "status": "succeeded",
                        "createdAt": 0,
                    }),
                    None,
                )?;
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
                db.add_run_fixture(&json!({ "id": "run", "taskId": "chat", "status": "succeeded", "createdAt": 0 }), None)?;
                db.save_conversation_boundary(&json!({ "id": "chat", "runId": "run" }))?;
                let keys = [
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
                forget(db, "chat", "run")?;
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
    async fn verified_bundled_controller_upgrade_does_not_block_remote_turns_when_offline() {
        let requests = Arc::new(AtomicUsize::new(0));
        let observed = requests.clone();
        let app = axum::Router::new().fallback(move || {
            let observed = observed.clone();
            async move {
                observed.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({ "diskRetirementProtocol":2 }))
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::common::config(root.path());
        config.runner_url = url;
        let service = Service::new(config).await.unwrap();
        ensure_local_retirement_protocol(&service).await.unwrap();
        server.abort();
        let _ = server.await;
        ensure_local_retirement_protocol(&service).await.unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn legacy_controller_never_receives_a_destructive_retirement_request() {
        for protocol in [Value::Null, json!(1)] {
            let posts = Arc::new(AtomicUsize::new(0));
            let observed = posts.clone();
            let app = axum::Router::new().fallback(move |request: axum::extract::Request| {
                let observed = observed.clone();
                let protocol = protocol.clone();
                async move {
                    if request.method() == "POST" {
                        observed.fetch_add(1, Ordering::SeqCst);
                    }
                    axum::Json(json!({ "deleted":true, "diskRetirementProtocol":protocol }))
                }
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let root = tempfile::tempdir().unwrap();
            let mut config = crate::common::config(root.path());
            config.runner_url = url;
            let service = Service::new(config).await.unwrap();
            service
                .store
                .set(
                    &format!(
                        "local-retirement-protocol:{}",
                        crate::auth::digest(&service.config.runner_url)
                    ),
                    json!(true),
                    None,
                )
                .await
                .unwrap();
            assert!(ensure_local_retirement_protocol(&service).await.is_err());
            let error = delete_retired_disk(
                &service,
                &crate::config::id(),
                crate::nodes::LOCAL_NODE_ID,
                true,
                &crate::config::id(),
                &[],
            )
            .await
            .unwrap_err();
            assert!(error.message.contains("Upgrade"), "{}", error.message);
            assert_eq!(posts.load(Ordering::SeqCst), 0);
            server.abort();
            let _ = server.await;
        }
    }

    #[tokio::test]
    async fn expiration_retires_local_disk_metadata() {
        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let retired_run = crate::config::id();
        let retained_run = crate::config::id();
        let (retired, retained) = (retired_run.clone(), retained_run.clone());
        service
            .store
            .transaction(move |db| {
                for run in [&retired, &retained] {
                    let backup = json!({
                        "id": format!("node-backups:{run}"),
                        "runId": run,
                        "destination": "local"
                    });
                    let grant = json!({
                        "id": format!("node-disk-grants:{run}"),
                        "runId": run
                    });
                    db.put("node-backups", &backup)?;
                    db.put("node-disk-grants", &grant)?;
                }
                Ok(())
            })
            .await
            .unwrap();
        let staging = service.config.data_dir.join("node-backups");
        for run in [&retired_run, &retained_run] {
            let directory = staging.join(run);
            tokio::fs::create_dir_all(&directory).await.unwrap();
            tokio::fs::write(directory.join("metadata"), b"staging")
                .await
                .unwrap();
        }

        retire_disk_metadata(&service, &retired_run).await.unwrap();

        assert!(!staging.join(&retired_run).exists());
        assert_eq!(
            tokio::fs::read(staging.join(&retained_run).join("metadata"))
                .await
                .unwrap(),
            b"staging"
        );
        for kind in ["node-backups", "node-disk-grants"] {
            let retired_record = format!("{kind}:{retired_run}");
            let retained_record = format!("{kind}:{retained_run}");
            assert!(
                service
                    .store
                    .get(kind, &retired_record)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(
                service
                    .store
                    .get(kind, &retained_record)
                    .await
                    .unwrap()
                    .is_some()
            );
        }
        service.shutdown.cancel();
    }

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
            }), None)?;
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
            disk_on(&service, &run, "delete", Some(node), false, None)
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
        let app = axum::Router::new()
            .route(
                &format!("/internal/execution/{node}/health"),
                axum::routing::get(|| async { axum::Json(json!({ "diskRetirementProtocol": 2 })) }),
            )
            .route(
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
            delete_retired_disk(&worker, &run, &node, true, &retirement, &[]).await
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
    async fn interrupted_native_retirement_keeps_capacity_fenced_through_the_last_batch() {
        use crate::{
            environment_expiration::{
                BackgroundDeletion, background_disk_deletion, observe_pressure_release,
                usable_capacity_sample,
            },
            node_fixture::DbNodeFixture,
            nodes::disk_capacity::PoolStamp,
        };

        let node = crate::nodes::LOCAL_NODE_ID;
        let run = crate::config::id();
        let retirement = crate::config::id();
        let attempts = (0..=crate::storage::retirement::MAX_ATTEMPTS)
            .map(|_| crate::config::id())
            .collect::<Vec<_>>();
        let between_batches = Arc::new(tokio::sync::Notify::new());
        let continue_retirement = Arc::new(tokio::sync::Notify::new());
        let app = axum::Router::new()
            .route(
                "/health",
                axum::routing::get({
                    let checks = Arc::new(AtomicUsize::new(0));
                    let between_batches = between_batches.clone();
                    let continue_retirement = continue_retirement.clone();
                    move || {
                        let checks = checks.clone();
                        let between_batches = between_batches.clone();
                        let continue_retirement = continue_retirement.clone();
                        async move {
                            if checks.fetch_add(1, Ordering::SeqCst) == 2 {
                                between_batches.notify_one();
                                continue_retirement.notified().await;
                            }
                            axum::Json(json!({ "diskRetirementProtocol": 2 }))
                        }
                    }
                }),
            )
            .route(
                &format!("/disks/{run}/delete"),
                axum::routing::post({
                    let posts = Arc::new(AtomicUsize::new(0));
                    move |axum::Json(body): axum::Json<Value>| {
                        let posts = posts.clone();
                        async move {
                            let post = posts.fetch_add(1, Ordering::SeqCst);
                            if post == 0 {
                                return (
                                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                                    axum::Json(json!({})),
                                );
                            }
                            let boot_ms = if post == 1 { 3 } else { 5 };
                            (
                                axum::http::StatusCode::OK,
                                axum::Json(json!({
                                    "deleted": true,
                                    "retirementId": body["retirementId"],
                                    "poolStamp": { "bootId": "fixture", "bootMs": boot_ms },
                                })),
                            )
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::common::config(root.path());
        config.runner_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let service = Service::new(config).await.unwrap();
        let background = json!({
            "id": retirement, "runId": run, "nodes": [node],
            "background": true, "expiredAt": crate::config::now(),
        });
        service
            .store
            .write(move |db| {
                db.put_node_fixture(
                    &json!({ "id": node, "capabilities": { "backend": "native" } }),
                )?;
                db.put("environment-retirements", &background)
            })
            .await
            .unwrap();

        assert!(
            delete_retired_disk(&service, &run, node, true, &retirement, &attempts)
                .await
                .is_err()
        );
        let sample_is_usable = |boot_ms| {
            service.store.transaction(move |db| {
                let stamp: PoolStamp =
                    serde_json::from_value(json!({ "bootId": "fixture", "bootMs": boot_ms }))?;
                let at = crate::config::now();
                observe_pressure_release(db, node, Some(&stamp), at)?;
                usable_capacity_sample(db, node, Some(&stamp), at)
            })
        };
        assert!(!sample_is_usable(2).await.unwrap());

        let mut pending = Box::pin(delete_retired_disk(
            &service,
            &run,
            node,
            true,
            &retirement,
            &attempts,
        ));
        tokio::select! {
            result = &mut pending => panic!("Retirement finished before its second batch: {result:?}"),
            result = tokio::time::timeout(std::time::Duration::from_secs(5), between_batches.notified()) => result.unwrap(),
        }
        let usable_between_batches = sample_is_usable(4).await.unwrap();
        let availability = service
            .store
            .read(move |db| background_disk_deletion(db, node))
            .await
            .unwrap();
        continue_retirement.notify_one();
        pending.await.unwrap();
        assert!(matches!(
            availability,
            Some(BackgroundDeletion::Unacknowledged)
        ));
        assert!(
            !usable_between_batches,
            "A partial retirement was credited between batches"
        );
        assert!(!sample_is_usable(5).await.unwrap());
        assert!(sample_is_usable(6).await.unwrap());
        service.shutdown.cancel();
        server.abort();
    }

    #[tokio::test]
    async fn retired_disk_requires_the_exact_durable_acknowledgement() {
        let requests = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let count = Arc::new(AtomicUsize::new(0));
        let observed = requests.clone();
        let app = axum::Router::new()
            .route(
                "/health",
                axum::routing::get(|| async { axum::Json(json!({ "diskRetirementProtocol":2 })) }),
            )
            .fallback(move |axum::Json(body): axum::Json<Value>| {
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
        let retirement = crate::config::id();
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
                delete_retired_disk(&service, &run, node, false, &retirement, &[])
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
        delete_retired_disk(&service, &run, node, false, &retirement, &[])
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
            vec![json!({ "retirementId": retirement, "attempts": [] }); 4]
        );
        server.abort();
        let _ = server.await;
    }
}
