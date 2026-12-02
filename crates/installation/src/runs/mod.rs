//! Typed run lifecycle stored in named columns on the existing SQLite actors.
use crate::{
    error::{Error, Result, required},
    store::{Db, Store},
};
use cairn_contracts::{AgentProvider, Retry, RunState, RunStatus};
use rusqlite::{OptionalExtension, params};
use serde_json::Value;

mod change;

pub use change::RunChanges;

#[doc(hidden)]
pub const RUN_FIELDS: &[&str] = &[
    "id",
    "taskId",
    "projectId",
    "status",
    "trigger",
    "createdAt",
    "startedAt",
    "finishedAt",
    "summary",
    "error",
    "sessionId",
    "workspace",
    "workspaceCleanedAt",
    "recoveryPending",
    "resumeAvailable",
    "resumeCount",
    "cancelRequestedAt",
    "accountId",
    "accountName",
    "accountWaitReason",
    "accountRequired",
    "capacityWaitUntil",
    "requestedBy",
    "retry",
    "snapshot",
    "wakeup",
];

// One projection of lifecycle columns; the full and summary views share it.
macro_rules! wire_fields {
    () => {
        r#"
  '$.nodeId',placement_node_id,
  '$.nodeState',placement_node_state,
  '$.pinnedNodeId',placement_pinned_node_id,
  '$.preferredNodeId',placement_preferred_node_id,
  '$.targetNodeId',placement_target_node_id,
  '$.requiredTags',json(placement_required_tags),
  '$.resources',json(placement_resources),
  '$.nativeMode',json(placement_native_mode),
  '$.nativeModeInterruption',placement_native_mode_interruption,
  '$.executionBackend',placement_execution_backend,
  '$.moveRequest',json(placement_move_request),
  '$.moveReservation',placement_move_reservation,
  '$.movementError',placement_movement_error,
  '$.suspendedByExclusive',json(placement_suspended_by_exclusive),
  '$.id',id,
  '$.taskId',task_id,
  '$.projectId',project_id,
  '$.status',status,
  '$.trigger',trigger,
  '$.createdAt',created_at,
  '$.startedAt',started_at,
  '$.finishedAt',finished_at,
  '$.error',error,
  '$.sessionId',session_id,
  '$.workspace',workspace,
  '$.workspaceCleanedAt',workspace_cleaned_at,
  '$.recoveryPending',json(CASE WHEN recovery_pending THEN 'true' ELSE 'false' END),
  '$.resumeAvailable',json(CASE WHEN resume_available THEN 'true' ELSE 'false' END),
  '$.resumeCount',resume_count,
  '$.cancelRequestedAt',cancel_requested_at,
  '$.accountId',account_id,
  '$.accountName',account_name,
  '$.accountWaitReason',account_wait_reason,
  '$.accountRequired',account_required,
  '$.capacityWaitUntil',capacity_wait_until,
  '$.requestedBy',json(requested_by),
  '$.retry',json(CASE WHEN retry_attempt IS NULL THEN NULL ELSE json_object('attempt',retry_attempt,'limit',retry_limit,'nextAttemptAt',retry_next_at,'startedAt',retry_started_at,'deadlineAt',retry_deadline_at,'cause',json(retry_cause)) END)
"#
    };
}

