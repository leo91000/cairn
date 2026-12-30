//! Conversation commands and public views.
use crate::*;
use std::collections::BTreeMap;

wire_status! {
    /// Deletion is immediate and irreversible (ADR-0096): a deleted conversation is
    /// hidden until its cleanup claims it, then purging until its records are gone.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
    pub enum ConversationLifecycle {
        #[default]
        Active => "active",
        Deleted => "deleted",
        Purging => "purging",
    }
}

wire_enum! {
    /// Why a conversation's working environment expired.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
    pub enum EnvironmentExpirationCause {
        Inactivity => "inactivity",
        NodeChange => "node-change",
        NodeRevocation => "node-revocation",
    }
}

impl EnvironmentExpirationCause {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "inactivity" => Some(Self::Inactivity),
            "node-change" => Some(Self::NodeChange),
            "node-revocation" => Some(Self::NodeRevocation),
            _ => None,
        }
    }

    /// Completes "Environment removed …" in status events and agent warnings.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Inactivity => "after inactivity",
            Self::NodeChange => "when the conversation changed node",
            Self::NodeRevocation => "when its node was revoked",
        }
    }
}

wire_status! {
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
    pub enum MessageMode {
        #[default]
        Queue => "queue",
        Steer => "steer",
    }
}

wire_status! {
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
    pub enum MessageStatus {
        #[default]
        Queued => "queued",
        Sending => "sending",
        Delivered => "delivered",
        Cancelled => "cancelled",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UploadChatAttachmentInput {
    #[serde(deserialize_with = "uuid_string")]
    #[schemars(with = "uuid::Uuid")]
    pub chat_id: String,
    #[serde(deserialize_with = "uuid_string")]
    #[schemars(with = "uuid::Uuid")]
    pub attachment_id: String,
    #[schemars(length(min = 1, max = 180))]
    pub name: String,
    #[schemars(length(max = 13981016))]
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatAttachment {
    pub id: String,
    #[serde(default)]
    pub chat_id: String,
    pub name: String,
    #[ts(type = "number")]
    #[serde(default)]
    #[schemars(range(min = 0, max = 41943040))]
    pub size: u64,
    #[serde(default = "binary_media")]
    pub media_type: String,
    #[schemars(pattern("^(image|file)$"))]
    #[serde(default = "file_kind")]
    #[ts(type = r#""image" | "file""#)]
    pub kind: String,
    #[serde(default)]
    pub digest: String,
    #[serde(default)]
    #[ts(type = "number")]
    #[serde(deserialize_with = "nonnegative_wire")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    #[schemars(pattern("^(|codex|claude|opencode|antigravity|acp)$"))]
    #[ts(type = r#""" | import('../../accounts').Provider"#)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub reasoning: String,
    /// A plan turn request. Absent on messages saved before plan turns, which never were.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub plan: bool,
    /// Unconfirmed implementation approvals require a fresh review of the proposed plan.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub requires_plan_approval: bool,
    #[serde(default)]
    pub speed: String,
    #[serde(default)]
    #[schemars(with = "String", pattern("^(queue|steer)$"))]
    pub mode: MessageMode,
    #[serde(default)]
    #[schemars(with = "String", pattern("^(queued|sending|delivered|cancelled)$"))]
    pub status: MessageStatus,
    #[serde(default)]
    #[ts(type = "number")]
    #[serde(deserialize_with = "nonnegative_wire")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub created_at: i64,
    #[serde(default)]
    pub attachments: Vec<ChatAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub question_id: Option<String>,
    /// The person a failed or stopped turn returned this unsent message to. Only their
    /// composer restores it; messages from rules and agents are returned to nobody.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub returned_to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatRequester {
    pub chat_id: String,
    #[serde(default)]
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ConversationRequester {
    pub chat_id: String,
    #[serde(default)]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatCompaction {
    pub supported: bool,
    pub running: bool,
    pub available: bool,
    pub reason: Option<String>,
}

wire_status! {
    /// Where a conversation's goal stands.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
    pub enum ChatGoalStatus {
        /// Cairn starts another turn whenever one succeeds without completing the goal.
        Active => "active",
        /// A person paused the goal, or stopped the conversation.
        Paused => "paused",
        /// The agent reported that it cannot progress without someone else.
        Blocked => "blocked",
        /// The goal used all its automatic turns.
        Limited => "limited",
        Completed => "completed",
    }
}

/// An objective the conversation pursues over several turns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatGoal {
    pub objective: String,
    #[schemars(
        with = "String",
        pattern("^(active|paused|blocked|limited|completed)$")
    )]
    pub status: ChatGoalStatus,
    /// Why the agent completed the goal or cannot progress.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub note: Option<String>,
    /// Automatic turns started since the goal was set or last resumed.
    pub turns: u32,
    pub max_turns: u32,
    #[ts(type = "number")]
    #[serde(deserialize_with = "nonnegative_wire")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub created_at: i64,
    #[ts(type = "number")]
    #[serde(deserialize_with = "nonnegative_wire")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub updated_at: i64,
}

wire_status! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
    pub enum ChatGoalAction {
        Pause => "pause",
        Resume => "resume",
        Clear => "clear",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateChatGoalInput {
    pub chat_id: ConversationId,
    #[schemars(with = "String", pattern("^(pause|resume|clear)$"))]
    pub action: ChatGoalAction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatFollowup {
    pub id: String,
    pub revision: String,
    pub text: String,
    #[ts(type = "number")]
    #[schemars(range(min = 1_i64, max = 253402300799999_i64))]
    pub at: i64,
    pub suggestion: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateChatFollowupInput {
    pub chat_id: ConversationId,
    #[serde(deserialize_with = "uuid_string")]
    #[schemars(with = "uuid::Uuid")]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revision: Option<String>,
    #[schemars(pattern("^(schedule|suggest|send|cancel)$"))]
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    #[schemars(length(min = 1, max = 4000))]
    pub text: Option<String>,
    /// Unix milliseconds, in the future.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    #[schemars(range(min = 1_i64, max = 253402300799999_i64))]
    pub at: Option<i64>,
}

/// Where a scheduled wait whose result or deadline arrived stands while the turn that
/// scheduled it has not ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum ChatWaitResumeState {
    /// The turn showed progress recently, runs a tool, a managed job of the run still runs,
    /// or the turn holds input it claimed: it may still end by itself, or needs Stop.
    WaitingForTurn,
    /// The turn showed no progress for the bounded delay since `idleSince`: it blocks the
    /// continuation, which a person can resume explicitly.
    Blocked,
    /// A resume was requested: Cairn stops that turn, then continues with the wait's result
    /// once the turn has stopped and the conversation is not paused.
    Stopping,
    /// The turn's environment was retired before this wait could continue.
    /// The result is retained for the conversation.
    EnvironmentLost,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatWaitResume {
    /// The pending wakeup this state belongs to.
    pub wakeup_id: String,
    #[schemars(
        with = "String",
        pattern("^(waiting_for_turn|blocked|stopping|environment_lost)$")
    )]
    pub state: ChatWaitResumeState,
    /// The latest progress Cairn observed from the turn, or the wait's registration.
    #[ts(type = "number")]
    pub idle_since: i64,
    /// When a person asked to resume, while Cairn stops the turn.
    #[serde(default)]
    #[ts(optional = nullable, type = "number | null")]
    pub requested_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    #[ts(type = "number")]
    #[serde(default)]
    #[serde(deserialize_with = "nonnegative_wire")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub context_tokens: i64,
    #[ts(type = "number | null")]
    #[serde(default)]
    #[serde(deserialize_with = "optional_wire_integer")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub context_window: Option<i64>,
    #[ts(type = "number | null")]
    #[serde(default)]
    #[serde(deserialize_with = "optional_wire_integer")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub cached_tokens: Option<i64>,
    #[serde(default)]
    pub estimated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct CodingAgentSwitch {
    #[schemars(with = "String", pattern("^(codex|claude|opencode|antigravity|acp)$"))]
    pub provider: AgentProvider,
    pub error: Option<String>,
    /// Set when Cairn moves the turn to its agent's fallback, instead of a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub automatic: Option<bool>,
}

wire_enum! {
    /// Why a conversation left its model for its agent's fallback: its accounts reached
    /// their usage limit, none is signed in and active, or none offers the model.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
    pub enum ChatFallbackReason {
        Usage => "usage",
        Account => "account",
        Model => "model",
    }
}

/// The model a conversation used before Cairn moved it to its agent's fallback.
/// Choose it for the next message to go back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatFallback {
    #[schemars(with = "String", pattern("^(codex|claude|opencode|antigravity|acp)$"))]
    pub provider: AgentProvider,
    pub model: String,
    pub reasoning: String,
    pub speed: String,
    #[schemars(with = "String", pattern("^(usage|account|model)$"))]
    pub reason: ChatFallbackReason,
    #[serde(deserialize_with = "wire_integer")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    #[ts(type = "number")]
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatRuleOrigin {
    pub rule_id: HookRuleId,
    pub rule_name: String,
    #[serde(default)]
    pub schedule: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    /// This conversation groups two model trials. Fetch results separately.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub is_comparison: bool,
    /// Unselected trial. Scheduled messages and automatic goals require selection first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub is_comparison_trial: bool,
    /// Detail only. The generated trial message may be withdrawn but cannot be edited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub comparison_task_id: Option<String>,
    /// Confirmed send times for the calendar. Message bodies are detail-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number[]")]
    pub scheduled_times: Option<Vec<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub followups: Option<Vec<ChatFollowup>>,
    pub id: String,
    /// Resolved selection for the next implicit message, including changed defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_selection: Option<crate::CodingAgentPreferences>,
    /// Present while the conversation runs on the fallback's coding agent, or on its model when
    /// both models belong to one coding agent. Read with the conversation: lists leave it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fallback: Option<ChatFallback>,
    /// A Stop holds the answers still queued: unlike others, they start nothing while paused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub answers_held: Option<bool>,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    #[schemars(with = "String", pattern("^(active|deleted|purging)$"))]
    pub lifecycle: ConversationLifecycle,
    #[serde(default)]
    #[ts(type = "number")]
    #[serde(deserialize_with = "nonnegative_wire")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub created_at: i64,
    #[serde(default)]
    #[ts(type = "number")]
    #[serde(deserialize_with = "nonnegative_wire")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub updated_at: i64,
    #[serde(default)]
    #[ts(optional = nullable, type = "number | null")]
    #[serde(deserialize_with = "optional_wire_integer")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub last_activity_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable, type = "number | null")]
    #[serde(deserialize_with = "optional_wire_integer")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub finished_at: Option<i64>,
    /// Latest visible question or finished turn to acknowledge, independently of its status.
    #[serde(default)]
    #[ts(optional = nullable, type = "number | null")]
    #[serde(deserialize_with = "optional_wire_integer")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub read_at: Option<i64>,
    /// The last turn's own message went back to its author: that turn cannot be resumed,
    /// and sending the message again continues the conversation (ADR-0091).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub turn_returned: bool,
    #[serde(default)]
    pub unread: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub lifecycle_error: Option<String>,
    /// The working environment expired; history and published files remain, and the
    /// next message starts a fresh environment.
    #[serde(default)]
    pub environment_expired: bool,
    #[serde(default, deserialize_with = "optional_wire_integer")]
    #[ts(optional = nullable, type = "number | null")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub environment_expired_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    #[schemars(
        with = "Option<String>",
        pattern("^(inactivity|node-change|node-revocation)$")
    )]
    pub environment_expiration_cause: Option<EnvironmentExpirationCause>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub environment_error: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub requested_by: Option<ConversationRequester>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub requester: Option<ChatRequester>,
    /// The hook rule (including a clock schedule) that started this conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub origin_rule: Option<ChatRuleOrigin>,
    /// True once any person has written in this conversation.
    #[serde(default)]
    pub person_participated: bool,
    /// Reported outcome of the conversation's latest turn. Since ADR-0099 agents report only
    /// `blocked`; a successful turn without one is complete, and `completed` clears a block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<std::collections::BTreeMap<String, serde_json::Value>>", extend("x-kotlin-type" = "TaskOutcome"))]
    #[ts(optional = nullable)]
    #[ts(type = "import('../../contracts').TaskOutcome | null")]
    pub outcome: Option<serde_json::Value>,
    /// The calling account's snooze deadline, in epoch milliseconds, until it is acknowledged.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_wire_integer"
    )]
    #[schemars(range(min = 1_i64, max = 9007199254740991_i64))]
    #[ts(optional = nullable, type = "number | null")]
    pub snoozed_until: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub snooze_trigger: Option<SnoozeTrigger>,
    #[serde(default)]
    #[ts(optional = nullable)]
    #[schemars(
        with = "Option<String>",
        pattern("^(codex|claude|opencode|antigravity|acp)$")
    )]
    pub provider: Option<AgentProvider>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub context_usage: Option<ContextUsage>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub compaction: Option<ChatCompaction>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub coding_agent_switch: Option<CodingAgentSwitch>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub preview: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub account_wait_reason: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    #[schemars(
        with = "Option<String>",
        pattern("^(codex|claude|opencode|antigravity|acp)$")
    )]
    pub account_required: Option<AgentProvider>,
    #[serde(default)]
    pub pending_questions: u32,
    /// Side questions still waiting for an answer.
    #[serde(default)]
    pub pending_side_questions: u32,
    /// The running reply's coding agent can answer a side question now.
    #[serde(default)]
    pub can_ask_side_question: bool,
    /// Why a side question cannot be asked now, when it cannot.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub side_question_reason: Option<String>,
    /// The case `side_question_reason` explains, for clients that word it themselves.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub side_question_unavailable: Option<SideQuestionUnavailable>,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default)]
    pub project_name: Option<String>,
    #[serde(default = "idle")]
    #[schemars(
        with = "String",
        pattern("^(idle|queued|running|waiting|succeeded|failed|cancelled|interrupted)$")
    )]
    pub status: ConversationStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub suspended_by_exclusive: Option<crate::ExclusiveReservation>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub wakeup: Option<ChatWakeup>,
    /// A wakeup whose result or deadline arrived while the turn that scheduled it still runs.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub wait_resume: Option<ChatWaitResume>,
    /// The objective the conversation pursues, until it is cleared or replaced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub goal: Option<ChatGoal>,
    #[serde(default)]
    pub questions: Vec<ChatQuestion>,
    /// Explanations asked beside the running reply, oldest first.
    #[serde(default)]
    pub side_questions: Vec<ChatSideQuestion>,
    #[serde(default)]
    #[ts(type = "import('../../contracts').ConversationExecution | null")]
    pub execution: Option<ConversationExecution>,
    #[serde(default)]
    pub messages: Vec<ChatMessage>,
    /// Retire local sends even when a client missed the whole unconfirmed delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resolved_delivery_ids: Option<Vec<String>>,
}

