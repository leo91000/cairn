//! Complete current node setup for neighboring domain tests, without records writes.
#![allow(dead_code)]

use std::sync::Arc;

use cairn_contracts::ExecutionNode;
use cairn_installation::{
    config::{id, now},
    error::Result,
    service::Service,
    store::{Db, Store},
};
use serde_json::{Value, json};

pub fn node(mut value: Value) -> Result<ExecutionNode> {
    let mut complete = json!({
        "id": id(), "name":"Fixture node", "revision": id(), "createdAt":now(),
        "capabilities":{"os":"linux","arch":"x86_64","backend":"firecracker","kvm":true,"cpu":8,"memoryMiB":16384,"diskMiB":102400,"diskTotalMiB":102400},
        "storage":cairn_contracts::NodeStoragePolicy::default(), "staleDisks":cairn_contracts::StaleDisks::default(),
        "limits":{"cpu":4,"memoryMiB":8192,"diskMiB":81920}
    });
    for field in ["capabilities", "limits", "storage", "staleDisks"] {
        if let Some(patch) = value.get_mut(field) {
            let mut defaults = complete[field].clone();
            cairn_installation::store::merge(&mut defaults, patch);
            *patch = defaults;
        }
    }
    cairn_installation::store::merge(&mut complete, &value);
    if let Some(object) = complete.as_object_mut() {
        object.remove("exclusiveAgents");
        object.remove("releasedPlacements");
        object.remove("sharedResources");
    }
    serde_json::from_value(complete)
        .map_err(|e| cairn_installation::error::Error::bad(format!("Invalid node fixture: {e}")))
}

pub trait StoreNodeFixture {
    fn put_node_fixture(&self, value: Value) -> impl std::future::Future<Output = Result<Value>>;
}

impl StoreNodeFixture for Store {
    async fn put_node_fixture(&self, value: Value) -> Result<Value> {
        self.transaction(move |db| db.put_node_fixture(&value))
            .await
    }
}

pub trait DbNodeFixture {
    fn put_node_fixture(&self, value: &Value) -> Result<Value>;
}

impl DbNodeFixture for Db<'_> {
    fn put_node_fixture(&self, value: &Value) -> Result<Value> {
        let mut node = node(value.clone())?;
        if node.capabilities.backend == cairn_contracts::NodeBackend::Native
            && node.execution_ready
            && (value.get("diskCapacity").is_none() || node.disk_capacity.is_some())
        {
            let used = node.usage.as_ref().map_or(0, |usage| {
                usage
                    .disk_bytes
                    .unwrap_or_else(|| usage.disk_mi_b.saturating_mul(1_048_576))
            });
            let sample =
                node.disk_capacity
                    .get_or_insert_with(|| cairn_contracts::NodeDiskObservation {
                        captured_at: now(),
                        used_bytes: used,
                        free_bytes: node.capabilities.disk_mi_b.saturating_mul(1_048_576),
                        owned_bytes: std::collections::BTreeMap::new(),
                        retained_bytes: std::collections::BTreeMap::new(),
                        requests: Vec::new(),
                    });
            let key = format!("native-capacity-samples:{}", node.id);
            if self
                .get("native-capacity-samples", &key)?
                .is_none_or(|details| details["capturedAt"] != sample.captured_at)
            {
                self.put(
                    "native-capacity-samples",
                    &json!({
                        "id": key,
                        "capturedAt": sample.captured_at,
                        "stamp": { "bootId": node.id, "bootMs": 1 },
                        "reclaimable": {},
                        "measuringReclaimable": false,
                        "canMeasureReclaimable": false,
                        "reflinkPool": false,
                        "preparationBytes": {},
                    }),
                )?;
            }
        }
        Ok(serde_json::to_value(self.save_node(&node)?)?)
    }
}

pub async fn configuration(s: &Service, path: &str, mut body: Value) -> Result<Value> {
    let parts: Vec<_> = path.trim_start_matches("/api/").split('/').collect();
    if parts.len() == 3
        && parts[0] == "nodes"
        && parts[1] == "placement"
        && body.get("selection").is_none()
    {
        return Ok(json!({"selection":body}));
    }
    if parts.len() == 2
        && parts[0] == "nodes"
        && body.is_object()
        && body.get("revision").is_none()
        && let Some(current) = s.store.node(parts[1]).await?
    {
        body["revision"] = current.revision.into();
    }
    Ok(body)
}

/// Expand concise owner requests to the node and agent command formats.
pub async fn owner_request_body(
    service: &Arc<Service>,
    method: &str,
    path: &str,
    mut body: Value,
) -> Result<Value> {
    if method == "PUT" {
        body = configuration(service, path, body).await?;
    }

    if matches!(method, "POST" | "PUT")
        && (path == "/api/agents" || path.starts_with("/api/agents/"))
        && body.get("settings").is_none()
    {
        let existing = (method == "PUT").then(|| path.trim_start_matches("/api/agents/"));
        return super::agent_fixture::agent_command(service, body, existing).await;
    }
    Ok(body)
}
