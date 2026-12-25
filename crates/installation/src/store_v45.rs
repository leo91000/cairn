//! Pre-schema v44 -> v45 migration step:
//! 1. Enqueue physical environment retirements for pre-v45 runs whose UUID
//!    differs from their conversation ID, and mark their conversations expired
//!    so an old environment is never reused as a new one.
//! 2. Rewrite stored `/api/runs/{run_id}/artifacts/` URLs in retained events,
//!    timeline cards and messages to `/api/chats/{chat_id}/artifacts/`.
//! 3. Rekey manager records and KV markers, preserving physical disk names.
use crate::{
    config::{id, now},
    environment_expiration::{RetiredAttempt, Retirement},
    error::Result,
    store::Db,
};
use cairn_contracts::EnvironmentExpirationCause;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;

struct LegacyRunRow {
    status: String,
    workspace: Option<String>,
    account_id: Option<String>,
    placement_node_id: Option<String>,
    boundary_raw: String,
    snapshot_raw: Option<String>,
    checkpoint_raw: Option<String>,
}

// v40 translated this retired cause on run boundaries. Receipts for
// offline nodes can survive that upgrade and still carry the v39 value.
fn normalize_retirement_causes(db: &Db<'_>) -> Result<()> {
    db.0.execute(
        "UPDATE records SET data=json_set(data,'$.cause',?1)
         WHERE kind IN ('environment-retirements','environment-expirations')
           AND json_extract(data,'$.cause')='storage-migration'",
        [EnvironmentExpirationCause::Inactivity.as_str()],
    )?;
    Ok(())
}

