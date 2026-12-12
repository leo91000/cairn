//! Pre-schema v44 -> v45 migration step:
//! 1. Enqueue physical environment retirements for pre-v45 runs whose UUID
//!    differs from their conversation ID, and mark their conversations expired
//!    so no legacy environment key is kept in the v45 schema.
//! 2. Rewrite stored `/api/runs/{run_id}/artifacts/` URLs in retained events,
//!    timeline cards and messages to `/api/chats/{chat_id}/artifacts/`.
//! 3. Rekey `turn-returned:{run_id}` and `turn-settled:{run_id}` KV entries to
//!    `chat_id`.
use crate::{
    config::{id, now},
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

pub(crate) fn prepare(db: &Db<'_>) -> Result<()> {
    let all_runs: Vec<(String, String)> =
        db.0.prepare("SELECT id, chat_id FROM runs")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
    if all_runs.is_empty() {
        return Ok(());
    }

    // Rewrite stored artifact URLs in events, timeline cards and messages for every run.
    for (run_id, chat_id) in &all_runs {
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

    let mappings: Vec<(String, String)> = all_runs
        .into_iter()
        .filter(|(run_id, chat_id)| run_id != chat_id)
        .collect();
    if mappings.is_empty() {
        return Ok(());
    }

    let expired_at = now();
    let all_volumes: Vec<Value> = db.list("node-volumes")?;
    let mut volumes_by_run: HashMap<String, Vec<String>> = HashMap::new();
    for volume in &all_volumes {
        if let (Some(run_id), Some(node_id)) = (volume["runId"].as_str(), volume["nodeId"].as_str())
            && (volume["materialized"] == true || volume["stagingCleanup"] == true)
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
                unreleased.push(json!({ "id": attempt_id, "nodeId": node_id }));
            }
        }

        let isolated = boundary["isolated"] == true || checkpoint["prepared"]["isolated"] == true;
        let checkpoint_node = checkpoint["nodeId"].as_str().map(str::to_owned);
        let attempt_node = checkpoint_node
            .clone()
            .or_else(|| placement_node_id.clone())
            .or_else(|| isolated.then(|| crate::nodes::LOCAL_NODE_ID.to_owned()));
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

        let already_expired = boundary["environmentExpired"] == true
            && nodes.is_empty()
            && workspace.is_none()
            && unreleased.is_empty();

        if !already_expired {
            let retirement_id = id();
            let workspaces: Vec<Value> = boundary["workspaces"]
                .as_array()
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
            let retirement = json!({
                "id": retirement_id,
                "runId": run_id,
                "cause": EnvironmentExpirationCause::Inactivity,
                "expiredAt": expired_at,
                "nodes": nodes,
                "attempt": checkpoint["runnerId"].as_str(),
                "attemptNode": attempt_node,
                "attempts": unreleased,
                "managerPlans": manager_plans,
                "process": checkpoint.get("process").cloned().unwrap_or(Value::Null),
                "isolated": isolated,
                "accountId": account_id,
                "workspaces": workspaces,
                "projects": projects,
            });
            db.put("environment-retirements", &retirement)?;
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

        // Rekey KV markers owned by this run.
        for prefix in ["turn-returned:", "turn-settled:"] {
            let old_key = format!("{prefix}{run_id}");
            let new_key = format!("{prefix}{chat_id}");
            if let Some((data, expires)) =
                db.0.prepare_cached("SELECT data, expires FROM kv WHERE key = ?")?
                    .query_row([&old_key], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?))
                    })
                    .optional()?
            {
                db.0.execute(
                    "INSERT INTO kv(key, data, expires) VALUES(?1, ?2, ?3)
                     ON CONFLICT(key) DO UPDATE SET data = excluded.data, expires = excluded.expires",
                    params![new_key, data, expires],
                )?;
                db.0.execute("DELETE FROM kv WHERE key = ?", [&old_key])?;
            }
        }
    }

    Ok(())
}
