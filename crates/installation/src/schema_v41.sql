-- Run this batch inside one transaction with foreign_keys off on this
-- connection. Check PRAGMA foreign_key_check before committing.

-- Nodes: the native mode and disk growth capabilities follow the native
-- backend, and no journal cache remains to size.
ALTER TABLE nodes DROP COLUMN native_mode_protocol;
ALTER TABLE nodes DROP COLUMN disk_growth_protocol;
ALTER TABLE nodes DROP COLUMN storage_memory_cache_mi_b;

-- Placements: environments never move, so every placement is an execution.
-- Foreign keys are off here: delete a move destination's attempt explicitly.
DELETE FROM attempts WHERE id IN (SELECT id FROM placements WHERE role='destination');
DELETE FROM placements WHERE role='destination';
ALTER TABLE placements DROP COLUMN role;

-- Records: node backups and disk grants have no reader or writer.
DELETE FROM records WHERE kind IN ('node-backups','node-disk-grants');
DROP INDEX IF EXISTS records_node_backups_run;

-- Retirements: one request deletes a retired disk, whatever its attempts.
UPDATE records SET data=json_remove(data,'$.diskAttempts')
WHERE kind='environment-retirements' AND json_type(data,'$.diskAttempts') IS NOT NULL;

-- Run checkpoints: no move recovery is ever reserved.
UPDATE run_checkpoints SET state=json_remove(state,'$.moveRecoveryReservation')
WHERE json_type(state,'$.moveRecoveryReservation') IS NOT NULL;

-- Runs: every run is a conversation turn, so the trigger column has no
-- other value and nothing deduplicates admissions. Recovery points no longer
-- restore runs, every conversation works in a managed worktree, and nodes
-- report only the updating and waiting-for-node execution states. A UNIQUE
-- column cannot be dropped, so rebuild the table and its projection.
CREATE TEMP TABLE v41_runs AS
SELECT id,task_id,project_id,status,created_at,started_at,finished_at,summary,error,session_id,workspace,workspace_cleaned_at,recovery_pending,resume_available,resume_count,cancel_requested_at,account_id,account_name,account_wait_reason,account_required,capacity_wait_until,retry_attempt,retry_limit,retry_next_at,retry_started_at,retry_deadline_at,retry_cause,requested_by,json_remove(snapshot,'$.task.worktree'),json_remove(boundary,'$.restoredAt'),placement_node_id,CASE WHEN placement_node_state IN ('updating','waiting-for-node') THEN placement_node_state END,placement_pinned_node_id,placement_preferred_node_id,placement_target_node_id,placement_required_tags,placement_resources,placement_native_mode,placement_native_mode_interruption,placement_execution_backend,placement_suspended_by_exclusive FROM runs;
DROP VIEW run_views;
DROP TABLE runs;
CREATE TABLE runs(
  id TEXT PRIMARY KEY NOT NULL CHECK(length(id)>0),
  task_id TEXT NOT NULL CHECK(length(task_id)>0),
  project_id TEXT,
  status TEXT NOT NULL CHECK(status IN ('queued','running','waiting','succeeded','failed','cancelled','interrupted')),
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
INSERT INTO runs(id,task_id,project_id,status,created_at,started_at,finished_at,summary,error,session_id,workspace,workspace_cleaned_at,recovery_pending,resume_available,resume_count,cancel_requested_at,account_id,account_name,account_wait_reason,account_required,capacity_wait_until,retry_attempt,retry_limit,retry_next_at,retry_started_at,retry_deadline_at,retry_cause,requested_by,snapshot,boundary,placement_node_id,placement_node_state,placement_pinned_node_id,placement_preferred_node_id,placement_target_node_id,placement_required_tags,placement_resources,placement_native_mode,placement_native_mode_interruption,placement_execution_backend,placement_suspended_by_exclusive)
SELECT * FROM temp.v41_runs;
DROP TABLE temp.v41_runs;
CREATE INDEX runs_placement_node ON runs(placement_node_id);
CREATE INDEX runs_status ON runs(status,created_at);
CREATE INDEX runs_agent ON runs(json_extract(snapshot,'$.agent.id'));
CREATE INDEX runs_task ON runs(task_id,created_at DESC);
CREATE INDEX runs_created ON runs(created_at DESC,id DESC);
CREATE UNIQUE INDEX runs_active_task ON runs(task_id) WHERE status IN ('queued','running','waiting');
CREATE VIEW run_views AS SELECT runs.*,
  json_set(boundary,'$.snapshot',json(snapshot),'$.summary',summary,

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
  '$.suspendedByExclusive',json(placement_suspended_by_exclusive),
  '$.id',id,
  '$.taskId',task_id,
  '$.projectId',project_id,
  '$.status',status,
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
) AS data,
  json_set(boundary,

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
  '$.suspendedByExclusive',json(placement_suspended_by_exclusive),
  '$.id',id,
  '$.taskId',task_id,
  '$.projectId',project_id,
  '$.status',status,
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
,'$.taskName',task_name,'$.agentName',agent_name,'$.provider',provider) AS summary_data
FROM runs;

-- Conversations: a fresh session was only offered after a recovery point
-- restored a run, and no account is recorded on a conversation.
ALTER TABLE conversations DROP COLUMN session_restart_requested;
ALTER TABLE conversations DROP COLUMN account_id;
UPDATE run_checkpoints SET state=json_remove(state,'$.freshSession')
WHERE json_type(state,'$.freshSession') IS NOT NULL;

PRAGMA user_version=41;
