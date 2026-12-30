//! Chat management shared by public MCP and revocable installation grants.
use super::chat_files::active_chat;
use crate::{
    capabilities::conversations::ChatOperationId,
    chats,
    config::now,
    conversation_lifecycle::require_active,
    error::{Error, Result, required},
    service::Service,
    store::Db,
    validation::text,
};
use serde_json::{Value, json};
use std::sync::Arc;

const PAGE_BYTES: usize = 256 * 1024;
const WAIT_PREVIEW_BYTES: usize = 8 * 1024;
const WAIT_OUTCOME_BYTES: usize = 1024;

/// Conversation metadata with a revalidated outcome for a retired wait.
fn summary(chat: &Value) -> Result<Value> {
    let mut result = json!({});
    for key in [
        "id",
        "slug",
        "revision",
        "title",
        "agentId",
        "agentName",
        "projectId",
        "projectName",
        "provider",
        "paused",
        "status",
        "accountWaitReason",
        "accountRequired",
        "lifecycle",
        "createdAt",
        "updatedAt",
        "finishedAt",
        "readAt",
        "turnReturned",
        "pendingQuestions",
        "isComparison",
        "isComparisonTrial",
        "comparisonTaskId",
        "requestedBy",
        "requester",
        "contextUsage",
        "compaction",
        "codingAgentSwitch",
        "fallback",
        "goal",
        "followups",
        "scheduledTimes",
        "environmentExpired",
        "environmentExpiredAt",
        "environmentExpirationCause",
        "environmentError",
        "error",
        "lastActivityAt",
        "pendingSideQuestions",
        "canAskSideQuestion",
        "sideQuestionReason",
        "sideQuestionUnavailable",
        "originRule",
        "personParticipated",
        "outcome",
        "snoozedUntil",
        "snoozeTrigger",
        "unread",
        "preview",
        "waitResume",
        "resolvedDeliveryIds",
    ] {
        if let Some(value) = chat.get(key) {
            result[key] = value.clone();
        }
    }
    if chat["waitResume"]["state"] == "environment_lost"
        && let Some(wakeup) = wakeup_summary(chat)
    {
        result["wakeup"] = wakeup;
    }
    Ok(serde_json::to_value(serde_json::from_value::<
        cairn_contracts::Chat,
    >(result)?)?)
}

fn wakeup_summary(chat: &Value) -> Option<Value> {
    let wakeup = &chat["wakeup"];
    if !wakeup.is_object() {
        return None;
    }
    let mut result = json!({
        "id": wakeup["id"],
        "messageId": wakeup["messageId"],
        "reason": text(wakeup, "reason").chars().take(300).collect::<String>(),
        "seconds": wakeup["seconds"],
        "createdAt": wakeup["createdAt"],
        "wakeAt": wakeup["wakeAt"],
    });
    if chat["waitResume"]["state"] == "environment_lost" {
        result["observation"] = wait_outcome_preview(&wakeup["observation"]);
        if let Some(members) = wakeup["members"].as_array() {
            let mut previews = Vec::new();
            let mut bytes = 2;
            for member in members {
                let preview =
                    json!({ "observation": wait_outcome_preview(&member["observation"]) });
                let size = super::encoded_size(&preview).unwrap_or(WAIT_PREVIEW_BYTES);
                if size + bytes + 1 > WAIT_PREVIEW_BYTES {
                    break;
                }
                bytes += size + 1;
                previews.push(preview);
            }
            result["members"] = previews.into();
        }
    }
    Some(result)
}

/// Group members are previewed once on the wakeup. Complete authorized results
/// remain readable through the run, including its chunked metadata operation.
fn wait_outcome_preview(outcome: &Value) -> Value {
    let Some(fields) = outcome.as_object() else {
        return Value::Null;
    };
    if outcome["members"].is_null()
        && super::encoded_size(outcome).is_ok_and(|bytes| bytes <= WAIT_OUTCOME_BYTES)
    {
        return outcome.clone();
    }
    let mut preview = serde_json::Map::new();
    for key in [
        "state",
        "type",
        "status",
        "mode",
        "outcomeStatus",
        "chatId",
        "jobId",
        "finishedAt",
        "wakeAt",
    ] {
        if let Some(value) = fields.get(key) {
            let value = match value {
                Value::String(value) => value.chars().take(80).collect::<String>().into(),
                Value::Number(_) | Value::Bool(_) => value.clone(),
                _ => continue,
            };
            preview.insert(key.to_owned(), value);
        }
    }
    Value::Object(preview)
}

