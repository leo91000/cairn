//! Notification events remain on the installation; only the Beacon owns devices and sends push.
use crate::{
    auth::{InstallationIdentity, InstallationRole},
    chats::{Question, QuestionStatus},
    config::now,
    error::{Error, Result},
    service::Service,
    store::Db,
    validation::text,
};
use cairn_protocol::{
    MAX_NOTIFICATION_IN_FLIGHT, NotificationEvent, NotificationKind, TurnOutcome,
};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

const DELIVERY_TTL_MS: i64 = 3_600_000;
/// Someone watching the conversation reads the reply within this time and is not notified.
const TURN_NOTICE_DELAY_MS: i64 = 10_000;
/// How close to the end of a turn a question still stands for that end.
const FINAL_QUESTION_MS: i64 = 60_000;
const TURN_NOTICES: &str = "turn-notice:";

/// A turn that ended, held until its reader had a chance to see it.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TurnNotice {
    chat_id: String,
    account_id: String,
    after: i64,
}

fn enqueue_event(db: &Db<'_>, event: &NotificationEvent) -> Result<()> {
    let key = format!("push-outbox:{}", event.id);
    if db.kv(&key)?.is_none() {
        db.set_as(&key, event, Some(now() + DELIVERY_TTL_MS))?;
    }
    Ok(())
}

/// A question reaches only the people who may answer it (ADR-0075).
pub fn enqueue(db: &Db<'_>, question: &Question) -> Result<()> {
    let question_recipients = match db.conversation(&question.chat_id)? {
        Some(chat) => crate::agent_access::chat_members(db, &chat)?,
        None => Vec::new(),
    };
    enqueue_event(
        db,
        &NotificationEvent {
            id: question.id.clone(),
            chat_id: question.chat_id.clone(),
            kind: NotificationKind::Question {
                question_id: question.id.clone(),
                question_recipients,
            },
            members: None,
        },
    )
}

pub fn enqueue_alert(db: &Db<'_>, alert: &Value) -> Result<()> {
    enqueue_alert_to(db, alert, None)
}

/// An alert only the given accounts receive.
pub(crate) fn enqueue_alert_to(
    db: &Db<'_>,
    alert: &Value,
    members: Option<Vec<String>>,
) -> Result<()> {
    enqueue_event(
        db,
        &NotificationEvent {
            id: text(alert, "id").to_owned(),
            chat_id: text(alert, "chatId").to_owned(),
            kind: NotificationKind::Alert {
                alert_id: text(alert, "id").to_owned(),
                title: text(alert, "title").chars().take(120).collect(),
                body: text(alert, "body").chars().take(300).collect(),
                rule_id: None,
                turn: None,
                turn_ended_at: None,
            },
            members,
        },
    )
}

/// An alert for one account only, such as the creator of a rule that reached its limit.
pub(crate) fn enqueue_rule_alert(
    db: &Db<'_>,
    account: &str,
    rule: &str,
    title: &str,
    body: &str,
) -> Result<()> {
    let id = uuid::Uuid::new_v4().to_string();
    enqueue_event(
        db,
        &NotificationEvent {
            id: id.clone(),
            chat_id: String::new(),
            kind: NotificationKind::Alert {
                alert_id: id,
                title: title.chars().take(120).collect(),
                body: body.chars().take(300).collect(),
                rule_id: Some(rule.to_owned()),
                turn: None,
                turn_ended_at: None,
            },
            members: Some(vec![account.to_owned()]),
        },
    )
}

/// Holds a notice for the last person who wrote in the conversation. A conversation that
/// only a rule or another agent wrote in notifies nobody; a newer turn replaces the notice.
pub(crate) fn turn_ended(db: &Db<'_>, chat_id: &str) -> Result<()> {
    let writer: Option<String> =
        db.0.prepare_cached(
            "SELECT writers.account_id FROM conversation_entry_writers AS writers
             JOIN chat_messages AS messages ON messages.id=writers.message_id
             WHERE writers.chat_id=? AND writers.writer='person' AND writers.account_id IS NOT NULL
             ORDER BY messages.created_at DESC, messages.id DESC LIMIT 1",
        )?
        .query_row([chat_id], |row| row.get(0))
        .optional()?;
    let Some(account_id) = writer else {
        return Ok(());
    };
    db.set_as(
        &format!("{TURN_NOTICES}{chat_id}"),
        &TurnNotice {
            chat_id: chat_id.to_owned(),
            account_id,
            after: now() + TURN_NOTICE_DELAY_MS,
        },
        Some(now() + DELIVERY_TTL_MS),
    )
}

