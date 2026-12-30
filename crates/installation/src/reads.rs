//! What each Cairn account has read and snoozed (ADR-0094). A conversation turn that
//! finished stays unread in the Fil until the account opens or marks it read. Marks
//! belong to the account, so every device and the web share them, and each member reads
//! on their own.
//!
//! A conversation started by a hook rule (including a clock schedule) surfaces in
//! "For you" only when it needs someone: a pending question, a failure, or a `blocked`
//! outcome. Once a person writes in it, it follows ordinary conversation rules.
//! Any conversation can be snoozed until a later time (up to 30 days).
use crate::{
    config::now,
    error::{Error, Result},
    http::Input,
    service::Service,
    store::Db,
    validation::text,
};
use cairn_contracts::{
    ConversationSnoozeAction, MarkReadInput, MarkReadOutput, ReadTarget,
    SetConversationSnoozeInput, SetConversationSnoozeOutput, SnoozeTrigger,
};
use rusqlite::OptionalExtension;
use serde_json::Value;
use sql::StoredSnooze;
use std::collections::HashMap;

pub mod sql;

const MAX_ITEMS: usize = 200;
/// The longest a conversation can be snoozed.
const MAX_SNOOZE_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const PREVIEW_CHARS: usize = 240;

/// The account an API request reads for. Every installation request carries one.
pub(crate) fn account(input: &Input) -> Result<&str> {
    input
        .identity
        .as_ref()
        .map(|identity| identity.account_id.as_str())
        .filter(|account| !account.is_empty())
        .ok_or_else(|| Error::unauthorized("Access through the Beacon."))
}

/// When an account first reads the installation, earlier work counts as read: the Fil starts
/// clear rather than with the whole history.
pub(crate) async fn begin(s: &Service, account: &str) -> Result<()> {
    let reader = account.to_owned();
    if s.store
        .read(move |db| db.read_start(&reader))
        .await?
        .is_some()
    {
        return Ok(());
    }
    let account = account.to_owned();
    s.store
        .transaction(move |db| db.start_reading(&account, now()))
        .await
}

fn activity_at(chat: &Value) -> Option<i64> {
    chat["readAt"]
        .as_i64()
        .or_else(|| chat["finishedAt"].as_i64())
        .or_else(|| chat["updatedAt"].as_i64())
}

fn snooze_activity_at(chat: &Value) -> Option<i64> {
    activity_at(chat).max(chat["lastActivityAt"].as_i64())
}

/// Opening a synchronized conversation acknowledges a due reminder, including
/// one for an idle conversation that has never run.
pub(crate) fn detail_reminder(db: &Db<'_>, account: &str, chat: &mut Value) -> Result<()> {
    if chat["lifecycle"] == "active"
        && let Some(activity_at) = snooze_activity_at(chat)
        && let Some(until) = db.snoozed_until(account, text(chat, "id"), activity_at, true)?
        && until <= now()
    {
        chat["readAt"] = activity_at.max(until).into();
    }
    Ok(())
}

/// One account's read marks and snoozed conversations. Without an account,
/// nothing is unread and nothing is snoozed: personal state is never shared.
pub(crate) struct Reads {
    since: i64,
    account: bool,
    marks: HashMap<String, i64>,
    snoozes: HashMap<String, StoredSnooze>,
}

impl Reads {
    pub(crate) fn load(db: &Db<'_>, account: &str) -> Result<Self> {
        // Until `begin` records a start, nothing is unread.
        Ok(Self {
            since: db.read_start(account)?.unwrap_or(i64::MAX),
            account: true,
            marks: db.read_marks(account)?,
            snoozes: db.snoozes(account)?,
        })
    }

    pub(crate) fn load_for(db: &Db<'_>, account: Option<&str>) -> Result<Self> {
        match account {
            Some(account) if !account.is_empty() => Self::load(db, account),
            _ => Ok(Self {
                since: i64::MAX,
                account: false,
                marks: HashMap::new(),
                snoozes: HashMap::new(),
            }),
        }
    }

    fn read_at_mark(&self, id: &str) -> i64 {
        self.marks.get(id).copied().unwrap_or(0).max(self.since)
    }