/// Unread state and previews describe `reader`, the account that authorized the call.
fn list(db: &Db<'_>, args: &Value, reader: Option<&str>) -> Result<Value> {
    let mut chats = chats::list(db)?;
    chats.retain(|chat| {
        (args["agentId"].is_null() || chat["agentId"] == args["agentId"])
            && (args["projectId"].is_null() || chat["projectId"] == args["projectId"])
    });
    chats.sort_by(|a, b| {
        b["updatedAt"]
            .as_i64()
            .cmp(&a["updatedAt"].as_i64())
            .then_with(|| text(a, "id").cmp(text(b, "id")))
    });
    let offset = args["offset"].as_u64().unwrap() as usize;
    let limit = args["limit"].as_u64().unwrap() as usize;
    let mut page = chats
        .iter()
        .skip(offset)
        .take(limit)
        .cloned()
        .collect::<Vec<_>>();
    crate::reads::Reads::load_for(db, reader)?.chats(db, &mut page)?;
    let mut summaries = Vec::new();
    let mut bytes = 2;
    for chat in &page {
        let item = summary(chat)?;
        let size = super::encoded_size(&item)? + usize::from(!summaries.is_empty());
        if !summaries.is_empty() && bytes + size > PAGE_BYTES {
            break;
        }
        bytes += size;
        summaries.push(item);
    }
    let next = offset + summaries.len();
    Ok(json!({
        "chats": summaries,
        "nextOffset": (next < chats.len()).then_some(next),
        "hasMore": next < chats.len(),
    }))
}

fn readable(db: &Db<'_>, id: &str) -> Result<Value> {
    let detail = chats::public_detail(db, id)?;
    let mut chat = summary(&detail)?;
    if chat["wakeup"].is_null()
        && let Some(wakeup) = wakeup_summary(&detail)
    {
        chat["wakeup"] = wakeup;
    }
    if detail["execution"].is_object() {
        chat["execution"] = detail["execution"].clone();
    }
    Ok(json!({
        "chat": chat,
        "messages": detail["messages"],
        "questions": detail["questions"],
    }))
}

fn detail(db: &Db<'_>, args: &Value, reader: Option<&str>) -> Result<Value> {
    use cairn_contracts::{ChatMessagePage, ChatMessagePreview, GetChatOutput};
    let chat_id = text(args, "chatId");
    let mut detail = readable(db, chat_id)?;
    if detail["chat"]["execution"].is_object()
        && super::encoded_size(&detail["chat"]["execution"]).unwrap_or(PAGE_BYTES) > PAGE_BYTES / 2
    {
        detail["chat"]["execution"] = Value::Null;
    }
    crate::reads::Reads::load_for(db, reader)?
        .chats(db, std::slice::from_mut(&mut detail["chat"]))?;
    let history = if !chats::history_run(db, chat_id)?.is_empty() {
        let (first, _) = crate::live::event_bounds(db, chat_id)?;
        Some(crate::live::history_token(db, chat_id, first)?)
    } else {
        None
    };
    let values = detail["messages"].as_array().unwrap();
    let (messages, next) = sized_page(values, args, |value| {
        let message: cairn_contracts::ChatMessage = serde_json::from_value(value)?;
        let size = super::encoded_size(&message)?;
        let item = if size <= PAGE_BYTES {
            ChatMessagePage::Complete {
                message: Box::new(message),
            }
        } else {
            ChatMessagePage::Truncated {
                preview: ChatMessagePreview {
                    id: message.id,
                    chat_id: message.chat_id,
                    status: message.status,
                    created_at: message.created_at,
                },
                total_bytes: size
                    .try_into()
                    .map_err(|_| Error::bad("Message is too large."))?,
            }
        };
        let size = super::encoded_size(&item)?;
        Ok((item, size))
    })?;

    Ok(serde_json::to_value(GetChatOutput {
        chat: serde_json::from_value(detail["chat"].clone())?,
        messages,
        history,
        next_offset: next.map(|offset| offset as u32),
        has_more: next.is_some(),
    })?)
}

fn sized_page<T>(
    values: &[Value],
    args: &Value,
    convert: impl Fn(Value) -> Result<(T, usize)>,
) -> Result<(Vec<T>, Option<usize>)> {
    let offset = args["offset"].as_u64().unwrap() as usize;
    let limit = args["limit"].as_u64().unwrap() as usize;
    let mut items = Vec::new();
    let mut bytes = 0;
    for value in values.iter().skip(offset).take(limit) {
        let (item, size) = convert(value.clone())?;
        if !items.is_empty() && bytes + size > PAGE_BYTES {
            break;
        }
        items.push(item);
        bytes += size;
    }

    let next = offset + items.len();
    Ok((items, (next < values.len()).then_some(next)))
}

fn sized_question<T: serde::de::DeserializeOwned + serde::Serialize>(
    value: Value,
) -> Result<(T, usize)> {
    let question: T = serde_json::from_value(value)?;
    let size = super::encoded_size(&question)?;
    Ok((question, size))
}

fn question_page(values: &[Value], args: &Value) -> Result<Value> {
    let (questions, next) = sized_page(values, args, sized_question)?;
    Ok(serde_json::to_value(
        cairn_contracts::ListChatQuestionsOutput {
            questions,
            next_offset: next.map(|offset| offset as u32),
            has_more: next.is_some(),
        },
    )?)
}

