//! Typed conversation execution lifecycle stored in `conversation_executions`
//! and `conversation_snapshots`, keyed 1-to-1 by `chat_id`.
use crate::store::columns;
use crate::{
    error::{Error, Result, required},
    provider::Provider,
    store::{Db, Store},
};
use cairn_contracts::{AgentProvider, ConversationSnapshot, ExecutionState, Retry, RunStatus};
use rusqlite::{OptionalExtension, params};
use serde_json::Value;
use std::collections::HashMap;

mod change;
#[cfg(test)]
mod tests;

pub use change::RunChanges;

#[doc(hidden)]
pub const RUN_FIELDS: &[&str] = &[
    "chatId",
    "projectId",
    "status",
    "createdAt",
    "startedAt",
    "finishedAt",
    "summary",
    "error",
    "sessionId",
    "workspace",
    "recoveryPending",
    "resumeAvailable",
    "resumeCount",
    "cancelRequestedAt",
    "accountId",
    "accountName",
    "accountWaitReason",
    "diskWait",
    "accountRequired",
    "provider",
    "capacityWaitUntil",
    "requestedBy",
    "retry",
    "snapshot",
    "wakeup",
];

pub(crate) const SCHEMA: &str = r#"CREATE TABLE conversation_executions(
  chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  project_id TEXT,
  status TEXT NOT NULL CHECK(status IN ('queued','running','waiting','succeeded','failed','cancelled','interrupted')),
  created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
  started_at INTEGER CHECK(started_at BETWEEN 0 AND 9007199254740991),
  finished_at INTEGER CHECK(finished_at BETWEEN 0 AND 9007199254740991),
  summary TEXT NOT NULL DEFAULT '',
  error TEXT,
  session_id TEXT,
  workspace TEXT,
  recovery_pending INTEGER NOT NULL CHECK(recovery_pending IN (0,1)),
  resume_available INTEGER NOT NULL CHECK(resume_available IN (0,1)),
  resume_count INTEGER NOT NULL CHECK(resume_count BETWEEN 0 AND 4294967295),
  cancel_requested_at INTEGER CHECK(cancel_requested_at BETWEEN 0 AND 9007199254740991),
  account_id TEXT,
  account_name TEXT,
  account_wait_reason TEXT,
  account_required TEXT CHECK(account_required IN ('codex','claude','opencode','antigravity')),
  provider TEXT CHECK(provider IN ('codex','claude','opencode','antigravity')),
  capacity_wait_until INTEGER CHECK(capacity_wait_until BETWEEN 0 AND 9007199254740991),
  retry_attempt INTEGER CHECK(retry_attempt BETWEEN 1 AND 5),
  retry_limit INTEGER CHECK(retry_limit=5),
  retry_next_at INTEGER CHECK(retry_next_at BETWEEN 0 AND 9007199254740991),
  retry_started_at INTEGER CHECK(retry_started_at BETWEEN 0 AND 9007199254740991),
  retry_deadline_at INTEGER CHECK(retry_deadline_at BETWEEN 0 AND 9007199254740991),
  retry_cause TEXT CHECK(retry_cause IS NULL OR json_valid(retry_cause)),
  requested_by TEXT CHECK(requested_by IS NULL OR json_valid(requested_by)),
  boundary TEXT NOT NULL CHECK(json_valid(boundary) AND json_type(boundary)='object' AND json_type(boundary,'$.snapshot') IS NULL),
  placement_node_id TEXT,
  placement_node_state TEXT CHECK(placement_node_state IN ('updating','waiting-for-node')),
  placement_pinned_node_id TEXT,
  placement_preferred_node_id TEXT,
  placement_target_node_id TEXT,
  placement_required_tags TEXT CHECK(placement_required_tags IS NULL OR (json_valid(placement_required_tags) AND json_type(placement_required_tags)='array')),
  placement_resources TEXT CHECK(placement_resources IS NULL OR json_valid(placement_resources)),
  placement_native_mode TEXT CHECK(placement_native_mode IS NULL OR json_valid(placement_native_mode)),
  placement_native_mode_interruption TEXT,
  placement_execution_backend TEXT CHECK(placement_execution_backend IN ('native','firecracker')),
  placement_suspended_by_exclusive TEXT CHECK(placement_suspended_by_exclusive IS NULL OR json_valid(placement_suspended_by_exclusive)),
  CHECK((retry_attempt IS NULL AND retry_limit IS NULL AND retry_cause IS NULL AND retry_next_at IS NULL AND retry_started_at IS NULL AND retry_deadline_at IS NULL) OR (retry_attempt IS NOT NULL AND retry_limit IS NOT NULL AND retry_cause IS NOT NULL)),
  CHECK(retry_deadline_at IS NULL OR retry_started_at IS NULL OR retry_deadline_at>=retry_started_at)
);
CREATE INDEX conversation_executions_placement_node ON conversation_executions(placement_node_id);
CREATE INDEX conversation_executions_status ON conversation_executions(status,created_at);
CREATE TABLE conversation_snapshots(
  chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  snapshot TEXT NOT NULL CHECK(json_valid(snapshot))
);
"#;

