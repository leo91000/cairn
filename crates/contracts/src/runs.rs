//! Execution state and wire views owned by a conversation.
use crate::*;

/// Lifecycle fields have one SQL authority (`conversation_executions`). Engine,
/// node and chat payloads stay separate at their domain boundaries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionState {
    pub chat_id: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[schemars(
        with = "String",
        pattern("^(queued|running|waiting|succeeded|failed|cancelled|interrupted)$")
    )]
    pub status: RunStatus,
    #[serde(default)]
    #[ts(type = "number")]
    pub created_at: i64,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub started_at: Option<i64>,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub finished_at: Option<i64>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub recovery_pending: bool,
    #[serde(default)]
    pub resume_available: bool,
    #[serde(default)]
    pub resume_count: u32,
    #[serde(default)]
    #[ts(type = "number | null")]
    #[ts(optional = nullable)]
    pub cancel_requested_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub account_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub account_name: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub account_wait_reason: Option<String>,
    #[serde(default)]
    #[schemars(
        with = "Option<String>",
        pattern("^(codex|claude|opencode|antigravity)$")
    )]
    #[ts(optional = nullable)]
    pub account_required: Option<AgentProvider>,
    #[serde(default)]
    #[schemars(
        with = "Option<String>",
        pattern("^(codex|claude|opencode|antigravity)$")
    )]
    #[ts(optional = nullable)]
    pub provider: Option<AgentProvider>,
    #[serde(default)]
    #[ts(type = "number | null")]
    #[ts(optional = nullable)]
    pub capacity_wait_until: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub retry: Option<Retry>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub requested_by: Option<ConversationRequester>,
}

/// Frozen conversation prompt and identity metadata captured in a conversation snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ConversationTaskSnapshot {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub native_configuration: Option<NativeConfigurationSnapshot>,
    pub task: ConversationTaskSnapshot,
    pub agent: Agent,
    pub project: Option<Project>,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub available_projects: Vec<Project>,
    #[serde(default)]
    pub skills: Vec<ConversationSkill>,
    #[serde(default)]
    pub delegation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSkill {
    pub name: String,
    pub path: String,
    pub content: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub bundle: Option<String>,
}

/// Disk admission is still pending, including while a retry prepares the workspace.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiskWait {
    pub checking: bool,
    pub node_name: Option<String>,
    /// Last measured shortfall in decimal GB, rounded up to two places.
    pub shortfall_gb: Option<String>,
}

/// Server observations for one completed execution of a composer message.
/// Queue and total start at acceptance. Activity, text and execution start at dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct TurnTiming {
    #[ts(type = "number")]
    pub queue_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub first_activity_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub first_text_ms: Option<u64>,
    #[ts(type = "number")]
    pub execution_ms: u64,
    #[ts(type = "number")]
    pub total_ms: u64,
}

/// Execution detail embedded on a conversation once it has started its first turn.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ConversationExecution {
    #[serde(flatten)]
    #[ts(flatten)]
    pub state: ExecutionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub disk_wait: Option<DiskWait>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub turn_timing: Option<TurnTiming>,
    /// When the last turn started, where `startedAt` is the start of the first one. Absent for
    /// that first turn.
    #[serde(default)]
    #[ts(type = "number | null")]
    #[ts(optional = nullable)]
    pub turn_started_at: Option<i64>,
    #[serde(default)]
    pub snapshot: Option<ConversationSnapshot>,
    #[serde(default)]
    pub isolated: bool,
    /// A completed chat can still be stopped while its native attempt closes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub native_cleanup_pending: Option<bool>,
    #[serde(default)]
    pub workspaces: Vec<ConversationWorkspace>,
    #[serde(default)]
    #[ts(type = "Record<string, number> | null")]
    #[ts(optional = nullable)]
    #[schemars(with = "Option<std::collections::BTreeMap<String, serde_json::Value>>", extend("x-kotlin-type" = "RunUsage"))]
    pub usage: Option<serde_json::Value>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub context_usage: Option<crate::ContextUsage>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub wakeup: Option<crate::ChatWakeup>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub chat_execution: Option<crate::ChatExecution>,
    #[serde(default)]
    #[schemars(with = "Option<std::collections::BTreeMap<String, serde_json::Value>>", extend("x-kotlin-type" = "TaskOutcome"))]
    #[ts(optional = nullable)]
    #[ts(type = "import('../../contracts').TaskOutcome | null")]
    pub outcome: Option<serde_json::Value>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub resources: Option<crate::ExecutionResources>,
    #[serde(default)]
    #[schemars(with = "Option<crate::NativeModeRequest>")]
    #[ts(optional = nullable)]
    #[ts(type = "import('../../nodes').NativeModeRequest | null")]
    pub native_mode: Option<serde_json::Value>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub suspended_by_exclusive: Option<crate::ExclusiveReservation>,
    /// The node's report on the conversation's local disk (`vm-image` or `native`).
    #[serde(default)]
    #[schemars(with = "Option<std::collections::BTreeMap<String, serde_json::Value>>", extend("x-kotlin-type" = "RunStorage"))]
    #[ts(optional = nullable)]
    #[ts(type = "import('../../run-boundaries').RunStorage | null")]
    pub storage: Option<serde_json::Value>,
    #[serde(default)]
    #[ts(type = "\"firecracker\" | \"native\" | null")]
    #[ts(optional = nullable)]
    pub execution_backend: Option<String>,
    /// The working environment expired; the next turn starts a fresh one.
    #[serde(default)]
    pub environment_expired: bool,
    #[serde(default)]
    #[ts(type = "number | null")]
    #[ts(optional = nullable)]
    pub environment_expired_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    #[schemars(
        with = "Option<String>",
        pattern("^(inactivity|node-change|node-revocation)$")
    )]
    pub environment_expiration_cause: Option<crate::EnvironmentExpirationCause>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub node_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub node_state: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub pinned_node_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub preferred_node_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ConversationWorkspace {
    pub project_id: String,
    pub path: String,
    #[serde(default)]
    pub revision: Option<String>,
    #[ts(type = "\"worktree\" | \"clone\" | \"copy\" | \"direct\"")]
    pub kind: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_corpus_preserves_defaults() {
        let corpus: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/fixtures/run-contracts.json"))
                .unwrap();
        for value in corpus["states"].as_array().unwrap() {
            let state: ExecutionState = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(
                serde_json::from_value::<ExecutionState>(serde_json::to_value(&state).unwrap())
                    .unwrap(),
                state
            );
        }
        for value in corpus["retries"].as_array().unwrap() {
            let retry: Retry = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(
                serde_json::from_value::<Retry>(serde_json::to_value(&retry).unwrap()).unwrap(),
                retry
            );
        }
    }
}
