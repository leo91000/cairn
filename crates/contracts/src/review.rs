//! Review operations on the authenticated conversation API and both MCP transports.
use super::{Deserialize, JsonSchema, Serialize};

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatReviewInput {
    pub chat_id: String,
    pub action: ReviewAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub side: Option<ReviewSide>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ReviewAction {
    List,
    Open,
    File,
    Guide,
    Mark,
    Draft,
    Remove,
    Send,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ReviewSide {
    Old,
    New,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChatReviewOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revisions: Option<Vec<ReviewRevision>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<ReviewRevision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<ReviewFile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drafts: Option<Vec<ReviewDraft>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guide: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<ReviewLine>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u32>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRevision {
    pub revision: String,
    pub turn_id: String,
    pub project_id: String,
    pub project_name: String,
    pub kind: String,
    pub created_at: String,
    pub status: String,
    pub base: Option<String>,
    pub head: Option<String>,
    pub warnings: Vec<String>,
    pub count: u32,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewFile {
    pub path: String,
    pub old_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_mode: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub old_no_newline: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new_no_newline: bool,
    pub kind: String,
    pub binary: bool,
    pub truncated: bool,
    pub added: u32,
    pub removed: u32,
    #[serde(default)]
    pub read: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewLine {
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewDraft {
    pub id: String,
    pub path: String,
    pub line: u32,
    pub side: ReviewSide,
    pub excerpt: String,
    pub comment: String,
    pub stale: bool,
    pub moved: bool,
}