fn side_question_page(detail: &Value, args: &Value) -> Result<Value> {
    let values = detail["sideQuestions"].as_array().unwrap();
    let (side_questions, next) = sized_page(values, args, sized_question)?;
    Ok(serde_json::to_value(
        cairn_contracts::ListChatSideQuestionsOutput {
            side_questions,
            next_offset: next.map(|offset| offset as u32),
            has_more: next.is_some(),
            can_ask_side_question: detail["canAskSideQuestion"] == true,
            side_question_reason: detail["sideQuestionReason"].as_str().map(str::to_owned),
            side_question_unavailable: serde_json::from_value(
                detail["sideQuestionUnavailable"].clone(),
            )?,
        },
    )?)
}

fn record_preview(record: Value, fields: &[&str]) -> Result<(Value, usize)> {
    let bytes = serde_json::to_vec(&record)?.len();
    if bytes <= PAGE_BYTES {
        return Ok((record, bytes));
    }
    let mut preview = json!({
        "truncated": true,
        "totalBytes": bytes
    });
    let mut bytes = serde_json::to_vec(&preview)?.len();
    for field in fields {
        if let Some(value) = record.get(*field) {
            let size = serde_json::to_vec(value)?.len() + field.len() + 4;
            if bytes + size <= PAGE_BYTES {
                preview[*field] = value.clone();
                bytes += size;
            }
        }
    }
    Ok((preview, bytes))
}

pub(super) fn page(values: &[Value], args: &Value, key: &str) -> Result<Value> {
    let (items, next) = sized_page(values, args, |value| {
        record_preview(value, &["id", "chatId", "status", "createdAt", "blocking"])
    })?;
    let mut result = json!({
        "nextOffset": next,
        "hasMore": next.is_some(),
    });
    result[key] = items.into();
    Ok(result)
}

fn content(db: &Db<'_>, args: &Value) -> Result<Value> {
    let input: cairn_contracts::ReadChatContentInput =
        serde_json::from_value(args.clone()).map_err(|error| Error::bad(error.to_string()))?;
    if input.event_id.is_some() || input.entry_id.is_some() || input.timeline_snapshot.is_some() {
        let chat_id = input.chat_id.to_string();
        active_chat(db, &chat_id)?;
        return super::read_chat_event_content(db, &input);
    }
    let data = readable(db, &input.chat_id.to_string())?.to_string();
    super::chunk_chat_content(&data, &input)
}

fn history(db: &Db<'_>, args: &Value) -> Result<Value> {
    let input: cairn_contracts::ReadChatHistoryInput =
        serde_json::from_value(args.clone()).map_err(|error| Error::bad(error.to_string()))?;
    let chat_id = input.chat_id.to_string();
    active_chat(db, &chat_id)?;
    let page = crate::live::history_page(db, &chat_id, input.before, &input.history, false)?;
    Ok(serde_json::to_value(super::bounded_history_window(page)?)?)
}

fn activity(db: &Db<'_>, args: &Value) -> Result<Value> {
    let input: cairn_contracts::ReadChatActivityInput =
        serde_json::from_value(args.clone()).map_err(|error| Error::bad(error.to_string()))?;
    let chat_id = input.chat_id.to_string();
    active_chat(db, &chat_id)?;
    Ok(serde_json::to_value(crate::live::activity_page(
        db, &input,
    )?)?)
}

fn timeline(db: &Db<'_>, args: &Value) -> Result<Value> {
    let input: cairn_contracts::ReadChatTimelineInput =
        serde_json::from_value(args.clone()).map_err(|error| Error::bad(error.to_string()))?;
    let chat_id = input.chat_id.to_string();
    active_chat(db, &chat_id)?;
    Ok(serde_json::to_value(super::chat_timeline(
        db, &chat_id, &input,
    )?)?)
}

/// Pauses or resumes the conversation, replaying a stopped or failed turn when needed.
pub(crate) async fn set_paused(
    s: &Arc<Service>,
    chat_id: String,
    paused: bool,
    authorize: crate::authorization::Authorization,
    commit_authority: crate::authorization::Authorization,
) -> Result<Value> {
    let check = authorize.clone();
    let replay = s
        .store
        .read({
            let chat_id = chat_id.clone();
            move |db| {
                check.authorize(db)?;
                let chat = required(db.conversation(&chat_id)?, "Chat not found")?;
                if chat.lifecycle != cairn_contracts::ConversationLifecycle::Active {
                    return Err(Error::conflict("This conversation has been deleted."));
                }

                if paused || chat.cancelled_by_deletion {
                    return Ok(None);
                }
                let Some(record) = db
                    .run_record(&chat_id)?
                    .filter(|r| r.state.status.is_resumable())
                else {
                    return Ok(None);
                };

                // A message written since the turn stopped starts the next turn instead of a replay.
                let run = record.wire()?;
                Ok((!chats::skips_replay(db, &chat_id, &run)?).then_some(run))
            }
        })
        .await?;
    if let Some(run) = replay {
        let mut resume = crate::worker::ResumeSelectionContext::default();
        if run["snapshot"]["delegation"] == "comparison" {
            // Bind catalog discovery to the failed trial turn that authorized the retry.
            resume.expected_turn_id = run["chatExecution"]["messageId"]
                .as_str()
                .map(str::to_owned);
            resume.saved_auto_catalog =
                crate::resume_selection::saved_opencode_auto_catalog(s, &run).await;
        }
        s.worker
            .resume_selected_live(s, &chat_id, resume, commit_authority.clone())
            .await?;
    }
    let result = s
        .store
        .transaction(move |db| {
            commit_authority.authorize(db)?;
            db.delete(&format!("chat-error:{chat_id}"))?;
            chats::pause_in(db, &chat_id, paused)
        })
        .await?;
    s.worker.notify();
    Ok(result)
}