pub(crate) fn prepare(db: &Db<'_>) -> Result<()> {
    normalize_retirement_causes(db)?;

    // Match the winner selected by INSERT OR REPLACE in schema_v45.sql.
    // Orphaned runs still own physical resources and have no replacement.
    let all_runs =
        db.0.prepare(
            "SELECT r.id, c.id, row_number() OVER (
                PARTITION BY r.chat_id ORDER BY r.created_at DESC, r.id DESC
             )=1 FROM runs r LEFT JOIN conversations c ON c.id=r.chat_id",
        )?
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, bool>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if all_runs.is_empty() {
        return Ok(());
    }

    // Rewrite stored artifact URLs in events, timeline cards and messages for every run.
    for (run_id, chat_id, latest) in &all_runs {
        if !latest || chat_id.is_none() {
            for prefix in EXECUTION_MARKERS {
                db.delete(&format!("{prefix}{run_id}"))?;
            }
        }
        let Some(chat_id) = chat_id else {
            continue;
        };
        if *latest && run_id != chat_id {
            rekey_chat_requests(db, run_id, chat_id)?;
        }
        let old_prefix = format!("/api/runs/{run_id}/artifacts/");
        let new_prefix = format!("/api/chats/{chat_id}/artifacts/");
        db.0.execute(
            "UPDATE events
             SET text = replace(text, ?1, ?2),
                 payload = CASE WHEN payload IS NOT NULL THEN replace(payload, ?1, ?2) ELSE NULL END
             WHERE run_id = ?3 AND (instr(text, ?1) > 0 OR (payload IS NOT NULL AND instr(payload, ?1) > 0))",
            params![old_prefix, new_prefix, run_id],
        )?;
        db.0.execute(
            "UPDATE timeline_entries
             SET content = replace(content, ?1, ?2)
             WHERE run_id = ?3 AND instr(content, ?1) > 0",
            params![old_prefix, new_prefix, run_id],
        )?;
        db.0.execute(
            "UPDATE chat_messages
             SET text = replace(text, ?1, ?2)
             WHERE chat_id = ?3 AND instr(text, ?1) > 0",
            params![old_prefix, new_prefix, chat_id],
        )?;
    }

    let mappings: RunMap = all_runs
        .into_iter()
        .filter(|(run, chat, _)| Some(run) != chat.as_ref())
        .map(|(run, chat, _)| (run.clone(), chat.unwrap_or(run)))
        .collect();
    if mappings.is_empty() {
        return Ok(());
    }

    // A previous environment may already be detached and waiting for
    // acknowledgement on a different node. It retains its deletion token.
    let mut retiring: HashMap<String, Vec<String>> = HashMap::new();
    for record in db.list("environment-retirements")? {
        if let (Some(run), Some(nodes)) = (record["runId"].as_str(), record["nodes"].as_array()) {
            retiring
                .entry(run.to_owned())
                .or_default()
                .extend(nodes.iter().filter_map(Value::as_str).map(str::to_owned));
        }
    }

    let expired_at = now();
    // A purge may have lost its volume row before receiving a durable ACK.
    let mut volumes_by_run: HashMap<String, Vec<String>> = HashMap::new();
    let volumes = db
        .list("node-volumes")?
        .into_iter()
        .filter(|volume| volume["materialized"] == true || volume["stagingCleanup"] == true)
        .chain(db.list("native-capacity-purge-releases")?);
    for volume in volumes {
        if let (Some(run_id), Some(node_id)) = (volume["runId"].as_str(), volume["nodeId"].as_str())
        {
            let nodes = volumes_by_run.entry(run_id.to_owned()).or_default();
            if !nodes.iter().any(|existing| existing == node_id) {
                nodes.push(node_id.to_owned());
            }
        }
    }

    for (run_id, chat_id) in &mappings {
        let mut nodes = volumes_by_run.remove(run_id).unwrap_or_default();

        let row =
            db.0.prepare_cached(
                "SELECT status, workspace, account_id, placement_node_id, boundary, snapshot,
                        (SELECT state FROM run_checkpoints WHERE run_id = runs.id)
                 FROM runs WHERE id = ?",
            )?
            .query_row([run_id], |row| {
                Ok(LegacyRunRow {
                    status: row.get(0)?,
                    workspace: row.get(1)?,
                    account_id: row.get(2)?,
                    placement_node_id: row.get(3)?,
                    boundary_raw: row.get(4)?,
                    snapshot_raw: row.get(5)?,
                    checkpoint_raw: row.get(6)?,
                })
            })
            .optional()?;

        let Some(LegacyRunRow {
            status,
            workspace,
            account_id,
            placement_node_id,
            boundary_raw,
            snapshot_raw,
            checkpoint_raw,
        }) = row
        else {
            continue;
        };

        let mut boundary: Value = serde_json::from_str(&boundary_raw).unwrap_or_else(|_| json!({}));
        let checkpoint: Value = checkpoint_raw
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));
        let snapshot: Value = snapshot_raw
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or(Value::Null);

        let attempts: Vec<(String, String, bool)> =
            db.0.prepare_cached(
                "SELECT p.id, p.node_id, a.released
                 FROM placements p JOIN attempts a ON a.id = p.id
                 WHERE p.run_id = ?",
            )?
            .query_map([run_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;

        let mut manager_plans = Vec::new();
        let mut unreleased = Vec::new();
        for (attempt_id, node_id, released) in attempts {
            manager_plans.push(attempt_id.clone());
            if !released {
                if !nodes.iter().any(|existing| existing == &node_id) {
                    nodes.push(node_id.clone());
                }
                unreleased.push(RetiredAttempt {
                    id: attempt_id,
                    node_id,
                });
            }
        }

        // An expiration waiting for a worker has already cleared the run's
        // placement and worktrees. Its pending record owns the original values.
        let pending = db.get("environment-expirations", run_id)?;
        let environment = pending
            .as_ref()
            .map_or(&boundary, |entry| &entry["environment"]);
        let placement_node_id =
            placement_node_id.or_else(|| environment["nodeId"].as_str().map(str::to_owned));
        let isolated =
            environment["isolated"] == true || checkpoint["prepared"]["isolated"] == true;
        let checkpoint_node = checkpoint["nodeId"].as_str().map(str::to_owned);
        // A fixed backend can persist an isolated seed before reserving
        // its first node, without the automatic placement marker.
        let manager_only = checkpoint["runnerId"].is_null()
            && checkpoint["process"].is_null()
            && (checkpoint["prepared"]["preparedBeforePlacement"] == true
                || (checkpoint["prepared"].is_object()
                    && checkpoint["launched"] != true
                    && !local_disk_evidence(db, run_id)?));
        let attempt_node = checkpoint_node
            .clone()
            .or_else(|| placement_node_id.clone())
            .or_else(|| {
                (isolated && !manager_only).then(|| crate::nodes::LOCAL_NODE_ID.to_owned())
            });
        for candidate in [
            checkpoint_node,
            placement_node_id.clone(),
            attempt_node.clone(),
        ]
        .into_iter()
        .flatten()
        {
            if !nodes.iter().any(|existing| existing == &candidate) {
                nodes.push(candidate);
            }
        }

        if let Some(held) = retiring.get(run_id) {
            nodes.retain(|node| !held.contains(node));
        }

        // The outstanding retirement owns the original worktrees, attempt
        // fences and background-start policy even if a volume is still present.
        let expired = boundary["environmentExpired"] == true && pending.is_none();
        let existing = match boundary["environmentRetirementId"].as_str() {
            Some(id) if expired => db
                .get_as::<Retirement>("environment-retirements", id)?
                .filter(|entry| entry.run_id == *run_id && !entry.local),
            _ => None,
        };
        // A detached retirement cannot own a new preparation, even before
        // admission clears environmentExpired.
        let has_workspace = workspace.is_some()
            || checkpoint["prepared"].is_object()
            || environment["workspaces"]
                .as_array()
                .is_some_and(|items| !items.is_empty())
            || !checkpoint["process"].is_null();
        let already_expired = existing.is_some()
            || (expired && nodes.is_empty() && !has_workspace && unreleased.is_empty());
        if let Some(mut existing) = existing {
            add_targets(&mut existing, &nodes);
            db.put("environment-retirements", &serde_json::to_value(existing)?)?;
        }

        if !already_expired {
            let retirement_id = id();
            // The preparation checkpoint precedes publication of workspace
            // paths on the execution boundary.
            let workspaces: Vec<Value> = environment["workspaces"]
                .as_array()
                .filter(|items| !items.is_empty())
                .or_else(|| checkpoint["prepared"]["workspaces"].as_array())
                .into_iter()
                .flatten()
                .filter(|item| item["kind"] == "worktree")
                .cloned()
                .collect();
            let projects: Vec<Value> = snapshot["projects"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|project| json!({ "id": project["id"], "path": project["path"] }))
                .collect();
            let retirement = Retirement {
                id: retirement_id.clone(),
                run_id: chat_id.clone(),
                legacy_run_id: Some(run_id.clone()),
                cause: Some(EnvironmentExpirationCause::Inactivity),
                expired_at,
                nodes,
                attempt: checkpoint["runnerId"].as_str().map(str::to_owned),
                attempt_node,
                attempts: unreleased,
                manager_plans,
                process: serde_json::from_value(checkpoint["process"].clone())?,
                isolated,
                account_id,
                workspaces,
                projects,
                ..Default::default()
            };
            db.put(
                "environment-retirements",
                &serde_json::to_value(retirement)?,
            )?;
            boundary["environmentRetirementId"] = json!(retirement_id);
        }

        boundary["environmentExpired"] = json!(true);
        if !already_expired || boundary["environmentExpiredAt"].is_null() {
            boundary["environmentExpiredAt"] = json!(expired_at);
        }
        if !already_expired || boundary["environmentExpirationCause"].is_null() {
            boundary["environmentExpirationCause"] = json!(EnvironmentExpirationCause::Inactivity);
        }
        boundary["isolated"] = json!(false);
        boundary["backup"] = Value::Null;
        boundary["storage"] = Value::Null;
        boundary["requiredRuntimeId"] = Value::Null;
        boundary["requiredRuntime"] = Value::Null;
        boundary["runtimeId"] = Value::Null;
        boundary["workspaces"] = json!([]);
        boundary["contextUsage"] = Value::Null;

        let active = matches!(status.as_str(), "queued" | "running" | "waiting");
        let next_status = if active { "cancelled" } else { status.as_str() };
        db.0.execute(
            "UPDATE runs SET
                status = ?1,
                finished_at = COALESCE(finished_at, CASE WHEN ?2 THEN ?3 ELSE NULL END),
                session_id = NULL,
                workspace = NULL,
                recovery_pending = 0,
                resume_available = 0,
                account_wait_reason = NULL,
                capacity_wait_until = NULL,
                retry_attempt = NULL,
                retry_limit = NULL,
                retry_next_at = NULL,
                retry_started_at = NULL,
                retry_deadline_at = NULL,
                retry_cause = NULL,
                placement_node_id = NULL,
                placement_node_state = NULL,
                placement_suspended_by_exclusive = NULL,
                boundary = ?4
             WHERE id = ?5",
            params![
                next_status,
                active,
                expired_at,
                serde_json::to_string(&boundary)?,
                run_id,
            ],
        )?;
        db.0.execute(
            "UPDATE conversations SET
                environment_expired = 1,
                environment_expired_at = COALESCE(environment_expired_at, ?1),
                environment_error = NULL,
                environment_retry_after = NULL
             WHERE id = ?2",
            params![expired_at, chat_id],
        )?;
        db.0.execute(
            "INSERT INTO run_checkpoints(run_id, state) VALUES(?1, '{\"completed\":true}')
             ON CONFLICT(run_id) DO UPDATE SET state = '{\"completed\":true}'",
            [run_id],
        )?;
        db.0.execute("DELETE FROM account_leases WHERE run_id = ?", [run_id])?;
        db.0.execute(
            "DELETE FROM records WHERE kind = 'environment-expirations' AND id = ?",
            [run_id],
        )?;
        db.0.execute(
            "DELETE FROM exclusive_reservations WHERE owner_run_id = ?",
            [run_id],
        )?;
        db.0.execute("DELETE FROM exclusive_members WHERE run_id = ?", [run_id])?;
        db.0.execute(
            "DELETE FROM exclusive_paused_runs WHERE run_id = ?",
            [run_id],
        )?;
    }

    rekey(db, &mappings)
}