fn idle() -> ConversationStatus {
    ConversationStatus::Idle
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(transparent)]
#[schemars(inline)]
pub struct ConversationId(
    #[serde(deserialize_with = "uuid_string")]
    #[schemars(with = "uuid::Uuid")]
    pub String,
);

impl std::fmt::Display for ConversationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

// Client-generated identities are case-sensitive persisted keys. Validate the UUID
// without changing its spelling, including when replaying a version-12 command.
pub(crate) fn uuid_string<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let value = String::deserialize(deserializer)?;
    uuid::Uuid::parse_str(&value).map_err(serde::de::Error::custom)?;
    Ok(value)
}

fn uuid_strings<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    let values = Vec::<String>::deserialize(deserializer)?;
    for value in &values {
        uuid::Uuid::parse_str(value).map_err(serde::de::Error::custom)?;
    }
    Ok(values)
}

fn main_agent() -> AgentId {
    AgentId(uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap())
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateChatInput {
    #[serde(default = "main_agent")]
    pub agent_id: AgentId,
    #[serde(default)]
    pub project_id: Option<ProjectId>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatInput {
    pub chat_id: ConversationId,
}

/// A transient acceptance precondition for the explicit Implement action.
/// Retried accepted message IDs return their original result before checking freshness.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanApproval {
    #[schemars(length(max = 200))]
    pub source_id: String,
    #[schemars(length(max = 120))]
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CancelChatOutput {
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResumeChatInput {
    pub chat_id: ConversationId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 200))]
    #[ts(optional = nullable)]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub selection: Option<crate::ResumeExecutionSelection>,
}

