//! Trusted node identities. Enrollment and revocation are serialized with heartbeats.
pub mod alerts;
pub mod attempts;
pub(crate) mod capacity_release;
pub(crate) mod cleanup;
pub mod connector;
pub mod coordination;
pub(crate) mod disk_capacity;
pub mod exclusive;
pub mod exclusive_state;
pub mod executor;
pub mod files;
mod host;
pub mod inventory;
pub mod maintenance;
pub(crate) mod move_operations;
pub mod moves;
pub mod native_mode;
pub mod placement;
pub mod relay;
mod route;
pub mod run_placement;
pub(crate) mod settings;
pub mod storage;
pub mod transport;
pub mod workspace;

#[cfg(test)]
mod heartbeat_tests;
#[cfg(all(test, target_os = "linux"))]
mod plan_measurements;
#[cfg(all(test, target_os = "linux"))]
mod plan_tests;

use crate::{
    auth::{digest, token},
    config::{id, now},
    error::{Error, Result},
    http::{App, Input},
    native::{policy as native_policy, releases},
    service::Service,
    storage::policy::Policy,
    store::Db,
    validation::text,
};
use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderMap, Method},
};
use cairn_contracts::{
    CreateNodeEnrollmentInput, ExecutionNode, NodeAgent, NodeBackend, NodeConfiguration,
    NodeEnrollment, NodeId, NodeOs, NodeStatus, StaleDisks,
};
pub use cairn_contracts::{NodeCapabilities as Capabilities, NodeResources as Resources};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

pub const LOCAL_NODE_ID: &str = "00000000-0000-4000-8000-000000000002";
const HEARTBEAT_TIMEOUT_MS: i64 = 60_000;
const HEARTBEAT_INTERVAL_MS: i64 = 10_000;
const ENROLLMENT_TTL_MS: i64 = 600_000;

pub(crate) const EXECUTION_RELAY_HEAD_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(30);

/// Covers the native relay exchange and its durable receipt beyond the head timeout.
pub(crate) const NATIVE_DISK_DELETE_REQUEST_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(90);

/// End-to-end ceiling for opening an on-demand project in a running execution.
pub(crate) const PROJECT_OPEN_REQUEST_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(300);

/// Execution progress of a conversation relative to its node, persisted in `run.nodeState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum NodeState {
    Updating,
    WaitingForNode,
}

fn status(node: &ExecutionNode) -> NodeStatus {
    if node.revoked {
        NodeStatus::Revoked
    } else if node.local {
        NodeStatus::Local
    } else if node
        .last_seen
        .is_some_and(|seen| now() - seen < HEARTBEAT_TIMEOUT_MS)
    {
        NodeStatus::Online
    } else {
        NodeStatus::Offline
    }
}

/// Whether the node sent a heartbeat less than `max_age_ms` ago.
pub(crate) fn seen_within(node: &Value, max_age_ms: i64) -> bool {
    node["lastSeen"]
        .as_i64()
        .is_some_and(|seen| now() - seen < max_age_ms)
}

/// Fail before queueing only when no execution location is authorized.
pub fn require_node(agent: &Value) -> Result<()> {
    if crate::service::policy(agent)["nodes"]
        .as_array()
        .is_some_and(Vec::is_empty)
    {
        return Err(Error::forbidden(
            "This agent has no authorized execution node.",
        ));
    }
    Ok(())
}

/// Whether the agent's current grants allow execution on `node`.
pub(crate) fn agent_allows(agent: &Value, node: &str) -> bool {
    crate::service::allowed(&crate::service::policy(agent)["nodes"], node)
}

/// The node of a run, publication or grant; records without one belong to the local runner.
pub(crate) fn owner_node(record: &Value) -> &str {
    record["nodeId"].as_str().unwrap_or(LOCAL_NODE_ID)
}

/// The id of the agent a run was started with.
pub(crate) fn run_agent(run: &Value) -> &str {
    text(&run["snapshot"]["agent"], "id")
}

/// The run's resume checkpoint, or `null` when none was recorded.
pub(crate) async fn checkpoint(s: &Service, run: &str) -> Result<Value> {
    Ok(s.store.checkpoint_boundary(run).await?.unwrap_or_default())
}

pub(crate) fn db_checkpoint(db: &Db<'_>, run: &str) -> Result<Value> {
    Ok(db.checkpoint_boundary(run)?.unwrap_or_default())
}

/// The system a native attempt runs on, for the instructions its agent receives.
pub(crate) async fn operating_system(s: &Service, node: Option<&str>) -> Result<Option<String>> {
    let Some(node) = node else {
        return Ok(None);
    };
    Ok(s.store.node(node).await?.map(|node| node.capabilities.os))
}

pub(crate) async fn runner_secret(s: &Service) -> Result<String> {
    crate::execution::secret(&s.config.data_dir, "runner-secret").await
}

/// The controller of `node`: the local runner, or the master's relay to a remote node.
pub(crate) fn controller_url(s: &Service, node: &str) -> String {
    if node == LOCAL_NODE_ID {
        s.config.runner_url.clone()
    } else {
        format!("{}/internal/execution/{node}", s.config.public_url)
    }
}

/// The data root shared by the master and node processes (`DATA_DIR`).
pub(crate) fn node_data_dir() -> PathBuf {
    PathBuf::from(std::env::var("DATA_DIR").unwrap_or_else(|_| "/data".into()))
}

/// Native workloads share the host network. Their privileged controller must
/// use an authenticated, root-private filesystem endpoint, never a claimable TCP port.
pub(crate) fn local_client() -> Result<reqwest::Client> {
    if crate::native::enabled() {
        return crate::native::controller_client(
            &crate::native::state_dir().join("controller.sock"),
        );
    }
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(Error::internal)
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
}

/// Tags accepted on nodes and in capacity requests.
pub(crate) fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 40
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:./".contains(&b))
}

/// Operator tags followed by detected system tags.
pub(crate) fn node_tags(node: &Value) -> impl Iterator<Item = &Value> {
    node["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(node["systemTags"].as_array().into_iter().flatten())
}

pub(crate) fn valid_runtime(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|_| Error::bad("Invalid node request."))
}

fn name(value: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 100 || value.chars().any(char::is_control) {
        return Err(Error::bad(
            "Node name must contain 1 to 100 printable characters.",
        ));
    }
    Ok(value.into())
}

fn public(mut node: ExecutionNode) -> Result<Value> {
    node.status = status(&node);
    Ok(serde_json::to_value(node)?)
}

pub(crate) fn is_active_attempt(attempt: &attempts::Attempt) -> bool {
    !attempt.released
}

/// A disk kept on a node that no conversation needs there any more.
struct StaleDisk {
    volume: Value,
    mi_b: u64,
}

fn stale_disks(
    db: &Db<'_>,
    volumes: &[Value],
    attempts: &[attempts::Attempt],
) -> Result<Vec<StaleDisk>> {
    use rusqlite::OptionalExtension;

    let active: std::collections::HashSet<_> = attempts
        .iter()
        .filter(|attempt| is_active_attempt(attempt))
        .map(|attempt| (attempt.run_id.as_str(), attempt.node_id.as_str()))
        .collect();
    // Read checkpoint ownership without loading the complete run document.
    let mut state = db.0.prepare_cached(
        "SELECT CASE WHEN json_type(c.state,'$.nodeId')='text'
                  THEN json_extract(c.state,'$.nodeId') END
         FROM conversation_executions r LEFT JOIN conversation_checkpoints c ON c.chat_id=r.chat_id WHERE r.chat_id=?",
    )?;
    let mut stale = Vec::new();
    for volume in volumes.iter().filter(|v| v["materialized"] == true) {
        let run = volume["runId"].as_str().unwrap_or_default();
        let node = volume["nodeId"].as_str().unwrap_or_default();
        if active.contains(&(run, node)) {
            continue;
        }
        let record: Option<Option<String>> = state.query_row([run], |row| row.get(0)).optional()?;
        let total = volume["diskMiB"].as_u64().unwrap_or(0);
        let elsewhere = record
            .as_ref()
            .and_then(Option::as_deref)
            .is_some_and(|current| current != node);
        if record.is_none() || elsewhere {
            stale.push(StaleDisk {
                volume: volume.clone(),
                mi_b: total,
            });
        }
    }
    Ok(stale)
}