/// Run after the schema switch so reservation release uses the current
/// placement, stage and volume accounting. As in release_unclaimed, a
/// reservation without a launch claim, materialization or lease never
/// reached a controller. Do not send it a stop or a disk delete.
pub(crate) fn release_unpublished(db: &Db<'_>) -> Result<()> {
    for record in db.list("environment-retirements")? {
        let Some(old) = record["legacyRunId"].as_str() else {
            continue;
        };
        if record["attempts"].as_array().is_none_or(Vec::is_empty) {
            continue;
        }

        let old = old.to_owned();
        let mut entry: Retirement = serde_json::from_value(record)?;
        let mut released = std::collections::HashSet::new();
        let mut candidates = std::collections::HashSet::new();
        for held in &entry.attempts {
            let Some(attempt) = db.attempt(&held.id)? else {
                continue;
            };
            if attempt.disk_materialized || attempt.lease_required {
                continue;
            }

            // resolve_backend can bind runnerId before publication. A
            // fixed-backend reservation may have only its unmaterialized
            // volume, with no automatic selection or staging charge.
            let key = format!("{}:{}", entry.run_id, held.node_id);
            let volume = db
                .get("node-volumes", &key)?
                .filter(|value| value["legacyRunId"] == old);
            let automatic = volume
                .as_ref()
                .filter(|value| value["automaticAdmissionAttempt"] == held.id);
            let provisional = automatic.is_some()
                || volume
                    .as_ref()
                    .is_some_and(|value| value["materialized"] == false)
                || crate::nodes::disk_capacity::has_stage(db, &held.id)?;
            if entry.attempt.as_ref() == Some(&held.id) {
                if !provisional || entry.process.is_some() {
                    continue;
                }
                entry.attempt = None;
                entry.attempt_node = None;
            }

            // Match release_before_publication without decoding or overwriting
            // fields of older snapshots, or changing a replacement environment.
            if let Some(volume) = automatic
                && let Some(current) = db.run(&entry.run_id)?
                && current["environmentExpired"] == true
                && current["environmentRetirementId"] == entry.id
                && current["environmentAdmissionRevision"] == volume["automaticAdmissionRevision"]
                && current["nodeId"].is_null()
                && current["executionBackend"].is_string()
                && current["snapshot"]["agent"]["access"]["backend"] == current["executionBackend"]
            {
                db.0.execute(
                    "UPDATE conversation_snapshots SET snapshot=json_set(snapshot,'$.agent.access.backend','auto')
                     WHERE chat_id=?1", [&entry.run_id],
                )?;
                db.0.execute(
                    "UPDATE conversation_executions SET placement_execution_backend=NULL WHERE chat_id=?1",
                    [&entry.run_id],
                )?;
            }
            crate::nodes::placement::release_legacy_reservation(db, &held.id, &old)?;
            released.insert(held.id.clone());
            candidates.insert(held.node_id.clone());
        }
        if released.is_empty() {
            continue;
        }
        entry.attempts.retain(|held| !released.contains(&held.id));
        let purge = crate::nodes::capacity_release::pending_purge_nodes(db, &entry.run_id)?;
        for node in candidates {
            let key = format!("{}:{node}", entry.run_id);
            let volume = db
                .get("node-volumes", &key)?
                .filter(|value| value["legacyRunId"] == old);
            let retained = volume.as_ref().is_some_and(|value| {
                value["materialized"] == true || value["stagingCleanup"] == true
            });
            let deletion = format!(
                "native-capacity-disk-deletions:{node}:{}:{}",
                entry.run_id, entry.id
            );
            if retained
                || purge.contains(&node)
                || entry.attempts.iter().any(|held| held.node_id == node)
                || db
                    .get("native-capacity-disk-deletions", &deletion)?
                    .is_some()
            {
                continue;
            }

            // v45 startup could release the attempt under the new key
            // before finding its volume under the old one.
            if volume.is_some_and(|value| value["materialized"] == false) {
                db.remove("node-volumes", &key)?;
            }
            if entry.attempt_node.as_ref() == Some(&node) {
                if entry.attempt.is_some() || entry.process.is_some() {
                    continue;
                }
                entry.attempt_node = None;
            }
            entry.nodes.retain(|target| target != &node);
        }
        db.put("environment-retirements", &serde_json::to_value(entry)?)?;
    }
    Ok(())
}