/// How and when the last turn ended, while the account still has it to read: read, snoozed,
/// waiting or working again means there is nothing to say.
fn unread_turn(db: &Db<'_>, chat_id: &str, account: &str) -> Result<Option<(TurnOutcome, i64)>> {
    let Some(chat) = db.conversation(chat_id)? else {
        return Ok(None);
    };
    if chat.lifecycle != cairn_contracts::ConversationLifecycle::Active {
        return Ok(None);
    }
    let mut chat = crate::chats::view(db, serde_json::to_value(chat)?)?;
    // Read before a snooze replaces it for this account.
    let ended_at = chat["readAt"].as_i64().unwrap_or_default();
    let unread = crate::reads::Reads::load(db, account)?.turn_unread(db, &mut chat)?;

    // Whoever wrote again, by answering a question for example, already moved on: the next turn
    // may only be slow to start. A paused queue starts nothing but answers, unless that start is
    // what failed. A turn that failed holds or returns what was written before.
    let paused = chat["paused"] == true;
    let failed = chat["error"].is_string() && paused;
    let written_again = if paused {
        !failed && crate::chats::paused_answer_runnable(db, chat_id)?
    } else if matches!(chat["status"].as_str(), Some("failed" | "interrupted")) {
        db.last_pending_message_at(chat_id)? > Some(ended_at)
    } else {
        db.has_pending_messages(chat_id)?
    };
    if !unread || written_again {
        return Ok(None);
    }
    let outcome = match chat["status"].as_str() {
        _ if failed => Some(TurnOutcome::Failed),
        Some("failed" | "interrupted") => Some(TurnOutcome::Failed),
        Some("succeeded") if chat["outcome"]["status"] == "blocked" => Some(TurnOutcome::Blocked),
        // It resumes by itself, whatever else the conversation asks attention for.
        Some("succeeded") if !chat["wakeup"].is_null() => None,
        Some("succeeded") => Some(TurnOutcome::Finished),
        _ => None,
    };
    // The question an agent stops on has its own notification. One it asked earlier and worked
    // past, or left open by a previous turn, says nothing about how this one ended.
    let asked_at_end = || -> Result<bool> {
        let (_, Some(asked_at)) = db.pending_question_summary(chat_id)? else {
            return Ok(false);
        };
        // Absent for a conversation's first turn, which no question precedes.
        let turn_started_at: Option<i64> =
            db.0.prepare_cached(
                "SELECT json_extract(boundary,'$.turnStartedAt')
                 FROM conversation_executions WHERE chat_id=?",
            )?
            .query_row([chat_id], |row| row.get(0))
            .optional()?
            .flatten();
        Ok(
            turn_started_at.is_none_or(|started_at| asked_at >= started_at)
                && chat["finishedAt"]
                    .as_i64()
                    .is_some_and(|finished_at| finished_at - asked_at <= FINAL_QUESTION_MS),
        )
    };
    if outcome.is_some() && outcome != Some(TurnOutcome::Failed) && asked_at_end()? {
        return Ok(None);
    }
    Ok(outcome.map(|outcome| (outcome, ended_at)))
}

/// A compaction restores the reply it follows once it ends: whether that reply is still to be
/// read is decided then.
fn compacting(db: &Db<'_>, chat_id: &str) -> Result<bool> {
    Ok(db
        .conversation_run(chat_id)?
        .is_some_and(|run| crate::chats::is_compaction(&run) && crate::chats::run_is_active(&run)))
}

/// Moves the notices whose reader did not open the conversation to the outbox.
fn release_turn_notices(db: &Db<'_>) -> Result<()> {
    for (key, value) in db.keys(TURN_NOTICES)? {
        let notice = match serde_json::from_value::<TurnNotice>(value) {
            Ok(notice) if notice.after > now() => continue,
            Ok(notice) => notice,
            Err(_) => {
                db.delete(&key)?;
                continue;
            }
        };
        if compacting(db, &notice.chat_id).unwrap_or_default() {
            continue;
        }
        db.delete(&key)?;
        // The turn that just ended replaces an earlier one still waiting to be told.
        for (key, value) in db.keys("push-outbox:")? {
            if value["chatId"] == notice.chat_id && value["turn"].is_string() {
                db.delete(&key)?;
            }
        }

        let (outcome, ended_at) = match unread_turn(db, &notice.chat_id, &notice.account_id) {
            Ok(Some(end)) => end,
            Ok(None) => continue,
            Err(error) => {
                // One unreadable conversation must not hold back the other notifications.
                tracing::warn!(chat_id = %notice.chat_id, error = %error, "Turn notification unavailable");
                continue;
            }
        };
        let (title, body) = match outcome {
            TurnOutcome::Finished => (
                "Your agent has finished",
                "Open the conversation to read its reply.",
            ),
            TurnOutcome::Failed => (
                "Your agent stopped on an error",
                "Open the conversation to see what happened.",
            ),
            TurnOutcome::Blocked => (
                "Your agent is blocked",
                "Open the conversation to see what it needs.",
            ),
        };
        let id = uuid::Uuid::new_v4().to_string();
        enqueue_event(
            db,
            &NotificationEvent {
                id: id.clone(),
                chat_id: notice.chat_id,
                kind: NotificationKind::Alert {
                    alert_id: id,
                    title: title.into(),
                    body: body.into(),
                    rule_id: None,
                    turn: Some(outcome),
                    turn_ended_at: Some(ended_at),
                },
                members: Some(vec![notice.account_id]),
            },
        )?;
    }
    Ok(())
}

