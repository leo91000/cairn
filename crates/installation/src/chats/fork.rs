//! A fork is a new conversation seeded with inert, public transcript entries.
//! Never resume a source checkpoint or feed its pending input to another agent.
use super::*;
use crate::conversation_writers::{EntryWriter, record_entry};
use cairn_contracts::{TimelineContent, TimelineState};

pub(crate) fn fork(
    db: &Db<'_>,
    args: &Value,
    origin: &crate::native::policy::Origin,
) -> Result<Value> {
    let source = conversation(db, text(args, "chatId"))?;
    require_live(&source)?;
    let history_grant =
        crate::native::policy::chat_grant(db, &serde_json::to_value(&source)?, origin)?;

    let request = uuid::Uuid::parse_str(text(args, "requestId"))
        .map_err(|_| Error::bad("Invalid fork request ID."))?;
    let key = format!("chat-fork:{request}");
    let cutoff = args["eventId"].as_i64();
    if let Some(receipt) = db.kv(&key)? {
        if receipt["source"] != source.id || receipt["eventId"] != args["eventId"] {
            return Err(Error::conflict("This fork request ID was already used."));
        }
        let target = conversation(db, text(&receipt, "target"))?;
        require_live(&target)?;
        if target.agent_id != source.agent_id {
            return Err(Error::conflict("The fork changed agents."));
        }
        return Ok(serde_json::to_value(target)?);
    }

    let mut created = create_as(
        db,
        json!({
            "agentId": source.agent_id,
            "projectId": source.project_id,
        }),
        origin,
    )?;
    // Retain every restriction on imported input. Re-evaluate the caller against
    // the NEW identity too: a run forking itself becomes a delegating parent.
    crate::native::policy::apply(&mut created, &history_grant);
    crate::native::policy::authorize_chat(db, &mut created, origin)?;
    let mut target: Conversation = serde_json::from_value(created)?;
    // Imported text can come from other people, agents or automation. It cannot
    // establish the single-person provenance required for hook rule changes.
    record_entry(db, &target.id, &EntryWriter::Unknown)?;
    crate::agent_administration::inherit_history(db, &source.id, &target.id)?;

    // A reply keeps its position while it streams. A steering message may
    // appear below it before the event that completes the reply.
    let mut query = db.0.prepare_cached(
        "SELECT t.id FROM timeline_entries t JOIN events e ON e.id=t.source AND e.chat_id=t.chat_id
         WHERE t.chat_id=?1 AND (t.kind='userMessage' OR (t.kind='agentMessage' AND e.type='item.completed'))
         AND (?2 IS NULL OR t.position <= (
             SELECT position FROM timeline_entries WHERE chat_id=?1 AND source=?2
         )) ORDER BY t.position",
    )?;
    let cards = query.query_map(rusqlite::params![source.id, cutoff], |row| {
        row.get::<_, String>(0)
    })?;
    let mut copied = false;
    let mut found = false;
    for card in cards {
        let entry = required(
            crate::timeline::entry(db, &source.id, &card?)?,
            "Message not found",
        )?;
        match entry.content {
            TimelineContent::UserMessage {
                mut text,
                attachments,
                sent_at,
                question_id,
                ..
            } => {
                if !attachments.is_empty() {
                    text.push_str("\n[Attachments omitted from fork.]");
                }
                let message = db.save_message(&serde_json::from_value(json!({
                    "id": id(),
                    "chatId": target.id,
                    "text": text,
                    "status": "delivered",
                    "createdAt": sent_at,
                }))?)?;
                let mut payload = json!({
                    "messageId": message.id,
                    "text": text,
                    "createdAt": sent_at,
                    "attachments": [],
                });
                // Both clients use this marker to render a structured answer.
                // Keep it local to the event, with no live question or source ID.
                if question_id.is_some() {
                    payload["questionId"] = id().into();
                }
                db.event_at(
                    &target.id,
                    &EventKind::ChatUser,
                    &text,
                    Some(&payload),
                    entry.created_at,
                )?;
            }
            TimelineContent::AgentMessage {
                text,
                state: TimelineState::Done,
                echo: false,
                ..
            } => {
                let text = crate::conversation_sharing::transcript_snapshot(text);
                let payload = json!({
                    "item": {
                        "id": id(),
                        "type": "agent_message",
                        "text": text,
                    },
                });
                db.event_at(
                    &target.id,
                    &EventKind::ItemCompleted,
                    &text,
                    Some(&payload),
                    entry.created_at,
                )?;
            }
            _ => continue,
        }
        copied = true;
        found |= Some(entry.source) == cutoff;
    }
    if !copied || (cutoff.is_some() && !found) {
        return Err(Error::conflict(
            "Choose a delivered message or a completed reply.",
        ));
    }

    // A summary of the entire source may reveal topics after the selected point.
    let label = if cutoff.is_some() {
        &target.slug
    } else {
        &source.title
    };
    target.title = format!("Fork · {label}")
        .chars()
        .take(TITLE_CHARS)
        .collect();
    let saved = db.save_conversation(&target)?;
    crate::chat_titles::set_manual(db, &target.id)?;
    db.set(
        &key,
        &json!({
            "source": source.id,
            "eventId": cutoff,
            "target": target.id,
        }),
        None,
    )?;
    Ok(serde_json::to_value(saved)?)
}