type RunMap = HashMap<String, String>;

const EXECUTION_MARKERS: [&str; 4] = [
    "turn-returned:",
    "turn-settled:",
    "turn-speed:",
    "environment-control-failure:",
];

fn add_targets(entry: &mut Retirement, targets: &[String]) {
    for node in targets {
        if !entry.nodes.contains(node) {
            entry.nodes.push(node.clone());
        }
    }
}

/// v45 dropped the runs table, but the expiration boundary still names its
/// retirement. Never infer ownership from a node or a timestamp.
pub(crate) fn repair(db: &Db<'_>) -> Result<()> {
    normalize_retirement_causes(db)?;

    // If the pointer has been superseded, keep the old ID for physical
    // cleanup only. Never create an execution or guess another chat.
    let mut query = db.0.prepare(
        "WITH pointers AS MATERIALIZED (
             SELECT chat_id, json_extract(boundary,'$.environmentRetirementId') AS retirement_id
             FROM conversation_executions
         )
         SELECT json_extract(r.data,'$.runId') AS old,
                CASE WHEN count(DISTINCT e.chat_id)=1 THEN max(e.chat_id)
                     ELSE json_extract(r.data,'$.runId') END
         FROM records r LEFT JOIN pointers e ON r.id=e.retirement_id
         WHERE r.kind='environment-retirements'
           AND json_type(r.data,'$.runId')='text'
           AND NOT EXISTS (SELECT 1 FROM conversation_executions live
                           WHERE live.chat_id=json_extract(r.data,'$.runId'))
         GROUP BY old",
    )?;
    let mut mappings = query
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<RunMap>>()?;

    // A previous retirement can have completed while an interrupted
    // whole-disk purge still blocks the node. Its receipt independently
    // identifies the old disk, even after the execution has disappeared.
    for release in db.list("native-capacity-purge-releases")? {
        let Some(old) = release["runId"].as_str() else {
            continue;
        };
        if mappings.contains_key(old) || db.has_run(old)? {
            continue;
        }
        let orphan = Retirement {
            id: id(),
            run_id: old.to_owned(),
            expired_at: now(),
            ..Default::default()
        };
        db.put("environment-retirements", &serde_json::to_value(orphan)?)?;
        mappings.insert(old.to_owned(), old.to_owned());
    }

    // A fully expired environment left no retirement pointer. These keys
    // independently identify their chat, but cannot identify a physical disk.
    db.0.execute(
        "UPDATE kv SET data=json_set(data,'$.runId',e.chat_id)
         FROM conversation_executions e
         WHERE kv.key IN ('wait-takeover:' || e.chat_id, 'chat-title-pending:' || e.chat_id)
           AND json_type(kv.data,'$.runId')='text'
           AND NOT EXISTS (SELECT 1 FROM conversation_executions live
                           WHERE live.chat_id=json_extract(kv.data,'$.runId'))",
        [],
    )?;

    repair_targets(db, &mappings)?;
    rekey(db, &mappings)
}

