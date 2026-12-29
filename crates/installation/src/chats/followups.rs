//! One-shot messages. Nothing enters the dispatch queue until the deadline.
use super::*;
use crate::{
    conversation_writers::{self, EntryWriter},
    native::policy::Origin,
    rules::engine::conversations as hooks,
};
use cairn_contracts::{ChatFollowup, UpdateChatFollowupInput};

#[derive(Deserialize, Serialize)]
struct Pending {
    item: ChatFollowup,
    person: Option<String>,
    depth: u32,
}

fn prefix(chat: &str) -> String {
    format!("followup:{chat}:")
}

// Fixed-width deadlines let the worker seek just the due range of the KV index.
fn deadline(chat: &str, item: &ChatFollowup) -> String {
    format!("followup-due:{:015}:{chat}:{}", item.at, item.id)
}

pub(super) fn list(db: &Db<'_>, chat: &str) -> Result<Vec<ChatFollowup>> {
    let mut items: Vec<_> = db
        .keys_as::<Pending>(&prefix(chat))?
        .into_iter()
        .map(|(_, p)| p.item)
        .collect();
    items.sort_by_key(|item| item.at);
    Ok(items)
}

pub(super) fn times(db: &Db<'_>, chat: &str) -> Result<Option<Vec<i64>>> {
    db.kv_as(&format!("followup-times:{chat}"))
}

pub(crate) fn has_scheduled(db: &Db<'_>, chat: &str) -> Result<bool> {
    Ok(times(db, chat)?.is_some())
}

pub(crate) fn was_scheduled(db: &Db<'_>, chat: &str, message: &str) -> Result<bool> {
    Ok(db
        .kv(&format!("followup-delivered:{chat}:{message}"))?
        .is_some())
}

fn refresh(db: &Db<'_>, chat: &Conversation) -> Result<()> {
    let times: Vec<_> = list(db, &chat.id)?
        .into_iter()
        .filter(|item| !item.suggestion)
        .map(|item| item.at)
        .collect();
    let key = format!("followup-times:{}", chat.id);
    if times.is_empty() {
        db.delete(&key)?;
    } else {
        db.set_as(&key, &times, None)?;
    }
    db.save_conversation(chat)?;
    Ok(())
}

pub(crate) fn clear(db: &Db<'_>, chat: &str) -> Result<()> {
    for item in list(db, chat)? {
        db.delete(&deadline(chat, &item))?;
    }
    for key in [
        prefix(chat),
        format!("followup-used:{chat}:"),
        format!("followup-delivered:{chat}:"),
    ] {
        db.0.execute(
            "DELETE FROM kv WHERE key>=?1 AND key<?2",
            rusqlite::params![key, format!("{key}\u{10ffff}")],
        )?;
    }
    db.delete(&format!("followup-times:{chat}"))
}

fn remove(db: &Db<'_>, chat: &str, item: &ChatFollowup) -> Result<()> {
    db.delete(&deadline(chat, item))?;
    db.delete(&format!("{}{}", prefix(chat), item.id))?;
    // A delayed retry of creation cannot resurrect a cancelled or sent message.
    db.set_as(&format!("followup-used:{chat}:{}", item.id), &true, None)
}

