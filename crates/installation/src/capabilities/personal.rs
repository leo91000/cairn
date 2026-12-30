//! Read marks and snoozed conversations of one Cairn account, on HTTP and both tools.
//! An execution never acts as a person: without a delegation from an account, it is refused.
use super::{ResumeContext, decode};
use crate::{
    error::{Error, Result},
    service::Service,
};
use cairn_contracts::*;
use serde_json::Value;

crate::capabilities::operations! {
    PersonalOperation, PersonalOperationId, PERSONAL_OPERATIONS, personal_operation;
    OrganizeChats = "organize_chats", "manage", OrganizeChatsInput => OrganizeChatsOutput,
        "List or edit the authorizing account's personal conversation groups across projects. Create or rename with a name of 1 to 80 characters. Add or remove 1 to 200 active chats per call. Deleting a group keeps its conversations. Up to 100 groups and 4000 memberships. Executions have no account delegation and are refused.";
    MarkRead = "mark_read", "manage", MarkReadInput => MarkReadOutput,
        "Acknowledge conversation questions, finished turns (including errors), or blocked outcomes for the Cairn account that authorized this connection. Pass the observed readAt or finishedAt. To dismiss an active reminder include snoozedUntil and its snoozeTrigger if present. Later work stays unread. Reading does not answer a question or change execution status. Executions have no account delegation and are refused.";
    SnoozeChat = "snooze_chat", "manage", SetConversationSnoozeInput => SetConversationSnoozeOutput,
        "Snooze any conversation until a later time (up to 30 days) or restore it early, for the Cairn account that authorized this connection. For a new snooze, pass the later of lastActivityAt and readAt (falling back to the conversation finishedAt, then updatedAt) as finishedAt. Newer activity cancels a timed snooze. Use wait to return on the next question, failure or blocked outcome (attention), or when a current account quota wait ends (quota). Both use until as a fallback deadline. To restore only the observed reminder, include finishedAt, until and the trigger if present. Executions have no account delegation and are refused.";
}

/// The verified account whose personal state a request changes. A public grant
/// is bound to the account that authorized it; an execution is bound to none.
pub(crate) async fn reader(s: &Service, context: ResumeContext, scope: &str) -> Result<String> {
    context.require_scope(scope)?;
    match context {
        ResumeContext::Human(account) if !account.is_empty() => Ok(account),
        ResumeContext::Human(_) => Err(Error::unauthorized("Access through the Beacon.")),
        ResumeContext::Public(..) => crate::auth::public_account()
            .or_else(crate::native::policy::caller)
            .ok_or_else(|| Error::forbidden("This connection is not bound to a Cairn account.")),
        ResumeContext::Installation(bearer) => {
            crate::installation_mcp::authorize(s, &bearer).await?;
            Err(Error::forbidden(
                "Read marks, groups and snoozed conversations belong to a Cairn account; this execution has no delegation from one. Ask the person to do it in the Cairn apps or through their own MCP connection.",
            ))
        }
    }
}

/// The account whose personal state a listing shows, if any. Executions see none.
pub(crate) fn listing_reader(context: &ResumeContext) -> Option<String> {
    match context {
        ResumeContext::Human(account) => Some(account.clone()).filter(|a| !a.is_empty()),
        ResumeContext::Public(..) => {
            crate::auth::public_account().or_else(crate::native::policy::caller)
        }
        ResumeContext::Installation(_) => None,
    }
}

impl PersonalOperation {
    fn annotations(&self) -> Value {
        serde_json::json!({
            "readOnlyHint": false,
            "destructiveHint": self.id == PersonalOperationId::OrganizeChats,
            "idempotentHint": self.id != PersonalOperationId::OrganizeChats,
            "openWorldHint": false,
        })
    }

    pub(crate) async fn invoke(
        &self,
        s: &Service,
        input: Value,
        context: ResumeContext,
    ) -> Result<Value> {
        let account = reader(s, context, "manage").await?;
        match self.id {
            PersonalOperationId::OrganizeChats => Ok(serde_json::to_value(
                crate::organizer::organize(s, account, decode(input)?).await?,
            )?),
            PersonalOperationId::MarkRead => Ok(serde_json::to_value(
                crate::reads::mark(s, &account, decode(input)?).await?,
            )?),
            PersonalOperationId::SnoozeChat => Ok(serde_json::to_value(
                crate::reads::snooze(s, &account, decode(input)?).await?,
            )?),
        }
    }
}