/// Local controllers do not push heartbeats.
pub(crate) fn stale_cleanup_reachable(node: &Value) -> bool {
    node["id"] == LOCAL_NODE_ID || seen_within(node, placement::FRESH_HEARTBEAT_MS)
}

/// At most one new retirement per online node. Keep the usual deletion
/// receipts and capacity barriers ahead of any early inactivity expiration.
pub(crate) fn queue_stale_disks<'a>(
    db: &Db<'_>,
    nodes: impl IntoIterator<Item = &'a Value>,
    volumes: &[Value],
    attempts: &[attempts::Attempt],
) -> Result<bool> {
    use crate::environment_expiration::{queue_stale_disk, retiring_nodes};

    use crate::nodes::capacity_release::stale_cleanup_available;

    let mut eligible = std::collections::HashSet::new();
    for node in nodes {
        let id = text(node, "id");
        // Revocation only forgets inventory, so no capacity sample is needed.
        if node["revoked"] == true
            || stale_cleanup_reachable(node) && stale_cleanup_available(db, id)?
        {
            eligible.insert(id);
        }
    }
    if eligible.is_empty() {
        return Ok(false);
    }

    let mut stale = stale_disks(db, volumes, attempts)?;
    stale.sort_by_key(|disk| std::cmp::Reverse(disk.mi_b));
    let mut queued = false;
    for disk in stale {
        let node = text(&disk.volume, "nodeId");
        let run = text(&disk.volume, "runId");
        if eligible.contains(node)
            && !retiring_nodes(db, run)?.iter().any(|target| target == node)
            && queue_stale_disk(db, run, node)?.is_some()
        {
            eligible.remove(node);
            queued = true;
        }
    }
    Ok(queued)
}

struct Usage<'a> {
    attempts: &'a [attempts::Attempt],
    agents: &'a [Value],
    stale: &'a [StaleDisk],
}

impl Usage<'_> {
    fn stale_summary(&self, node: &ExecutionNode) -> StaleDisks {
        let stale = self
            .stale
            .iter()
            .filter(|disk| disk.volume["nodeId"] == node.id.to_string());
        StaleDisks {
            count: stale.clone().count() as u32,
            disk_mi_b: stale.map(|disk| disk.mi_b).sum(),
        }
    }

    fn granted_agents(&self, node: &ExecutionNode) -> Result<Vec<NodeAgent>> {
        if node.revoked {
            return Ok(Vec::new());
        }
        // Agent policy remains a named boundary until A18; no node field is read dynamically.
        let id = node.id.to_string();
        Ok(self
            .agents
            .iter()
            .filter(|agent| {
                agent_allows(agent, &id)
                    && (!node
                        .native_mode_request
                        .as_ref()
                        .is_some_and(|r| r.mode == cairn_contracts::NativeMode::Administrator)
                        || node
                            .native_reviewed_agents
                            .iter()
                            .any(|id| id == text(agent, "id")))
                    && crate::native::policy::supports(
                        agent,
                        if node.capabilities.backend == NodeBackend::Native {
                            "native"
                        } else {
                            "firecracker"
                        },
                    )
            })
            .map(|agent| NodeAgent {
                id: text(agent, "id").into(),
                name: text(agent, "name").into(),
                all_nodes: crate::service::policy(agent)["nodes"].is_null(),
            })
            .collect())
    }

    fn describe(&self, mut node: ExecutionNode) -> Result<ExecutionNode> {
        let id = node.id.to_string();
        let occupied_by: Vec<_> = self
            .attempts
            .iter()
            .filter(|a| a.node_id == id && is_active_attempt(a))
            .map(|a| a.run_id.clone())
            .collect();
        let used = occupied_by.len() as u32;
        let capacity = node.slots();
        node.slots = Some(capacity);
        node.occupied_slots = used;
        node.occupied_by = Some(occupied_by);
        node.available_slots = capacity.saturating_sub(used);
        node.stale_disks = self.stale_summary(&node);
        node.agents = self.granted_agents(&node)?;
        node.status = status(&node);
        Ok(node)
    }
}

/// Fresh nodes inherit controller capacity until the owner configures a slot budget.
pub(crate) fn slots(node: &Value) -> u64 {
    node["slots"]
        .as_u64()
        .or(node["runtimeSlots"].as_u64())
        .unwrap_or(4)
        .max(1)
}

/// Nodes with their shared budgets, free slots and authorized agents.
pub async fn typed_inventory(s: &Service) -> Result<Vec<ExecutionNode>> {
    let mut timing = crate::performance::Operation::new("node_inventory", &id(), "database_queue");
    s.store
        .read(move |db| {
            timing.next("records");
            // One consistent read snapshot, without hundreds of actor round trips.
            let transaction = db.0.unchecked_transaction()?;
            let db = &Db(&transaction);
            let attempts = db.attempts()?;
            let volumes = db.list("node-volumes")?;
            let agents = db.agent_snapshots()?;
            timing.next("stale_disks");
            let stale = stale_disks(db, &volumes, &attempts)?;
            let usage = Usage {
                attempts: &attempts,
                agents: &agents,
                stale: &stale,
            };
            timing.next("describe");
            let mut nodes = db
                .nodes()?
                .into_iter()
                .map(|node| usage.describe(node))
                .collect::<Result<Vec<_>>>()?;
            timing.next("disk_accounting");
            for node in &mut nodes {
                if node.capabilities.backend == NodeBackend::Native {
                    node.disk_accounting = serde_json::from_value(disk_capacity::accounting(
                        db,
                        &serde_json::to_value(&*node)?,
                        &attempts,
                    )?)?;
                }
            }
            transaction.commit()?;
            timing.finish();
            Ok(nodes)
        })
        .await
}

/// A10/A11 view adapter; inventory/configuration themselves use the typed reader.
pub async fn inventory(s: &Service) -> Result<Vec<Value>> {
    typed_inventory(s)
        .await?
        .into_iter()
        .map(|node| Ok(serde_json::to_value(node)?))
        .collect()
}

fn public_boundary(node: Value) -> Result<Value> {
    public(serde_json::from_value(node)?)
}