// SQLite computes generated columns on every row update, including VIRTUAL ones.
// Keep wire construction on the read side so scalar updates do not parse and
// reconstruct the frozen snapshot.
macro_rules! projection_schema {
    () => {
        concat!(
            r#"CREATE VIEW run_views AS SELECT runs.*,
  json_set(boundary,'$.snapshot',json(snapshot),'$.summary',summary,
"#,
            wire_fields!(),
            r#") AS data,
  json_set(boundary,
"#,
            wire_fields!(),
            r#",'$.taskName',task_name,'$.agentName',agent_name,'$.provider',provider) AS summary_data
FROM runs;"#
        )
    };
}

#[cfg(test)]
pub(crate) const PROJECTION_SCHEMA: &str = projection_schema!();

pub(crate) const SCHEMA: &str = concat!(
    r#"CREATE TABLE runs(
  id TEXT PRIMARY KEY NOT NULL CHECK(length(id)>0),
  task_id TEXT NOT NULL CHECK(length(task_id)>0),
  project_id TEXT,
  status TEXT NOT NULL CHECK(status IN ('queued','running','waiting','succeeded','failed','cancelled','interrupted')),
  trigger TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
  started_at INTEGER CHECK(started_at BETWEEN 0 AND 9007199254740991),
  finished_at INTEGER CHECK(finished_at BETWEEN 0 AND 9007199254740991),
  summary TEXT NOT NULL DEFAULT '',
  error TEXT,
  session_id TEXT,
  workspace TEXT,
  workspace_cleaned_at INTEGER CHECK(workspace_cleaned_at BETWEEN 0 AND 9007199254740991),
  recovery_pending INTEGER NOT NULL CHECK(recovery_pending IN (0,1)),
  resume_available INTEGER NOT NULL CHECK(resume_available IN (0,1)),
  resume_count INTEGER NOT NULL CHECK(resume_count BETWEEN 0 AND 4294967295),
  cancel_requested_at INTEGER CHECK(cancel_requested_at BETWEEN 0 AND 9007199254740991),
  account_id TEXT,
  account_name TEXT,
  account_wait_reason TEXT,
  account_required TEXT CHECK(account_required IN ('codex','claude','opencode','antigravity')),
  capacity_wait_until INTEGER CHECK(capacity_wait_until BETWEEN 0 AND 9007199254740991),
  retry_attempt INTEGER CHECK(retry_attempt BETWEEN 1 AND 5),
  retry_limit INTEGER CHECK(retry_limit=5),
  retry_next_at INTEGER CHECK(retry_next_at BETWEEN 0 AND 9007199254740991),
  retry_started_at INTEGER CHECK(retry_started_at BETWEEN 0 AND 9007199254740991),
  retry_deadline_at INTEGER CHECK(retry_deadline_at BETWEEN 0 AND 9007199254740991),
  retry_cause TEXT CHECK(retry_cause IS NULL OR json_valid(retry_cause)),
  requested_by TEXT CHECK(requested_by IS NULL OR json_valid(requested_by)),
  -- Stored display fields avoid loading frozen input pages for lists. SQLite
  -- still recomputes these small projections when a row is written.
  task_name TEXT GENERATED ALWAYS AS (coalesce(json_extract(snapshot,'$.task.name'),'')) STORED,
  agent_name TEXT GENERATED ALWAYS AS (coalesce(json_extract(snapshot,'$.agent.name'),'')) STORED,
  provider TEXT GENERATED ALWAYS AS (json_extract(snapshot,'$.agent.provider')) STORED,
  snapshot TEXT CHECK(snapshot IS NULL OR json_valid(snapshot)),
  boundary TEXT NOT NULL CHECK(json_valid(boundary) AND json_type(boundary)='object' AND json_type(boundary,'$.snapshot') IS NULL),
  placement_node_id TEXT,
  placement_node_state TEXT CHECK(placement_node_state IN ('pausing','saving','restoring','resuming','updating','waiting-for-node')),
  placement_pinned_node_id TEXT,
  placement_preferred_node_id TEXT,
  placement_target_node_id TEXT,
  placement_required_tags TEXT CHECK(placement_required_tags IS NULL OR (json_valid(placement_required_tags) AND json_type(placement_required_tags)='array')),
  placement_resources TEXT CHECK(placement_resources IS NULL OR json_valid(placement_resources)),
  placement_native_mode TEXT CHECK(placement_native_mode IS NULL OR json_valid(placement_native_mode)),
  placement_native_mode_interruption TEXT,
  placement_execution_backend TEXT CHECK(placement_execution_backend IN ('native','firecracker')),
  placement_move_request TEXT CHECK(placement_move_request IS NULL OR json_valid(placement_move_request)),
  placement_move_reservation TEXT REFERENCES attempts(id) DEFERRABLE INITIALLY DEFERRED,
  placement_movement_error TEXT,
  placement_suspended_by_exclusive TEXT CHECK(placement_suspended_by_exclusive IS NULL OR json_valid(placement_suspended_by_exclusive)),
  dedupe TEXT UNIQUE,
  CHECK((retry_attempt IS NULL AND retry_limit IS NULL AND retry_cause IS NULL AND retry_next_at IS NULL AND retry_started_at IS NULL AND retry_deadline_at IS NULL) OR (retry_attempt IS NOT NULL AND retry_limit IS NOT NULL AND retry_cause IS NOT NULL)),
  CHECK(retry_deadline_at IS NULL OR retry_started_at IS NULL OR retry_deadline_at>=retry_started_at)
);
CREATE INDEX runs_placement_node ON runs(placement_node_id);
CREATE INDEX runs_placement_move_reservation ON runs(placement_move_reservation) WHERE placement_move_reservation IS NOT NULL;
CREATE INDEX runs_status ON runs(status,created_at);
CREATE INDEX runs_agent ON runs(json_extract(snapshot,'$.agent.id'));
CREATE INDEX runs_task ON runs(task_id,created_at DESC);
CREATE INDEX runs_created ON runs(created_at DESC,id DESC);
CREATE UNIQUE INDEX runs_active_task ON runs(task_id) WHERE status IN ('queued','running','waiting');
"#,
    projection_schema!()
);

const STATE_COLUMNS: &str = "id,task_id,project_id,status,trigger,created_at,started_at,finished_at,summary,error,session_id,workspace,workspace_cleaned_at,recovery_pending,resume_available,resume_count,cancel_requested_at,account_id,account_name,account_wait_reason,account_required,capacity_wait_until,retry_attempt,retry_limit,retry_next_at,retry_started_at,retry_deadline_at,retry_cause,requested_by";

pub(crate) struct RunRecord {
    pub state: RunState,
    pub snapshot: Option<String>,
    pub boundary: Value,
    pub wakeup: Option<cairn_contracts::ChatWakeup>,
    pub placement: Box<crate::nodes::run_placement::RunPlacement>,
    pub(crate) native_cleanup_pending: bool,
}

impl RunRecord {
    pub fn wire(self) -> Result<Value> {
        let mut value = self.boundary;
        let Value::Object(fields) = serde_json::to_value(self.state)? else {
            unreachable!("RunState serializes to an object")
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

fn state_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunState> {
    Ok(RunState {
        id: row.get(0)?,
        task_id: row.get(1)?,
        project_id: row.get(2)?,
        status: RunStatus::parse(&row.get::<_, String>(3)?)
            .ok_or_else(|| rusqlite::Error::InvalidQuery)?,
        trigger: row.get(4)?,
        created_at: row.get(5)?,
        started_at: row.get(6)?,
        finished_at: row.get(7)?,
        summary: row.get(8)?,
        error: row.get(9)?,
        session_id: row.get(10)?,
        workspace: row.get(11)?,
        workspace_cleaned_at: row.get(12)?,
        recovery_pending: row.get(13)?,
        resume_available: row.get(14)?,
        resume_count: row.get(15)?,
        cancel_requested_at: row.get(16)?,
        account_id: row.get(17)?,
        account_name: row.get(18)?,
        account_wait_reason: row.get(19)?,
        account_required: row
            .get::<_, Option<String>>(20)?
            .map(|s| serde_json::from_value(Value::String(s)))
            .transpose()
            .map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    20,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
        capacity_wait_until: row.get(21)?,
        requested_by: row
            .get::<_, Option<String>>(28)?
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    28,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
        retry: match row.get::<_, Option<u32>>(22)? {
            None => None,
            Some(attempt) => Some(Retry {
                attempt: u64::from(attempt),
                limit: u64::from(row.get::<_, u32>(23)?),
                next_attempt_at: row.get(24)?,
                started_at: row.get(25)?,
                deadline_at: row.get(26)?,
                cause: serde_json::from_str(&row.get::<_, String>(27)?).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        27,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?,
            }),
        },
    })
}

fn record_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunRecord> {
    let boundary: String = row.get(30)?;
    Ok(RunRecord {
        wakeup: None,
        native_cleanup_pending: false,
        state: state_row(row)?,
        placement: Box::new(crate::nodes::run_placement::row(row, 31)?),
        snapshot: row.get(29)?,
        boundary: serde_json::from_str(&boundary).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                30,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
    })
}

impl Db<'_> {
    /// The public run view crosses the named unconverted node/chat boundary
    /// once here. History readers never inspect a generic run document.
    pub fn run_view(&self, id: &str) -> Result<Option<cairn_contracts::Run>> {
        self.run_record(id)?
            .map(|record| Ok(serde_json::from_value(record.wire()?)?))
            .transpose()
    }

    pub fn run_state(&self, id: &str) -> Result<Option<RunState>> {
        Ok(self
            .0
            .prepare_cached(&format!("SELECT {STATE_COLUMNS} FROM runs WHERE id=?"))?
            .query_row([id], state_row)
            .optional()?)
    }

    pub(crate) fn retired_restart_paused(&self, id: &str) -> Result<bool> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT COALESCE(json_extract(boundary,'$.retiredRestartPaused'),0)
                 FROM runs WHERE id=?",
            )?
            .query_row([id], |row| row.get::<_, bool>(0))
            .optional()?
            .unwrap_or(false))
    }

    pub fn active_run_states(&self) -> Result<Vec<RunState>> {
        let mut query = self.0.prepare_cached(&format!("SELECT {STATE_COLUMNS} FROM runs WHERE status IN ('queued','running','waiting') ORDER BY created_at"))?;
        Ok(query
            .query_map([], state_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn completed_recovery_ids(&self) -> Result<Vec<String>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT id FROM runs WHERE status='succeeded' AND recovery_pending=1
                 AND NOT EXISTS (SELECT 1 FROM run_checkpoints WHERE run_id=runs.id
                   AND json_type(state,'$.pendingNativeCleanup')='object')
                 ORDER BY created_at",
            )?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn native_cleanup_recovery_ids(&self) -> Result<Vec<String>> {
        Ok(self.0.prepare_cached(
            "SELECT runs.id FROM runs JOIN run_checkpoints ON run_checkpoints.run_id=runs.id
             WHERE (status='succeeded' AND recovery_pending=1
                      AND json_type(run_checkpoints.state,'$.pendingNativeCleanup')='object')
                OR (json_extract(run_checkpoints.state,'$.pendingNativeCleanup.state')='awaitingRetirement'
                      AND ((status='queued' AND recovery_pending=1 AND cancel_requested_at IS NULL)
                           OR status IN ('failed','cancelled','interrupted')))
             ORDER BY created_at",
        )?.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn run_record(&self, id: &str) -> Result<Option<RunRecord>> {
        if self.0.is_autocommit() {
            let tx = rusqlite::Transaction::new_unchecked(
                self.0,
                rusqlite::TransactionBehavior::Deferred,
            )?;
            let result = Db(&tx).run_record(id)?;
            tx.commit()?;
            return Ok(result);
        }
        let mut record = self
            .0
            .prepare_cached(&format!(
                "SELECT {STATE_COLUMNS},snapshot,boundary,{} FROM runs WHERE id=?",
                crate::nodes::run_placement::COLUMNS
            ))?
            .query_row([id], record_row)
            .optional()?;
        if let Some(record) = &mut record {
            record.wakeup = self.wakeup(false, id)?;
            record.native_cleanup_pending =
                crate::worker::control::native_cleanup_pending_in(self, &record.state)?;
        }
        Ok(record)
    }

    /// Conversation cards need lifecycle/display fields, never the frozen prompt,
    /// skill sources or other execution inputs in the snapshot. Keep the plan and
    /// agent settings used to decide whether pending steering fits the turn.
    pub(crate) fn conversation_run(&self, id: &str) -> Result<Option<Value>> {
        let mut run = self.json_rows(
            "SELECT json_object(
                'id',id, 'status',status, 'finishedAt',finished_at, 'error',error,
                'sessionId',session_id, 'workspaceCleanedAt',workspace_cleaned_at,
                'recoveryPending',json(CASE WHEN recovery_pending THEN 'true' ELSE 'false' END),
                'accountWaitReason',account_wait_reason, 'accountRequired',account_required,
                'snapshot',json_object('agent',json_object(
                    'provider',provider,
                    'model',json_extract(snapshot,'$.agent.model'),
                    'reasoning',json_extract(snapshot,'$.agent.reasoning'),
                    'speed',json_extract(snapshot,'$.agent.speed')
                )),
                'contextUsage',json(boundary -> '$.contextUsage'),
                'outcome',json(boundary -> '$.outcome'),
                'environmentState',json(boundary -> '$.environmentState'),
                'environmentExpiredAt',json(boundary -> '$.environmentExpiredAt'),
                'environmentExpirationCause',json(boundary -> '$.environmentExpirationCause'),
                'storage',json_object(
                    'availability',json_extract(boundary,'$.storage.availability'),
                    'waitingFor',json_extract(boundary,'$.storage.waitingFor'),
                    'availabilityObservedAt',json_extract(boundary,'$.storage.availabilityObservedAt')
                ),
                'nodeId',placement_node_id, 'executionBackend',placement_execution_backend,
                'nativeModeInterruption',placement_native_mode_interruption,
                'suspendedByExclusive',json(placement_suspended_by_exclusive),
                'restoredAt',json(boundary -> '$.restoredAt'),
                'cancelRequestedAt',cancel_requested_at,
                'sideQuestions',json(boundary -> '$.sideQuestions'),
                'sideQuestionsCompacting',json(boundary -> '$.sideQuestionsCompacting'),
                'sideQuestionsClosed',json(boundary -> '$.sideQuestionsClosed'),
                'chatExecution',json_object(
                    'messageId',json_extract(boundary,'$.chatExecution.messageId'),
                    'operation',json_extract(boundary,'$.chatExecution.operation'),
                    'plan',json(CASE WHEN boundary -> '$.chatExecution.plan'='true' THEN 'true' ELSE 'false' END),
                    'afterPlan',json(CASE WHEN boundary -> '$.chatExecution.afterPlan'='true' THEN 'true' ELSE 'false' END)
                )
             ) FROM runs WHERE id=?",
            [id],
        )?.pop();
        if let Some(view) = &mut run {
            let pending = if view["status"] == RunStatus::Succeeded
                && view["recoveryPending"] == true
                && let Some(state) = self.run_state(id)?
            {
                crate::worker::control::native_cleanup_pending_in(self, &state)?
            } else {
                false
            };
            view["nativeCleanupPending"] = pending.into();
        }
        Ok(run)
    }

    /// Structural authority checks need only this edge, not the frozen prompt,
    /// execution output or snapshot of each ancestor in a bounded lineage.
    pub(crate) fn native_parent_run(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT CASE WHEN json_type(boundary,'$.nativeParentRunId')='text'
                THEN json_extract(boundary,'$.nativeParentRunId') END
                FROM runs WHERE id=?",
            )?
            .query_row([id], |row| row.get::<_, Option<String>>(0))
            .optional()?
            .flatten())
    }

    pub(crate) fn queued_run_records(&self) -> Result<Vec<RunRecord>> {
        self.run_records(RunStatus::Queued)
    }

    fn run_records(&self, status: RunStatus) -> Result<Vec<RunRecord>> {
        if self.0.is_autocommit() {
            let tx = rusqlite::Transaction::new_unchecked(
                self.0,
                rusqlite::TransactionBehavior::Deferred,
            )?;
            let result = Db(&tx).run_records(status)?;
            tx.commit()?;
            return Ok(result);
        }
        let mut records=self.0.prepare_cached(&format!("SELECT {STATE_COLUMNS},snapshot,boundary,{} FROM runs WHERE status=? ORDER BY created_at",crate::nodes::run_placement::COLUMNS))?.query_map([status.as_str()],record_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut wakeups = self.wakeups(false, None)?;
        for record in &mut records {
            record.wakeup = wakeups.remove(&record.state.id);
        }
        Ok(records)
    }

    pub fn run_snapshot(&self, id: &str) -> Result<Option<cairn_contracts::RunSnapshot>> {
        let snapshot: Option<String> = self
            .0
            .prepare_cached("SELECT snapshot FROM runs WHERE id=?")?
            .query_row([id], |row| row.get(0))
            .optional()?
            .flatten();
        snapshot.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
    }

    pub fn admit_run(
        &self,
        state: &RunState,
        snapshot: Option<&cairn_contracts::RunSnapshot>,
        boundary: &Value,
        dedupe: Option<&str>,
    ) -> Result<Value> {
        if boundary
            .as_object()
            .is_none_or(|o| o.keys().any(|k| RUN_FIELDS.contains(&k.as_str())))
        {
            return Err(Error::bad("Run payload contains lifecycle fields"));
        }
        let mut boundary = boundary.clone();
        let mut placement = serde_json::Map::new();
        for field in crate::nodes::run_placement::FIELDS {
            if let Some(value) = boundary.as_object_mut().unwrap().remove(*field) {
                placement.insert((*field).into(), value);
            }
        }
        let placement: crate::nodes::run_placement::RunPlacement =
            serde_json::from_value(Value::Object(placement))?;
        self.0.prepare_cached("INSERT INTO runs(id,task_id,project_id,status,trigger,created_at,started_at,finished_at,summary,error,session_id,workspace,workspace_cleaned_at,recovery_pending,resume_available,resume_count,cancel_requested_at,account_id,account_name,account_wait_reason,account_required,capacity_wait_until,retry_attempt,retry_limit,retry_next_at,retry_started_at,retry_deadline_at,retry_cause,requested_by,snapshot,boundary,dedupe) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)")?.execute(params![
            state.id,
            state.task_id,
            state.project_id,
            state.status.as_str(),
            state.trigger,
            state.created_at,
            state.started_at,
            state.finished_at,
            state.summary,
            state.error,
            state.session_id,
            state.workspace,
            state.workspace_cleaned_at,
            state.recovery_pending,
            state.resume_available,
            state.resume_count,
            state.cancel_requested_at,
            state.account_id,
            state.account_name,
            state.account_wait_reason,
            state.account_required.as_ref().map(|p| match p { AgentProvider::Codex => "codex", AgentProvider::Claude => "claude", AgentProvider::Opencode => "opencode", AgentProvider::Antigravity => "antigravity" }),
            state.capacity_wait_until,
            state.retry.as_ref().map(|r| i64::try_from(r.attempt)).transpose().map_err(|_| Error::bad("Invalid retry attempt"))?,
            state.retry.as_ref().map(|r| i64::try_from(r.limit)).transpose().map_err(|_| Error::bad("Invalid retry limit"))?,
            state.retry.as_ref().and_then(|r| r.next_attempt_at),
            state.retry.as_ref().and_then(|r| r.started_at),
            state.retry.as_ref().and_then(|r| r.deadline_at),
            state.retry.as_ref().map(|r| serde_json::to_string(&r.cause)).transpose()?,
            state.requested_by.as_ref().map(serde_json::to_string).transpose()?,
            snapshot.map(serde_json::to_string).transpose()?,
            serde_json::to_string(&boundary)?,
            dedupe
        ])?;
        if placement != crate::nodes::run_placement::RunPlacement::default() {
            self.save_run_placement(&state.id, &placement)?;
        }
        required(self.run(&state.id)?, "Run not found")
    }

    /// Named worker/control commands edit lifecycle state inside their existing transaction.
    /// Payloads owned by other domains cannot be changed by this operation.
    pub fn change_run(&self, id: &str, change: RunChanges) -> Result<RunState> {
        if self.0.is_autocommit() {
            let tx = rusqlite::Transaction::new_unchecked(
                self.0,
                rusqlite::TransactionBehavior::Immediate,
            )?;
            let result = Db(&tx).change_run(id, change)?;
            tx.commit()?;
            return Ok(result);
        }
        // Callers may catch a failed transition and still commit their outer
        // transaction. A savepoint keeps scalar, snapshot and boundary writes atomic.
        self.0.execute_batch("SAVEPOINT run_transition")?;
        let before = self.0.total_changes();
        let discarded_before = self.discarded_change_count()?;
        let result = (|| {
            let previous_state = required(self.run_state(id)?, "Run not found")?;
            let mut state = previous_state.clone();
            let mut change = change;
            let placement_change = change.placement.take();
            let (snapshot, boundary) = change.apply(&mut state);
            if let Some(change) = placement_change {
                self.change_run_placement(id, *change)?;
            }
            if let Some(snapshot) = snapshot {
                self.0.execute(
                    "UPDATE runs SET snapshot=? WHERE id=?",
                    params![serde_json::to_string(&snapshot)?, id],
                )?;
            }
            // Repeating a lifecycle assignment must not maintain unchanged
            // indexes or wake every live subscriber. Other domain changes below
            // still commit independently of whether lifecycle fields changed.
            if state != previous_state {
                self.write_run_state(&state)?;
            }
            if let Some(boundary) = boundary {
                self.write_run_boundary(id, &boundary)?;
            }
            if state.status != previous_state.status
                || state.finished_at != previous_state.finished_at
                || state.recovery_pending != previous_state.recovery_pending
                || state.retry != previous_state.retry
            {
                self.record_migrated_settlement(&state)?;
            }
            Ok(state)
        })();
        match result {
            Ok(state) => {
                self.0.execute_batch("RELEASE run_transition")?;
                Ok(state)
            }
            Err(error) => {
                self.0
                    .execute_batch("ROLLBACK TO run_transition; RELEASE run_transition")?;
                self.discard_savepoint_changes(before, discarded_before)?;
                Err(error)
            }
        }
    }

    /// Freezes the old mission occurrence while its live conversation continues to use the run.
    pub(crate) fn record_migrated_settlement(&self, state: &RunState) -> Result<()> {
        let Some(finished_at) = state.finished_at.filter(|_| {
            !state.status.is_active()
                && !state.recovery_pending
                && state.trigger == "chat"
                && state
                    .retry
                    .as_ref()
                    .is_none_or(|retry| retry.next_attempt_at.is_none())
        }) else {
            return Ok(());
        };
        // A definitive failure ends the original occurrence and its wait. Keep
        // a wait still owned by an environment retirement until that settles.
        if matches!(state.status, RunStatus::Failed | RunStatus::Interrupted)
            && !crate::environment_expiration::pending(self, &state.id)?
        {
            crate::chats::continuation::cancel_failed_migrated_wait(self, state)?;
        }
        self.0
            .prepare_cached(
                "UPDATE hook_rule_conversations
             SET origin=json_set(origin,'$.legacyRun.status',?3,'$.legacyRun.finishedAt',?4,
                 '$.legacyRun.summary',?5,'$.legacyRun.error',?6,
                 '$.legacyRun.outcome',json((SELECT json_extract(boundary,'$.outcome') FROM runs
                     WHERE id=?2 AND json_type(boundary,'$.outcome')='object')))
             WHERE chat_id=?1 AND run_id=?2 AND json_type(origin,'$.legacyRun')='object'
             AND json_extract(origin,'$.legacyRun.status') IS NULL
             AND NOT EXISTS (SELECT 1 FROM durable_wakeups w JOIN conversations c ON c.id=w.chat_id
                 WHERE w.chat_id=?1 AND c.run_id=?2)
             AND NOT EXISTS (SELECT 1 FROM records WHERE id=?2 AND kind='environment-expirations'
                 AND json_extract(data,'$.continueTurn')=1
                 AND coalesce(json_extract(data,'$.cancelled'),0)=0)",
            )?
            .execute(params![
                state.task_id,
                state.id,
                state.status.as_str(),
                finished_at,
                state.summary,
                state.error
            ])?;
        Ok(())
    }

    /// Automatic continuation still belongs to the original v38 occurrence.
    pub(crate) fn unsettled_migrated_occurrence(&self, chat: &str, run: &str) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM hook_rule_conversations h JOIN conversations c ON c.id=h.chat_id
             WHERE h.chat_id=?1 AND h.run_id=?2 AND c.run_id=h.run_id
             AND json_type(h.origin,'$.legacyRun')='object'
             AND json_extract(h.origin,'$.legacyRun.status') IS NULL)",
            params![chat, run],
            |row| row.get(0),
        )?)
    }

    fn write_run_state(&self, state: &RunState) -> Result<()> {
        self.0.prepare_cached("UPDATE runs SET task_id=?,project_id=?,status=?,trigger=?,created_at=?,started_at=?,finished_at=?,summary=?,error=?,session_id=?,workspace=?,workspace_cleaned_at=?,recovery_pending=?,resume_available=?,resume_count=?,cancel_requested_at=?,account_id=?,account_name=?,account_wait_reason=?,account_required=?,capacity_wait_until=?,retry_attempt=?,retry_limit=?,retry_next_at=?,retry_started_at=?,retry_deadline_at=?,retry_cause=?,requested_by=? WHERE id=?")?.execute(params![
            state.task_id,
            state.project_id,
            state.status.as_str(),
            state.trigger,
            state.created_at,
            state.started_at,
            state.finished_at,
            state.summary,
            state.error,
            state.session_id,
            state.workspace,
            state.workspace_cleaned_at,
            state.recovery_pending,
            state.resume_available,
            state.resume_count,
            state.cancel_requested_at,
            state.account_id,
            state.account_name,
            state.account_wait_reason,
            state.account_required.as_ref().map(|p| match p { AgentProvider::Codex => "codex", AgentProvider::Claude => "claude", AgentProvider::Opencode => "opencode", AgentProvider::Antigravity => "antigravity" }),
            state.capacity_wait_until,
            state.retry.as_ref().map(|r| i64::try_from(r.attempt)).transpose().map_err(|_| Error::bad("Invalid retry attempt"))?,
            state.retry.as_ref().map(|r| i64::try_from(r.limit)).transpose().map_err(|_| Error::bad("Invalid retry limit"))?,
            state.retry.as_ref().and_then(|r| r.next_attempt_at),
            state.retry.as_ref().and_then(|r| r.started_at),
            state.retry.as_ref().and_then(|r| r.deadline_at),
            state.retry.as_ref().map(|r| serde_json::to_string(&r.cause)).transpose()?,
            state.requested_by.as_ref().map(serde_json::to_string).transpose()?,
            state.id
        ])?;
        Ok(())
    }

    // Temporary adapter for unconverted chat/node/plugin domains (A6-A13/A18).
    // It cannot merge decisions owned by the run lifecycle.
    pub fn update_run_boundary(&self, id: &str, patch: &Value) -> Result<()> {
        if self.0.is_autocommit() {
            let tx = rusqlite::Transaction::new_unchecked(
                self.0,
                rusqlite::TransactionBehavior::Immediate,
            )?;
            Db(&tx).update_run_boundary(id, patch)?;
            tx.commit()?;
            return Ok(());
        }
        self.write_run_boundary(id, patch)
    }

    fn write_run_boundary(&self, id: &str, patch: &Value) -> Result<()> {
        let fields = patch
            .as_object()
            .ok_or_else(|| Error::bad("Expected a domain payload object"))?;
        if fields.keys().any(|key| {
            RUN_FIELDS.contains(&key.as_str())
                || crate::nodes::run_placement::FIELDS.contains(&key.as_str())
        }) {
            return Err(Error::bad("Use typed run transitions for lifecycle fields"));
        }
        let boundary: String =
            self.0
                .query_row("SELECT boundary FROM runs WHERE id=?", [id], |row| {
                    row.get(0)
                })?;
        let mut boundary: Value = serde_json::from_str(&boundary)?;
        if fields
            .iter()
            .all(|(key, value)| boundary.get(key) == Some(value))
        {
            return Ok(());
        }
        crate::store::merge(&mut boundary, patch);
        self.0.execute(
            "UPDATE runs SET boundary=? WHERE id=?",
            params![serde_json::to_string(&boundary)?, id],
        )?;
        Ok(())
    }
}