/// v45 could enqueue a second foreground deletion for a volume already
/// covered by an outstanding retirement. Keep the original receipt and its
/// policy. Only the original can detach a namespace it still owns.
fn repair_targets(db: &Db<'_>, mappings: &RunMap) -> Result<()> {
    let mut groups: HashMap<String, Vec<(bool, Retirement)>> = HashMap::new();
    for mut raw in db.list("environment-retirements")? {
        let Some(old) = raw["runId"]
            .as_str()
            .filter(|id| mappings.contains_key(*id))
        else {
            continue;
        };
        let group = groups.entry(old.to_owned()).or_default();
        let shipped = raw.get("fenced").is_none() || raw.get("local").is_none();
        if shipped {
            fill_missing_flags(&mut raw);
        }
        let mut entry: Retirement = serde_json::from_value(raw)?;
        if shipped && synthetic_local_target(db, &entry, &mappings[&entry.run_id])? {
            entry.attempt_node = None;
            entry
                .nodes
                .retain(|node| node != crate::nodes::LOCAL_NODE_ID);
        }
        group.push((shipped, entry));
    }
    for (old, mut group) in groups {
        let purge = crate::nodes::capacity_release::pending_purge_nodes(db, &old)?;
        let mut covered = std::collections::HashSet::new();
        // Earlier retirements retain priority for their own disks. Of these,
        // at most one still owns the undetached manager directory.
        group.sort_by_key(|(shipped, entry)| (*shipped, !entry.local));
        let mut owner: Option<Retirement> = None;
        let mut detached = None;
        for (shipped, mut entry) in group {
            // Only the unprocessed migration row can relinquish a target.
            // Two genuine retries can each have an outstanding deletion fence.
            if shipped {
                entry.nodes.retain(|node| !covered.contains(node));
            }
            covered.extend(entry.nodes.iter().cloned());
            if shipped && let Some(previous) = &mut owner {
                add_targets(previous, &entry.nodes);
                db.0.execute(
                    "UPDATE conversation_executions SET boundary=json_set(boundary,
                     '$.environmentRetirementId',?3)
                     WHERE chat_id=?1 AND json_extract(boundary,'$.environmentRetirementId')=?2",
                    params![mappings[&old], entry.id, previous.id],
                )?;
                db.remove("environment-retirements", &entry.id)?;
            } else if !entry.local && owner.is_none() {
                owner = Some(entry);
            } else {
                detached = Some(entry.id.clone());
                db.put("environment-retirements", &serde_json::to_value(entry)?)?;
            }
        }
        let missing: Vec<_> = purge
            .into_iter()
            .filter(|node| !covered.contains(node))
            .collect();
        // A detached receipt can still own purge-only disks.
        if owner.is_none()
            && !missing.is_empty()
            && let Some(id) = detached
        {
            owner = db.get_as("environment-retirements", &id)?;
        }
        if let Some(mut entry) = owner {
            add_targets(&mut entry, &missing);
            db.put("environment-retirements", &serde_json::to_value(entry)?)?;
        }
    }
    Ok(())
}

