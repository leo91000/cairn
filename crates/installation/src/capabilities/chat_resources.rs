//! Attachments, execution backend and Live sessions of one conversation, for both tools.
use super::{ResumeContext, decode};
use crate::{
    error::{Error, Result},
    service::Service,
    validation::text,
};
use cairn_contracts::*;
use serde_json::Value;
use std::sync::Arc;

crate::capabilities::operations! {
    ChatResourceOperation, ChatResourceOperationId, CHAT_RESOURCE_OPERATIONS, chat_resource_operation;
    ListChatAttachments = "list_chat_attachments", "read", ListChatAttachmentsInput => ListChatAttachmentsOutput,
        "List files attached to a conversation, including files not yet sent. Paginated.";
    ReadChatAttachment = "read_chat_attachment", "read", ReadChatAttachmentInput => ReadChatAttachmentOutput,
        "Download an attachment as bounded base64 chunks. Start at offset 0, decode each data chunk and append bytes until nextOffset is null. file.digest is the SHA-256 of the complete file.";
    GetChatBackendMigration = "get_chat_backend_migration", "read", GetChatBackendMigrationInput => ChatBackendMigration,
        "Preview an explicit backend change for a conversation without changing anything. Reports authorized destinations, failure details and, while the working environment exists, the warning that the change discards its working files (history, attachments and artifacts are kept). pending is true while the change waits for the previous execution to stop. An expired environment has no working files to lose.";
    MigrateChatBackend = "migrate_chat_backend", "manage", MigrateChatBackendInput => MigrateChatBackendOutput,
        "Explicitly change a conversation backend on an authorized node. VM and native execution never share a node: with an existing working environment this is a node change, which also requires discardWorkingFiles: true. The environment expires: its working files, unpushed changes and installed tools are lost; the conversation history, attachments and artifacts are kept. The running turn stops; the conversation waits for its next message (queued messages and scheduled waits start on the destination). The first new environment waits for capacity on the destination while it stays authorized. Native provenance, administrator approvals and live management grants remain enforced. An expired environment selects its new backend without discardWorkingFiles; the next message creates an empty environment.";
    Dictate = "dictate_chat", "manage", DictationInput => DictationOutput,
        "Check available offline French dictation nodes with status. Only with explicit user consent, transcribe supplied audio on one chosen node. Returns review text only. Never accesses a microphone, another device’s drafts or lexicon. Use optional vocabulary for a reversible suggestion. No send or cloud fallback.";
    ManageLiveSession = "manage_live_session", "manage", ManageLiveSessionInput => ManageLiveSessionOutput,
        "List, open, stop or revoke access to conversation Live sessions. Share a web preview for five minutes only on explicit request. Browser and Android control links are reserved for the human viewer. Use frame or input for browser or emulator interaction outside human control. Frames are bounded base64 JPEGs with an opaque historical reference and optional normalized element bounds. Use frame with reference and marks in event for a flattened, annotated copy. Use upload_chat_attachment only after review.";
}

impl ChatResourceOperation {
    fn annotations(&self) -> Value {
        crate::capabilities::standard_annotations(self.scope == "read")
    }

    pub(crate) async fn invoke(
        &self,
        s: &Arc<Service>,
        input: Value,
        context: ResumeContext,
    ) -> Result<Value> {
        context.require_scope(self.scope)?;
        if self.id == ChatResourceOperationId::Dictate {
            return crate::dictation::manage(s, context, input).await;
        }
        if self.id == ChatResourceOperationId::ManageLiveSession {
            return crate::live_sessions::manage(s, context, input).await;
        }
        match context {
            // The apps use their own routes, with their own authorization.
            ResumeContext::Human(_) => Err(Error::forbidden("An MCP grant is required.")),
            ResumeContext::Public(..) => self.execute(s, input, None).await,
            ResumeContext::Installation(bearer) => {
                let run = crate::installation_mcp::authorize(s, &bearer).await?;
                crate::native::policy::PARENT
                    .scope(
                        text(&run, "chatId").to_owned(),
                        self.execute(s, input, Some(&bearer)),
                    )
                    .await
            }
        }
    }

    async fn execute(&self, s: &Arc<Service>, input: Value, bearer: Option<&str>) -> Result<Value> {
        use crate::mcp_server::chat_files;

        let authorize = crate::installation_mcp::management_authorization(s, bearer).await?;
        match self.id {
            ChatResourceOperationId::ListChatAttachments => {
                chat_files::list(s, decode(input)?, authorize).await
            }
            ChatResourceOperationId::ReadChatAttachment => {
                chat_files::read(s, decode(input)?, authorize).await
            }
            ChatResourceOperationId::GetChatBackendMigration => {
                let input: GetChatBackendMigrationInput = decode(input)?;
                let chat = input.chat_id.to_string();
                crate::backend_migration::preview_live(s, &chat, authorize).await
            }
            ChatResourceOperationId::MigrateChatBackend => {
                s.migrate_chat_backend_live(input, authorize).await
            }
            ChatResourceOperationId::ManageLiveSession | ChatResourceOperationId::Dictate => {
                unreachable!("served above")
            }
        }
    }
}