/// Resume a ready scheduled wait whose previous turn blocks it, guarded by the wakeup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResumeChatWaitInput {
    pub chat_id: ConversationId,
    #[schemars(length(min = 1, max = 200))]
    pub wakeup_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessageInput {
    /// One reviewed false positive in the apps. Unavailable through management tools.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub allow_sensitive_text: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub plan_approval: Option<PlanApproval>,
    #[serde(deserialize_with = "uuid_string")]
    #[schemars(with = "uuid::Uuid")]
    pub id: String,
    #[serde(default)]
    #[schemars(length(max = 50000))]
    pub text: String,
    #[serde(default, deserialize_with = "uuid_strings")]
    #[schemars(with = "Vec<uuid::Uuid>", length(max = 8))]
    pub attachment_ids: Vec<String>,
    #[serde(default)]
    #[schemars(with = "String", pattern("^(queue|steer)$"))]
    pub mode: MessageMode,
    #[serde(default)]
    #[schemars(pattern("^(|codex|claude|opencode|antigravity|acp)$"))]
    pub provider: String,
    #[serde(default)]
    #[schemars(
        length(max = 120),
        pattern(r"^(?:[\w./:\[\]-]*|[\w-]+/[\w./:\[\]@+-]+)$")
    )]
    pub model: String,
    #[serde(default)]
    #[schemars(pattern("^(?:[a-z][a-z0-9_-]*)?$"), length(max = 40))]
    pub reasoning: String,
    /// Plan turn: the agent explores and proposes an approach without changing files, using
    /// shell network access or calling tools with external effects. Send a later message
    /// without plan to implement it. Unavailable with OpenCode.
    #[serde(default)]
    pub plan: bool,
    /// Makes the text the conversation's goal, replacing any previous one: Cairn starts
    /// further turns until the agent reports it complete or blocked. At most 4000 characters.
    /// The message waits for its own turn. Incompatible with plan. Ignored when editing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub goal: bool,
    #[serde(default)]
    #[schemars(pattern("^(?:[a-z][a-z0-9_-]*)?$"), length(max = 40))]
    pub speed: String,
}

