//! A client observes a fixed batch. Only the durable retirement queue owns deletion.
use super::{Db, Error, Result, Service, Value, json, now, stale_disks, text};
use crate::{authorization::Authorization, environment_expiration as expiration};
use cairn_contracts::{DeleteStaleDisksInput, GetStaleDiskCleanupInput, StaleDiskCleanup};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const HISTORY_MS: i64 = 7 * crate::conversation_lifecycle::DAY;

#[derive(Serialize, Deserialize)]
struct Batch {
    node: String,
    claims: Vec<(String, u64)>,
    skipped: u32,
}

fn key(operation: Uuid) -> String {
    format!("stale-disk-cleanup:{operation}")
}

fn receipt(id: &str, node: &str) -> String {
    format!("stale-disk-receipt:{id}:{node}")
}

/// Keep evidence independent of the volume row, which can be replaced after deletion.
pub(crate) fn acknowledged(db: &Db<'_>, id: &str, node: &str) -> Result<()> {
    db.set_as(&receipt(id, node), &true, Some(now() + HISTORY_MS))
}

fn progress(db: &Db<'_>, operation: Uuid, batch: &Batch) -> Result<Value> {
    let mut result = StaleDiskCleanup {
        operation_id: operation,
        total: batch.claims.len() as u32 + batch.skipped,
        pending: 0,
        retrying: 0,
        failed: batch.skipped,
        freed: 0,
        freed_mi_b: 0,
    };
    for (id, size) in &batch.claims {
        if db.kv(&receipt(id, &batch.node))?.is_some() {
            result.freed += 1;
            result.freed_mi_b += size;
        } else if let Some(entry) = expiration::pending_disk(db, id, &batch.node)? {
            if entry.error.is_some() {
                result.retrying += 1;
            } else {
                result.pending += 1;
            }
        } else {
            // Revocation and superseding purges can forget a reference without
            // an acknowledgement for this exact deletion.
            result.failed += 1;
        }
    }
    Ok(serde_json::to_value(result)?)
}

pub(crate) async fn start(
    s: &Service,
    input: DeleteStaleDisksInput,
    authorize: Authorization,
) -> Result<Value> {
    let node = input.node_id.to_string();
    let operation = input.operation_id.unwrap_or_else(Uuid::new_v4);
    authorize.recheck().await?;
    let result = s
        .store
        .transaction(move |db| {
            authorize.authorize(db)?;
            crate::error::required(db.node(&node)?, "Node not found.")?;
            let key = key(operation);
            if let Some(batch) = db.kv_as::<Batch>(&key)? {
                if batch.node != node {
                    return Err(Error::conflict("Cleanup ID already used on another node."));
                }
                return progress(db, operation, &batch);
            }

            let volumes = db
                .list("node-volumes")?
                .into_iter()
                .filter(|v| v["nodeId"] == node)
                .collect::<Vec<_>>();
            let mut batch = Batch {
                node,
                claims: Vec::new(),
                skipped: 0,
            };
            for disk in stale_disks(db, &volumes, &db.attempts()?)? {
                let run = text(&disk.volume, "runId");
                if let Some(id) = expiration::queue_stale_disk(db, run, &batch.node)? {
                    batch.claims.push((id, disk.mi_b));
                } else {
                    batch.skipped += 1;
                }
            }
            db.set_as(&key, &batch, Some(now() + HISTORY_MS))?;
            db.audit(
                "node.stale-disks.queued",
                &json!({
                    "nodeId": batch.node,
                    "operationId": operation,
                    "queued": batch.claims.len(),
                    "skipped": batch.skipped,
                }),
            )?;
            progress(db, operation, &batch)
        })
        .await?;
    s.worker.notify_retirement();
    Ok(result)
}

pub(crate) async fn status(
    s: &Service,
    input: GetStaleDiskCleanupInput,
    authorize: Authorization,
) -> Result<Value> {
    authorize.recheck().await?;
    s.store
        .read_snapshot(move |db| {
            authorize.authorize(db)?;
            let batch = crate::error::required(
                db.kv_as::<Batch>(&key(input.operation_id))?
                    .filter(|b| b.node == input.node_id.to_string()),
                "Cleanup not found or expired.",
            )?;
            progress(db, input.operation_id, &batch)
        })
        .await
}

/// Older apps submit an empty body and only understand a bounded summary.
pub(super) async fn legacy(s: &Service, node: &str, result: Value) -> Result<Value> {
    let mut summary: StaleDiskCleanup = serde_json::from_value(result)?;
    if summary.pending > 0 {
        let (done, finished) = tokio::sync::oneshot::channel();
        let service = s.clone();
        s.worker.spawn_recovery(async move {
            if let Err(error) = service.cleanup_retired_environments().await {
                tracing::warn!(%error, "stale disk cleanup will retry");
            }
            let _ = done.send(());
        });
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), finished).await;
        let input = GetStaleDiskCleanupInput {
            node_id: super::decode(json!(node))?,
            operation_id: summary.operation_id,
        };
        summary = serde_json::from_value(status(s, input, Authorization::default()).await?)?;
    }
    Ok(json!({
        "freedMiB": summary.freed_mi_b,
        "failed": summary.failed + summary.retrying + summary.pending,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        attempt_fixture::DbAttemptFixture,
        config::id,
        node_fixture::DbNodeFixture,
        nodes::capacity_release::{ScheduledRetirement, scheduled_retirement},
    };

    #[tokio::test]
    async fn manual_cleanup_keeps_fallback_available_and_reports_a_deferred_start() {
        let root = tempfile::tempdir().unwrap();
        let s = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let node = Uuid::new_v4();
        let old = id();
        s.store
            .transaction(move |db| {
                db.put_node_fixture(&json!({
                    "id": node, "lastSeen": now(), "capabilities": { "backend": "native" },
                }))?;
                db.put_attempt_fixture(&json!({
                    "id": id(), "runId": id(), "nodeId": node, "released": false,
                }))?;
                db.put(
                    "node-volumes",
                    &json!({
                        "id": format!("{old}:{node}"), "nodeId": node, "runId": old,
                        "materialized": true, "diskMiB": 256,
                    }),
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let operation = Uuid::new_v4();
        let input = DeleteStaleDisksInput {
            node_id: cairn_contracts::NodeId(node),
            operation_id: Some(operation),
            confirm: true,
        };
        let batch = start(&s, input.clone(), Authorization::default())
            .await
            .unwrap();
        assert_eq!(batch["pending"], 1);
        assert_eq!(
            s.store
                .read(move |db| scheduled_retirement(db, &node.to_string()))
                .await
                .unwrap(),
            ScheduledRetirement::Background,
        );

        s.retire_environments().await.unwrap();
        let deferred = start(&s, input, Authorization::default()).await.unwrap();
        assert_eq!(deferred["pending"], 0);
        assert_eq!(deferred["retrying"], 1);
        assert_eq!(deferred["freedMiB"], 0);
        assert_eq!(s.store.list("node-volumes").await.unwrap().len(), 1);
        let claims = s.store.list("environment-retirements").await.unwrap();
        assert_eq!(claims.len(), 1);
        assert!(
            claims[0]["error"]
                .as_str()
                .unwrap()
                .contains("native execution to start")
        );
    }
}
