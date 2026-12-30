//! Two independent delegated conversations with a common Git revision and test plan.
use crate::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComparisonCandidate {
    #[schemars(pattern("^(codex|claude|opencode|antigravity)$"))]
    pub provider: String,
    #[schemars(length(min = 1, max = 120))]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reasoning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub speed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreviewModelComparisonInput {
    pub agent_id: AgentId,
    pub project_id: ProjectId,
    #[schemars(length(min = 2, max = 2))]
    pub candidates: Vec<ComparisonCandidate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComparisonBase {
    pub branch: String,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartModelComparisonInput {
    pub agent_id: AgentId,
    pub project_id: ProjectId,
    #[schemars(length(min = 2, max = 2))]
    pub candidates: Vec<ComparisonCandidate>,
    pub revision: String,
    #[schemars(with = "uuid::Uuid")]
    pub request_id: String,
    #[schemars(length(min = 1, max = 40000))]
    pub task: String,
    #[schemars(length(min = 1, max = 8))]
    pub tests: Vec<String>,
    #[schemars(range(min = 1, max = 2))]
    pub max_concurrent_tasks: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateModelComparisonInput {
    pub chat_id: ConversationId,
    #[schemars(pattern("^(stop|retry|choose)$"))]
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub candidate_id: Option<ConversationId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "uuid::Uuid")]
    #[ts(optional)]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelComparison {
    pub chat_id: String,
    #[schemars(length(min = 1, max = 40000))]
    pub task: String,
    #[schemars(length(min = 1, max = 8))]
    pub tests: Vec<String>,
    pub branch: String,
    pub revision: String,
    #[schemars(range(min = 1, max = 2))]
    pub max_concurrent_tasks: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub selected_id: Option<String>,
    pub stopped: bool,
    #[schemars(length(min = 2, max = 2))]
    pub candidates: Vec<ComparisonResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComparisonResult {
    pub chat_id: String,
    pub requested: ComparisonCandidate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub observed_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub observed_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub observed_selection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub observed_speed: Option<String>,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub report: Option<String>,
    pub tests: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub changed_tests: Option<bool>,
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub added: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub removed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub duration_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub queue_paused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub human_input: Option<bool>,
    pub intervened: bool,
    pub can_retry: bool,
    pub can_choose: bool,
}