    fn unread(&self, id: &str, finished_at: Option<i64>, needs_acknowledgement: bool) -> bool {
        let mark = if needs_acknowledgement {
            self.marks.get(id).copied().unwrap_or(0)
        } else {
            self.read_at_mark(id)
        };
        self.account && finished_at.is_some_and(|finished| finished > mark)
    }

    /// Marks conversations the account has not acknowledged since their latest relevant
    /// activity, and attaches snooze deadlines until their reminder is acknowledged.
    ///
    /// A plugin's ordinary replies stay in its own channel. Blocked outcomes
    /// and explicit reminders still reach the account. A rule-started conversation
    /// without human participation only asks
    /// for attention on a pending question, a failure or a `blocked` outcome (ADR-0094).
    pub(crate) fn chats(&self, db: &Db<'_>, chats: &mut [Value]) -> Result<()> {
        let at = now();
        for chat in chats {
            let id = text(chat, "id").to_owned();
            let question = chat["pendingQuestions"].as_u64().unwrap_or(0) > 0;
            let status = chat["status"].as_str();
            let preparation_failed = chat["paused"] == true && chat["error"].is_string();
            let failed = matches!(status, Some("failed" | "interrupted")) || preparation_failed;
            let blocked = status == Some("succeeded") && chat["outcome"]["status"] == "blocked";
            let quiet_rule = !chat["originRule"].is_null() && chat["personParticipated"] != true;
            // A successful turn can still be waiting to resume the conversation.
            let finished =
                status == Some("succeeded") && chat["wakeup"].is_null() && chat["paused"] != true;
            let standalone = chat["requestedBy"].is_null();
            let wants_attention =
                question || blocked || (standalone && (failed || (finished && !quiet_rule)));

            let activity_at = activity_at(chat);
            let matching_snooze = self.snoozes.get(&id).copied().filter(|snooze| {
                snooze.trigger.is_some()
                    || snooze_activity_at(chat)
                        .is_some_and(|observed| observed <= snooze.finished_at)
            });
            chat["snoozedUntil"] =
                matching_snooze.map_or(Value::Null, |snooze| snooze.until.into());

            if let Some(snooze) = matching_snooze
                && snooze.until > at
            {
                // A conditional reminder can outlive ordinary activity. Expose the
                // latest observation for a deliberate acknowledgement or reschedule.
                let observed = snooze_activity_at(chat)
                    .unwrap_or_default()
                    .max(snooze.finished_at);
                chat["readAt"] = observed.into();
                if let Some(trigger) = snooze.trigger {
                    chat["snoozeTrigger"] = serde_json::to_value(trigger)?;
                }
                chat["unread"] = false.into();
                continue;
            }

            // An expired snooze surfaces the conversation again until acknowledged
            // after its deadline.
            let expired_snooze_at = matching_snooze.map(|snooze| snooze.until);
            let effective_at = activity_at.max(expired_snooze_at);
            if let Some(snoozed_at) = expired_snooze_at
                && chat["readAt"].as_i64().is_none_or(|r| snoozed_at > r)
            {
                chat["readAt"] = snoozed_at.into();
            }

            let reminder_due = expired_snooze_at.is_some();
            let attention = blocked
                || reminder_due
                || (wants_attention && db.kv(&format!("plugin-conversation:{id}"))?.is_none());
            let unread = attention
                && self.unread(
                    &id,
                    effective_at,
                    blocked || preparation_failed || reminder_due,
                );
            chat["unread"] = unread.into();
            if unread {
                chat["preview"] = summary_preview(db, &id)?;
            }
        }
        Ok(())
    }
}