/// Whether a queued event no longer has anything to say.
fn obsolete(db: &Db<'_>, event: &NotificationEvent) -> Result<bool> {
    match &event.kind {
        NotificationKind::Question { question_id, .. } => {
            let question = db.question(&event.chat_id, question_id)?;
            Ok(!question.is_some_and(|question| question.status == QuestionStatus::Pending))
        }
        NotificationKind::Alert {
            turn: Some(turn),
            turn_ended_at,
            ..
        } => {
            let Some([account]) = event.members.as_deref() else {
                return Ok(true);
            };
            // Another turn has its own notice, for whoever asked for it.
            Ok(turn_ended_at.is_none()
                || unread_turn(db, &event.chat_id, account).unwrap_or_default()
                    != turn_ended_at.map(|ended_at| (*turn, ended_at)))
        }
        NotificationKind::Alert { .. } => Ok(false),
    }
}

/// Questions answered and turns read while offline are discarded before they enter the relay.
/// Turns wait, until they expire, for a Beacon that addresses them to one person.
pub async fn pending(
    service: &Service,
    recently_sent: HashSet<String>,
    after: String,
    limit: usize,
    turn_alerts: bool,
) -> Result<Vec<NotificationEvent>> {
    let limit = limit.min(MAX_NOTIFICATION_IN_FLIGHT);
    if limit == 0 {
        return Ok(Vec::new());
    }

    service
        .store
        .transaction(move |db| {
            if turn_alerts {
                release_turn_notices(db)?;
            }

            let mut events = Vec::new();
            let mut pending = db.keys("push-outbox:")?;
            pending.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
            let after_key = format!("push-outbox:{after}");
            let start = pending.partition_point(|(key, _)| key <= &after_key);
            pending.rotate_left(start);

            for (key, value) in pending {
                // Discard invalid outbox entries and keep processing the queue.
                let Ok(event) = serde_json::from_value::<NotificationEvent>(value) else {
                    db.delete(&key)?;
                    continue;
                };
                if !turn_alerts
                    && matches!(event.kind, NotificationKind::Alert { turn: Some(_), .. })
                {
                    continue;
                }
                // Rotate before applying cooldowns and the limit so every pending
                // event gets a turn even when earlier deliveries keep failing.
                if recently_sent.contains(&event.id) {
                    continue;
                }

                if matches!(event.kind, NotificationKind::Alert { turn: Some(_), .. })
                    && compacting(db, &event.chat_id).unwrap_or_default()
                {
                    continue;
                }
                if obsolete(db, &event)? {
                    db.delete(&key)?;
                    continue;
                }
                events.push(event);
                if events.len() == limit {
                    break;
                }
            }
            Ok(events)
        })
        .await
}

/// Internal Beacon maintenance lookup, never an account UI or agent capability.
/// Beacon checks these entries against its current memberships under the sharing lock.
pub(crate) async fn recipients(
    service: &Service,
    identity: Option<&InstallationIdentity>,
    chat: &str,
    question: &str,
) -> Result<cairn_protocol::NotificationRecipients> {
    if !identity.is_some_and(|identity| {
        identity.role == InstallationRole::Owner
            && identity.account_id.is_empty()
            && identity.mcp_scopes.is_none()
    }) {
        return Err(Error::forbidden(
            "Notification recipients require Beacon maintenance authority.",
        ));
    }
    let (chat, question) = (chat.to_owned(), question.to_owned());
    service
        .store
        .read(move |db| {
            let pending = db
                .question(&chat, &question)?
                .is_some_and(|question| question.status == QuestionStatus::Pending);
            let members = if pending {
                match db.conversation(&chat)? {
                    Some(chat) => crate::agent_access::chat_members(db, &chat)?,
                    None => Vec::new(),
                }
            } else {
                Vec::new()
            };
            Ok(cairn_protocol::NotificationRecipients { members })
        })
        .await
}

pub async fn acknowledge(service: &Service, id: &str) -> Result<()> {
    service.store.delete(&format!("push-outbox:{id}")).await
}