pub(crate) async fn invoke(
    s: &Arc<Service>,
    operation: ChatOperationId,
    args: Value,
    management: impl Future<Output = Result<crate::authorization::Authorization>>,
    reader: Option<String>,
    member_account: Option<String>,
    delivery: chats::Delivery,
) -> Result<Value> {
    let origin = crate::native::policy::origin();
    let control = matches!(
        operation,
        ChatOperationId::ResumeChat
            | ChatOperationId::ResumeChatWait
            | ChatOperationId::SwitchChatCodingAgent
    ) || (operation == ChatOperationId::UpdateGithubLinks
        && args["action"] == "wait")
        || (operation == ChatOperationId::SetChatPaused && args["paused"] != true)
        || (operation == ChatOperationId::UpdateChatGoal && args["action"] == "resume");
    if origin.known() {
        match operation {
            ChatOperationId::CreateChat
            | ChatOperationId::StartModelComparison
            | ChatOperationId::PreviewModelComparison => {
                crate::native::policy::refresh_agent(s, text(&args, "agentId")).await?;
            }
            ChatOperationId::ForkChat
            | ChatOperationId::UpdateGithubLinks
            | ChatOperationId::UpdateChatFollowup
            | ChatOperationId::SendChatMessage
            | ChatOperationId::EditChatMessage
            | ChatOperationId::ResolveChatDelivery => {
                crate::native::policy::refresh_chat(s, text(&args, "chatId")).await?;
            }
            ChatOperationId::ResumeChat
            | ChatOperationId::ResumeChatWait
            | ChatOperationId::SwitchChatCodingAgent
            | ChatOperationId::SetChatPaused
            | ChatOperationId::UpdateChatGoal
                if control =>
            {
                crate::native::policy::refresh_chat(s, text(&args, "chatId")).await?;
            }
            _ => {}
        }
    }
    let management = management.await?;
    let control_id = control.then(|| text(&args, "chatId").to_owned());
    let commit_id = control_id.clone();
    let control_origin = origin.clone();
    let authorize = management.with_guard(move |db: &Db<'_>| -> Result<()> {
        if let Some(id) = &control_id {
            let chat = required(db.conversation_boundary(id)?, "Chat not found")?;
            crate::native::policy::chat_grant(db, &chat, &control_origin)?;
        }
        Ok(())
    });
    let member = member_account.clone();
    let authorize = if let Some(account) = member_account {
        match operation {
            ChatOperationId::UpdateModelComparison if args["action"] == "stop" => authorize,
            ChatOperationId::CreateChat
            | ChatOperationId::StartModelComparison
            | ChatOperationId::PreviewModelComparison => {
                let agent = args["agentId"]
                    .as_str()
                    .unwrap_or(crate::config::MAIN_AGENT_ID)
                    .to_owned();
                authorize.with_guard(move |db: &Db<'_>| {
                    crate::agent_access::authorize_member_agent_in(db, &account, &agent)
                })
            }
            ChatOperationId::DeleteChat | ChatOperationId::ForkChat => {
                let chat_id = text(&args, "chatId").to_owned();
                authorize.with_guard(move |db: &Db<'_>| {
                    crate::agent_access::authorize_member_chat_agent_in(db, &account, &chat_id)
                })
            }
            ChatOperationId::UpdateModelComparison
            | ChatOperationId::UpdateGithubLinks
            | ChatOperationId::UpdateChatFollowup
            | ChatOperationId::SendChatMessage
            | ChatOperationId::ResolveChatDelivery
            | ChatOperationId::ReadChatReview
            | ChatOperationId::SendChatReview
            | ChatOperationId::UpdateChatReview
            | ChatOperationId::AskChatSideQuestion
            | ChatOperationId::EditChatMessage
            | ChatOperationId::AnswerChatQuestion
            | ChatOperationId::CancelChatQuestion
            | ChatOperationId::SwitchChatCodingAgent
            | ChatOperationId::ResumeChat
            | ChatOperationId::ResumeChatWait
            | ChatOperationId::CompactChat => {
                let chat_id = text(&args, "chatId").to_owned();
                authorize.with_guard(move |db: &Db<'_>| {
                    crate::agent_access::authorize_member_chat_in(db, &account, &chat_id)
                })
            }
            ChatOperationId::UpdateChatGoal if args["action"] == "resume" => {
                let chat_id = text(&args, "chatId").to_owned();
                authorize.with_guard(move |db: &Db<'_>| {
                    crate::agent_access::authorize_member_chat_in(db, &account, &chat_id)
                })
            }
            ChatOperationId::SetChatPaused if args["paused"] != true => {
                let chat_id = text(&args, "chatId").to_owned();
                authorize.with_guard(move |db: &Db<'_>| {
                    crate::agent_access::authorize_member_chat_in(db, &account, &chat_id)
                })
            }
            ChatOperationId::SetChatPaused
            | ChatOperationId::UpdateChatGoal
            | ChatOperationId::StopChat
            | ChatOperationId::RenameChat
            | ChatOperationId::DeleteChatMessage
            | ChatOperationId::CancelChatSideQuestion
            | ChatOperationId::GetChatCodingAgentOptions
            | ChatOperationId::ListGithubLinks
            | ChatOperationId::SearchChats
            | ChatOperationId::ListChats
            | ChatOperationId::GetChat
            | ChatOperationId::ListChatQuestions
            | ChatOperationId::ListChatSideQuestions
            | ChatOperationId::ReadChatHistory
            | ChatOperationId::ReadChatActivity
            | ChatOperationId::ReadChatTimeline
            | ChatOperationId::ReadChatContent
            | ChatOperationId::GetChatShare
            | ChatOperationId::SetChatShare
            | ChatOperationId::RevokeChatShare
            | ChatOperationId::UploadChatAttachment
            | ChatOperationId::GetModelComparison
            | ChatOperationId::ManageSecretRequests
            | ChatOperationId::GetConversationRetention
            | ChatOperationId::SetConversationRetention => authorize,
        }
    } else {
        authorize
    };
    let commit_authority = {
        let source = origin.clone();
        authorize
            .clone()
            .with_publication(move |db: &Db<'_>| -> Result<()> {
                if let Some(id) = &commit_id {
                    crate::native::policy::authorize_chat_in(db, id, &source)?;
                }
                Ok(())
            })
    };
    match operation {
        ChatOperationId::StartModelComparison
        | ChatOperationId::PreviewModelComparison
        | ChatOperationId::GetModelComparison
        | ChatOperationId::UpdateModelComparison => {
            Box::pin(crate::delegation::comparison::invoke(
                s,
                operation,
                args,
                commit_authority,
                origin,
            ))
            .await
        }
        ChatOperationId::GetChatCodingAgentOptions => {
            chats::coding_agent::options_live(s, text(&args, "chatId"), authorize).await
        }
        ChatOperationId::SwitchChatCodingAgent => {
            s.switch_chat_coding_agent_live(args, authorize).await
        }
        ChatOperationId::SearchChats
        | ChatOperationId::ReadChatReview
        | ChatOperationId::ListChats
        | ChatOperationId::GetChat
        | ChatOperationId::ListChatQuestions
        | ChatOperationId::ListChatSideQuestions
        | ChatOperationId::ReadChatHistory
        | ChatOperationId::ReadChatActivity
        | ChatOperationId::ReadChatTimeline
        | ChatOperationId::ReadChatContent => {
            if let Some(reader) = reader
                .as_deref()
                .filter(|_| operation == ChatOperationId::ListChats)
            {
                crate::reads::begin(s, reader).await?;
            }
            s.store
                .read_snapshot(move |db| {
                    authorize.authorize(db)?;
                    let result = match operation {
                        ChatOperationId::SearchChats => {
                            serde_json::to_value(crate::search::search(
                                db,
                                serde_json::from_value(args)?,
                                reader.as_deref(),
                            )?)?
                        }
                        ChatOperationId::ReadChatReview => {
                            crate::review::read(db, &args, reader.as_deref())?
                        }
                        ChatOperationId::ListChats => list(db, &args, reader.as_deref())?,
                        ChatOperationId::GetChat => detail(db, &args, reader.as_deref())?,
                        ChatOperationId::ReadChatHistory => history(db, &args)?,
                        ChatOperationId::ReadChatActivity => activity(db, &args)?,
                        ChatOperationId::ReadChatTimeline => timeline(db, &args)?,
                        ChatOperationId::ReadChatContent => content(db, &args)?,
                        ChatOperationId::ListChatSideQuestions => {
                            let detail = chats::detail(db, text(&args, "chatId"))?;
                            side_question_page(&detail, &args)?
                        }
                        _ => {
                            let detail = chats::detail(db, text(&args, "chatId"))?;
                            question_page(detail["questions"].as_array().unwrap(), &args)?
                        }
                    };
                    Ok(result)
                })
                .await
        }
        ChatOperationId::SetChatPaused => {
            let chat_id = text(&args, "chatId").to_owned();
            set_paused(
                s,
                chat_id,
                args["paused"] == true,
                authorize,
                commit_authority,
            )
            .await
        }
        ChatOperationId::ListGithubLinks => {
            let input = serde_json::from_value(args)?;
            if member.is_some() {
                s.memberships
                    .verify_membership(s, std::time::Duration::from_secs(30))
                    .await?;
            }
            s.store
                .read_snapshot(move |db| {
                    authorize.authorize(db)?;
                    Ok(serde_json::to_value(chats::github::list(
                        db,
                        &input,
                        reader.as_deref(),
                        member.as_deref(),
                    )?)?)
                })
                .await
        }
        ChatOperationId::UpdateGithubLinks => {
            let input: cairn_contracts::UpdateGithubLinksInput = serde_json::from_value(args)?;
            commit_authority.recheck().await?;
            let links = s
                .store
                .transaction(move |db| {
                    if input.action == "wait" {
                        // Recording provenance may itself advance the conversation.
                        // Compare the revision the caller saw before publication.
                        commit_authority.check_local(db)?;
                        let chat = chats::conversation(db, &input.chat_id.to_string())?;
                        if input.expected_revision.as_deref() != Some(chat.revision.as_str()) {
                            return Err(Error::conflict("Conversation changed. Review the current turn before scheduling a wait."));
                        }
                    }
                    commit_authority.authorize(db)?;
                    chats::github::update(db, &input, reader.as_deref(), member.as_deref(), &origin)
                })
                .await?;
            s.worker.notify();
            s.plugins.github_changed.notify_one();
            s.plugins.conditions_changed.notify_one();
            Ok(serde_json::to_value(links)?)
        }
        ChatOperationId::UpdateChatFollowup => {
            let input = serde_json::from_value(args)?;
            let result = s
                .store
                .transaction(move |db| {
                    commit_authority.authorize(db)?;
                    chats::followups::update(db, input, &origin)
                })
                .await?;
            s.worker.notify();
            Ok(serde_json::to_value(result)?)
        }
        ChatOperationId::UpdateChatGoal => {
            let input: cairn_contracts::UpdateChatGoalInput =
                serde_json::from_value(args).map_err(|error| Error::bad(error.to_string()))?;
            let chat_id = input.chat_id.to_string();
            let authority = commit_authority.clone();
            let updated = s
                .store
                .transaction({
                    let chat_id = chat_id.clone();
                    move |db| {
                        authority.authorize(db)?;
                        chats::goals::update(db, &chat_id, input.action, &origin)
                    }
                })
                .await?;
            s.worker.notify();

            // A goal resumed in a paused conversation also resumes the conversation.
            if updated.resume_chat {
                return set_paused(s, chat_id, false, authorize, commit_authority).await;
            }
            Ok(serde_json::to_value(updated.chat)?)
        }
        ChatOperationId::ResumeChat => {
            let input: cairn_contracts::ResumeChatInput =
                serde_json::from_value(args).map_err(|error| Error::bad(error.to_string()))?;
            let chat_id = input.chat_id.to_string();
            let commit_chat_id = chat_id.clone();
            let expected_turn_id = input.turn_id;
            let mut selection = input.selection;
            if expected_turn_id
                .as_ref()
                .is_some_and(|turn| turn.is_empty() || turn.chars().count() > 200)
            {
                return Err(Error::bad("Invalid turn identifier."));
            }
            if selection.is_some() && expected_turn_id.is_none() {
                return Err(Error::bad(
                    "A turn identifier is required when selecting a model for resume.",
                ));
            }
            let check = authorize.clone();
            let check_chat_id = chat_id.clone();
            s.store
                .read(move |db| {
                    check.authorize(db)?;
                    let chat =
                        required(db.conversation_boundary(&check_chat_id)?, "Chat not found")?;
                    require_active(&chat)?;
                    required(db.run_state(&check_chat_id)?, "Run not found")?;
                    Ok(())
                })
                .await?;
            let selected_resume = selection.is_some();
            let mut run = s.store.run(&chat_id).await?;
            let saved_auto_catalog =
                if !selected_resume && crate::resume_selection::has_saved_opencode_auto(&run) {
                    let preflight_id = chat_id.clone();
                    let preflight_authority = authorize.clone();
                    run = s
                        .store
                        .read(move |db| {
                            preflight_authority.authorize(db)?;
                            required(db.run(&preflight_id)?, "Run not found")
                        })
                        .await?;
                    crate::resume_selection::saved_opencode_auto_catalog(s, &run).await
                } else {
                    None
                };
            let selected_provider = if let Some(selection) = selection.as_mut() {
                let expected_turn_id = expected_turn_id.as_deref().ok_or_else(|| {
                    Error::bad("A turn identifier is required when selecting a model for resume.")
                })?;
                Some(crate::resume_selection::validate(s, &run, selection, expected_turn_id).await?)
            } else {
                None
            };
            let resume_authority = commit_authority.with_publication(move |db| {
                let chat = required(db.conversation_boundary(&commit_chat_id)?, "Chat not found")?;
                require_active(&chat)?;
                Ok(())
            });
            s.worker
                .resume_selected_live(
                    s,
                    &chat_id,
                    crate::worker::ResumeSelectionContext {
                        expected_turn_id,
                        selection,
                        selected_provider,
                        saved_auto_catalog,
                    },
                    resume_authority,
                )
                .await
        }
        ChatOperationId::CancelChatQuestion => {
            let native = crate::native::policy::chat_authorization(text(&args, "chatId"));
            s.question_cancel_live(
                text(&args, "chatId"),
                text(&args, "questionId"),
                commit_authority.with_publication(native),
            )
            .await
        }
        ChatOperationId::AnswerChatQuestion => {
            s.question_answer_live(
                text(&args, "chatId"),
                text(&args, "questionId"),
                args["answer"].clone(),
                commit_authority,
            )
            .await
        }
        ChatOperationId::AskChatSideQuestion => {
            let question = serde_json::from_value(args["question"].clone())?;
            s.side_question_ask_live(text(&args, "chatId"), question, authorize)
                .await
        }
        ChatOperationId::CancelChatSideQuestion => {
            s.side_question_cancel_live(
                text(&args, "chatId"),
                text(&args, "sideQuestionId"),
                authorize,
            )
            .await
        }
        ChatOperationId::DeleteChat => {
            s.chat_delete_live(
                text(&args, "chatId"),
                args["confirm"] == true,
                commit_authority,
            )
            .await
        }
        ChatOperationId::CompactChat => {
            // Compaction starts model work: the conversation's own grant is checked when it commits.
            s.chat_compact_live(text(&args, "chatId"), commit_authority)
                .await
        }
        ChatOperationId::StopChat => {
            s.worker
                .stop_chat_live(s, text(&args, "chatId"), commit_authority)
                .await
        }
        ChatOperationId::ResumeChatWait => {
            let mut accepted = s
                .worker
                .resume_chat_wait_live(
                    s,
                    text(&args, "chatId"),
                    text(&args, "wakeupId"),
                    commit_authority,
                )
                .await?;
            accepted["wakeup"] = wakeup_summary(&accepted).unwrap_or(Value::Null);
            Ok(accepted)
        }
        ChatOperationId::ForkChat
        | ChatOperationId::CreateChat
        | ChatOperationId::UpdateChatReview
        | ChatOperationId::SendChatReview
        | ChatOperationId::SendChatMessage
        | ChatOperationId::EditChatMessage
        | ChatOperationId::ResolveChatDelivery
        | ChatOperationId::DeleteChatMessage
        | ChatOperationId::RenameChat => {
            if origin.known() {
                if operation == ChatOperationId::CreateChat {
                    crate::native::policy::refresh_agent(s, text(&args, "agentId")).await?;
                } else if matches!(
                    operation,
                    ChatOperationId::SendChatMessage
                        | ChatOperationId::SendChatReview
                        | ChatOperationId::EditChatMessage
                        | ChatOperationId::ResolveChatDelivery
                ) {
                    crate::native::policy::refresh_chat(s, text(&args, "chatId")).await?;
                }
            }
            let result = s
                .store
                .transaction(move |db| {
                    commit_authority.authorize(db)?;
                    let id = text(&args, "chatId");
                    match operation {
                        ChatOperationId::ForkChat => chats::fork(db, &args, &origin),
                        ChatOperationId::CreateChat => chats::create_as(db, args, &origin),
                        ChatOperationId::UpdateChatReview | ChatOperationId::SendChatReview => {
                            let account = reader.as_deref().ok_or_else(|| {
                                Error::forbidden("Personal review requires a Cairn account.")
                            })?;
                            crate::review::update(db, &args, account, &origin)
                        }
                        ChatOperationId::SendChatMessage => chats::send_with_delivery(
                            db,
                            id,
                            chats::parse_message(args["message"].clone())?,
                            None,
                            &origin,
                            delivery,
                        ),
                        ChatOperationId::EditChatMessage => {
                            let mut message = args["message"].clone();
                            message["id"] = args["messageId"].clone();
                            let message = chats::parse_edit(message)?;
                            chats::edit_as(db, id, text(&args, "messageId"), Some(message), &origin)
                        }
                        ChatOperationId::ResolveChatDelivery => chats::resolve_delivery(
                            db,
                            id,
                            text(&args, "messageId"),
                            args["resend"] == true,
                            &origin,
                        ),
                        ChatOperationId::DeleteChatMessage => {
                            chats::edit_as(db, id, text(&args, "messageId"), None, &origin)
                        }
                        ChatOperationId::RenameChat => {
                            let title = text(&args, "title").trim();
                            if title.is_empty() || title.chars().any(char::is_control) {
                                return Err(Error::bad(
                                    "Choose a nonempty title without control characters.",
                                ));
                            }
                            if title.chars().count() > 90 {
                                return Err(Error::bad("Choose a title of at most 90 characters."));
                            }
                            let mut chat = required(db.conversation(id)?, "Chat not found")?;
                            if chat.lifecycle != cairn_contracts::ConversationLifecycle::Active {
                                return Err(Error::conflict("This conversation has been deleted."));
                            }
                            if chat.revision != text(&args, "revision") {
                                return Err(Error::conflict(
                                    "This conversation changed. Reload before renaming.",
                                ));
                            }
                            if chat.last_activity_at.is_none() {
                                chat.last_activity_at = Some(chat.updated_at);
                            }
                            chat.title = title.to_owned();
                            chat.updated_at = now();
                            let saved = db.save_conversation(&chat)?;
                            // The title is the person's from now on: automatic titles stop for good.
                            crate::chat_titles::set_manual(db, id)?;
                            Ok(serde_json::to_value(saved)?)
                        }
                        _ => unreachable!("not a transactional chat command"),
                    }
                })
                .await?;
            s.worker.notify();
            Ok(result)
        }
        ChatOperationId::GetChatShare
        | ChatOperationId::SetChatShare
        | ChatOperationId::RevokeChatShare
        | ChatOperationId::UploadChatAttachment
        | ChatOperationId::ManageSecretRequests
        | ChatOperationId::GetConversationRetention
        | ChatOperationId::SetConversationRetention => Err(Error::not_found("Unknown tool")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_preserves_returned_turns_and_pending_switches() {
        let mut chat = json!({ "id": "chat" });
        assert!(summary(&chat).unwrap().get("turnReturned").is_none());

        chat["turnReturned"] = true.into();
        assert_eq!(summary(&chat).unwrap()["turnReturned"], true);

        chat["codingAgentSwitch"] = json!({ "provider": "codex", "error": null });
        assert_eq!(
            summary(&chat).unwrap()["codingAgentSwitch"],
            chat["codingAgentSwitch"]
        );

        chat["fallback"] = json!({
            "provider": "codex",
            "model": "gpt-6-sol",
            "reasoning": "",
            "speed": "",
            "reason": "usage",
            "at": 1,
        });
        assert_eq!(summary(&chat).unwrap()["fallback"], chat["fallback"]);
    }

    #[test]
    fn sized_pages_keep_an_oversized_first_item_and_resume_after_it() {
        let values = [json!("skipped"), json!("large"), json!("last")];
        let args = json!({ "offset": 1, "limit": 2 });
        let (items, next) =
            sized_page(&values, &args, |value| Ok((value, PAGE_BYTES + 1))).unwrap();
        assert_eq!(items, [json!("large")]);
        assert_eq!(next, Some(2));

        let args = json!({ "offset": next, "limit": 2 });
        let (items, next) = sized_page(&values, &args, |value| Ok((value, 1))).unwrap();
        assert_eq!(items, [json!("last")]);
        assert_eq!(next, None);
    }

    #[test]
    fn retired_wait_preview_stays_bounded_with_large_plugin_observations() {
        let plugin = json!({
            "state": "completed", "type": "github_workflow",
            "pluginResult": { "payload": "\"".repeat(60_000) },
        });
        let job = json!({
            "state": "completed", "type": "job_finished", "jobId": "job",
            "jobResult": { "receipt": { "exitCode": 0 } },
        });
        let mut outcomes = vec![plugin; 4];
        outcomes.push(job.clone());
        let chat = json!({
            "waitResume": { "state": "environment_lost" },
            "wakeup": {
                "id": "wake", "messageId": "turn", "reason": "Wait", "seconds": 1,
                "createdAt": 1, "wakeAt": 2,
                "observation": {
                    "state": "completed", "type": "group", "mode": "all",
                    "members": outcomes.iter().map(|result| json!({ "result": result })).collect::<Vec<_>>(),
                },
                "members": outcomes.iter().map(|result| json!({ "observation": result })).collect::<Vec<_>>(),
            },
        });
        let preview = wakeup_summary(&chat).unwrap();
        let envelope = json!({
            "content": [{ "type": "text", "text": serde_json::to_string(&preview).unwrap() }],
            "structuredContent": { "chat": { "wakeup": preview, "waitResume": chat["waitResume"] } },
        });
        assert!(super::super::encoded_size(&envelope).unwrap() < WAIT_PREVIEW_BYTES);
        let wakeup: cairn_contracts::ChatWakeup = serde_json::from_value(preview.clone()).unwrap();
        assert_eq!(wakeup.progress.observation.unwrap().state, "completed");
        assert!(preview["observation"]["members"].is_null());
        assert!(preview["members"][0]["observation"]["pluginResult"].is_null());
        assert_eq!(preview["members"][4]["observation"], job);
    }
}