impl Reads {
    /// Whether the account still has the end of the last turn to read, wherever the
    /// conversation stands in the Fil. The Fil stays quiet about delegated and paused
    /// conversations, but a person who wrote there waits for the reply all the same. A
    /// plugin's replies still arrive in its own channel.
    pub(crate) fn turn_unread(&self, db: &Db<'_>, chat: &mut Value) -> Result<bool> {
        self.chats(db, std::slice::from_mut(chat))?;
        if chat["unread"] == true {
            return Ok(true);
        }
        let id = text(chat, "id");
        let failed_to_start = chat["paused"] == true && chat["error"].is_string();
        let ended = failed_to_start
            || match chat["status"].as_str() {
                Some("failed" | "interrupted") => true,
                Some("succeeded") => chat["wakeup"].is_null(),
                _ => false,
            };
        Ok(ended
            && chat["snoozedUntil"].is_null()
            && self.unread(id, activity_at(chat), failed_to_start)
            && db.kv(&format!("plugin-conversation:{id}"))?.is_none())
    }
}

fn summary_preview(db: &Db<'_>, chat_id: &str) -> Result<Value> {
    let summary =
        db.0.prepare_cached("SELECT summary FROM conversation_executions WHERE chat_id=?")?
            .query_row([chat_id], |row| row.get::<_, String>(0))
            .optional()?
            .map(|summary| preview(&summary));
    Ok(summary.filter(|preview| !preview.is_empty()).into())
}

/// The opening of an agent's final message as one plain line, without Markdown markers.
/// Headings end as sentences and list items read as a list, so lines do not run together.
pub(crate) fn preview(summary: &str) -> String {
    let mut lines = Vec::new();
    let mut code = false;
    for line in summary.lines() {
        let mut line = line.trim();
        if line.starts_with("```") {
            code = !code;
            continue;
        }
        let heading = line.starts_with('#');
        let mut item = false;
        loop {
            line = line.trim_start_matches(['#', '>', ' ']).trim_start();
            let Some(body) = line
                .strip_prefix(['-', '*', '+'])
                .filter(|body| body.starts_with(char::is_whitespace))
            else {
                break;
            };
            item = true;
            line = body.trim_start();
        }
        if code || line.trim_matches(['-', '*', '+', ' ']).is_empty() || line.starts_with('|') {
            continue;
        }
        let words = line
            .split_whitespace()
            .map(|word| word.replace("**", "").replace("__", "").replace('`', ""))
            .collect::<Vec<_>>()
            .join(" ");
        lines.push((words, heading, item));
    }

    let mut text = String::new();
    for (index, (line, heading, item)) in lines.iter().enumerate() {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(line);
        let next_is_item = lines.get(index + 1).is_some_and(|(_, _, next)| *next);
        if (*heading || *item) && !line.ends_with(['.', '!', '?', ':', ';', ',', '…']) {
            text.push(if *item && next_is_item { ',' } else { '.' });
        }
    }
    if text.chars().count() <= PREVIEW_CHARS {
        return text;
    }
    let cut = text.chars().take(PREVIEW_CHARS).collect::<String>();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}…", cut.trim_end_matches([',', ';', ':', '.']))
}

/// Records the completion the account actually saw, so opening an older run or a delayed
/// request cannot consume newer work. A read acknowledges a due reminder or the active
/// snooze whose deadline the caller explicitly observed.
pub(crate) async fn mark(
    s: &Service,
    account: &str,
    input: MarkReadInput,
) -> Result<MarkReadOutput> {
    if input.items.is_empty() || input.items.len() > MAX_ITEMS {
        return Err(Error::bad("List between 1 and 200 items to mark as read."));
    }
    let read_at = now();
    if input
        .items
        .iter()
        .any(|item| item.finished_at <= 0 || item.finished_at > read_at)
    {
        return Err(Error::bad("Include the finish time of the work you read."));
    }
    if input.items.iter().any(|item| {
        item.snoozed_until
            .is_some_and(|until| until <= 0 || until > read_at + MAX_SNOOZE_MS)
    }) {
        return Err(Error::bad("Include the observed reminder deadline."));
    }
    let read = input.items.len() as u32;
    let account = account.to_owned();
    s.store
        .transaction(move |db| {
            db.start_reading(&account, read_at)?;
            for item in &input.items {
                let ReadTarget::Chat { chat_id } = &item.target;
                let id = chat_id.to_string();
                db.mark_read(&account, &id, item.finished_at)?;
                db.acknowledge_snooze(
                    &account,
                    &id,
                    item.finished_at,
                    item.snoozed_until,
                    item.snooze_trigger,
                )?;
            }
            Ok(())
        })
        .await?;
    Ok(MarkReadOutput { read, read_at })
}

