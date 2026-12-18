//! Fixture builders fill complete typed run assignments for tests of other domains.
//! These are not production commands or historical readers.
#![allow(dead_code)]

use cairn_contracts::ExecutionState;
use cairn_installation::{
    error::{Result, required},
    runs::RunChanges,
    store::{Db, Store, merge},
};
use serde_json::Value;

/// Give snapshots used by other-domain tests complete current contracts. Explicit
/// test values still win, including malformed values a test intentionally supplies.
pub fn complete_snapshot_fixture(input: &Value) -> Value {
    let agent: cairn_contracts::Agent = serde_json::from_value(serde_json::json!({
        "id": cairn_installation::config::MAIN_AGENT_ID, "name": "Fixture",
        "revision": "fixture", "createdAt": 0, "access": cairn_contracts::AccessPolicy::default(),
        "exclusiveNodes": [], "plugins": [],
    }))
    .unwrap();
    let task: cairn_contracts::ConversationTaskSnapshot =
        serde_json::from_value(serde_json::json!({
            "id": "00000000-0000-4000-8000-000000000003", "name": "Fixture", "prompt": "Fixture",
            "agentId": cairn_installation::config::MAIN_AGENT_ID,
        }))
        .unwrap();
    let snapshot = cairn_contracts::ConversationSnapshot {
        native_configuration: None,
        task,
        agent,
        project: None,
        projects: vec![],
        available_projects: vec![],
        skills: vec![],
        delegation: None,
    };
    let mut snapshot = serde_json::to_value(snapshot).unwrap();
    fill_snapshot(&mut snapshot, input);
    snapshot
}