pub async fn admin(s: &Service, input: &Input) -> Result<Value> {
    let segments = input
        .path
        .trim_start_matches("/api/")
        .split('/')
        .collect::<Vec<_>>();
    let command = match (input.method.as_str(), segments.as_slice()) {
        ("GET", ["nodes", "placement", chat]) => {
            Some(("get_conversation_placement", json!({"chatId": chat})))
        }
        ("PUT", ["nodes", "placement", chat]) => {
            let mut body = input.body.clone();
            if !body.is_object() {
                return Err(Error::bad("Invalid placement selection."));
            }
            if body.get("chatId").is_some_and(|id| id != *chat) {
                return Err(Error::bad("Conversation identity differs from path."));
            }
            body["chatId"] = (*chat).into();
            Some(("configure_conversation_placement", body))
        }
        ("POST", ["nodes", "placement", chat, "move"]) => {
            let mut body = input.body.clone();
            if !body.is_object() {
                return Err(Error::bad("Invalid movement request."));
            }
            if body.get("chatId").is_some_and(|id| id != *chat) {
                return Err(Error::bad("Conversation identity differs from path."));
            }
            body["chatId"] = (*chat).into();
            Some(("move_to_node", body))
        }
        ("POST", ["nodes", _, "exclusive", reservation, "release"]) => Some((
            "release_node_reservation",
            json!({"reservationId":reservation}),
        )),
        ("GET", ["nodes"]) => Some(("list_nodes", json!({}))),
        ("GET", ["nodes", "native-callers"]) => Some(("list_native_callers", json!({}))),
        ("POST", ["nodes", "enrollments"]) => Some(("create_node_enrollment", input.body.clone())),
        ("PUT", ["nodes", node]) if *node != "settings" => {
            Some(("update_node", json!({"nodeId": node, "node": input.body})))
        }
        ("PUT", ["nodes", node, "storage"]) => {
            if input.body["nodeId"] != *node {
                return Err(Error::bad("Node identity differs from path."));
            }
            Some(("update_node_storage", input.body.clone()))
        }
        ("POST", ["nodes", node, "native-mode"]) => Some((
            "change_native_node_mode",
            json!({"nodeId": node, "change": input.body}),
        )),
        ("GET", ["nodes", node, "stale-disks", operation]) => Some((
            "get_stale_disk_cleanup",
            json!({ "nodeId": node, "operationId": operation }),
        )),
        ("POST", ["nodes", node, "stale-disks", "delete"]) => {
            let context = crate::capabilities::ResumeContext::http(input)?;
            let legacy = matches!(context, crate::capabilities::ResumeContext::Human(_))
                && (input.body == json!({}) || input.body.is_null());
            let mut body = if legacy {
                json!({ "confirm": true })
            } else {
                input.body.clone()
            };
            if !body.is_object() || body.get("nodeId").is_some_and(|id| id != *node) {
                return Err(Error::bad("Invalid cleanup request for this node."));
            }
            body["nodeId"] = (*node).into();
            let result = crate::capabilities::node_operation("delete_stale_disks")
                .expect("node cleanup command")
                .invoke(s, body, context)
                .await?;
            return if legacy {
                cleanup::legacy(s, node, result).await
            } else {
                Ok(result)
            };
        }
        ("POST", ["nodes", node, "revoke"]) => {
            let mut body = if input.body.is_null() {
                json!({})
            } else {
                input.body.clone()
            };
            if !body.is_object() {
                return Err(Error::bad("Invalid node revocation."));
            }
            if body.get("nodeId").is_some_and(|id| id != *node) {
                return Err(Error::bad("Node identity differs from path."));
            }
            body["nodeId"] = (*node).into();
            Some(("revoke_node", body))
        }
        _ => None,
    };
    if let Some((name, body)) = command {
        return crate::capabilities::node_operation(name)
            .expect("node command")
            .invoke(s, body, crate::capabilities::ResumeContext::http(input)?)
            .await;
    }
    if input.method == "GET" {
        // Nodes stay listed from their last record while the local runner is unreachable.
        let _ = refresh_local(s).await;
    }
    match (input.method.as_str(), segments.as_slice()) {
        ("GET", ["nodes", "placement", run, "backend-migration"]) => {
            let chat = crate::backend_migration::chat_id(s, run).await?;
            crate::backend_migration::preview(s, &chat, |_| Ok(())).await
        }
        ("POST", ["nodes", "placement", run, "backend-migration"]) => {
            let chat = crate::backend_migration::chat_id(s, run).await?;
            let mut args = input.body.clone();
            if !args.is_object() {
                return Err(Error::bad("Confirm the destination backend and node."));
            }
            args["chatId"] = chat.into();
            s.migrate_chat_backend(args, |_| Ok(())).await
        }
        ("GET", ["nodes", "alerts"]) => alerts::recent(s).await,
        ("GET", ["nodes", "settings"]) | ("PUT", ["nodes", "settings"]) => {
            let (name, body) = if input.method == "GET" {
                ("get_node_runtime_settings", json!({}))
            } else {
                ("save_node_runtime_settings", input.body.clone())
            };
            crate::capabilities::settings_operation(name)
                .expect("registered runtime settings capability")
                .invoke(s, body, crate::capabilities::ResumeContext::http(input)?)
                .await
        }
        ("PUT", ["nodes", node, "agents"]) => grant_agents(s, node, input.body.clone()).await,
        _ => Err(Error::not_found("Not found")),
    }
}

pub(crate) async fn native_callers_live(
    s: &Service,
    authorize: crate::authorization::Authorization,
) -> Result<Value> {
    authorize.recheck().await?;
    crate::native::policy::refresh(s).await?;
    authorize.recheck().await?;
    s.store
        .read(move |db| {
            authorize.authorize(db)?;
            let authority = db.kv("native-authority")?.unwrap_or_default();
            Ok(authority["accounts"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(id, account)| json!({ "id": id, "email": account["email"] }))
                .collect::<Vec<_>>()
                .into())
        })
        .await
}

pub(crate) async fn configure_storage_live(
    s: &Service,
    node: &str,
    body: &Value,
    authorize: crate::authorization::Authorization,
) -> Result<Value> {
    authorize.recheck().await?;
    crate::validation::uuid(node)?;
    let request: cairn_contracts::UpdateNodeStorageInput = decode(body.clone())?;
    if request.node_id.to_string() != node {
        return Err(Error::bad("Node identity differs from request."));
    }
    let policy = request.storage;
    policy.validate().map_err(Error::bad)?;
    let node = node.to_owned();
    let (value, configuration) = s
        .store
        .transaction(move |db| {
            authorize.authorize(db)?;
            let mut record = db
                .node(&node)?
                .ok_or_else(|| Error::not_found("Node missing."))?;
            if record.revoked {
                return Err(Error::conflict("Node revoked."));
            }
            if record.revision != request.revision {
                return Err(Error::conflict(
                    "This node was changed elsewhere. Reload it before saving.",
                ));
            }
            record.storage = policy;
            record.revision = id();
            let record = db.save_node(&record)?;
            let configuration = db
                .node_storage_configuration(&node)?
                .ok_or_else(|| Error::not_found("Node missing."))?;
            Ok((record, configuration))
        })
        .await?;
    if apply_storage_configuration(s, &request.node_id.to_string(), &configuration)
        .await
        .is_err()
    {
        return Err(Error::unavailable(
            "Storage settings were saved, but the node has not confirmed them. It will retry automatically.",
        ));
    }
    public(value)
}

async fn apply_storage_configuration(
    s: &Service,
    node: &str,
    configuration: &crate::storage::policy::Configuration,
) -> Result<()> {
    let response = s
        .http
        .post(format!("{}/storage-policy", controller_url(s, node)))
        .bearer_auth(runner_secret(s).await?)
        .json(configuration)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|_| Error::unavailable("Node storage configuration unavailable."))?;
    if !response.status().is_success() {
        return Err(Error::unavailable(
            "Node storage configuration was not confirmed.",
        ));
    }
    Ok(())
}

async fn reconcile_local_storage(s: &Service, observed: &Value) -> Result<()> {
    let configuration = s
        .store
        .read(|db| db.node_storage_configuration(LOCAL_NODE_ID))
        .await?;
    if let Some(configuration) = configuration
        && serde_json::to_value(&configuration)? != *observed
    {
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            apply_storage_configuration(s, LOCAL_NODE_ID, &configuration),
        )
        .await
        .map_err(|_| Error::unavailable("Local storage reconciliation pending."))??;
    }
    Ok(())
}

