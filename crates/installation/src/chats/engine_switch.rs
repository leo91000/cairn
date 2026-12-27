//! Durable recovery of a quota-blocked conversation turn.
use crate::{
    config::{id, now},
    error::{Error, Result},
    provider::Provider,
    store::Db,
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineSwitch {
    pub chat_id: String,
    pub request_id: String,
    pub turn_id: String,
    pub provider: String,
    pub model: String,
    pub pending: bool,
    pub error: Option<String>,
    pub retry_at: Option<i64>,
    pub receipt_expires_at: i64,
    pub current_expires_at: Option<i64>,
}

pub(crate) const SCHEMA: &str = "
CREATE TABLE conversation_engine_switches(
    chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    request_id TEXT NOT NULL,
    turn_id TEXT NOT NULL CHECK(length(turn_id) BETWEEN 1 AND 200),
    provider TEXT NOT NULL CHECK(provider IN ('codex','claude','opencode','antigravity')),
    model TEXT NOT NULL,
    pending INTEGER NOT NULL CHECK(pending IN (0,1)),
    error TEXT,
    retry_at INTEGER,
    receipt_expires_at INTEGER NOT NULL,
    current_expires_at INTEGER,
    is_current INTEGER NOT NULL CHECK(is_current IN (0,1)),
    revision TEXT NOT NULL,
    PRIMARY KEY(chat_id,request_id)
) WITHOUT ROWID;
CREATE UNIQUE INDEX conversation_engine_switch_current ON conversation_engine_switches(chat_id) WHERE is_current=1;
";

const COLUMNS: &str = "chat_id,request_id,turn_id,provider,model,pending,error,retry_at,receipt_expires_at,current_expires_at";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<EngineSwitch> {
    Ok(EngineSwitch {
        chat_id: r.get(0)?,
        request_id: r.get(1)?,
        turn_id: r.get(2)?,
        provider: r.get(3)?,
        model: r.get(4)?,
        pending: r.get(5)?,
        error: r.get(6)?,
        retry_at: r.get(7)?,
        receipt_expires_at: r.get(8)?,
        current_expires_at: r.get(9)?,
    })
}

impl Db<'_> {
    pub fn engine_switch(&self, chat: &str) -> Result<Option<EngineSwitch>> {
        Ok(self.0.prepare_cached(&format!("SELECT {COLUMNS} FROM conversation_engine_switches WHERE chat_id=? AND is_current=1 AND (current_expires_at IS NULL OR current_expires_at>?)"))?.query_row(params![chat,now()],row).optional()?)
    }

    pub(super) fn due_engine_switches(&self, at: i64) -> Result<Vec<EngineSwitch>> {
        // Keep switches on the outside of the SQLite join. Otherwise the ordering
        // index can make SQLite walk every conversation even with no switches.
        let mut statement = self.0.prepare_cached(&format!(
            "SELECT {COLUMNS}
             FROM conversation_engine_switches AS s
             CROSS JOIN conversations AS c ON c.id = s.chat_id
             WHERE s.is_current = 1 AND s.pending = 1
               AND (s.current_expires_at IS NULL OR s.current_expires_at > ?1)
               AND (s.retry_at IS NULL OR s.retry_at <= ?1)
               AND c.lifecycle = 'active'
             ORDER BY c.persisted_at DESC, c.id"
        ))?;

        Ok(statement
            .query_map([at], row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn engine_switch_receipt(&self, chat: &str, request: &str) -> Result<Option<EngineSwitch>> {
        Ok(self.0.prepare_cached(&format!("SELECT {COLUMNS} FROM conversation_engine_switches WHERE chat_id=? AND request_id=? AND (receipt_expires_at>? OR (is_current=1 AND (current_expires_at IS NULL OR current_expires_at>?)))"))?.query_row(params![chat,request,now(),now()],row).optional()?)
    }

    pub fn save_engine_switch(&self, value: &EngineSwitch) -> Result<()> {
        // Called in the conversation writer transaction. Retain earlier idempotency
        // receipts while making exactly one request current for this conversation.
        if Provider::parse(&value.provider).is_err()
            || value.turn_id.is_empty()
            || value.turn_id.chars().count() > 200
        {
            return Err(Error::bad("Invalid coding agent switch."));
        }
        self.0.prepare_cached("DELETE FROM conversation_engine_switches WHERE receipt_expires_at<=? AND (is_current=0 OR current_expires_at<=?)")?.execute(params![now(),now()])?;
        self.0.prepare_cached("UPDATE conversation_engine_switches SET is_current=0 WHERE chat_id=? AND request_id<>?")?.execute(params![value.chat_id,value.request_id])?;
        self.0.prepare_cached("INSERT INTO conversation_engine_switches(chat_id,request_id,turn_id,provider,model,pending,error,retry_at,receipt_expires_at,current_expires_at,is_current,revision) VALUES(?,?,?,?,?,?,?,?,?,?,1,?) ON CONFLICT(chat_id,request_id) DO UPDATE SET pending=excluded.pending,error=excluded.error,retry_at=excluded.retry_at,current_expires_at=excluded.current_expires_at,is_current=1,revision=excluded.revision")?.execute(params![value.chat_id,value.request_id,value.turn_id,value.provider,value.model,value.pending,value.error,value.retry_at,value.receipt_expires_at,value.current_expires_at,id()])?;
        Ok(())
    }

    /// Whether a request named like `prefix` moved this conversation lately.
    pub(super) fn engine_switched_by(&self, chat: &str, prefix: &str) -> Result<bool> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM conversation_engine_switches
                 WHERE chat_id=?1 AND substr(request_id,1,length(?2))=?2 AND pending=0)",
            )?
            .query_row(params![chat, prefix], |row| row.get(0))?)
    }

    /// Removes a request together with its receipt, as if nobody had made it.
    pub(super) fn forget_engine_switch(&self, value: &EngineSwitch) -> Result<()> {
        self.0
            .prepare_cached(
                "DELETE FROM conversation_engine_switches WHERE chat_id=? AND request_id=?",
            )?
            .execute(params![value.chat_id, value.request_id])?;
        Ok(())
    }
}
