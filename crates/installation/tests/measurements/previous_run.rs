//! Frozen version-12 point/list reader mappings (4af96bbe), only for measurement.
use cairn_contracts::{Retry, RunState};
use cairn_installation::run_status::RunStatus;
use serde_json::Value;

const STATE_COLUMNS: &str = "id,task_id,project_id,status,created_at,started_at,finished_at,summary,error,session_id,workspace,workspace_cleaned_at,recovery_pending,resume_available,resume_count,cancel_requested_at,account_id,account_name,account_wait_reason,account_required,capacity_wait_until,retry_attempt,retry_limit,retry_next_at,retry_started_at,retry_deadline_at,retry_cause,requested_by";

fn state_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunState> {
    Ok(RunState {
        id: row.get(0)?,
        chat_id: row.get(1)?,
        project_id: row.get(2)?,
        status: RunStatus::parse(&row.get::<_, String>(3)?)
            .ok_or_else(|| rusqlite::Error::InvalidQuery)?,
        created_at: row.get(4)?,
        started_at: row.get(5)?,
        finished_at: row.get(6)?,
        summary: row.get(7)?,
        error: row.get(8)?,
        session_id: row.get(9)?,
        workspace: row.get(10)?,
        workspace_cleaned_at: row.get(11)?,
        recovery_pending: row.get(12)?,
        resume_available: row.get(13)?,
        resume_count: row.get(14)?,
        cancel_requested_at: row.get(15)?,
        account_id: row.get(16)?,
        account_name: row.get(17)?,
        account_wait_reason: row.get(18)?,
        account_required: row
            .get::<_, Option<String>>(19)?
            .map(|s| serde_json::from_value(Value::String(s)))
            .transpose()
            .map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    19,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
        capacity_wait_until: row.get(20)?,
        requested_by: row
            .get::<_, Option<String>>(27)?
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    27,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
        retry: match row.get::<_, Option<u32>>(21)? {
            None => None,
            Some(attempt) => Some(Retry {
                attempt: u64::from(attempt),
                limit: u64::from(row.get::<_, u32>(22)?),
                next_attempt_at: row.get(23)?,
                started_at: row.get(24)?,
                deadline_at: row.get(25)?,
                cause: serde_json::from_str(&row.get::<_, String>(26)?).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        26,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?,
            }),
        },
    })
}

pub(super) fn read(db: &rusqlite::Connection, id: &str) -> Value {
    db.prepare_cached(&format!(
        "SELECT {STATE_COLUMNS},snapshot,boundary FROM runs WHERE id=?"
    ))
    .unwrap()
    .query_row([id], |row| {
        let state = state_row(row)?;
        let snapshot: Option<String> = row.get(28)?;
        let boundary: String = row.get(29)?;
        let mut value: Value = serde_json::from_str(&boundary).unwrap();
        let Value::Object(fields) = serde_json::to_value(state).unwrap() else {
            unreachable!("RunState serializes to an object")
        };
        value.as_object_mut().unwrap().extend(fields);
        value["snapshot"] = snapshot.map_or(Value::Null, |s| serde_json::from_str(&s).unwrap());
        Ok(value)
    })
    .unwrap()
}

// Version 11 stored summary_data on runs itself. Keep its lifecycle filter and
// pagination here instead of depending on a future Db::runs projection.
pub(super) fn list(db: &rusqlite::Connection) -> Vec<Value> {
    let mut statement = db
        .prepare_cached(
            "SELECT summary_data FROM runs WHERE NOT EXISTS (
           SELECT 1 FROM records c
           WHERE c.kind='chats' AND json_extract(c.data,'$.runId')=runs.id
             AND COALESCE(json_extract(c.data,'$.lifecycle'),'active')<>'active'
         ) ORDER BY created_at DESC,id DESC LIMIT ? OFFSET ?",
        )
        .unwrap();
    let rows = statement
        .query_map(rusqlite::params![1000, 0], |row| row.get::<_, String>(0))
        .unwrap();
    rows.map(|row| serde_json::from_str(&row.unwrap()).unwrap())
        .collect()
}