/// Snoozes a conversation until a later time (up to 30 days), or brings it back early.
pub(crate) async fn snooze(
    s: &Service,
    account: &str,
    input: SetConversationSnoozeInput,
) -> Result<SetConversationSnoozeOutput> {
    let at = now();
    let trigger = match &input.action {
        ConversationSnoozeAction::Wait { trigger, .. } => Some(*trigger),
        _ => None,
    };
    let observed = match &input.action {
        ConversationSnoozeAction::Restore {
            finished_at: Some(finished_at),
            until: Some(until),
            trigger,
        } if (1..=at).contains(finished_at) && (1..=9_007_199_254_740_991).contains(until) => {
            Some(StoredSnooze {
                finished_at: *finished_at,
                until: *until,
                trigger: *trigger,
            })
        }
        ConversationSnoozeAction::Restore {
            finished_at: None,
            until: None,
            trigger: None,
        } => None,
        ConversationSnoozeAction::Restore { .. } => {
            return Err(Error::bad(
                "Include both the observed activity time and reminder deadline.",
            ));
        }
        _ => None,
    };
    let snooze = match input.action {
        ConversationSnoozeAction::Restore { .. } => None,
        ConversationSnoozeAction::Snooze { finished_at, until }
        | ConversationSnoozeAction::Wait {
            finished_at, until, ..
        } => {
            if finished_at <= 0 || finished_at > at {
                return Err(Error::bad(
                    "Include the observed activity time of the conversation you snooze.",
                ));
            }
            if until <= at || until > at + MAX_SNOOZE_MS {
                return Err(Error::bad("Snooze a conversation for up to 30 days."));
            }
            Some(StoredSnooze {
                finished_at,
                until,
                trigger,
            })
        }
    };
    let account = account.to_owned();
    let chat = input.chat_id.to_string();
    let snoozed_until = s
        .store
        .transaction(move |db| {
            db.start_reading(&account, at)?;
            if let Some(snooze) = snooze {
                let conversation = crate::chats::conversation(db, &chat)?;
                if conversation.lifecycle != cairn_contracts::ConversationLifecycle::Active {
                    return Err(Error::not_found("Conversation not found."));
                }
                let run = db.conversation_run(&conversation.id)?;
                if trigger == Some(SnoozeTrigger::Quota)
                    && !run.as_ref().is_some_and(|run| {
                        matches!(text(run, "status"), "queued" | "running")
                            && run["accountRequired"].is_null()
                            && crate::chats::coding_agent::waiting_for_quota(text(
                                run,
                                "accountWaitReason",
                            ))
                    })
                {
                    return Err(Error::conflict(
                        "This conversation is no longer waiting for quota.",
                    ));
                }
                let finished_at = run.and_then(|run| run["finishedAt"].as_i64());
                let question_at = db.latest_question_at(&chat)?;
                let failure_at =
                    crate::chats::preparation_failure(db, &conversation)?.map(|failure| failure.at);
                let activity_at = question_at
                    .max(finished_at)
                    .max(failure_at)
                    .unwrap_or(conversation.updated_at)
                    .max(conversation.last_activity_at.unwrap_or(0));
                // A reminder can fire without advancing the conversation clock,
                // for example when a queued execution regains quota. Compare
                // the same due reminder exposed as readAt, inside this write.
                let due = db
                    .snoozed_until(&account, &chat, activity_at, true)?
                    .filter(|until| *until <= now());
                if snooze.finished_at >= activity_at.max(due.unwrap_or_default())
                    && db.set_snooze(&account, &chat, Some(snooze))?
                {
                    return Ok(Some(snooze.until));
                }
                // A stale timed request historically returns the still-applicable
                // timed deadline. Never report a different wake rule as applied,
                // even if the two deadlines happen to be identical.
                if trigger.is_some() {
                    return Err(Error::conflict(
                        "The conversation changed. Review it before snoozing.",
                    ));
                }
                Ok(db
                    .snoozed_until(&account, &chat, activity_at, false)?
                    .filter(|until| *until > at))
            } else {
                if !db.restore_snooze(&account, &chat, at, observed)? && observed.is_some() {
                    return Err(Error::conflict(
                        "The reminder changed. Review it before restoring.",
                    ));
                }
                Ok(None)
            }
        })
        .await?;
    Ok(SetConversationSnoozeOutput {
        chat_id: input.chat_id,
        snoozed_until,
    })
}