pub(crate) fn update(
    db: &Db<'_>,
    input: UpdateChatFollowupInput,
    origin: &Origin,
) -> Result<ChatFollowup> {
    let chat_id = input.chat_id.to_string();
    let mut chat = conversation(db, &chat_id)?;
    require_live(&chat)?;
    if crate::delegation::comparison::is_parent(db, &chat_id)?
        || crate::delegation::comparison::trial(db, &chat_id)?
    {
        return Err(Error::conflict(
            "Choose a candidate before scheduling follow-ups in its conversation.",
        ));
    }

    let key = format!("{}{}", prefix(&chat_id), input.id);
    let current = db.kv_as::<Pending>(&key)?;
    let previous = current.as_ref().map(|p| &p.item);
    let suggestion = input.action == "suggest";
    // The installation tool can also direct conversations. Check the caller's
    // live setting there, even when the target is another agent.
    if let Origin::Run(source) | Origin::DelegatedTask(source) = origin
        && input.action != "cancel"
    {
        let run = required(db.run(source)?, "Source conversation not found")?;
        let agent = required(db.agent(crate::nodes::run_agent(&run))?, "Agent not found")?;
        match agent.settings.followup_mode.as_deref() {
            Some("disabled") => return Err(Error::forbidden("Agent follow-ups are disabled.")),
            Some("ask") if !suggestion => {
                return Err(Error::forbidden("This agent can only suggest follow-ups."));
            }
            _ => {}
        }

        // A follow-up cannot schedule another one in the same conversation,
        // even through the installation tool.
        if source == &chat_id && input.action == "schedule" {
            let turn = text(&run["chatExecution"], "messageId");
            if was_scheduled(db, source, turn)?
                || conversation_writers::person(db, source, turn)?.is_none()
            {
                return Err(Error::forbidden(
                    "Only a turn started by a person may automatically schedule a follow-up.",
                ));
            }
        }
    }

    let body = input.text.as_deref().unwrap_or_default().trim();
    if let Some(item) = previous {
        if input.revision.is_none()
            && matches!(input.action.as_str(), "schedule" | "suggest")
            && item.text == body
            && Some(item.at) == input.at
            && suggestion == item.suggestion
        {
            return Ok(item.clone());
        }
        if input.revision.as_ref() != Some(&item.revision) {
            return Err(Error::conflict(
                "This scheduled message changed. Review it again.",
            ));
        }
    } else if input.revision.is_some()
        || db
            .kv(&format!("followup-used:{chat_id}:{}", input.id))?
            .is_some()
    {
        return Err(Error::conflict(
            "This scheduled message is no longer pending.",
        ));
    }

    let writer = EntryWriter::of(origin);
    if matches!(input.action.as_str(), "send" | "cancel") {
        let item = required(previous, "Scheduled message not found")?;
        if input.action == "send" {
            send_as_in(
                db,
                &chat_id,
                json!({ "id": id(), "text": item.text }),
                origin,
            )?;
            chat = conversation(db, &chat_id)?;
        } else {
            conversation_writers::record_entry(db, &chat_id, &writer)?;
        }
        remove(db, &chat_id, item)?;
        refresh(db, &chat)?;
        return Ok(item.clone());
    }

    let at = input.at.unwrap_or_default();
    if !matches!(input.action.as_str(), "schedule" | "suggest")
        || at <= now()
        || at > 253_402_300_799_999
        || body.is_empty()
        || body.chars().count() > 4000
    {
        return Err(Error::bad(
            "Choose a future time and write a message of up to 4000 characters.",
        ));
    }
    sensitive_text::check(body)?;
    if previous.is_none() && list(db, &chat_id)?.len() >= MAX_UNDELIVERED {
        return Err(Error::conflict(
            "Remove a scheduled message or suggestion first.",
        ));
    }
    // A proposed instruction also comes from its author. A later click must
    // never turn an outside agent's contribution into single-person provenance.
    authorize_conversation(db, &mut chat, origin)?;
    conversation_writers::record_entry(db, &chat_id, &writer)?;
    if let Some(item) = previous {
        db.delete(&deadline(&chat_id, item))?;
    }
    let item = ChatFollowup {
        id: input.id,
        revision: id(),
        at,
        text: body.into(),
        suggestion,
    };
    let pending = Pending {
        item,
        person: match writer {
            EntryWriter::Person(account) => Some(account),
            _ => None,
        },
        depth: hooks::origin_depth(db, origin)?,
    };
    db.set_as(&key, &pending, None)?;
    if !suggestion {
        db.set_as(
            &deadline(&chat_id, &pending.item),
            &(&chat_id, &pending.item.id),
            None,
        )?;
    }
    refresh(db, &chat)?;
    Ok(pending.item)
}

fn due(db: &Db<'_>, time: i64) -> Result<Vec<(String, String)>> {
    let mut stmt = db.0.prepare_cached(
        "SELECT data FROM kv WHERE key >= 'followup-due:' AND key < ? ORDER BY key",
    )?;
    let rows = stmt.query_map([format!("followup-due:{:015}:", time + 1)], |r| {
        r.get::<_, String>(0)
    })?;
    rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
}