/// The longest goal, repeated to the agent at every turn.
pub const GOAL_CHARS: usize = 4000;

impl ChatMessageInput {
    pub fn validate(&mut self) -> Result<(), String> {
        if let Some(approval) = &self.plan_approval
            && (approval.source_id.is_empty()
                || approval.source_id.len() > 200
                || approval.revision.is_empty()
                || approval.revision.len() > 120
                || self.plan
                || self.mode != MessageMode::Queue)
        {
            return Err("Invalid plan approval.".into());
        }
        self.text = self.text.trim().to_owned();
        self.model = self.model.trim().to_owned();
        if self.text.chars().count() > 50000
            || self.model.chars().count() > 120
            || self.attachment_ids.len() > 8
        {
            return Err("Message or attachment selection is too large.".into());
        }
        if self.text.is_empty() && self.attachment_ids.is_empty() {
            return Err("Write a message or attach a file".into());
        }
        if self.goal {
            if self.plan || self.plan_approval.is_some() {
                return Err("A goal cannot start with a plan turn.".into());
            }
            if self.text.is_empty() {
                return Err("Describe the goal.".into());
            }
            if self.text.chars().count() > GOAL_CHARS {
                return Err(format!(
                    "Describe the goal in at most {GOAL_CHARS} characters."
                ));
            }
        }
        if !matches!(
            self.provider.as_str(),
            "" | "codex" | "claude" | "opencode" | "antigravity" | "acp"
        ) {
            return Err("Invalid coding agent.".into());
        }
        if !valid_model_id(
            &self.model,
            matches!(self.provider.as_str(), "" | "opencode"),
        ) {
            return Err("Invalid model.".into());
        }
        for (label, value) in [("reasoning", &self.reasoning), ("speed", &self.speed)] {
            if !valid_effort_or_speed(value) {
                return Err(format!("Invalid {label}."));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendChatMessageInput {
    pub chat_id: ConversationId,
    pub message: ChatMessageInput,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForkChatInput {
    pub chat_id: ConversationId,
    #[serde(deserialize_with = "uuid_string")]
    #[schemars(with = "uuid::Uuid")]
    pub request_id: String,
    /// Inclusive source event of a delivered user or finished assistant timeline card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1_i64, max = 9007199254740991_i64))]
    #[ts(type = "number | null")]
    pub event_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RenameChatInput {
    pub chat_id: ConversationId,
    pub revision: String,
    #[schemars(length(min = 1, max = 90))]
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChatPausedInput {
    pub chat_id: ConversationId,
    pub paused: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmChatInput {
    pub chat_id: ConversationId,
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolveChatDeliveryInput {
    pub chat_id: ConversationId,
    #[serde(deserialize_with = "uuid_string")]
    #[schemars(with = "uuid::Uuid")]
    pub message_id: String,
    /// Queue a new copy, or dismiss the unresolved delivery without replay.
    pub resend: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatDeliveryResolution {
    pub resent_message_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatMessageReference {
    pub chat_id: ConversationId,
    #[serde(deserialize_with = "uuid_string")]
    #[schemars(with = "uuid::Uuid")]
    pub message_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditChatMessageInput {
    pub chat_id: ConversationId,
    #[serde(deserialize_with = "uuid_string")]
    #[schemars(with = "uuid::Uuid")]
    pub message_id: String,
    pub message: EditChatMessage,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditChatMessage {
    /// One reviewed false positive in the apps. Unavailable through management tools.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub allow_sensitive_text: bool,
    #[serde(default)]
    #[schemars(length(max = 50000))]
    pub text: String,
    #[serde(default, deserialize_with = "uuid_strings")]
    #[schemars(with = "Vec<uuid::Uuid>", length(max = 8))]
    pub attachment_ids: Vec<String>,
    #[serde(default)]
    #[schemars(with = "String", pattern("^(queue|steer)$"))]
    pub mode: MessageMode,
    #[serde(default)]
    #[schemars(pattern("^(|codex|claude|opencode|antigravity|acp)$"))]
    pub provider: String,
    #[serde(default)]
    #[schemars(
        length(max = 120),
        pattern(r"^(?:[\w./:\[\]-]*|[\w-]+/[\w./:\[\]@+-]+)$")
    )]
    pub model: String,
    #[serde(default)]
    #[schemars(pattern("^(?:[a-z][a-z0-9_-]*)?$"), length(max = 40))]
    pub reasoning: String,
    /// Plan turn request; an edit without it keeps the stored one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "boolean")]
    pub plan: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_speed"
    )]
    #[ts(optional, type = "string")]
    #[schemars(with = "String", pattern("^(?:[a-z][a-z0-9_-]*)?$"), length(max = 40))]
    pub speed: Option<String>,
}

fn optional_speed<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

fn page_limit() -> u8 {
    50
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListChatsInput {
    #[serde(default)]
    pub offset: u32,
    #[serde(default = "page_limit")]
    #[schemars(range(min = 1, max = 100))]
    pub limit: u8,
    #[serde(default)]
    pub agent_id: Option<AgentId>,
    #[serde(default)]
    pub project_id: Option<ProjectId>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GetChatInput {
    pub chat_id: ConversationId,
    #[serde(default)]
    pub offset: u32,
    #[serde(default = "page_limit")]
    #[schemars(range(min = 1, max = 100))]
    pub limit: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadChatContentInput {
    /// Export the zero-based Markdown table in an assistant timeline card as CSV.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub table_index: Option<u32>,
    pub chat_id: ConversationId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1_i64, max = 9007199254740991_i64))]
    #[ts(type = "number | null")]
    pub event_id: Option<i64>,
    /// Read a complete interpreted timeline card instead of a raw event or chat document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 1024))]
    pub entry_id: Option<String>,
    /// Immutable card reference returned with a truncated timeline preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_snapshot: Option<Box<crate::TimelineEntry>>,
    #[serde(default, deserialize_with = "wire_integer")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    #[ts(type = "number")]
    pub offset: i64,
    #[serde(default)]
    #[schemars(pattern("^[a-f0-9]{64}$"))]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatContentOutput {
    pub chat_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null")]
    pub event_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    pub encoding: String,
    pub format: String,
    #[ts(type = "number")]
    pub offset: i64,
    #[ts(type = "number")]
    pub total_bytes: i64,
    pub sha256: String,
    pub data: String,
    #[ts(type = "number | null")]
    pub next_offset: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ListChatsOutput {
    pub chats: Vec<Chat>,
    pub next_offset: Option<u32>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeleteChatMessageOutput {
    pub deleted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatMessagePage {
    Complete {
        message: Box<ChatMessage>,
    },
    Truncated {
        preview: ChatMessagePreview,
        total_bytes: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessagePreview {
    pub id: String,
    pub chat_id: String,
    #[schemars(with = "String", pattern("^(queued|sending|delivered|cancelled)$"))]
    pub status: MessageStatus,
    #[ts(type = "number")]
    #[serde(deserialize_with = "nonnegative_wire")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct GetChatOutput {
    pub chat: Chat,
    pub messages: Vec<ChatMessagePage>,
    /// Retained-history revision for read_chat_history windows when execution history exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub history: Option<String>,
    pub next_offset: Option<u32>,
    pub has_more: bool,
}

fn binary_media() -> String {
    "application/octet-stream".into()
}

fn file_kind() -> String {
    "file".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatExecution {
    pub message_id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<ChatAttachment>,
    #[serde(default)]
    pub recovery: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub context: Option<String>,
    /// A plan turn: the agent explores and proposes without changing anything.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub plan: bool,
    /// The previous turn of this run was a plan turn, whose engine mode may persist.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub after_plan: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    #[schemars(pattern("^compact$"))]
    pub operation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub previous: Option<CompactionReply>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct CompactionReply {
    pub summary: Option<String>,
    #[ts(type = "number | null")]
    #[serde(deserialize_with = "optional_wire_integer")]
    #[schemars(range(min = 0_i64, max = 9007199254740991_i64))]
    pub finished_at: Option<i64>,
    #[schemars(with = "Option<BTreeMap<String, serde_json::Value>>", extend("x-kotlin-type" = "TaskOutcome"))]
    #[ts(type = "import('../../contracts').TaskOutcome | null")]
    pub outcome: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct CodingAgentChoice {
    #[schemars(with = "String", pattern("^(codex|claude|opencode|antigravity|acp)$"))]
    pub provider: AgentProvider,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct CodingAgentOptions {
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    #[schemars(
        with = "Option<String>",
        pattern("^(codex|claude|opencode|antigravity|acp)$")
    )]
    pub provider: Option<AgentProvider>,
    #[serde(default)]
    pub choices: Vec<CodingAgentChoice>,
    #[serde(default)]
    pub switching: Option<CodingAgentSwitch>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwitchChatCodingAgentInput {
    pub chat_id: ConversationId,
    #[serde(deserialize_with = "uuid_string")]
    #[schemars(with = "uuid::Uuid")]
    pub request_id: String,
    #[schemars(length(min = 1, max = 200))]
    pub turn_id: String,
    #[schemars(with = "String", pattern("^(codex|claude|opencode|antigravity|acp)$"))]
    pub provider: AgentProvider,
}

fn nonnegative_wire<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    let value = crate::wire_integer(deserializer)?;
    if value < 0 {
        return Err(serde::de::Error::custom(
            "Expected a nonnegative wire integer",
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversation_contract_corpus() {
        let corpus: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/conversation-contracts.json"
        ))
        .unwrap();
        for value in corpus["uploads"].as_array().unwrap() {
            let upload: UploadChatAttachmentInput = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(upload).unwrap(), *value);
        }
        for value in corpus["invalidUploads"].as_array().unwrap() {
            assert!(serde_json::from_value::<UploadChatAttachmentInput>(value.clone()).is_err());
        }
        for value in corpus["creates"].as_array().unwrap() {
            serde_json::from_value::<CreateChatInput>(value.clone()).unwrap();
        }
        for value in corpus["messages"].as_array().unwrap() {
            let mut command: ChatMessageInput = serde_json::from_value(value.clone()).unwrap();
            command.validate().unwrap();
            let encoded = serde_json::to_value(command).unwrap();
            assert_eq!(encoded["id"], value["id"]);
            if value.get("attachmentIds").is_some() {
                assert_eq!(encoded["attachmentIds"], value["attachmentIds"]);
            }
        }
        for value in corpus["invalidMessages"]
            .as_array()
            .unwrap()
            .iter()
            .chain(corpus["serverInvalidMessages"].as_array().unwrap())
        {
            let result = serde_json::from_value::<ChatMessageInput>(value.clone());
            assert!(
                result.is_err() || result.unwrap().validate().is_err(),
                "{value}"
            );
        }
        for value in corpus["edits"].as_array().unwrap() {
            serde_json::from_value::<EditChatMessage>(value.clone()).unwrap();
        }
        for value in corpus["invalidEdits"].as_array().unwrap() {
            assert!(serde_json::from_value::<EditChatMessage>(value.clone()).is_err());
        }
        for value in corpus["views"].as_array().unwrap() {
            let view: Chat = serde_json::from_value(value.clone()).unwrap();
            serde_json::from_value::<Chat>(serde_json::to_value(view).unwrap()).unwrap();
        }
        for value in corpus["invalidViews"].as_array().unwrap() {
            assert!(
                serde_json::from_value::<Chat>(value.clone()).is_err(),
                "{value}"
            );
        }
        for value in corpus["executions"].as_array().unwrap() {
            let execution: ChatExecution = serde_json::from_value(value.clone()).unwrap();
            serde_json::from_value::<ChatExecution>(serde_json::to_value(execution).unwrap())
                .unwrap();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationRetention {
    #[schemars(range(min = 0, max = 36500))]
    pub inactivity_days: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 65535))]
    pub native_reserve_gi_b: Option<u16>,
}

impl Default for ConversationRetention {
    fn default() -> Self {
        Self {
            inactivity_days: 7,
            native_reserve_gi_b: Some(64),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetConversationRetentionInput {
    #[schemars(range(min = 0, max = 36500))]
    pub inactivity_days: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 65535))]
    pub native_reserve_gi_b: Option<u16>,
    /// Compatibility with clients that reserved 8 GiB per standard start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 4))]
    pub native_start_reserve: Option<u8>,
}

impl SetConversationRetentionInput {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.inactivity_days > 36500 {
            return Err("Choose a whole number of days from 0 to 36500.");
        }
        if self.native_reserve_gi_b.is_some() && self.native_start_reserve.is_some() {
            return Err("Specify only one native disk reserve.");
        }
        if self.native_start_reserve.is_some_and(|starts| starts > 4) {
            return Err("Choose a whole number of reserved starts from 0 to 4.");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
pub struct GetConversationRetentionInput {}

wire_enum! {
    #[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS)]
    pub enum ConversationStatus {
        Idle => "idle",
        Queued => "queued",
        Running => "running",
        Waiting => "waiting",
        Succeeded => "succeeded",
        Failed => "failed",
        Cancelled => "cancelled",
        Interrupted => "interrupted",
    }
}

/// One revocable, unlisted live conversation link. Times are Unix milliseconds.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatShare {
    pub token: Option<String>,
    pub public_url: Option<String>,
    #[ts(type = "number | null")]
    pub expires_at: Option<i64>,
}

/// One message as a conversation link publishes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharedMessage {
    pub id: String,
    /// Who wrote it.
    #[ts(type = "'user' | 'agent'")]
    #[schemars(regex(pattern = "^(user|agent)$"))]
    pub role: String,
    pub text: String,
    /// The text answers questions the agent asked, in their stored form.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub answers: bool,
    #[ts(type = "number")]
    pub created_at: i64,
    /// Where the text continues, when this section does not hold all of it.
    #[ts(type = "number | null")]
    pub next_offset: Option<u64>,
}

/// One version of a file as a conversation link publishes it: enough to show and download
/// it. Its address needs its own identifier; those of its conversation, message and key stay out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharedFile {
    pub id: String,
    /// Versions of one file have the same number.
    #[ts(type = "number")]
    pub file: u64,
    /// Files published with one answer have the same number.
    #[ts(type = "number")]
    pub answer: u64,
    #[ts(type = "number")]
    pub version: u64,
    pub title: String,
    pub name: String,
    #[ts(type = "'image' | 'video' | 'audio' | 'pdf' | 'markdown' | 'code' | 'file'")]
    #[schemars(regex(pattern = "^(image|video|audio|pdf|markdown|code|file)$"))]
    pub kind: String,
    pub media_type: String,
    #[ts(type = "number")]
    pub size: u64,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "'pending' | 'ready' | 'unavailable' | 'none'")]
    #[schemars(regex(pattern = "^(pending|ready|unavailable|none)$"))]
    pub preview_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable, type = "number")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable, type = "number")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub excerpt: Option<String>,
}

/// A page of what a conversation link publishes: messages and files, never activity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharedConversation {
    pub title: String,
    /// When the link stops working, in Unix milliseconds.
    #[ts(type = "number")]
    pub expires_at: i64,
    pub messages: Vec<SharedMessage>,
    /// Cursor of the earlier page, when older messages remain.
    #[ts(type = "number | null")]
    pub before: Option<i64>,
    /// The latest time shown on an earlier message, if there is one. Files published after it
    /// come with these messages, the others with earlier ones.
    #[ts(type = "number | null")]
    pub previous_at: Option<i64>,
    /// Every published version, on the latest page only.
    pub files: Vec<SharedFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChatShareInput {
    pub chat_id: ConversationId,
    #[serde(default = "default_share_hours")]
    #[schemars(range(min = 1, max = 720))]
    pub expires_in_hours: u32,
}

fn default_share_hours() -> u32 {
    24
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct GithubProject {
    pub project_id: String,
    pub repository: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct GithubLink {
    pub chat_id: String,
    pub project_id: String,
    pub repository: String,
    pub number: i32,
    #[schemars(pattern("^(pull|issue)$"))]
    pub kind: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mergeable: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub checks: Option<String>,
    pub blocking: Vec<String>,
    pub events: Vec<String>,
    pub alerts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub observed_at: Option<i64>,
    pub unavailable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct GithubLinks {
    pub links: Vec<GithubLink>,
    pub projects: Vec<GithubProject>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListGithubLinksInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub chat_id: Option<ConversationId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub number: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub alerts_only: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateGithubLinksInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<String>,
    pub chat_id: ConversationId,
    #[schemars(pattern("^(link|unlink|refresh|remind|ack|wait)$"))]
    pub action: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub repository: Option<String>,
    #[schemars(pattern("^(pull|issue)$"))]
    pub kind: String,
    pub number: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub events: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub timeout_seconds: Option<i32>,
}
