//! Per-account read starts, read marks and snoozed conversations. Account identities
//! come from Beacon; items keep the identity spelling they were read with.
use crate::{error::Result, store::Db};
use cairn_contracts::SnoozeTrigger;
use rusqlite::{OptionalExtension, params};
use std::collections::HashMap;

pub(crate) const SCHEMA: &str = include_str!("schema.sql");

/// A conversation snoozed until a deadline, tied to the activity timestamp observed when snoozed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredSnooze {
    pub finished_at: i64,
    pub until: i64,
    pub trigger: Option<SnoozeTrigger>,
}

fn trigger_name(trigger: SnoozeTrigger) -> &'static str {
    match trigger {
        SnoozeTrigger::Attention => "attention",
        SnoozeTrigger::Quota => "quota",
    }
}

impl Db<'_> {
    /// Record the first qualifying transition in the same transaction. The
    /// reminder stays due even if work resumes before the account reconnects.
    pub(crate) fn wake_snoozes(&self, chat_id: &str, trigger: SnoozeTrigger) -> Result<()> {
        self.0
            .prepare_cached(
                "UPDATE account_snoozes SET snoozed_until=max(finished_at+1,?3)
             WHERE chat_id=?1 AND wake_on=?2 AND snoozed_until>?3",
            )?
            .execute(params![
                chat_id,
                trigger_name(trigger),
                crate::config::now()
            ])?;
        Ok(())
    }

    /// A block reported mid-turn can still be resolved before completion.
    /// Inspect its final value only when a reminder is actually waiting.
    /// Successful compaction restores the previous outcome without a new turn.
    pub(crate) fn wake_blocked_snoozes(&self, chat_id: &str) -> Result<()> {
        self.0
            .prepare_cached(
                "UPDATE account_snoozes SET snoozed_until=max(finished_at+1,?2)
             WHERE chat_id=?1 AND wake_on='attention' AND snoozed_until>?2
               AND EXISTS (SELECT 1 FROM conversation_executions e
                           WHERE e.chat_id=account_snoozes.chat_id
                             AND json_extract(e.boundary,'$.chatExecution.operation') IS NOT ?3
                             AND json_extract(e.boundary,'$.outcome.status')='blocked')",
            )?
            .execute(params![
                chat_id,
                crate::config::now(),
                crate::chats::COMPACT
            ])?;
        Ok(())
    }

    pub fn read_start(&self, account: &str) -> Result<Option<i64>> {
        Ok(self
            .0
            .prepare_cached("SELECT started_at FROM account_read_starts WHERE account_id=?")?
            .query_row([account], |row| row.get(0))
            .optional()?)
    }

    /// Keeps the first start: later calls never move it.
    pub fn start_reading(&self, account: &str, at: i64) -> Result<()> {
        self.0
            .prepare_cached("INSERT INTO account_read_starts VALUES(?,?) ON CONFLICT DO NOTHING")?
            .execute(params![account, at])?;
        Ok(())
    }

    pub fn read_marks(&self, account: &str) -> Result<HashMap<String, i64>> {
        let mut statement = self
            .0
            .prepare_cached("SELECT chat_id,finished_at FROM account_reads WHERE account_id=?")?;
        let marks = statement
            .query_map([account], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(marks)
    }

    /// An older observation never lowers the mark.
    pub fn mark_read(&self, account: &str, chat_id: &str, finished_at: i64) -> Result<()> {
        self.0
            .prepare_cached(
                "INSERT INTO account_reads VALUES(?,?,?) ON CONFLICT DO UPDATE
                 SET finished_at=max(finished_at,excluded.finished_at)",
            )?
            .execute(params![account, chat_id, finished_at])?;
        Ok(())
    }

    pub fn acknowledge_snooze(
        &self,
        account: &str,
        chat_id: &str,
        finished_at: i64,
        observed_until: Option<i64>,
        observed_trigger: Option<SnoozeTrigger>,
    ) -> Result<()> {
        self.0
            .prepare_cached(
                "DELETE FROM account_snoozes WHERE account_id=?1 AND chat_id=?2
                 AND finished_at<=?3 AND (snoozed_until<=?3 OR (snoozed_until=?4 AND wake_on IS ?5))",
            )?
            .execute(params![account, chat_id, finished_at, observed_until, observed_trigger.map(trigger_name)])?;
        Ok(())
    }

    pub fn restore_snooze(
        &self,
        account: &str,
        chat_id: &str,
        at: i64,
        observed: Option<StoredSnooze>,
    ) -> Result<bool> {
        let until = observed.map(|s| s.until);
        let finished_at = observed.map(|s| s.finished_at);
        let trigger = observed.and_then(|s| s.trigger).map(trigger_name);
        let restored = self
            .0
            .prepare_cached(
                "UPDATE account_snoozes SET snoozed_until=max(finished_at+1,?3)
                 WHERE account_id=?1 AND chat_id=?2 AND snoozed_until>?3
                 AND (?4 IS NULL OR (snoozed_until=?4 AND wake_on IS ?5 AND finished_at<=?6))",
            )?
            .execute(params![account, chat_id, at, until, trigger, finished_at])?;
        Ok(restored != 0)
    }

    pub fn snoozes(&self, account: &str) -> Result<HashMap<String, StoredSnooze>> {
        let mut statement = self.0.prepare_cached(
            "SELECT chat_id,finished_at,snoozed_until,wake_on FROM account_snoozes WHERE account_id=?",
        )?;
        let snoozes = statement
            .query_map([account], |row| {
                Ok((
                    row.get(0)?,
                    StoredSnooze {
                        finished_at: row.get(1)?,
                        until: row.get(2)?,
                        trigger: match row.get::<_, Option<String>>(3)?.as_deref() {
                            Some("attention") => Some(SnoozeTrigger::Attention),
                            Some("quota") => Some(SnoozeTrigger::Quota),
                            _ => None,
                        },
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(snoozes)
    }

    pub fn snoozed_until(
        &self,
        account: &str,
        chat_id: &str,
        activity_at: i64,
        include_conditional: bool,
    ) -> Result<Option<i64>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT snoozed_until FROM account_snoozes WHERE account_id=?1 AND chat_id=?2
                 AND ((wake_on IS NULL AND finished_at>=?3) OR (?4 AND wake_on IS NOT NULL))",
            )?
            .query_row(
                params![account, chat_id, activity_at, include_conditional],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn set_snooze(
        &self,
        account: &str,
        chat_id: &str,
        snooze: Option<StoredSnooze>,
    ) -> Result<bool> {
        let changed = match snooze {
            Some(snooze) => {
                self.0
                    .prepare_cached(
                        "INSERT INTO account_snoozes(account_id,chat_id,finished_at,snoozed_until,wake_on) VALUES(?,?,?,?,?) ON CONFLICT DO UPDATE
                         SET finished_at=excluded.finished_at,snoozed_until=excluded.snoozed_until,wake_on=excluded.wake_on
                         WHERE excluded.finished_at >= account_snoozes.finished_at",
                    )?
                    .execute(params![account, chat_id, snooze.finished_at, snooze.until, snooze.trigger.map(trigger_name)])?
            }
            None => {
                self.0
                    .prepare_cached("DELETE FROM account_snoozes WHERE account_id=? AND chat_id=?")?
                    .execute(params![account, chat_id])?
            }
        };
        Ok(changed != 0)
    }
}