// The deadline, revision and queue change share a writer transaction. The original
// direction is already part of the chat's provenance. Ordinary admission checks the
// current agent, workspace and native grants when this queued message starts.
fn promote(db: &Db<'_>, chat_id: &str, request: &str, time: i64) -> Result<()> {
    let key = format!("{}{request}", prefix(chat_id));
    let Some(pending) = db.kv_as::<Pending>(&key)? else {
        return Ok(());
    };
    let item = pending.item;
    let mut chat = conversation(db, chat_id)?;
    if item.suggestion
        || item.at > time
        || chat.paused
        || chat.wakeup.is_some()
        || chat.lifecycle != ConversationLifecycle::Active
    {
        return Ok(());
    }
    let count: i64 = db.0.query_row(
        "SELECT count(*) FROM chat_messages WHERE chat_id=? AND status IN ('queued','sending')",
        [chat_id],
        |r| r.get(0),
    )?;
    if count >= MAX_UNDELIVERED as i64 {
        return Ok(());
    }

    let msg: Message = serde_json::from_value(json!({
        "id": id(),
        "chatId": chat_id,
        "text": item.text,
        "mode": "queue",
        "status": "queued",
        "createdAt": time,
    }))?;
    let origin = pending
        .person
        .map_or_else(|| Origin::Run(chat_id.into()), Origin::Human);
    db.save_message(&msg)?;
    // Keep the author's identity for attribution, separately from who launched the turn.
    db.set_as(
        &format!("followup-delivered:{chat_id}:{}", msg.id),
        &true,
        None,
    )?;
    conversation_writers::record_message(db, chat_id, &msg.id, &EntryWriter::of(&origin))?;
    hooks::record_input_at_depth(db, chat_id, &msg.id, &origin, pending.depth)?;
    if implementation_prompt(&msg.text) {
        db.set_as(&format!("message-approval:{}", msg.id), &false, None)?;
    }
    remove(db, chat_id, &item)?;
    touch(&mut chat);
    refresh(db, &chat)
}

pub(super) async fn dispatch(s: &Service) -> Result<()> {
    for (chat, request) in s.store.read(|db| due(db, now())).await? {
        if let Err(error) = s
            .store
            .transaction(move |db| promote(db, &chat, &request, now()))
            .await
        {
            tracing::warn!(%error, "Could not queue scheduled message");
        }
    }
    Ok(())
}

pub(crate) fn tool() -> Value {
    json!({
        "name": "schedule_followup",
        "description": "Arrange a useful one-time check later in this conversation. Provide a stable UUID id, a self-contained message and at in Unix milliseconds. Cairn applies this agent’s follow-up setting. If suggestion is true, tell the user that approval is needed. Otherwise the message is already scheduled. Other messages do not cancel it. This does not defer the current turn. For continuing unfinished work use wait_for.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": { "type": "string", "format": "uuid" },
                "text": { "type": "string", "minLength": 1, "maxLength": 4000 },
                "at": { "type": "integer", "minimum": 1, "maximum": 253402300799999_i64 }
            },
            "required": ["id", "text", "at"],
            "additionalProperties": false
        }
    })
}