// The shipped writer inferred a local disk solely from an isolated
// preparation. Only discard that fallback when there is no controller,
// placement, volume or deletion evidence on the local node. A remote
// reservation is independent. Purge targets are added separately.
fn synthetic_local_target(db: &Db<'_>, entry: &Retirement, chat: &str) -> Result<bool> {
    let local = crate::nodes::LOCAL_NODE_ID;
    if !entry.isolated
        || entry.attempt_node.as_deref() != Some(local)
        || entry.attempt.is_some()
        || entry
            .attempts
            .iter()
            .any(|attempt| attempt.node_id == local)
        || entry.process.is_some()
    {
        return Ok(false);
    }
    let placed =
        db.0.prepare_cached(
            "SELECT 1 FROM placements p JOIN attempts a ON a.id=p.id
         WHERE p.node_id=?1 AND p.chat_id IN (?2,?3)
           AND p.id IN (SELECT value FROM json_each(?4))
           AND (a.disk_materialized OR a.lease_required)",
        )?
        .exists(params![
            local,
            entry.run_id,
            chat,
            serde_json::to_string(&entry.manager_plans)?
        ])?;
    Ok(!placed && !local_disk_evidence(db, &entry.run_id)?)
}

fn local_disk_evidence(db: &Db<'_>, old: &str) -> Result<bool> {
    let mut query = db.0.prepare_cached(
        "SELECT 1 FROM nodes WHERE id=?1
             AND (EXISTS (SELECT 1 FROM json_each(retained_runs) WHERE value=?2)
               OR EXISTS (SELECT 1 FROM json_each(disk_capacity,'$.retainedBytes') WHERE key=?2))
         UNION ALL SELECT 1 FROM records WHERE kind='node-volumes'
             AND json_extract(data,'$.runId')=?2 AND json_extract(data,'$.nodeId')=?1
             AND (json_extract(data,'$.materialized') OR json_extract(data,'$.stagingCleanup'))
         UNION ALL SELECT 1 FROM records WHERE kind='native-capacity-disk-deletions'
             AND id GLOB 'native-capacity-disk-deletions:' || ?1 || ':' || ?2 || ':*'",
    )?;
    Ok(query.exists(params![crate::nodes::LOCAL_NODE_ID, old])?)
}