impl Store {
    #[cfg(test)]
    pub(crate) async fn run_record(&self, id: &str) -> Result<RunRecord> {
        let id = id.to_owned();
        self.read(move |db| required(db.run_record(&id)?, "Run not found"))
            .await
    }

    pub async fn run_state(&self, id: &str) -> Result<RunState> {
        let id = id.to_owned();
        self.read(move |db| required(db.run_state(&id)?, "Run not found"))
            .await
    }

    pub async fn change_run(&self, id: &str, change: RunChanges) -> Result<RunState> {
        let id = id.to_owned();
        self.transaction(move |db| db.change_run(&id, change)).await
    }

    pub async fn update_run_boundary(&self, id: &str, patch: Value) -> Result<Value> {
        let id = id.to_owned();
        self.transaction(move |db| {
            db.update_run_boundary(&id, &patch)?;
            required(db.run(&id)?, "Run not found")
        })
        .await
    }
}

mod capability;

pub(crate) use capability::{RUN_OPERATIONS, RunOperation, run_operation};

/// Prepared payloads still cross the unconverted chat/node boundary as JSON.
/// Decode that boundary before the typed writer; it is not a persistent reader.
pub(crate) fn admit_prepared(db: &Db<'_>, document: &Value, dedupe: Option<&str>) -> Result<Value> {
    let state: RunState = serde_json::from_value(document.clone())?;
    let snapshot: cairn_contracts::RunSnapshot =
        serde_json::from_value(document["snapshot"].clone())?;
    let mut payload = document.clone();
    for field in RUN_FIELDS {
        payload.as_object_mut().unwrap().remove(*field);
    }
    db.admit_run(&state, Some(&snapshot), &payload, dedupe)
}
