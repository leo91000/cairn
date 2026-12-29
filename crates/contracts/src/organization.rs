//! Search positions identify an occurrence in a particular revision, never an offset
//! into whatever happens to be the latest version of the text.
use crate::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum SearchSource {
    Title,
    User,
    Agent,
    Plan,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchAnchor {
    pub chat_id: ConversationId,
    pub source: SearchSource,
    pub entry_id: String,
    pub revision: String,
    pub occurrence: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchChatsInput {
    /// Require every term in the same record. Double quotes keep adjacent words together.
    #[schemars(length(min = 1, max = 200))]
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_id: Option<AgentId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub chat_id: Option<ConversationId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source: Option<SearchSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    #[schemars(length(max = 4096))]
    pub cursor: Option<String>,
    /// Revalidate one occurrence and read its surrounding passage without marking it read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub open: Option<SearchAnchor>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchHit {
    pub anchor: SearchAnchor,
    pub title: String,
    pub before: String,
    pub matched: String,
    pub after: String,
    #[schemars(range(min = 0, max = 9007199254740991_i64))]
    #[ts(type = "number")]
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchChatsOutput {
    pub hits: Vec<SearchHit>,
    /// Latest assistant timeline revision during an open, for a stable reader following live work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub latest_revision: Option<String>,
    pub next_cursor: Option<String>,
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum OrganizationAction {
    List,
    Create {
        #[schemars(length(min = 1, max = 80))]
        name: String,
    },
    Rename {
        group_id: String,
        #[schemars(length(min = 1, max = 80))]
        name: String,
    },
    Delete {
        group_id: String,
    },
    Add {
        group_id: String,
        #[schemars(length(min = 1, max = 200))]
        chat_ids: Vec<ConversationId>,
    },
    Remove {
        group_id: String,
        #[schemars(length(min = 1, max = 200))]
        chat_ids: Vec<ConversationId>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrganizeChatsInput {
    pub action: OrganizationAction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationGroup {
    pub id: String,
    pub name: String,
    pub chat_ids: Vec<ConversationId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrganizeChatsOutput {
    pub groups: Vec<ConversationGroup>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum SnoozeTrigger {
    Attention,
    Quota,
}