fn fill_snapshot(target: &mut Value, input: &Value) {
    if let (Some(target), Some(input)) = (target.as_object_mut(), input.as_object()) {
        for (key, value) in input {
            if value.is_object() && target.get(key).is_some_and(Value::is_object) {
                fill_snapshot(target.get_mut(key).unwrap(), value);
            } else {
                target.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Complete a deliberately abbreviated continuation fixture through the typed API.
/// Existing explicit values (including invalid ones) remain untouched.
pub fn complete_wakeup_fixture(input: &Value) -> cairn_contracts::ChatWakeup {
    let mut value = serde_json::json!({
        "id": "fixture-wait", "messageId": null, "reason": "Fixture continuation",
        "seconds": 3600, "createdAt": 0, "wakeAt": 3600000,
    });
    fill_snapshot(&mut value, input);
    serde_json::from_value(value).unwrap()
}

pub fn complete_placement_fixture(value: &mut Value) {
    if let Some(resources) = value.get_mut("resources").filter(|value| value.is_object()) {
        let mut defaults = serde_json::json!({"cpu":2,"memoryMiB":4096,"diskMiB":32768});
        merge(&mut defaults, resources);
        *resources = defaults;
    }
}

fn normalize_execution_input(input: &Value) -> Value {
    let mut normalized = input.clone();
    if let Some(object) = normalized.as_object_mut() {
        let chat_id = object
            .get("chatId")
            .and_then(Value::as_str)
            .or_else(|| object.get("id").and_then(Value::as_str))
            .or_else(|| object.get("taskId").and_then(Value::as_str))
            .map(str::to_owned);
        if let Some(chat_id) = chat_id {
            object.insert("chatId".into(), Value::String(chat_id));
        }
        object.remove("id");
        object.remove("taskId");
        object.remove("workspaceCleanedAt");
    }
    normalized
}

/// Insert a controlled conversation and its execution together.
pub async fn add_conversation_run_fixture(store: &Store, record: &mut Value) {
    let chat_id = record["chatId"]
        .as_str()
        .or_else(|| record["id"].as_str())
        .or_else(|| record["taskId"].as_str())
        .unwrap()
        .to_owned();
    if record.get("nativeProvenanceUnknown").is_none() {
        record["nativeProvenanceUnknown"] = true.into();
    }
    let record = record.clone();
    store
        .transaction(move |db| {
            let normalized = normalize_execution_input(&record);
            let snapshot = normalized.get("snapshot").map_or_else(
                || complete_snapshot_fixture(&serde_json::json!({})),
                complete_snapshot_fixture,
            );
            let agent = &snapshot["agent"];
            db.save_conversation_boundary(&serde_json::json!({
                "id": chat_id,
                "title": snapshot["task"]["name"].as_str().unwrap_or("Fixture"),
                "agentId": agent["id"],
                "projectId": record["projectId"].as_str().filter(|project| !project.is_empty()),
                "nativePrincipals": record["nativePrincipals"],
                "nativeAuthorityNodes": record["nativeAuthorityNodes"],
                "nativeParentChatId": record.get("nativeParentChatId").or_else(|| record.get("nativeParentRunId")).cloned().unwrap_or(Value::Null),
                "nativeParentAccess": record["nativeParentAccess"],
                "nativeProvenanceUnknown": record["nativeProvenanceUnknown"],
            }))?;
            db.add_run_fixture(&normalized)?;
            Ok(())
        })
        .await
        .unwrap();
}

pub trait DbRunFixture {
    fn update_run_boundary_fixture(&self, id: &str, patch: &Value) -> Result<Value>;

    /// JSON assertions in other-domain tests adapt the typed current event page.
    fn events_fixture(&self, run: &str, after: i64, limit: i64) -> Result<Vec<Value>>;

    fn add_run_fixture(&self, input: &Value) -> Result<Value>;
}

impl DbRunFixture for Db<'_> {
    fn update_run_boundary_fixture(&self, id: &str, patch: &Value) -> Result<Value> {
        change_run_fixture(self, id, patch)
    }

    fn events_fixture(&self, run: &str, after: i64, limit: i64) -> Result<Vec<Value>> {
        self.event_page(run, after, limit)?
            .into_iter()
            .map(|event| serde_json::to_value(event).map_err(Into::into))
            .collect()
    }

    fn add_run_fixture(&self, input: &Value) -> Result<Value> {
        let normalized = normalize_execution_input(input);
        let state: ExecutionState = serde_json::from_value(normalized.clone())?;
        let mut payload = normalized;
        complete_placement_fixture(&mut payload);
        for key in cairn_installation::runs::RUN_FIELDS {
            if *key != "snapshot" {
                payload.as_object_mut().unwrap().remove(*key);
            }
        }
        let snapshot = payload
            .as_object_mut()
            .unwrap()
            .remove("snapshot")
            .map(|s| complete_snapshot_fixture(&s));
        let mut state = state;
        if state.provider.is_none() {
            state.provider = snapshot
                .as_ref()
                .and_then(|value| value["agent"]["provider"].as_str())
                .and_then(|value| serde_json::from_value(Value::String(value.to_owned())).ok());
        }
        if self.conversation(&state.chat_id)?.is_none() {
            let agent_id = snapshot
                .as_ref()
                .and_then(|value| value["agent"]["id"].as_str())
                .unwrap_or(cairn_installation::config::MAIN_AGENT_ID);
            let title = snapshot
                .as_ref()
                .and_then(|value| value["task"]["name"].as_str())
                .unwrap_or("Fixture");
            self.save_conversation_boundary(&serde_json::json!({
                "id": state.chat_id,
                "title": title,
                "agentId": agent_id,
                "projectId": state.project_id,
                "nativePrincipals": payload["nativePrincipals"],
                "nativeAuthorityNodes": payload["nativeAuthorityNodes"],
                "nativeParentChatId": payload.get("nativeParentChatId").cloned().unwrap_or(Value::Null),
                "nativeParentAccess": payload["nativeParentAccess"],
                "nativeProvenanceUnknown": payload.get("nativeProvenanceUnknown").cloned().unwrap_or(Value::Bool(true)),
            }))?;
        }
        self.admit_run(&state, None, &payload)?;
        if let Some(snapshot) = snapshot {
            self.0.execute(
                "INSERT OR REPLACE INTO conversation_snapshots(chat_id,snapshot) VALUES(?,?)",
                rusqlite::params![state.chat_id, snapshot.to_string()],
            )?;
        }
        required(self.run(&state.chat_id)?, "Execution not found")
    }
}

pub fn change_run_fixture(db: &Db<'_>, id: &str, input: &Value) -> Result<Value> {
    let mut current = required(db.run(id)?, "Execution not found")?;
    merge(&mut current, &normalize_execution_input(input));
    complete_placement_fixture(&mut current);
    let mut state: ExecutionState = serde_json::from_value(current.clone())?;
    for key in cairn_installation::runs::RUN_FIELDS {
        if *key != "snapshot" {
            current.as_object_mut().unwrap().remove(*key);
        }
    }
    let snapshot = current
        .as_object_mut()
        .unwrap()
        .remove("snapshot")
        .map(|value| complete_snapshot_fixture(&value));
    if let Some(snapshot) = snapshot {
        if let Some(provider) = snapshot["agent"]["provider"]
            .as_str()
            .and_then(|value| serde_json::from_value(Value::String(value.to_owned())).ok())
        {
            state.provider = Some(provider);
        }
        db.0.execute(
            "INSERT OR REPLACE INTO conversation_snapshots(chat_id,snapshot) VALUES(?,?)",
            rusqlite::params![id, snapshot.to_string()],
        )?;
    } else {
        db.0.execute("DELETE FROM conversation_snapshots WHERE chat_id=?", [id])?;
    }
    let mut placement = serde_json::Map::new();
    for field in cairn_installation::nodes::run_placement::FIELDS {
        if let Some(value) = current.as_object_mut().unwrap().remove(*field) {
            placement.insert((*field).into(), value);
        }
    }
    let placement: cairn_installation::nodes::run_placement::RunPlacement =
        serde_json::from_value(Value::Object(placement))?;
    db.change_run(
        id,
        RunChanges {
            project_id: Some(state.project_id),
            status: Some(state.status),
            created_at: Some(state.created_at),
            started_at: Some(state.started_at),
            finished_at: Some(state.finished_at),
            summary: Some(state.summary),
            error: Some(state.error),
            session_id: Some(state.session_id),
            workspace: Some(state.workspace),
            recovery_pending: Some(state.recovery_pending),
            resume_available: Some(state.resume_available),
            resume_count: Some(state.resume_count),
            cancel_requested_at: Some(state.cancel_requested_at),
            account_id: Some(state.account_id),
            account_name: Some(state.account_name),
            account_wait_reason: Some(state.account_wait_reason),
            account_required: Some(state.account_required),
            provider: Some(state.provider),
            capacity_wait_until: Some(state.capacity_wait_until),
            requested_by: Some(state.requested_by),
            retry: Some(state.retry),
            placement: Some(Box::new(placement.replacement())),
            boundary: Some(current),
            ..Default::default()
        },
    )?;
    required(db.run(id)?, "Execution not found")
}

pub trait RunFixture {
    fn update_run_boundary_fixture(
        &self,
        id: &str,
        patch: Value,
    ) -> impl std::future::Future<Output = Result<Value>>;

    fn change_run_fixture(
        &self,
        id: &str,
        input: Value,
    ) -> impl std::future::Future<Output = Result<Value>>;
}

impl RunFixture for Store {
    async fn update_run_boundary_fixture(&self, id: &str, patch: Value) -> Result<Value> {
        self.change_run_fixture(id, patch).await
    }

    async fn change_run_fixture(&self, id: &str, input: Value) -> Result<Value> {
        let id = id.to_owned();
        self.transaction(move |db| change_run_fixture(db, &id, &input))
            .await
    }
}