#[cfg(test)]
mod tests {
    use super::preview;

    #[tokio::test]
    async fn synchronized_read_preserves_work_after_a_conditional_reminder_woke() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let chat_id = crate::config::id();
                let mut chat = serde_json::json!({
                    "id": chat_id, "lifecycle": "active", "readAt": 3_000
                });
                db.save_conversation_boundary(&chat)?;
                let snooze = super::StoredSnooze {
                    finished_at: 1_000,
                    until: 2_000,
                    trigger: Some(super::SnoozeTrigger::Attention),
                };
                db.set_snooze("reader", &chat_id, Some(snooze))?;
                super::detail_reminder(db, "reader", &mut chat)?;
                assert_eq!(chat["readAt"], 3_000);
                chat["readAt"] = 1_500.into();
                super::detail_reminder(db, "reader", &mut chat)?;
                assert_eq!(chat["readAt"], 2_000);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn unread_previews_do_not_read_execution_snapshots() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store.transaction(|db| {
            db.save_conversation_boundary(&serde_json::json!({ "id": "run" }))?;
            let state = serde_json::from_value(serde_json::json!({
                "chatId": "run", "status": "succeeded", "summary": "## Finished\n\nSaved **answer**.",
            }))?;
            db.admit_run(&state, None, &serde_json::json!({}))?;
            db.0.execute(
                "INSERT OR REPLACE INTO conversation_snapshots(chat_id, snapshot) VALUES('run', '{}')",
                [],
            )?;
            Ok(())
        }).await.unwrap();
        let connection = rusqlite::Connection::open(root.path().join("manager.db")).unwrap();
        connection
            .execute_batch(
                "ALTER TABLE conversation_snapshots RENAME TO retained_snapshots;
                 CREATE VIEW conversation_snapshots AS SELECT chat_id, snapshot_probe(snapshot) AS snapshot FROM retained_snapshots;",
            )
            .unwrap();
        connection
            .create_scalar_function(
                "snapshot_probe",
                1,
                rusqlite::functions::FunctionFlags::SQLITE_UTF8,
                |_| -> rusqlite::Result<String> {
                    Err(rusqlite::Error::UserFunctionError(Box::new(
                        std::io::Error::other("snapshot was read"),
                    )))
                },
            )
            .unwrap();
        let db = crate::store::Db(&connection);
        assert_eq!(
            super::summary_preview(&db, "run").unwrap(),
            "Finished. Saved answer."
        );
        assert!(super::summary_preview(&db, "missing").unwrap().is_null());
        assert!(db.conversation_run("run").unwrap().is_some());
        assert!(
            db.run("run").is_err(),
            "the full run read must exercise the probe"
        );
    }

    #[test]
    fn previews_read_as_one_plain_line() {
        let summary = "## Done\n\nI **fixed** the `parser`:\n\n- added tests\n- updated docs\n\n```rust\nfn main() {}\n```\n| a | b |";
        assert_eq!(
            preview(summary),
            "Done. I fixed the parser: added tests, updated docs."
        );
    }

    #[test]
    fn previews_only_strip_bullets_followed_by_whitespace() {
        assert_eq!(preview("-5%\n+3%\n--dry-run"), "-5% +3% --dry-run");
        assert_eq!(
            preview("- -5%\n+\t+3%\n* --dry-run"),
            "-5%, +3%, --dry-run."
        );
        assert_eq!(preview("## -5%\n> --dry-run"), "-5%. --dry-run");
    }

    #[test]
    fn long_previews_end_on_a_word() {
        let summary = "word ".repeat(100);
        let result = preview(&summary);
        assert!(result.ends_with("word…"));
        assert!(result.chars().count() <= 241);
    }
}