/// A queued run as the scheduler first sees it.
pub(crate) struct QueuedRun {
    pub state: ExecutionState,
    /// Only what decides where it can run.
    pub run: Value,
    pub turn: crate::admission_priority::Turn,
}

const STATE_COLUMNS: &str = "e.chat_id,e.project_id,e.status,e.created_at,e.started_at,e.finished_at,e.summary,e.error,e.session_id,e.workspace,e.recovery_pending,e.resume_available,e.resume_count,e.cancel_requested_at,e.account_id,e.account_name,e.account_wait_reason,e.account_required,e.provider,e.capacity_wait_until,e.retry_attempt,e.retry_limit,e.retry_next_at,e.retry_started_at,e.retry_deadline_at,e.retry_cause,e.requested_by";

pub(crate) struct NativeParent {
    pub chat_id: String,
    pub delegated: bool,
}

pub(crate) struct RunRecord {
    pub state: ExecutionState,
    pub snapshot: Option<String>,
    pub boundary: Value,
    pub wakeup: Option<cairn_contracts::ChatWakeup>,
    pub placement: Box<crate::nodes::run_placement::RunPlacement>,
    pub(crate) native_cleanup_pending: bool,
}

impl RunRecord {
    pub(crate) fn capacity_nodes(&self) -> Vec<String> {
        self.boundary["capacityNodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    }

    pub fn wire(self) -> Result<Value> {
        let mut value = self.boundary;
        if let Some(fields) = value.as_object_mut() {
            fields.remove("capacityNodes");
            fields.remove("queuedAt");
            fields.remove("requeuedAt");
        }
        // An unavailable environment takes precedence over its retained
        // capacity reason until recovery can contact the node again.
        let waiting_for_node = self.state.status == RunStatus::Queued
            && self.state.recovery_pending
            && self.placement.node_state.as_deref() == Some("waiting-for-node");
        if !waiting_for_node
            && matches!(self.state.status, RunStatus::Queued | RunStatus::Running)
            && self.state.cancel_requested_at.is_none()
            && self.state.account_required.is_none()
            && let Some(wait) = self
                .state
                .account_wait_reason
                .as_deref()
                .and_then(crate::worker::disk_wait)
        {
            value["diskWait"] = serde_json::to_value(wait)?;
        }
        let Value::Object(fields) = serde_json::to_value(self.state)? else {
            unreachable!("ExecutionState serializes to an object")
        };
        value.as_object_mut().unwrap().extend(fields);
        let Value::Object(placement) = serde_json::to_value(self.placement)? else {
            unreachable!("RunPlacement serializes to an object")
        };
        value.as_object_mut().unwrap().extend(placement);
        value["snapshot"] = self
            .snapshot
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or(Value::Null);
        value["wakeup"] = serde_json::to_value(self.wakeup)?;
        value["nativeCleanupPending"] = self.native_cleanup_pending.into();
        Ok(value)
    }
}

fn decode_provider(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<Option<AgentProvider>> {
    row.get::<_, Option<String>>(index)?
        .map(|tag| columns::decode_tag(index, tag))
        .transpose()
}

fn state_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExecutionState> {
    Ok(ExecutionState {
        chat_id: row.get(0)?,
        project_id: row.get(1)?,
        status: RunStatus::parse(&row.get::<_, String>(2)?)
            .ok_or_else(|| rusqlite::Error::InvalidQuery)?,
        created_at: row.get(3)?,
        started_at: row.get(4)?,
        finished_at: row.get(5)?,
        summary: row.get(6)?,
        error: row.get(7)?,
        session_id: row.get(8)?,
        workspace: row.get(9)?,
        recovery_pending: row.get(10)?,
        resume_available: row.get(11)?,
        resume_count: row.get(12)?,
        cancel_requested_at: row.get(13)?,
        account_id: row.get(14)?,
        account_name: row.get(15)?,
        account_wait_reason: row.get(16)?,
        account_required: decode_provider(row, 17)?,
        provider: decode_provider(row, 18)?,
        capacity_wait_until: row.get(19)?,
        requested_by: columns::optional_json(row, 26)?,
        retry: match row.get::<_, Option<u32>>(20)? {
            None => None,
            Some(attempt) => Some(Retry {
                attempt: u64::from(attempt),
                limit: u64::from(row.get::<_, u32>(21)?),
                next_attempt_at: row.get(22)?,
                started_at: row.get(23)?,
                deadline_at: row.get(24)?,
                cause: columns::json(row, 25)?,
            }),
        },
    })
}

/// Keep the shape consumed by uses_vm and run_projects without materializing
/// frozen prompts, skill sources or the catalogue of available projects.
fn scheduling_run(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Value> {
    #[derive(Default, serde::Deserialize)]
    #[serde(default)]
    struct Selection {
        agent: Value,
        project: Value,
        projects: Value,
    }

    let selection: Selection = columns::optional_json(row, index)?.unwrap_or_default();
    let mut run = Value::Null;
    run["snapshot"]["agent"] = selection.agent;
    run["snapshot"]["project"] = selection.project;
    run["snapshot"]["projects"] = selection.projects;
    Ok(run)
}

fn record_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunRecord> {
    let boundary: String = row.get(28)?;
    Ok(RunRecord {
        wakeup: None,
        native_cleanup_pending: false,
        state: state_row(row)?,
        placement: Box::new(crate::nodes::run_placement::row(row, 29)?),
        snapshot: row.get(27)?,
        boundary: columns::decode(28, &boundary)?,
    })
}

fn placement_columns_aliased() -> String {
    crate::nodes::run_placement::COLUMNS
        .split(',')
        .map(|col| format!("e.{col}"))
        .collect::<Vec<_>>()
        .join(",")
}

impl Db<'_> {
    pub fn run_state(&self, chat_id: &str) -> Result<Option<ExecutionState>> {
        Ok(self
            .0
            .prepare_cached(&format!(
                "SELECT {STATE_COLUMNS} FROM conversation_executions e WHERE e.chat_id=?"
            ))?
            .query_row([chat_id], state_row)
            .optional()?)
    }

    pub fn active_run_states(&self) -> Result<Vec<ExecutionState>> {
        let mut query = self.0.prepare_cached(&format!(
            "SELECT {STATE_COLUMNS} FROM conversation_executions e WHERE e.status IN ('queued','running','waiting') ORDER BY e.created_at"
        ))?;
        Ok(query
            .query_map([], state_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn completed_recovery_ids(&self) -> Result<Vec<String>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT chat_id FROM conversation_executions WHERE status='succeeded' AND recovery_pending=1
                 AND NOT EXISTS (SELECT 1 FROM conversation_checkpoints WHERE chat_id=conversation_executions.chat_id
                   AND json_type(state,'$.pendingNativeCleanup')='object')
                 ORDER BY created_at",
            )?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn native_cleanup_recovery_ids(&self) -> Result<Vec<String>> {
        // CASE keeps SQLite from reading large checkpoint JSON for ineligible executions.
        Ok(self.0.prepare_cached(
            "SELECT e.chat_id FROM conversation_executions e JOIN conversation_checkpoints c ON c.chat_id=e.chat_id
             WHERE CASE
                 WHEN e.status='succeeded' AND e.recovery_pending=1
                     THEN json_type(c.state,'$.pendingNativeCleanup')='object'
                 WHEN (e.status='queued' AND e.recovery_pending=1 AND e.cancel_requested_at IS NULL)
                      OR e.status IN ('failed','cancelled','interrupted')
                     THEN json_extract(c.state,'$.pendingNativeCleanup.state')='awaitingRetirement'
             END
             ORDER BY e.created_at",
        )?.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn run_record(&self, chat_id: &str) -> Result<Option<RunRecord>> {
        self.read_consistent(|db| {
            let mut record =
                db.0.prepare_cached(&format!(
                    "SELECT {STATE_COLUMNS},s.snapshot,e.boundary,{}
                     FROM conversation_executions e
                     LEFT JOIN conversation_snapshots s ON s.chat_id=e.chat_id
                     WHERE e.chat_id=?",
                    placement_columns_aliased()
                ))?
                .query_row([chat_id], record_row)
                .optional()?;
            if let Some(record) = &mut record {
                record.wakeup = db.wakeup(chat_id)?;
                record.native_cleanup_pending =
                    crate::worker::control::stoppable_native_cleanup_in(db, &record.state)?;
            }
            Ok(record)
        })
    }

    /// Conversation cards need lifecycle/display fields, never the frozen prompt,
    /// skill sources or other execution inputs in the snapshot.
    pub fn conversation_run(&self, chat_id: &str) -> Result<Option<Value>> {
        let mut run = self.json_rows(
            "SELECT json_object(
                'chatId',chat_id, 'status',status, 'finishedAt',finished_at,
                'sessionId',session_id,
                'recoveryPending',json(CASE WHEN recovery_pending THEN 'true' ELSE 'false' END),
                'accountWaitReason',account_wait_reason, 'accountRequired',account_required,
                'provider',provider,
                'snapshot',json_object('agent',json_object('provider',provider)),
                'contextUsage',json(boundary -> '$.contextUsage'),
                'antigravityCompactSession',json(boundary -> '$.antigravityCompactSession'),
                'outcome',json(boundary -> '$.outcome'),
                'environmentExpirationCause',json(boundary -> '$.environmentExpirationCause'),
                'suspendedByExclusive',json(placement_suspended_by_exclusive),
                'cancelRequestedAt',cancel_requested_at,
                'sideQuestions',json(boundary -> '$.sideQuestions'),
                'sideQuestionsCompacting',json(boundary -> '$.sideQuestionsCompacting'),
                'sideQuestionsClosed',json(boundary -> '$.sideQuestionsClosed'),
                'chatExecution',json_object(
                    'operation',json_extract(boundary,'$.chatExecution.operation'),
                    'plan',json(CASE WHEN boundary -> '$.chatExecution.plan'='true' THEN 'true' ELSE 'false' END),
                    'afterPlan',json(CASE WHEN boundary -> '$.chatExecution.afterPlan'='true' THEN 'true' ELSE 'false' END)
                )
             ) FROM conversation_executions WHERE chat_id=?",
            [chat_id],
        )?.pop();
        if let Some(view) = &mut run {
            let pending = if view["status"] == RunStatus::Succeeded
                && view["recoveryPending"] == true
                && let Some(state) = self.run_state(chat_id)?
            {
                crate::worker::control::stoppable_native_cleanup_in(self, &state)?
            } else {
                false
            };
            view["nativeCleanupPending"] = pending.into();
        }
        Ok(run)
    }

    /// Batch load lightweight execution summaries for active conversations (eliminates N+1 in `chats::list`).
    pub(crate) fn active_conversation_runs(&self) -> Result<HashMap<String, Value>> {
        let rows = self.json_rows(
            "SELECT json_object(
                'chatId',e.chat_id, 'status',e.status, 'finishedAt',e.finished_at,
                'sessionId',e.session_id,
                'recoveryPending',json(CASE WHEN e.recovery_pending THEN 'true' ELSE 'false' END),
                'accountWaitReason',e.account_wait_reason, 'accountRequired',e.account_required,
                'provider',e.provider,
                'snapshot',json_object('agent',json_object('provider',e.provider)),
                'contextUsage',json(e.boundary -> '$.contextUsage'),
                'antigravityCompactSession',json(e.boundary -> '$.antigravityCompactSession'),
                'outcome',json(e.boundary -> '$.outcome'),
                'environmentExpirationCause',json(e.boundary -> '$.environmentExpirationCause'),
                'suspendedByExclusive',json(e.placement_suspended_by_exclusive),
                'cancelRequestedAt',e.cancel_requested_at,
                'sideQuestions',json(e.boundary -> '$.sideQuestions'),
                'sideQuestionsCompacting',json(e.boundary -> '$.sideQuestionsCompacting'),
                'sideQuestionsClosed',json(e.boundary -> '$.sideQuestionsClosed'),
                'chatExecution',json_object(
                    'operation',json_extract(e.boundary,'$.chatExecution.operation'),
                    'plan',json(CASE WHEN e.boundary -> '$.chatExecution.plan'='true' THEN 'true' ELSE 'false' END),
                    'afterPlan',json(CASE WHEN e.boundary -> '$.chatExecution.afterPlan'='true' THEN 'true' ELSE 'false' END)
                )
             ) FROM conversation_executions e
             JOIN conversations c ON c.id=e.chat_id
             WHERE c.lifecycle='active'",
            [],
        )?;
        let mut by_chat = HashMap::with_capacity(rows.len());
        for mut view in rows {
            let chat_id = view["chatId"].as_str().unwrap_or_default().to_owned();
            let pending = if view["status"] == RunStatus::Succeeded
                && view["recoveryPending"] == true
                && let Some(state) = self.run_state(&chat_id)?
            {
                crate::worker::control::stoppable_native_cleanup_in(self, &state)?
            } else {
                false
            };
            view["nativeCleanupPending"] = pending.into();
            by_chat.insert(chat_id, view);
        }
        Ok(by_chat)
    }

    /// Structural checks need only the edge and its permission, without
    /// loading the frozen prompt, output or snapshot of each ancestor.
    pub(crate) fn native_parent_run(&self, chat_id: &str) -> Result<Option<NativeParent>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT json_extract(boundary,'$.nativeParentChatId'),
                        json_extract(boundary,'$.nativeParentAccess') IS 'delegation'
                 FROM conversation_executions
                 WHERE chat_id=? AND json_type(boundary,'$.nativeParentChatId')='text'",
            )?
            .query_row([chat_id], |row| {
                Ok(NativeParent {
                    chat_id: row.get(0)?,
                    delegated: row.get(1)?,
                })
            })
            .optional()?)
    }

    /// Initial scheduler scan only. Admission reloads the full record under the
    /// preparation lock, including the wakeup, placement and execution boundary.
    pub(crate) fn queued_run_candidates(&self) -> Result<Vec<QueuedRun>> {
        let mut query = self.0.prepare_cached(&format!(
            "SELECT {STATE_COLUMNS},s.snapshot,{}
             FROM conversation_executions e
             LEFT JOIN conversation_snapshots s ON s.chat_id=e.chat_id
             WHERE e.status='queued' ORDER BY e.created_at",
            crate::admission_priority::turn_columns!(),
        ))?;
        Ok(query
            .query_map([crate::config::now()], |row| {
                Ok(QueuedRun {
                    state: state_row(row)?,
                    run: scheduling_run(row, 27)?,
                    turn: crate::admission_priority::Turn::from_row(row, 28)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Whether a queued start waits for disk space on `node`.
    pub(crate) fn start_waits_for_disk(&self, node: &str) -> Result<bool> {
        let mut query = self.0.prepare_cached(
            "SELECT account_wait_reason FROM conversation_executions
             WHERE status='queued' AND cancel_requested_at IS NULL
               AND account_wait_reason IS NOT NULL
               AND EXISTS(
                 SELECT 1 FROM json_each(boundary,'$.capacityNodes') WHERE value=?
               )",
        )?;
        let reasons = query
            .query_map([node], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(reasons
            .iter()
            .any(|reason| crate::worker::disk_wait(reason).is_some()))
    }

    pub(crate) fn active_scheduling_run(&self, id: &str) -> Result<Value> {
        let mut query = self.0.prepare_cached(
            "SELECT s.snapshot FROM conversation_executions e
             LEFT JOIN conversation_snapshots s ON s.chat_id=e.chat_id
             WHERE e.chat_id=?",
        )?;
        required(
            query
                .query_row([id], |row| scheduling_run(row, 0))
                .optional()?,
            "Run not found",
        )
    }

    pub fn run_snapshot(&self, chat_id: &str) -> Result<Option<ConversationSnapshot>> {
        let snapshot: Option<String> = self
            .0
            .prepare_cached("SELECT snapshot FROM conversation_snapshots WHERE chat_id=?")?
            .query_row([chat_id], |row| row.get(0))
            .optional()?;
        snapshot.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
    }

    pub fn admit_run(
        &self,
        state: &ExecutionState,
        snapshot: Option<&ConversationSnapshot>,
        boundary: &Value,
    ) -> Result<Value> {
        if boundary
            .as_object()
            .is_none_or(|o| o.keys().any(|k| RUN_FIELDS.contains(&k.as_str())))
        {
            return Err(Error::bad("Execution payload contains lifecycle fields"));
        }
        let mut boundary = boundary.clone();
        boundary
            .as_object_mut()
            .unwrap()
            .entry("environmentExpired")
            .or_insert(Value::Bool(false));
        let mut placement = serde_json::Map::new();
        for field in crate::nodes::run_placement::FIELDS {
            if let Some(value) = boundary.as_object_mut().unwrap().remove(*field) {
                placement.insert((*field).into(), value);
            }
        }
        let placement: crate::nodes::run_placement::RunPlacement =
            serde_json::from_value(Value::Object(placement))?;
        let provider = state
            .provider
            .or_else(|| snapshot.map(|s| s.agent.settings.provider));
        self.0
            .prepare_cached(
                "INSERT INTO conversation_executions(chat_id,project_id,status,created_at,started_at,finished_at,summary,error,session_id,workspace,recovery_pending,resume_available,resume_count,cancel_requested_at,account_id,account_name,account_wait_reason,account_required,provider,capacity_wait_until,retry_attempt,retry_limit,retry_next_at,retry_started_at,retry_deadline_at,retry_cause,requested_by,boundary) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            )?
            .execute(params![
                state.chat_id,
                state.project_id,
                state.status.as_str(),
                state.created_at,
                state.started_at,
                state.finished_at,
                state.summary,
                state.error,
                state.session_id,
                state.workspace,
                state.recovery_pending,
                state.resume_available,
                state.resume_count,
                state.cancel_requested_at,
                state.account_id,
                state.account_name,
                state.account_wait_reason,
                state.account_required.as_ref().map(|provider| Provider::from(*provider).as_str()),
                provider.as_ref().map(|provider| Provider::from(*provider).as_str()),
                state.capacity_wait_until,
                state
                    .retry
                    .as_ref()
                    .map(|r| i64::try_from(r.attempt))
                    .transpose()
                    .map_err(|_| Error::bad("Invalid retry attempt"))?,
                state
                    .retry
                    .as_ref()
                    .map(|r| i64::try_from(r.limit))
                    .transpose()
                    .map_err(|_| Error::bad("Invalid retry limit"))?,
                state.retry.as_ref().and_then(|r| r.next_attempt_at),
                state.retry.as_ref().and_then(|r| r.started_at),
                state.retry.as_ref().and_then(|r| r.deadline_at),
                state
                    .retry
                    .as_ref()
                    .map(|r| serde_json::to_string(&r.cause))
                    .transpose()?,
                state
                    .requested_by
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                serde_json::to_string(&boundary)?
            ])?;
        if let Some(snapshot) = snapshot {
            self.0
                .prepare_cached("INSERT INTO conversation_snapshots(chat_id,snapshot) VALUES(?,?)")?
                .execute(params![state.chat_id, serde_json::to_string(snapshot)?])?;
        }
        if placement != crate::nodes::run_placement::RunPlacement::default() {
            self.save_run_placement(&state.chat_id, &placement)?;
        }
        crate::chats::wait_activity::bind(
            self,
            &state.chat_id,
            self.wakeup(&state.chat_id)?.as_ref(),
        )?;
        required(
            self.run(&state.chat_id)?,
            "Conversation execution not found",
        )
    }

    /// Named worker/control commands edit lifecycle state inside their existing transaction.
    /// Payloads owned by other domains cannot be changed by this operation.
    pub fn change_run(&self, chat_id: &str, change: RunChanges) -> Result<ExecutionState> {
        // A caller may catch a failed transition and still commit its outer transaction.
        self.write_tracked(|db| {
            db.savepoint(|| {
                let previous_state =
                    required(db.run_state(chat_id)?, "Conversation execution not found")?;
                let mut state = previous_state.clone();
                let mut change = change;
                let placement_change = change.placement.take();
                let explicit_provider = change.provider.is_some();
                let (snapshot, boundary) = change.apply(&mut state);
                // Stop and a stale fence result can arrive in either order. The
                // merged state is authoritative, even while the node is offline.
                if state.status == RunStatus::Queued
                    && state.recovery_pending
                    && state.cancel_requested_at.is_some()
                {
                    state.account_wait_reason =
                        Some("Stop requested. Waiting for the execution to stop.".into());
                }
                if let Some(change) = placement_change {
                    db.change_run_placement(chat_id, *change)?;
                }
                if let Some(snapshot) = snapshot {
                    if !explicit_provider {
                        state.provider = Some(snapshot.agent.settings.provider);
                    }
                    db.0.execute(
                        "INSERT INTO conversation_snapshots(chat_id,snapshot) VALUES(?,?)
                         ON CONFLICT(chat_id) DO UPDATE SET snapshot=excluded.snapshot",
                        params![chat_id, serde_json::to_string(&snapshot)?],
                    )?;
                }
                // Repeating a lifecycle assignment must not maintain unchanged
                // indexes or wake every live subscriber. Other domain changes below
                // still commit independently of whether lifecycle fields changed.
                if state != previous_state {
                    if previous_state
                        .account_wait_reason
                        .as_deref()
                        .is_some_and(|s| s.starts_with(crate::worker::CAPACITY_WAIT_REASON))
                        && previous_state.account_wait_reason != state.account_wait_reason
                        && !boundary
                            .as_ref()
                            .is_some_and(|patch| patch.get("capacityNodes").is_some())
                    {
                        db.write_run_boundary(
                            chat_id,
                            &serde_json::json!({ "capacityNodes": null }),
                        )?;
                    }
                    db.write_run_state(&state)?;
                }
                let boundary = if state.status == RunStatus::Queued
                    && previous_state.status != RunStatus::Queued
                {
                    let mut patch = boundary.unwrap_or_else(|| serde_json::json!({}));
                    let interrupted = previous_state.status == RunStatus::Running
                        || previous_state.recovery_pending;
                    db.queue_turn(chat_id, interrupted, &mut patch)?;
                    Some(patch)
                } else {
                    boundary
                };
                let retirement_changed = boundary.as_ref().is_some_and(|patch| {
                    patch.get("environmentExpired").is_some() || patch.get("retiredWait").is_some()
                });
                if let Some(boundary) = boundary {
                    db.write_run_boundary(chat_id, &boundary)?;
                }
                if state.status != previous_state.status
                    || state.recovery_pending != previous_state.recovery_pending
                    || retirement_changed
                {
                    crate::waits::mark_run_dependency_changed(db, chat_id)?;
                }
                let failed = matches!(state.status, RunStatus::Failed | RunStatus::Interrupted);
                let ended = if previous_state.status.is_active() {
                    failed || state.status == RunStatus::Succeeded
                } else {
                    // Its environment could not be put away: it did not succeed after all.
                    failed && previous_state.status == RunStatus::Succeeded
                };
                // A compaction is not a reply: the last one may already have been announced.
                if ended
                    && !(state.status == RunStatus::Succeeded
                        && db
                            .run(chat_id)?
                            .is_some_and(|run| crate::chats::is_compaction(&run)))
                {
                    // Before the notification: a goal that continues is not a finished reply.
                    if state.status == RunStatus::Succeeded {
                        crate::chats::goals::advance(db, chat_id)?;
                    }
                    crate::notifications::turn_ended(db, chat_id)?;
                }
                Ok(state)
            })
        })
    }

    /// How long a turn has waited decides its place in the queue. An interrupted turn
    /// keeps its place, so that the backlog does not overtake work under way.
    fn queue_turn(&self, chat_id: &str, interrupted: bool, patch: &mut Value) -> Result<()> {
        let at = crate::config::now();
        let current: Option<String> =
            self.0
                .prepare_cached(
                    "SELECT json_extract(boundary,'$.chatExecution.messageId') FROM conversation_executions WHERE chat_id=?",
                )?
                .query_row([chat_id], |row| row.get(0))?;
        let next = &patch["chatExecution"]["messageId"];
        if interrupted && (next.is_null() || next.as_str() == current.as_deref()) {
            if patch.get("requeuedAt").is_none() {
                patch["requeuedAt"] = at.into();
            }
        } else {
            patch["queuedAt"] = at.into();
            patch["requeuedAt"] = Value::Null;
        }
        Ok(())
    }

    fn write_run_state(&self, state: &ExecutionState) -> Result<()> {
        self.0
            .prepare_cached(
                "UPDATE conversation_executions SET project_id=?,status=?,created_at=?,started_at=?,finished_at=?,summary=?,error=?,session_id=?,workspace=?,recovery_pending=?,resume_available=?,resume_count=?,cancel_requested_at=?,account_id=?,account_name=?,account_wait_reason=?,account_required=?,provider=?,capacity_wait_until=?,retry_attempt=?,retry_limit=?,retry_next_at=?,retry_started_at=?,retry_deadline_at=?,retry_cause=?,requested_by=? WHERE chat_id=?",
            )?
            .execute(params![
                state.project_id,
                state.status.as_str(),
                state.created_at,
                state.started_at,
                state.finished_at,
                state.summary,
                state.error,
                state.session_id,
                state.workspace,
                state.recovery_pending,
                state.resume_available,
                state.resume_count,
                state.cancel_requested_at,
                state.account_id,
                state.account_name,
                state.account_wait_reason,
                state.account_required.as_ref().map(|provider| Provider::from(*provider).as_str()),
                state.provider.as_ref().map(|provider| Provider::from(*provider).as_str()),
                state.capacity_wait_until,
                state
                    .retry
                    .as_ref()
                    .map(|r| i64::try_from(r.attempt))
                    .transpose()
                    .map_err(|_| Error::bad("Invalid retry attempt"))?,
                state
                    .retry
                    .as_ref()
                    .map(|r| i64::try_from(r.limit))
                    .transpose()
                    .map_err(|_| Error::bad("Invalid retry limit"))?,
                state.retry.as_ref().and_then(|r| r.next_attempt_at),
                state.retry.as_ref().and_then(|r| r.started_at),
                state.retry.as_ref().and_then(|r| r.deadline_at),
                state
                    .retry
                    .as_ref()
                    .map(|r| serde_json::to_string(&r.cause))
                    .transpose()?,
                state
                    .requested_by
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                state.chat_id
            ])?;
        Ok(())
    }

    pub fn update_run_boundary(&self, chat_id: &str, patch: &Value) -> Result<()> {
        self.write_tracked(|db| {
            db.write_run_boundary(chat_id, patch)?;
            if patch.get("environmentExpired").is_some() || patch.get("retiredWait").is_some() {
                crate::waits::mark_run_dependency_changed(db, chat_id)?;
            }
            Ok(())
        })
    }

    fn write_run_boundary(&self, chat_id: &str, patch: &Value) -> Result<()> {
        let fields = patch
            .as_object()
            .ok_or_else(|| Error::bad("Expected a domain payload object"))?;
        if fields.keys().any(|key| {
            RUN_FIELDS.contains(&key.as_str())
                || crate::nodes::run_placement::FIELDS.contains(&key.as_str())
        }) {
            return Err(Error::bad(
                "Use typed execution transitions for lifecycle fields",
            ));
        }
        let boundary: String = self.0.query_row(
            "SELECT boundary FROM conversation_executions WHERE chat_id=?",
            [chat_id],
            |row| row.get(0),
        )?;
        let mut boundary: Value = serde_json::from_str(&boundary)?;
        if fields
            .iter()
            .all(|(key, value)| boundary.get(key) == Some(value))
        {
            return Ok(());
        }
        crate::store::merge(&mut boundary, patch);
        self.0.execute(
            "UPDATE conversation_executions SET boundary=? WHERE chat_id=?",
            params![serde_json::to_string(&boundary)?, chat_id],
        )?;
        Ok(())
    }
}

impl Store {
    #[cfg(test)]
    pub(crate) async fn run_record(&self, chat_id: &str) -> Result<RunRecord> {
        let chat_id = chat_id.to_owned();
        self.read(move |db| required(db.run_record(&chat_id)?, "Conversation execution not found"))
            .await
    }

    pub async fn run_state(&self, chat_id: &str) -> Result<ExecutionState> {
        let chat_id = chat_id.to_owned();
        self.read(move |db| required(db.run_state(&chat_id)?, "Conversation execution not found"))
            .await
    }

    pub async fn change_run(&self, chat_id: &str, change: RunChanges) -> Result<ExecutionState> {
        let chat_id = chat_id.to_owned();
        self.transaction(move |db| db.change_run(&chat_id, change))
            .await
    }

    pub async fn update_run_boundary(&self, chat_id: &str, patch: Value) -> Result<Value> {
        let chat_id = chat_id.to_owned();
        self.transaction(move |db| {
            db.update_run_boundary(&chat_id, &patch)?;
            required(db.run(&chat_id)?, "Conversation execution not found")
        })
        .await
    }
}

/// Prepared payloads still cross the unconverted chat/node boundary as JSON.
/// Decode that boundary before the typed writer; it is not a persistent reader.
pub(crate) fn admit_prepared(db: &Db<'_>, document: &Value) -> Result<Value> {
    let state: ExecutionState = serde_json::from_value(document.clone())?;
    let snapshot: ConversationSnapshot = serde_json::from_value(document["snapshot"].clone())?;
    let mut payload = document.clone();
    for field in RUN_FIELDS {
        payload.as_object_mut().unwrap().remove(*field);
    }
    db.admit_run(&state, Some(&snapshot), &payload)
}
