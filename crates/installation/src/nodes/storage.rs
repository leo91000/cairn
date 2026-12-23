//! Observe local environment usage without scheduling disk publications.
use crate::{
    error::{Error, Result},
    service::Service,
    storage::status::{Availability, DiskStatus, StorageMode},
    store::Db,
    validation::text,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{future::Future, sync::Arc, time::Duration};

async fn controller(s: &Service, run: &str, operation: &str, value: &Value) -> Result<Value> {
    let base = super::transport::url(s, run).await?;
    let response = s
        .http
        .post(format!("{base}/disks/{run}/{operation}"))
        .bearer_auth(super::runner_secret(s).await?)
        .json(value)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| Error::unavailable("Node storage request interrupted."))?;
    if !response.status().is_success() {
        return Err(Error::new(
            response.status().as_u16(),
            "Node could not complete the storage operation; local work is retained.",
        ));
    }
    response.json().await.map_err(Error::internal)
}

fn record_volume(
    db: &Db<'_>,
    run: &str,
    node: &str,
    mode: StorageMode,
    local_bytes: u64,
    image_bytes: Option<u64>,
) -> Result<()> {
    let Some(mut volume) = db.get("node-volumes", &format!("{run}:{node}"))? else {
        return Ok(());
    };
    volume["storageMode"] = mode.as_str().into();
    volume["diskMiB"] = local_bytes.div_ceil(1_048_576).into();
    if mode == StorageMode::VmImage {
        // Usage rounds up, but a credit can only count whole allocated MiB.
        // Admission can also replace diskMiB with a provisional floor.
        volume["measuredDiskMiB"] = image_bytes
            .map(|bytes| bytes.min(local_bytes) / 1_048_576)
            .into();
    }
    db.put("node-volumes", &volume)?;
    Ok(())
}

pub async fn monitor(s: Arc<Service>) {
    loop {
        tokio::select! {
            () = s.shutdown.cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(5)) => {}
        }
        let Ok(runs) = s.store.read(monitored_runs).await else {
            continue;
        };
        futures_util::stream::iter(runs.iter().filter(|run| {
            serde_json::from_value::<StorageMode>(run["storage"]["mode"].clone()).is_ok()
        }))
        .for_each_concurrent(4, |run| async {
            // One slow/offline conversation must not serialize every receipt.
            let _ = refresh(&s, run).await;
        })
        .await;
    }
}

/// Observe running environments and retained VMs.
fn monitored_runs(db: &mut Db<'_>) -> Result<Vec<Value>> {
    let mut runs = db.active()?;
    let mut seen: std::collections::HashSet<String> = runs
        .iter()
        .map(|run| text(run, "chatId").to_owned())
        .collect();
    for node in db.nodes_boundary()? {
        if node["revoked"] == true {
            continue;
        }
        for id in node["retainedRuns"]
            .as_array()
            .into_iter()
            .flatten()
            .take(2)
            .filter_map(Value::as_str)
        {
            if seen.contains(id) {
                continue;
            }
            if let Some(run) = db.run(id)?
                && super::owner_node(&run) == text(&node, "id")
            {
                seen.insert(id.to_owned());
                runs.push(run);
            }
        }
    }
    Ok(runs)
}

/// Records local storage usage.
pub async fn refresh(s: &Service, run: &Value) -> Result<()> {
    let id = text(run, "chatId");
    let request = json!({});
    let status = controller(s, id, "storage-status", &request);
    refresh_with_status(s, run, status).await
}

pub(super) async fn refresh_with_status(
    s: &Service,
    run: &Value,
    status: impl Future<Output = Result<Value>>,
) -> Result<()> {
    let id = text(run, "chatId");
    let _refresh = s.node_storage_operation.storage_refresh(id).await;
    let response = status.await?;
    let (id, node) = (id.to_owned(), super::owner_node(run).to_owned());
    if let Some(bytes) = response["pendingVmBytes"].as_u64() {
        // Keep the placement measurement separate from public image availability.
        return s
            .store
            .transaction(move |db| {
                if let Some(current) = db.run(&id)?
                    && super::owner_node(&current) == node
                    && current["storage"]["mode"] == StorageMode::VmImage.as_str()
                    && current["environmentExpired"] != true
                {
                    record_volume(db, &id, &node, StorageMode::VmImage, bytes, Some(bytes))?;
                }
                Ok(())
            })
            .await;
    }
    let image_bytes = response["imageBytes"].as_u64();
    let status: DiskStatus = serde_json::from_value(response)
        .map_err(|_| Error::unavailable("Node reported an unsupported storage status."))?;
    let observed_at = crate::config::now();
    s.store
        .transaction(move |db| match &status.availability {
            Availability::Available { local_bytes, .. } => {
                record_status(db, &id, &node, &status, *local_bytes, image_bytes)
            }
            Availability::Unavailable { .. } => {
                record_missing_native_directory(db, &id, &node, &status, observed_at)
            }
        })
        .await
}

/// Record that the node could not inspect its directory without replacing its last known metrics.
fn record_missing_native_directory(
    db: &Db<'_>,
    id: &str,
    node: &str,
    status: &DiskStatus,
    observed_at: i64,
) -> Result<()> {
    let Some(current) = db.run(id)? else {
        return Ok(());
    };
    if super::owner_node(&current) != node {
        return Ok(());
    }

    let storage = storage_with_missing_native_directory(&current["storage"], status, observed_at);
    db.update_run_boundary(id, &json!({ "storage": storage }))?;
    Ok(())
}

fn storage_with_missing_native_directory(
    current: &Value,
    status: &DiskStatus,
    observed_at: i64,
) -> Value {
    let Availability::Unavailable { reason } = status.availability else {
        return current.clone();
    };
    let mut storage = current.as_object().cloned().unwrap_or_default();
    storage.insert("mode".into(), status.mode.as_str().into());
    storage.insert("availability".into(), "unavailable".into());
    storage.insert("availabilityReason".into(), json!(reason));
    storage.insert("metricsAvailability".into(), "stale".into());
    storage.insert("availabilityObservedAt".into(), observed_at.into());
    Value::Object(storage)
}

fn record_status(
    db: &Db<'_>,
    id: &str,
    node: &str,
    status: &DiskStatus,
    local_bytes: u64,
    image_bytes: Option<u64>,
) -> Result<()> {
    let Some(current) = db.run(id)? else {
        return Ok(());
    };
    if super::owner_node(&current) != node {
        return Ok(());
    }

    // The run API exposes the disk format and both usage fields. Local files
    // are always present on the node, so the two measurements are equal.
    let mut storage = serde_json::to_value(status)?;
    storage["storage"] = match status.mode {
        StorageMode::Native => crate::native::directory::STORAGE,
        StorageMode::VmImage => crate::storage::image::FORMAT,
    }
    .into();
    storage["activeLocalBytes"] = local_bytes.into();
    let thawed = current["storage"]["paused"] == true && storage["paused"] == false;
    db.update_run_boundary(id, &json!({ "storage": storage }))?;
    if thawed {
        crate::chats::wait_activity::release_suspension(db, id)?;
    }
    record_volume(db, id, node, status.mode, local_bytes, image_bytes)?;
    Ok(())
}

#[cfg(test)]
#[path = "storage/tests.rs"]
mod tests;