fn fill_missing_flags(data: &mut Value) {
    for field in ["fenced", "local"] {
        if data.get(field).is_none() {
            data[field] = json!(false);
        }
    }
}

// These requests already have chat-scoped keys. The embedded run still
// has to match the execution that survives the v44 upgrade.
fn rekey_chat_requests(db: &Db<'_>, old: &str, chat: &str) -> Result<()> {
    db.0.execute(
        "UPDATE kv SET data=json_set(data,'$.runId',?2)
         WHERE key IN ('wait-takeover:' || ?2, 'chat-title-pending:' || ?2)
           AND json_extract(data,'$.runId')=?1",
        params![old, chat],
    )?;
    Ok(())
}

fn rekey(db: &Db<'_>, mappings: &RunMap) -> Result<()> {
    for (old, chat) in mappings {
        if old == chat {
            continue;
        }
        for prefix in EXECUTION_MARKERS {
            db.0.execute(
                "UPDATE OR IGNORE kv SET key=?2 WHERE key=?1",
                params![format!("{prefix}{old}"), format!("{prefix}{chat}")],
            )?;
            db.delete(&format!("{prefix}{old}"))?;
        }
        let prefix = format!("node-alert-last:{old}:");
        db.0.execute(
            "UPDATE OR IGNORE kv SET key=?3 || substr(key,length(?1)+1) WHERE key>=?1 AND key<?2",
            params![
                prefix,
                format!("{prefix}\u{10ffff}"),
                format!("node-alert-last:{chat}:")
            ],
        )?;
        db.0.execute(
            "DELETE FROM kv WHERE key>=?1 AND key<?2",
            params![prefix, format!("{prefix}\u{10ffff}")],
        )?;
    }

    // Disk releases are keyed only by node. A pending native start is computed
    // from attempts, whose IDs (including ownedBytes keys) do not change.
    let mut query = db.0.prepare(
        "SELECT id,kind,data FROM records WHERE kind IN (
             'environment-retirements','node-volumes','node-alerts',
             'native-capacity-reclaims','native-capacity-purge-releases','native-capacity-disk-deletions',
             'native-capacity-samples','native-capacity-retirement-baselines',
             'native-headroom-measurements','native-capacity-measurements')",
    )?;
    let records = query
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    for (key, kind, raw) in records {
        let mut data: Value = serde_json::from_str(&raw)?;
        let original = data.clone();
        let mut new_key = key.clone();
        match kind.as_str() {
            "environment-retirements" => {
                if let Some(chat) = data["runId"].as_str().and_then(|run| mappings.get(run)) {
                    data["legacyRunId"] = data["runId"].take();
                    data["runId"] = json!(chat);
                }
                fill_missing_flags(&mut data);
            }
            "native-capacity-reclaims" => {
                for field in ["victim", "requestingRun"] {
                    if let Some(chat) = data[field].as_str().and_then(|run| mappings.get(run)) {
                        data[field] = json!(chat);
                    }
                }
            }
            "native-capacity-disk-deletions" => {
                if let Some((head, tail)) = key.rsplit_once(':')
                    && let Some((prefix, old)) = head.rsplit_once(':')
                    && let Some(chat) = mappings.get(old)
                {
                    new_key = format!("{prefix}:{chat}:{tail}");
                }
            }
            "native-capacity-samples" => {
                invalidate_retained(&mut data, mappings);
            }
            "native-capacity-retirement-baselines" => {
                for field in ["diskCapacity", "details"] {
                    if let Some(sample) = data.get_mut(field) {
                        invalidate_retained(sample, mappings);
                    }
                }
            }
            "native-headroom-measurements" => invalidate_targets(&mut data, mappings),
            "native-capacity-measurements" => {
                if let Some(requests) = data["requests"].as_object_mut() {
                    requests.retain(|_, request| {
                        invalidate_targets(request, mappings);
                        !request["runId"]
                            .as_str()
                            .is_some_and(|id| mappings.contains_key(id))
                    });
                }
            }
            _ => {
                if let Some(chat) = data["runId"].as_str().and_then(|run| mappings.get(run)) {
                    if kind == "node-volumes" {
                        data["legacyRunId"] = data["runId"].take();
                    }
                    data["runId"] = json!(chat);
                    if let Some(node) = data["nodeId"].as_str() {
                        match kind.as_str() {
                            "node-volumes" => new_key = format!("{chat}:{node}"),
                            "native-capacity-purge-releases" => {
                                new_key = format!("{kind}:{chat}:{node}");
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        if new_key != key {
            data["id"] = json!(new_key);
        }
        if data != original {
            // Several historical runs can share a conversation. Keep a current
            // record on collision. Each physical disk has its own retirement.
            if new_key != key && db.get(&kind, &new_key)?.is_some() {
                db.remove(&kind, &key)?;
            } else {
                db.0.execute(
                    "UPDATE records SET id=?2,data=?3 WHERE id=?1",
                    params![key, new_key, data.to_string()],
                )?;
            }
        }
    }

    let samples =
        db.0.prepare(
            "SELECT id,disk_capacity,retained_runs FROM nodes
                      WHERE disk_capacity IS NOT NULL OR retained_runs IS NOT NULL",
        )?
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (node, raw, retained) in samples {
        if let Some(retained) = retained {
            let mut ids: Vec<String> = serde_json::from_str(&retained)?;
            let previous = ids.len();
            ids.retain(|id| !mappings.contains_key(id));
            if ids.len() != previous {
                db.0.execute(
                    "UPDATE nodes SET retained_runs=?2 WHERE id=?1",
                    params![node, serde_json::to_string(&ids)?],
                )?;
            }
        }
        if let Some(raw) = raw {
            let mut sample = serde_json::from_str(&raw)?;
            if !invalidate_retained(&mut sample, mappings) {
                continue;
            }
            db.0.execute(
                "UPDATE nodes SET disk_capacity=?2 WHERE id=?1",
                params![node, sample.to_string()],
            )?;
        }
    }
    Ok(())
}

// The old physical disk cannot supply reusable bytes to a fresh environment.
// Drop just its credits and scan hints, retaining total usage and attempt IDs.
fn invalidate_retained(sample: &mut Value, mappings: &RunMap) -> bool {
    let mut changed = false;
    for field in [
        "retainedBytes",
        "retainedQuota",
        "reclaimable",
        "measurementEstimates",
    ] {
        if let Some(entries) = sample.get_mut(field).and_then(Value::as_object_mut) {
            let count = entries.len();
            entries.retain(|run, _| !mappings.contains_key(run));
            changed |= entries.len() != count;
        }
    }
    changed
}

fn invalidate_targets(record: &mut Value, mappings: &RunMap) {
    if let Some(runs) = record.get_mut("runs").and_then(Value::as_array_mut) {
        runs.retain(|run| !run.as_str().is_some_and(|id| mappings.contains_key(id)));
    }
}

#[cfg(test)]
mod tests;
