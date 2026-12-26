//! Attachments, execution backend and Live sessions of one conversation, as management
//! operations. The apps reach them through their own routes, so no client is generated.
//!
//! These inputs drop unknown fields instead of refusing them, as they always have.
use crate::{ChatAttachment, ConversationId, NodeId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListChatAttachmentsInput {
    pub chat_id: ConversationId,
    #[serde(default)]
    #[schemars(range(min = 0_u64, max = 9007199254740991_u64))]
    pub offset: u64,
    #[serde(default = "page_limit")]
    #[schemars(range(min = 1_u32, max = 100_u32))]
    pub limit: u32,
}

fn page_limit() -> u32 {
    50
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListChatAttachmentsOutput {
    /// Attachment metadata. A record too large for the page is a marked preview.
    pub attachments: Vec<Map<String, Value>>,
    pub next_offset: Option<u64>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadChatAttachmentInput {
    pub chat_id: ConversationId,
    #[serde(deserialize_with = "crate::conversations::uuid_string")]
    #[schemars(with = "uuid::Uuid")]
    pub attachment_id: String,
    #[serde(default)]
    #[schemars(range(min = 0_u64, max = 9007199254740991_u64))]
    pub offset: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadChatAttachmentOutput {
    pub file: ChatAttachment,
    pub encoding: String,
    pub offset: u64,
    pub total_bytes: u64,
    pub data: String,
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GetChatBackendMigrationInput {
    pub chat_id: ConversationId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ChatBackend {
    Native,
    Firecracker,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChatBackendDestination {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChatBackendMigration {
    pub chat_id: String,
    pub from_backend: ChatBackend,
    pub to_backend: ChatBackend,
    pub required: bool,
    pub optional: bool,
    pub environment_expired: bool,
    pub warning: Option<String>,
    pub nodes: Vec<ChatBackendDestination>,
    pub reason: Option<String>,
    pub pending: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MigrateChatBackendInput {
    pub chat_id: ConversationId,
    pub node_id: NodeId,
    pub backend: ChatBackend,
    #[schemars(extend("const" = true))]
    pub confirm: bool,
    #[serde(default)]
    pub discard_working_files: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        length(max = 32),
        inner(length(min = 1, max = 40), pattern(r"^[A-Za-z0-9_:./-]+$"))
    )]
    pub required_tags: Option<Vec<String>>,
}

impl MigrateChatBackendInput {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !self.confirm {
            return Err("Confirm the backend change with confirm: true.");
        }
        let tags = self.required_tags.as_deref().unwrap_or_default();
        let valid = |tag: &String| {
            (1..=40).contains(&tag.len())
                && tag
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_:./-".contains(&byte))
        };
        if tags.len() > 32 || !tags.iter().all(valid) {
            return Err("Invalid required tags.");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MigrateChatBackendOutput {
    pub status: String,
    pub chat_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum LiveSessionAction {
    List,
    Open,
    Share,
    Stop,
    Revoke,
    Frame,
    Input,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ManageLiveSessionInput {
    pub chat_id: ConversationId,
    pub action: LiveSessionAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(pattern("^[a-f0-9]{32}$"))]
    pub id: Option<String>,
    /// Set action to tap (x,y), swipe (x,y,endX,endY), key (key) or text (text). Browsers support navigate (url). Android also supports dark (enabled), rotate (rotation 0–3), resolution (size 720x1280, 1080x1920 or reset) and location (lat,lon).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<Map<String, Value>>,
}

/// The gateway's answer for the action: sessions, a link, a frame or a state.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ManageLiveSessionOutput {
    #[serde(flatten)]
    pub answer: Map<String, Value>,
}