pub(crate) async fn configure_node_live(
    s: &Service,
    node: &str,
    body: Value,
    authorize: crate::authorization::Authorization,
) -> Result<Value> {
    authorize.recheck().await?;
    let request: NodeConfiguration = decode(body)?;
    let owner_review = native_mode::owner().is_some();
    if let Some(accounts) = &request.native_accounts {
        let existing = s.get_node(node).await?;
        if accounts
            .iter()
            .any(|account| !existing.native_accounts.contains(account))
        {
            crate::native::policy::refresh(s).await?;
        }
    }
    let label = name(&request.name)?;
    request.limits.validate().map_err(Error::bad)?;
    if request.limits.memory_mi_b <= 128 {
        return Err(Error::bad(
            "Shared RAM must exceed the 128 MiB controller reserve.",
        ));
    }
    if request
        .slots
        .is_some_and(|slots| !(1..=4096).contains(&slots))
    {
        return Err(Error::bad("Use between 1 and 4096 execution slots."));
    }
    if request.tags.len() > 32 || !request.tags.iter().all(|tag| valid_tag(tag)) {
        return Err(Error::bad(
            "Use at most 32 tags of 1 to 40 letters, digits or -_:./.",
        ));
    }
    let node = node.to_owned();
    authorize.recheck().await?;
    s.store
        .transaction(move |db| {
            authorize.authorize(db)?;
            let mut record = db.node(&node)?.ok_or_else(|| Error::not_found("Node not found."))?;
            if record.revoked { return Err(Error::conflict("This node is revoked.")); }
            if record.revision != request.revision { return Err(Error::conflict("This node was changed elsewhere. Reload it before saving.")); }
            let capacity = record.capabilities.resources();
            let detected_total = record.capabilities.disk_total_mi_b;
            let disk_capacity = if detected_total > 0 { detected_total } else { capacity.disk_mi_b };
            if request.limits.cpu > capacity.cpu || request.limits.memory_mi_b > capacity.memory_mi_b || request.limits.disk_mi_b > disk_capacity {
                return Err(Error::bad("Limits exceed the node's detected capacity."));
            }
            let changed_budget = record.limits != request.limits || request.slots.is_some_and(|count| count != record.slots());
            if changed_budget { record.execution_ready = false; }
            record.name = label;
            record.tags = request.tags;
            record.limits = request.limits;
            if let Some(slots) = request.slots { record.slots = Some(slots); }
            if let Some(enabled) = request.native_enabled { record.native_enabled = enabled; }
            if let Some(disabled) = request.browser_gpu_disabled { record.browser_gpu_disabled = disabled; }
            if let Some(accounts) = request.native_accounts {
                if accounts.len() > 100 { return Err(Error::bad("Use at most 100 trusted native accounts.")); }
                let authority = db.kv("native-authority")?.unwrap_or_default();
                for account in &accounts {
                    crate::validation::uuid(account)?;
                    let retained = record.native_accounts.contains(account);
                    let administrator = record.native_mode_request.as_ref().is_some_and(|r| r.mode == cairn_contracts::NativeMode::Administrator);
                    if !retained && administrator && (!owner_review || !request.confirm_native_administration) {
                        return Err(Error::forbidden("The owner must confirm that new trusted people may administer this host."));
                    }
                    if !retained && authority["accounts"].get(account).is_none() {
                        return Err(Error::bad("Select a current installation owner or member for native access."));
                    }
                }
                record.native_accounts = accounts;
            }
            record.accepting = request.accepting;
            record.revision = id();
            db.save_node(&record)?;
            db.audit("node.configured", &json!({ "nodeId": node }))?;
            public(record)
        })
        .await
}