pub(crate) async fn for_agent(s: &Service, bearer: &str, args: &Value) -> Result<Value> {
    if !jsonschema::is_valid(&tool()["inputSchema"], args) {
        return Err(Error::bad("Invalid scheduled message."));
    }
    let mut args = crate::run_output::payload(args, &[]);
    let bearer = bearer.to_owned();
    s.store
        .transaction(move |db| {
            let run = crate::project_workspaces::authorize_in(db, &bearer)?;
            let chat = text(&run, "chatId");
            let agent = required(db.agent(crate::nodes::run_agent(&run))?, "Agent not found")?;
            let ask = agent.settings.followup_mode.as_deref() == Some("ask");
            args["action"] = if ask { "suggest" } else { "schedule" }.into();
            args["chatId"] = chat.into();
            let input = serde_json::from_value(args).map_err(|e| Error::bad(e.to_string()))?;
            let item = update(db, input, &Origin::Run(chat.into()))?;
            Ok(serde_json::to_value(item)?)
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    fn request(chat: &str, at: i64) -> UpdateChatFollowupInput {
        serde_json::from_value(json!({
            "chatId": chat,
            "id": id(),
            "action": "schedule",
            "at": at,
            "text": "Check the error rate"
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn a_followup_survives_other_messages_and_restart_and_is_queued_once() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let at = now() + 172_800_000;
        let (chat, request) = store
            .transaction(move |db| {
                let chat = id();
                db.save_conversation_boundary(&json!({ "id": chat }))?;
                let input = request(&chat, at);
                let origin = Origin::Human("member".into());
                let item = update(db, input.clone(), &origin)?;
                assert_eq!(item, update(db, input.clone(), &origin)?);
                assert!(due(db, at - 1)?.is_empty());
                assert!(!db.has_pending_messages(&chat)?);
                db.save_message(&serde_json::from_value(json!({
                    "chatId": chat, "id": id(), "text": "Another message", "status": "delivered",
                }))?)?;
                let mut paused = conversation(db, &chat)?;
                paused.paused = true;
                db.save_conversation(&paused)?;
                promote(db, &chat, &item.id, at)?;
                assert!(!db.has_pending_messages(&chat)?);
                Ok((chat, input))
            })
            .await
            .unwrap();
        drop(store);
        Store::open(root.path())
            .unwrap()
            .transaction(move |db| {
                let mut resumed = conversation(db, &chat)?;
                resumed.paused = false;
                db.save_conversation(&resumed)?;
                assert_eq!(due(db, at)?, vec![(chat.clone(), request.id.clone())]);
                for _ in 0..2 {
                    promote(db, &chat, &request.id, at + 100)?;
                }
                assert!(due(db, at + 100)?.is_empty());
                assert!(times(db, &chat)?.is_none());
                let messages = db.conversation_messages(&chat)?;
                assert_eq!(messages.len(), 2);
                assert_eq!(messages[1].status, MessageStatus::Queued);
                assert_eq!(messages[1].mode, MessageMode::Queue);
                assert!(was_scheduled(db, &chat, &messages[1].id)?);
                assert!(!was_scheduled(db, &chat, &messages[0].id)?);
                assert_eq!(
                    conversation_writers::person(db, &chat, &messages[1].id)?.as_deref(),
                    Some("member")
                );
                assert!(update(db, request, &Origin::Unknown).is_err());
                clear(db, &chat)?;
                assert!(!was_scheduled(db, &chat, &messages[1].id)?);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn stopping_or_deleting_a_requester_holds_scheduled_messages_in_idle_tasks() {
        let root = tempfile::tempdir().unwrap();
        Store::open(root.path())
            .unwrap()
            .transaction(|db| {
                for delete in [false, true] {
                    let parent = id();
                    let child = id();
                    db.save_conversation_boundary(&json!({ "id": parent }))?;
                    db.save_conversation_boundary(&json!({ "id": child }))?;
                    db.save_lineage(
                        &child,
                        Some(&cairn_contracts::ConversationRequester {
                            chat_id: parent.clone(),
                            request_id: None,
                        }),
                    )?;

                    let at = now() + 100_000;
                    let item = update(db, request(&child, at), &Origin::Human("member".into()))?;
                    if delete {
                        crate::conversation_lifecycle::delete(db, &parent, true)?;
                    } else {
                        crate::worker::control::stop_descendants_in(
                            db,
                            &parent,
                            &std::collections::HashSet::new(),
                            |_| Ok(()),
                        )?;
                    }

                    let task = conversation(db, &child)?;
                    assert_eq!(task.requested_by.is_none(), delete);
                    assert!(task.paused);
                    promote(db, &child, &item.id, at)?;
                    assert!(!db.has_pending_messages(&child)?);
                    assert_eq!(times(db, &child)?, Some(vec![at]));
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn proposals_need_confirmation_and_stale_mutations_do_not_change_the_queue() {
        let root = tempfile::tempdir().unwrap();
        Store::open(root.path())
            .unwrap()
            .transaction(|db| {
                let chat = id();
                db.save_conversation_boundary(&json!({ "id": chat }))?;
                let at = now() + 100_000;
                let mut input = request(&chat, at);
                input.action = "suggest".into();
                let origin = Origin::Human("member".into());
                let suggestion = update(db, input.clone(), &origin)?;
                assert!(due(db, at)?.is_empty());
                input.revision = Some(suggestion.revision);
                input.action = "schedule".into();
                let confirmed = update(db, input.clone(), &origin)?;
                assert_eq!(times(db, &chat)?, Some(vec![at]));
                input.at = Some(at + 100);
                assert!(update(db, input.clone(), &origin).is_err());
                input.revision = Some(confirmed.revision);
                let edited = update(db, input.clone(), &origin)?;
                promote(db, &chat, &edited.id, at)?;
                assert!(!db.has_pending_messages(&chat)?);
                input.action = "cancel".into();
                input.revision = Some(edited.revision);
                update(db, input, &origin)?;
                assert!(list(db, &chat)?.is_empty());
                update(db, request(&chat, at), &origin)?;
                clear(db, &chat)?;
                assert!(due(db, at + 100)?.is_empty());
                assert!(times(db, &chat)?.is_none());
                Ok(())
            })
            .await
            .unwrap();
    }
}