/// Runs a downloaded script in the owner's elevated PowerShell. A file would be
/// refused by the default execution policy.
fn powershell(script: &str, arguments: &[&str]) -> String {
    let quote = |value: &str| format!("'{}'", value.replace('\'', "''"));
    let mut command = format!(
        "& ([scriptblock]::Create((Invoke-RestMethod {})))",
        quote(script)
    );
    for argument in arguments {
        command.push(' ');
        command.push_str(&quote(argument));
    }
    command
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EnrollmentChallenge {
    name: String,
    backend: NodeBackend,
    /// Absent from invitations of earlier managers.
    #[serde(default)]
    os: NodeOs,
    node_id: NodeId,
}

pub(crate) async fn invite_live(
    s: &Service,
    body: Value,
    authorize: crate::authorization::Authorization,
) -> Result<Value> {
    authorize.recheck().await?;
    let request: CreateNodeEnrollmentInput = decode(body)?;
    let name = name(&request.name)?;
    let windows = request.os == NodeOs::Windows;
    if request.os != NodeOs::Linux && request.backend != NodeBackend::Native {
        return Err(Error::bad(if windows {
            "Windows machines only offer native execution."
        } else {
            "Macs only offer native execution."
        }));
    }
    let backend = if request.backend == NodeBackend::Native {
        "native"
    } else {
        "firecracker"
    };
    let direct = match request.manager_url {
        Some(value) => Some(connector::master(value.trim())?),
        None => None,
    };
    // Without an address, Beacon introduces the node to a claimed
    // installation: no address, certificate or incoming port on the manager.
    // The node pins the manager's node certificate from its command.
    let beacon = match direct {
        Some(_) => None,
        None => match crate::relay::node_channel_route(&s.config.data_dir).await? {
            Some((beacon, installation)) => {
                let certificate = crate::relay::nodes::NodeCertificate::load(
                    &s.config.data_dir.join("installation-relay"),
                )
                .await?;
                Some((beacon, installation, certificate.pin.clone()))
            }
            None => None,
        },
    };
    let origin = match (direct, &beacon) {
        (Some(direct), _) => Some(direct),
        (None, None) => connector::master(&s.config.public_url).ok(),
        (None, Some(_)) => None,
    };
    let manager_url = origin
        .as_ref()
        .map(|url| url.as_str().trim_end_matches('/').to_owned());
    let code = token();
    let node_id = id();
    let expires = now() + ENROLLMENT_TTL_MS;
    let invitation = EnrollmentChallenge {
        name,
        backend: request.backend,
        os: request.os,
        node_id: NodeId(uuid::Uuid::parse_str(&node_id).map_err(Error::internal)?),
    };
    let key = format!("node-enrollment:{}", digest(&code));
    authorize.recheck().await?;
    s.store
        .transaction(move |db| {
            authorize.authorize(db)?;
            db.set(&key, &serde_json::to_value(&invitation)?, Some(expires))
        })
        .await?;
    let installable = backend == "native" || maintenance::release().is_ok();
    let route = if beacon.is_some() { "beacon" } else { "direct" };
    let install = match (installable, beacon, origin) {
        (false, _, _) => None,
        (true, Some((beacon, installation, pin)), _) if windows => Some(powershell(
            &format!("{beacon}/install/node.ps1"),
            &[&installation, &pin],
        )),
        (true, None, Some(origin)) if windows => {
            let mut script = origin.clone();
            script.set_path("/internal/nodes/native-install.ps1");
            Some(powershell(
                script.as_str(),
                &[origin.as_str().trim_end_matches('/')],
            ))
        }
        (true, Some((beacon, installation, pin)), _) => {
            let script = format!("{beacon}/install/node.sh").replace('\'', "'\\''");
            Some(format!(
                "curl --fail --silent --show-error '{script}' | sudo bash -s -- '{installation}' {backend} {pin}"
            ))
        }
        (true, None, Some(origin)) => {
            let mut script = origin.clone();
            script.set_path(if backend == "native" {
                "/internal/nodes/native-install.sh"
            } else {
                "/internal/nodes/install.sh"
            });
            let quoted = script.as_str().replace('\'', "'\\''");
            let manager = origin.as_str().trim_end_matches('/').replace('\'', "'\\''");
            Some(format!(
                "curl --fail --silent --show-error '{quoted}' | sudo bash -s -- '{manager}'"
            ))
        }
        (true, None, None) => None,
    };
    Ok(serde_json::to_value(NodeEnrollment {
        code,
        expires_at: expires,
        route: route.into(),
        manager_url,
        install_command: install,
        backend: request.backend,
        os: request.os,
        node_id: NodeId(uuid::Uuid::parse_str(&node_id).map_err(Error::internal)?),
    })?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Grants {
    agent_ids: Vec<String>,
    #[serde(default)]
    confirm_native_administration: bool,
    /// Only grants the listed agents and never revokes, for example after adding a
    /// machine while an agent page grants it at the same time.
    add: bool,
}

async fn grant_agents(s: &Service, node: &str, body: Value) -> Result<Value> {
    let request: Grants = decode(body)?;
    if !request.add {
        return Err(Error::bad("Node agent grants must use add: true."));
    }
    for agent in &request.agent_ids {
        crate::validation::uuid(agent)?;
    }
    let node = node.to_owned();
    let owner_review = native_mode::owner().is_some();
    s.store
        .transaction(move |db| {
            let mut record = db
                .node(&node)?
                .ok_or_else(|| Error::not_found("Node not found."))?;
            if record.revoked {
                return Err(Error::conflict("This node is revoked."));
            }
            for profile in db.agents()? {
                let agent = serde_json::to_value(&profile)?;
                if !request
                    .agent_ids
                    .iter()
                    .any(|id| *id == profile.id.to_string())
                {
                    continue;
                }
                if !crate::native::policy::supports(
                    &agent,
                    if record.capabilities.backend == NodeBackend::Native {
                        "native"
                    } else {
                        "firecracker"
                    },
                ) {
                    return Err(Error::bad(
                        "Choose agents configured for this node's execution backend.",
                    ));
                }
                if record
                    .native_mode_request
                    .as_ref()
                    .is_some_and(|r| r.mode == cairn_contracts::NativeMode::Administrator)
                {
                    let mut reviewed = record.native_reviewed_agents.clone();
                    if owner_review
                        && request.confirm_native_administration
                        && !reviewed.iter().any(|id| id == text(&agent, "id"))
                    {
                        reviewed.push(text(&agent, "id").into());
                    } else if !record
                        .native_reviewed_agents
                        .iter()
                        .any(|id| id == text(&agent, "id"))
                    {
                        return Err(Error::forbidden(
                            "The owner must explicitly review access to this administrative node.",
                        ));
                    }
                    record.native_reviewed_agents = reviewed;
                }
                set_node_grant(db, profile, &node, true)?;
            }
            let mut current = db.node(&node)?.unwrap();
            if current.native_reviewed_agents != record.native_reviewed_agents {
                current.native_reviewed_agents = record.native_reviewed_agents;
                current.revision = id();
                db.save_node(&current)?;
            }
            db.audit(
                "node.agents.configured",
                &json!({ "nodeId": node, "agentIds": request.agent_ids }),
            )?;
            Ok(json!({ "nodeId": node }))
        })
        .await
}

fn set_node_grant(
    db: &Db<'_>,
    mut agent: cairn_contracts::Agent,
    node: &str,
    granted: bool,
) -> Result<()> {
    let Some(nodes) = &mut agent.settings.access.nodes else {
        return Ok(());
    };
    if granted == nodes.iter().any(|id| id == node) {
        return Ok(());
    }
    if granted {
        nodes.push(node.to_owned());
    } else {
        nodes.retain(|id| id != node);
        agent.settings.exclusive_nodes.retain(|id| id != node);
        agent.settings.node_priorities.retain(|id| id != node);
    }
    agent.revision = crate::config::id();
    db.save_agent(&agent)?;
    Ok(())
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct Revocation {
    /// Return conversations fixed to or preferring this node to automatic placement,
    /// as when the machine re-enrolls under another execution backend.
    release_placements: bool,
    /// The working environments on the node expire with it.
    discard_working_files: bool,
}

pub(crate) async fn revoke_live(
    s: &Service,
    node: &str,
    body: Value,
    authorize: crate::authorization::Authorization,
) -> Result<Value> {
    authorize.recheck().await?;
    let request: Revocation = if body.is_null() {
        Revocation::default()
    } else {
        decode(body)?
    };
    crate::environment_expiration::require_discard(
        request.discard_working_files,
        crate::environment_expiration::NODE_WARNING,
    )?;
    let node = node.to_owned();
    // Executions on the node stop first; their environments are detached afterwards.
    let hosted = {
        let node = node.clone();
        s.store
            .read(move |db| crate::environment_expiration::runs_on_node(db, &node))
            .await?
    };
    let mut quiet = std::collections::HashMap::new();
    for run in &hosted {
        let preparation = s.worker.run_preparation_lock(run).await;
        if let Ok(guard) = preparation.try_lock_owned() {
            quiet.insert(run.clone(), guard);
        }
    }
    let active = s.worker.active.lock().await;
    let idle = quiet
        .keys()
        .filter(|run| !active.contains_key(*run))
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    let (revoked, expired) = s
        .store
        .transaction(move |db| {
            authorize.authorize(db)?;
            let mut record = db
                .node(&node)?
                .ok_or_else(|| Error::not_found("Node not found."))?;
            if record.local {
                return Err(Error::bad("The local runner cannot be revoked."));
            }
            record.revoked = true;
            record.accepting = false;
            record.revision = id();
            for (key, value) in db.keys("node-token:")? {
                if value == node {
                    db.delete(&key)?;
                }
            }
            for mut agent in db.agents()? {
                let mut changed = false;
                if let Some(nodes) = &mut agent.settings.access.nodes {
                    let before = nodes.len();
                    nodes.retain(|id| id != &node);
                    changed |= before != nodes.len();
                }
                let before = agent.settings.exclusive_nodes.len();
                agent.settings.exclusive_nodes.retain(|id| id != &node);
                changed |= before != agent.settings.exclusive_nodes.len();
                let before = agent.settings.node_priorities.len();
                agent.settings.node_priorities.retain(|id| id != &node);
                changed |= before != agent.settings.node_priorities.len();
                if changed {
                    agent.revision = crate::config::id();
                    db.save_agent(&agent)?;
                }
            }
            db.save_node(&record)?;
            crate::nodes::capacity_release::abandon_revoked_reclaim(db, &node)?;
            // Agent revocation updates the authoritative grant relations in this transaction.
            record = db
                .node(&node)?
                .ok_or_else(|| Error::not_found("Node not found."))?;

            let mut released = 0_u64;
            if request.release_placements {
                released = release_placements(db, &node)?;
            }
            let expired = crate::environment_expiration::expire_node_in(db, &node, &idle)?;

            db.audit(
                "node.revoked",
                &json!({ "nodeId": node, "releasedPlacements": released, "expiredEnvironments": expired.len() }),
            )?;
            Ok((serde_json::to_value(cairn_contracts::NodeRevocation {
                node: serde_json::from_value(public(record)?)?,
                released_placements: released as u32,
            })?, expired))
        })
        .await?;
    for run in &expired {
        if let Some(cancel) = active.get(run) {
            cancel.cancel();
        }
    }
    drop(active);
    drop(quiet);
    s.worker.notify_retirement();
    s.worker.notify();
    Ok(revoked)
}

/// Clears pins and preferences naming `node`. A pinned conversation otherwise waits
/// for a machine that can never return under this identity.
fn release_placements(db: &Db<'_>, node: &str) -> Result<u64> {
    let mut stmt = db.0.prepare(
        "SELECT chat_id, placement_pinned_node_id, placement_preferred_node_id
         FROM conversation_executions
         WHERE placement_pinned_node_id=?1 OR placement_preferred_node_id=?1",
    )?;
    let rows = stmt
        .query_map([node], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut released = 0;
    for (chat_id, pinned, preferred) in rows {
        let changes = run_placement::PlacementChanges {
            pinned_node_id: (pinned.as_deref() == Some(node)).then_some(None),
            preferred_node_id: (preferred.as_deref() == Some(node)).then_some(None),
            ..Default::default()
        };
        db.update_run_placement(&chat_id, changes)?;
        released += 1;
    }
    Ok(released)
}

pub async fn internal(State(app): State<App>, request: Request) -> Result<Json<Value>> {
    let s = &app.service;
    if request.method() == Method::POST && request.uri().path() == "/internal/nodes/heartbeat" {
        let node = transport::authenticate(s, request.headers()).await?;
        let input = Input::read_authenticated_node_heartbeat(request).await?;
        return Ok(Json(heartbeat(s, &input, &node).await?));
    }
    let input = Input::read(request).await?;
    if input.method != "POST" {
        return Err(Error::method_not_allowed("Method not allowed."));
    }
    let value = match input.path.as_str() {
        "/internal/nodes/maintenance" => {
            let node = transport::authenticate(s, &input.headers).await?;
            maintenance::request(s, &node, &input.body).await?
        }
        "/internal/nodes/poll" => {
            let node = transport::authenticate(s, &input.headers).await?;
            s.node_transport.poll(&node).await?
        }
        "/internal/nodes/reply" => {
            let node = transport::authenticate(s, &input.headers).await?;
            s.node_transport.reply(&node, input.body).await?
        }
        "/internal/nodes/enroll" => enroll(s, input.body).await?,
        "/internal/nodes/project-catalog" => {
            let node = transport::authenticate(s, &input.headers).await?;
            let mut offers = crate::project_archives::catalog(s, &node).await?;
            if input.body[crate::project_archives::ADAPTIVE_CACHE] != true {
                crate::project_archives::limit_to_fixed_cache(&mut offers);
            }
            serde_json::to_value(offers)?
        }
        _ => return Err(Error::not_found("Not found")),
    };
    Ok(Json(value))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Enrollment {
    code: String,
    name: String,
    capabilities: Capabilities,
    runtime_id: String,
}

async fn enroll(s: &Service, body: Value) -> Result<Value> {
    let request: Enrollment = decode(body)?;
    if request.runtime_id != component_runtime() {
        return Err(Error::conflict(
            "Node version mismatch; deploy manager and nodes at the same version.",
        ));
    }
    request.capabilities.validate().map_err(Error::bad)?;
    name(&request.name)?;
    let runtime = name(&request.runtime_id)?;
    if request.code.len() != 43 {
        return Err(Error::unauthorized("Invalid or expired enrollment code."));
    }
    let key = format!("node-enrollment:{}", digest(&request.code));
    let credential = token();
    let token_key = format!("node-token:{}", digest(&credential));
    s.store
        .transaction(move |db| {
            let proof = db
                .kv(&key)?
                .ok_or_else(|| Error::unauthorized("Invalid or expired enrollment code."))?;
            let invitation: EnrollmentChallenge = decode(proof)?;
            if request.capabilities.backend != invitation.backend {
                return Err(Error::forbidden(
                    "Enrollment backend differs from the owner's invitation.",
                ));
            }
            if request.capabilities.os != invitation.os.name() {
                return Err(Error::forbidden(
                    "The operating system differs from the owner's invitation.",
                ));
            }
            let node_id = invitation.node_id.to_string();
            db.delete(&key)?;
            let capabilities = request.capabilities;
            let native = capabilities.backend == NodeBackend::Native;
            let node = ExecutionNode {
                id: NodeId(uuid::Uuid::parse_str(&node_id).map_err(Error::internal)?),
                name: invitation.name,
                revision: id(),
                accepting: false,
                system_tags: capabilities.tags(),
                limits: capabilities.limits(),
                capabilities,
                storage: Policy::default(),
                runtime_id: runtime,
                last_seen: Some(now()),
                created_at: now(),
                slots: native.then_some(1),
                ..ExecutionNode::default()
            };
            db.save_node(&node)?;
            db.set(&token_key, &Value::from(node_id.clone()), None)?;
            db.audit("node.enrolled", &json!({ "nodeId": node_id }))?;
            Ok(json!({
                "nodeId": node_id,
                "token": credential,
                "heartbeatIntervalMs": HEARTBEAT_INTERVAL_MS,
                "disconnectTimeoutMs": HEARTBEAT_TIMEOUT_MS,
            }))
        })
        .await
}

pub(crate) fn component_runtime() -> String {
    std::env::var("APP_RUNTIME_ID").unwrap_or_else(|_| "development".into())
}

fn matches_component_version(observation: &Value) -> bool {
    observation["runtimeId"] == component_runtime()
}

/// What the master expects from a node before it may execute conversations.
struct Expectations {
    data_root: String,
    image: Option<String>,
    lease_ms: u64,
    catalog_generation: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Lease {
    id: String,
    #[serde(flatten)]
    grant: LeaseGrant,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LeaseGrant {
    pub remaining_ms: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub preserve_existing: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HeartbeatReply {
    node_id: String,
    accepting: bool,
    slots: u64,
    limits: Resources,
    leases: Vec<Lease>,
    native_mode: cairn_contracts::NativeModeRequest,
    storage_policy: crate::storage::policy::Configuration,
    #[serde(skip_serializing_if = "Value::is_null")]
    disk_growth: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    allowance_release_epoch: Option<String>,
    /// Differs once the archive worker saw that a project's offer changed.
    project_catalog_generation: u64,
    heartbeat_interval_ms: i64,
    disconnect_timeout_ms: i64,
}

async fn heartbeat(s: &Service, input: &Input, node: &str) -> Result<Value> {
    let credential = bearer(&input.headers)
        .filter(|token| token.len() == 43)
        .ok_or_else(|| Error::unauthorized("Invalid node identity."))?;
    let key = format!("node-token:{}", digest(credential));
    // Rejected versions must reach the authenticated readiness fence even when
    // their capabilities are malformed or native authority is unavailable.
    let matching_version = matches_component_version(&input.body);
    let capabilities = if matching_version && input.body["capabilities"].is_object() {
        let value: Capabilities = decode(input.body["capabilities"].clone())?;
        value.validate().map_err(Error::bad)?;
        Some(serde_json::to_value(value)?)
    } else {
        None
    };
    let native = native_policy::node_native(&s.node_boundary(node).await?);
    let authority = if matching_version && native {
        Some(native_policy::proof_for_heartbeat(s).await?)
    } else {
        None
    };
    let expected = Expectations {
        data_root: s.config.data_dir.to_string_lossy().into_owned(),
        image: maintenance::release().ok().map(|release| release.image),
        lease_ms: settings::lease_ms(s).await?,
        catalog_generation: s.archive_requests.generation(),
    };
    let body = input.body.clone();
    let reply = s
        .store
        .transaction(move |db| {
            record_heartbeat(db, &key, &body, capabilities, &expected, authority.as_ref())
        })
        .await??;
    for lease in &reply.leases {
        record_lease(s, &lease.id, lease.grant.remaining_ms).await?;
    }
    if disk_capacity::refused_shared_growth(&reply.disk_growth) {
        s.worker
            .release_idle_nodes(std::slice::from_ref(&reply.node_id))
            .await;
    }
    Ok(serde_json::to_value(&reply)?)
}

fn record_heartbeat(
    db: &Db<'_>,
    key: &str,
    body: &Value,
    capabilities: Option<Value>,
    expected: &Expectations,
    authority: Option<&native_policy::AuthorityProof>,
) -> Result<Result<HeartbeatReply>> {
    let node_id = db
        .kv(key)?
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or_else(|| Error::unauthorized("Invalid node identity."))?;
    let mut node = db
        .node(&node_id)?
        .filter(|n| !n.revoked)
        .ok_or_else(|| Error::unauthorized("Invalid node identity."))?;
    if !matches_component_version(body) {
        // The node answers but cannot execute: show it as awaiting a runtime
        // update, with the release it runs, rather than as offline.
        node.execution_ready = false;
        if let Ok(runtime) = name(text(body, "runtimeId")) {
            node.runtime_id = runtime;
            node.last_seen = Some(now());
        }
        db.save_node(&node)?;
        if node.capabilities.backend == NodeBackend::Native
            && releases::supervisor_outdated(node.update_error.as_deref())
        {
            return Ok(Err(releases::supervisor_refusal()));
        }
        return Ok(Err(Error::conflict(
            "Node/controller version mismatch; deploy all components at the same version.",
        )));
    }
    node.runtime_id = name(text(body, "runtimeId"))?;
    node.last_seen = Some(now());
    node.runtime_slots = decode(body["pool"]["capacity"].clone())?;
    node.retained_runs = decode(body["pool"]["retained_runs"].clone())?;
    if node.capabilities.backend == NodeBackend::Firecracker {
        placement::report_vm_disk(db, &node_id, &body["pool"])?;
    }
    node.usage = decode(body["usage"].clone())?;
    node.pressure = decode(body["pressure"].clone())?;
    node.budget_error = decode(body["budgetError"].clone())?;
    if let Some(capabilities) = capabilities {
        let capabilities: Capabilities = decode(capabilities)?;
        if capabilities.backend != node.capabilities.backend {
            return Err(Error::conflict(
                "A node cannot change its execution backend. Enroll the machine again as a new node.",
            ));
        }
        // The owner reviewed the privileges of one operating system.
        if capabilities.os != node.capabilities.os {
            return Err(Error::conflict(
                "A node cannot change its operating system. Enroll the machine again as a new node.",
            ));
        }
        node.capabilities = capabilities;
    }
    node.image_digest = decode(body["imageDigest"].clone())?;
    // Missing diagnostics do not revoke a previously confirmed mode. Current
    // desired generation and authority still fence every existing grant.
    if !body["nativeMode"].is_null() {
        node.native_mode_observed = decode(body["nativeMode"].clone())?;
    }
    if node.capabilities.backend == NodeBackend::Native {
        let boundary = serde_json::to_value(&node)?;
        node.native_mode_status = Some(
            if native_mode::applied(&boundary) {
                "applied"
            } else if body["nativeMode"]["status"] == "failed"
                && (body["nativeMode"]["generation"] == boundary["nativeModeRequest"]["generation"]
                    || body["nativeMode"]["target"]["generation"]
                        == boundary["nativeModeRequest"]["generation"])
            {
                "failed"
            } else {
                "pending"
            }
            .into(),
        );
    }
    node.execution_ready = execution_ready(&serde_json::to_value(&node)?, body, expected);
    let mut disk_boundary = serde_json::to_value(&node)?;
    let disk_growth = disk_capacity::report(db, &mut disk_boundary, &body["diskGrowth"])?;
    let disk_growth = with_disk_needs(db, &node_id, disk_growth)?;
    node.disk_capacity = decode(disk_boundary["diskCapacity"].clone())?;
    db.save_node(&node)?;
    let leases = renew_leases(db, &node_id, expected.lease_ms, authority)?;
    let allowance_release_epoch = if node.capabilities.backend == NodeBackend::Native {
        disk_capacity::allowance_release_epoch(db, &node_id)?
    } else {
        None
    };
    Ok(Ok(HeartbeatReply {
        storage_policy: db
            .node_storage_configuration(&node_id)?
            .ok_or_else(|| Error::not_found("Node missing."))?,
        native_mode: node.native_mode_request.clone().unwrap_or_default(),
        disk_growth,
        allowance_release_epoch,
        project_catalog_generation: expected.catalog_generation,
        node_id,
        accepting: node.accepting,
        slots: u64::from(node.slots()),
        limits: node.limits,
        leases,
        heartbeat_interval_ms: HEARTBEAT_INTERVAL_MS,
        disconnect_timeout_ms: HEARTBEAT_TIMEOUT_MS,
    }))
}

/// What a node needs to know to give up disposable data before it costs more.
fn with_disk_needs(db: &Db<'_>, node: &str, mut reply: Value) -> Result<Value> {
    if reply.is_object() {
        reply[FREE_SPACE_TARGET] = crate::project_archives::free_space_target(db)?.into();
        // The node cannot see a start that was refused before it was sent there.
        if db.start_waits_for_disk(node)? {
            reply["startWaiting"] = true.into();
        }
    }
    Ok(reply)
}

/// Earlier managers omit it, and earlier controllers ignore it.
pub(crate) const FREE_SPACE_TARGET: &str = "freeSpaceTargetBytes";

/// The manager runs on Linux and cannot parse the paths of a Windows node.
fn absolute(node: &Value, path: &str) -> bool {
    if node["capabilities"]["os"] == "windows" {
        return matches!(path.as_bytes(), [letter, b':', b'\\', _, ..] if letter.is_ascii_alphabetic());
    }
    std::path::Path::new(path).is_absolute()
}

fn execution_ready(node: &Value, body: &Value, expected: &Expectations) -> bool {
    // Only the image approved by this manager may execute.
    let current_image = expected
        .image
        .as_ref()
        .is_none_or(|image| node["imageDigest"] == *image);
    if crate::native::policy::node_native(node) {
        return native_mode::applied(node)
            && body["nativeMode"].is_object()
            && body["executionReady"] == true
            && body["backend"] == "native"
            && body["dataRoot"]
                .as_str()
                .is_some_and(|path| absolute(node, path))
            && body["budget"] == json!({ "slots": slots(node), "limits": node["limits"] });
    }
    body["executionReady"] == true
        && body["pool"]["quarantined"] != true
        && body["sharedResources"] == true
        && body["budget"] == json!({ "slots": slots(node), "limits": node["limits"] })
        && body["dataRoot"] == expected.data_root
        && current_image
}

/// Extends the leases of attempts this node still owns and may keep running.
fn renew_leases(
    db: &Db<'_>,
    node_id: &str,
    lease_ms: u64,
    authority: Option<&native_policy::AuthorityProof>,
) -> Result<Vec<Lease>> {
    let node = db.node_boundary(node_id)?.unwrap_or_default();
    let native = native_policy::node_native(&node);
    let mut leases = Vec::new();
    for mut attempt in db.attempts()? {
        if attempt.node_id != node_id || !is_active_attempt(&attempt) {
            continue;
        }
        let run_id = &attempt.run_id;
        let run = db.run(run_id)?.unwrap_or_default();
        let checkpoint = db_checkpoint(db, run_id)?;
        let agent = db.agent_snapshot(run_agent(&run))?.unwrap_or_default();
        if checkpoint["runnerId"] != attempt.id || !agent_allows(&agent, node_id) {
            continue;
        }
        let proof = if native {
            let Some(proof) = authority else {
                continue;
            };
            if !native_policy::allows_with_proof(db, &run, &node, &agent, proof)? {
                continue;
            }
            Some(proof)
        } else {
            None
        };
        let lease_started_at = now();
        let mut grant = crate::worker::held::execution_lease(
            db,
            &run,
            &attempt.id,
            lease_ms,
            lease_started_at,
        )?;
        if let Some(proof) = proof {
            grant.remaining_ms = grant
                .remaining_ms
                .min(proof.lease_remaining_ms(lease_started_at));
            grant.preserve_existing = false;
        }
        let lease_ms = grant.remaining_ms;
        if lease_ms == 0 {
            continue;
        }
        let expires_at = lease_started_at + lease_ms as i64;
        // An overlapping heartbeat can publish a longer lease using a replacement
        // proof. Leave that grant in place. A reservation with no granted
        // lease duration does not count as an earlier renewal.
        if let Some(proof) = proof
            && attempt.lease_duration_ms.is_some()
            && attempt
                .lease_expires_at
                .is_some_and(|until| until > expires_at)
            && proof.was_replaced(db)?
        {
            continue;
        }
        attempt.lease_expires_at = Some(if grant.preserve_existing {
            attempt
                .lease_expires_at
                .unwrap_or(expires_at)
                .max(expires_at)
        } else {
            expires_at
        });
        attempt.lease_duration_ms = Some(attempt.lease_duration_ms.unwrap_or(0).max(lease_ms));
        db.save_attempt(&attempt)?;
        leases.push(Lease {
            id: attempt.id.clone(),
            grant,
        });
    }
    Ok(leases)
}

pub async fn refresh_local(s: &Service) -> Result<()> {
    if s.config.runner_url.is_empty() {
        return Ok(());
    }
    let health = s
        .http
        .get(format!("{}/health", s.config.runner_url))
        .timeout(std::time::Duration::from_secs(2))
        .send()
        .await
        .map_err(|_| Error::unavailable("Local runner unavailable."))?
        .json::<Value>()
        .await
        .map_err(Error::internal)?;
    if health["runtimeId"] != component_runtime() {
        s.store
            .transaction(|db| {
                if let Some(mut node) = db.node(LOCAL_NODE_ID)? {
                    node.execution_ready = false;
                    db.save_node(&node)?;
                }
                Ok(())
            })
            .await?;
        return Err(Error::conflict(
            "Local controller version mismatch; deploy all components at the same version.",
        ));
    }
    let observed_storage = health["storagePolicy"].clone();
    let capabilities = health["capabilities"].clone();
    if !capabilities.is_object() {
        return Ok(());
    }
    let detected: Capabilities = decode(capabilities.clone())?;
    let mut budget_error = Value::Null;
    if let Some(record) = s.store.node(LOCAL_NODE_ID).await? {
        let budget = json!({ "slots": record.slots(), "limits": record.limits });
        if health["budget"].is_object() && health["budget"] != budget {
            let started = std::time::Instant::now();
            let result = s
                .http
                .post(format!("{}/node-budget", s.config.runner_url))
                .bearer_auth(runner_secret(s).await?)
                .json(&budget)
                .send()
                .await;
            let status = result
                .as_ref()
                .ok()
                .map(|response| response.status().as_u16());
            budget_error = connector::budget_error(result).await;
            tracing::info!(
                target: "cairn_performance",
                operation = "node_budget_reconcile",
                observed_slots = health["budget"]["slots"].as_u64(),
                requested_slots = budget["slots"].as_u64(),
                status,
                accepted = budget_error.is_null(),
                elapsed_ms = started.elapsed().as_millis() as u64,
                "Local controller budget reconciliation"
            );
        }
    }
    s.store
        .transaction(move |db| {
            let mut record = match db.node(LOCAL_NODE_ID)? {
                Some(record) => record,
                None => ExecutionNode {
                    id: NodeId(uuid::Uuid::parse_str(LOCAL_NODE_ID).map_err(Error::internal)?),
                    name: "Current runner".into(),
                    local: true,
                    accepting: true,
                    created_at: now(),
                    limits: detected.limits(),
                    revision: id(),
                    ..ExecutionNode::default()
                },
            };
            record.system_tags = detected.tags();
            record.capabilities = detected;
            record.runtime_id = decode(health["runtimeId"].clone())?;
            record.execution_ready = health["status"] == "ok"
                && health["sharedResources"] == true
                && health["budget"] == json!({ "slots": record.slots(), "limits": record.limits });
            record.budget_error = decode(budget_error)?;
            record.last_seen = Some(now());
            record.runtime_slots = decode(health["pool"]["capacity"].clone())?;
            record.retained_runs = decode(health["pool"]["retained_runs"].clone())?;
            placement::report_vm_disk(db, LOCAL_NODE_ID, &health["pool"])?;
            record.usage = decode(health["usage"].clone())?;
            record.pressure = decode(health["pressure"].clone())?;
            db.save_node(&record)?;
            Ok(())
        })
        .await?;
    if let Err(error) = reconcile_local_storage(s, &observed_storage).await {
        tracing::warn!(
            status = error.status,
            "Local storage policy reconciliation pending"
        );
    }
    Ok(())
}

/// Linux suspend time counts toward a remote execution lease.
pub(crate) fn boot_ms() -> u64 {
    crate::background_jobs::boot_ms().unwrap_or(u64::MAX)
}

pub async fn daemon(
    directory: &std::path::Path,
    stop: tokio_util::sync::CancellationToken,
) -> Result<()> {
    if crate::native::enabled() {
        crate::native::limits::configure()?;
    }
    #[cfg(windows)]
    if !crate::native::enabled() {
        return Err(Error::bad("Windows nodes only run native environments."));
    }
    let runner_stop = stop.child_token();
    #[cfg(windows)]
    let mut runner = tokio::spawn(crate::native::serve(runner_stop));
    #[cfg(unix)]
    let mut runner = tokio::spawn(async move {
        if crate::native::enabled() {
            crate::native::serve(runner_stop).await
        } else {
            crate::runner::serve(runner_stop).await
        }
    });
    let directory = directory.to_owned();
    // Bound before the connector starts, so its first request finds the gateway.
    if let Some(socket) = std::env::var_os("CAIRN_NODE_GATEWAY_SOCKET")
        && let Some(listener) = connector::bind_gateway(&directory).await?
    {
        let gateway_stop = stop.child_token();
        let socket = std::path::PathBuf::from(socket);
        tokio::spawn(async move {
            if let Err(error) = connector::serve_gateway(listener, socket, gateway_stop).await {
                tracing::warn!(%error, "Node gateway bridge stopped");
            }
        });
    }
    let connector_stop = stop.child_token();
    let mut connector =
        tokio::spawn(async move { connector::connect(&directory, connector_stop).await });
    let (runner_first, result) = tokio::select! {
        result = &mut runner => (true, result),
        result = &mut connector => (false, result),
    };
    stop.cancel();
    // Only the first task's result is reported; the other just has to finish.
    if runner_first {
        let _ = connector.await;
    } else {
        let _ = runner.await;
    }
    result.map_err(Error::internal)?
}

pub(crate) fn restart_lease_deadline(
    s: &Service,
    attempt: &attempts::Attempt,
) -> tokio::time::Instant {
    let lease_ms = attempt.lease_duration_ms.unwrap_or(60_000).min(300_000);
    s.started + Duration::from_millis(lease_ms + 3_000)
}

pub(crate) async fn record_lease(s: &Service, attempt: &str, remaining_ms: u64) -> Result<()> {
    let duration = Duration::from_millis(remaining_ms);
    if let Some(deadline) = s.node_lease_deadlines.lock().await.get_mut(attempt) {
        *deadline = (*deadline).max(tokio::time::Instant::now() + duration);
        return Ok(());
    }
    let previous = s
        .store
        .attempt(attempt)
        .await?
        .ok_or_else(|| Error::conflict("Attempt removed."))?;
    // Until delivery is acknowledged, a shorter grant can leave the lease
    // issued by the previous manager in effect.
    let until = (tokio::time::Instant::now() + duration).max(restart_lease_deadline(s, &previous));
    s.node_lease_deadlines
        .lock()
        .await
        .entry(attempt.into())
        .and_modify(|deadline| *deadline = (*deadline).max(until))
        .or_insert(until);
    Ok(())
}

#[cfg(test)]
mod powershell_tests {
    #[test]
    fn installation_commands_quote_their_arguments_for_powershell() {
        assert_eq!(
            super::powershell("https://a.example/node.ps1", &["https://a.example", "it's"]),
            "& ([scriptblock]::Create((Invoke-RestMethod 'https://a.example/node.ps1'))) 'https://a.example' 'it''s'"
        );
    }
}
