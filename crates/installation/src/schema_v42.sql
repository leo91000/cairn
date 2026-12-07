-- Run this batch inside one transaction with foreign_keys off on this
-- connection. Check PRAGMA foreign_key_check before committing.
-- Each block brings one area to its fresh definition. A table that changes
-- its columns or constraints is copied, dropped and recreated with the exact
-- fresh statement, so an upgraded schema matches a new installation.

-- Records and KV: typed tables hold the kinds and keys these guards once
-- excluded, no current writer produces them, and Db::put still refuses the
-- typed record kinds. Drop the guards that only blocked older writers. An
-- earlier rebuild left the live kv table with an extra named constraint, so
-- recreate both tables from their fresh definitions.
CREATE TEMP TABLE v42_records AS SELECT id,kind,data,updated_at FROM records;
DROP TABLE records;
CREATE TABLE records(id TEXT PRIMARY KEY,kind TEXT NOT NULL,data TEXT NOT NULL,updated_at INTEGER NOT NULL);
INSERT INTO records SELECT * FROM temp.v42_records;
DROP TABLE temp.v42_records;
CREATE INDEX records_kind ON records(kind,updated_at DESC);

CREATE TEMP TABLE v42_kv AS SELECT key,data,expires FROM kv;
DROP TABLE kv;
CREATE TABLE kv(key TEXT PRIMARY KEY,data TEXT NOT NULL,expires INTEGER);
INSERT INTO kv SELECT * FROM temp.v42_kv;
DROP TABLE temp.v42_kv;

-- Conversations: deletion is immediate and irreversible (ADR-0096). A trashed
-- conversation is deleted: the next cleanup pass purges it. Drop the restore
-- deadline, the trash and restore times and the state a restore returned to.
-- An expired environment was the only environment state: keep it as a flag.
-- environment_expired_at cannot replace it, since it outlives the fresh
-- environment that the next turn starts.
CREATE TEMP TABLE v42_conversations AS
SELECT id,slug,title,agent_id,live_agent_id,project_id,live_project_id,run_id,paused,
       CASE lifecycle WHEN 'trash' THEN 'deleted' ELSE lifecycle END AS lifecycle,
       created_at,updated_at,last_activity_at,revision,retry_after,lifecycle_error,
       cancelled_by_deletion,agent_name,project_name,native_principals,native_authority_nodes,
       native_parent_run_id,native_parent_access,native_provenance_unknown,native_plugin_grants,
       environment_state IS 'expired' AS environment_expired,
       environment_expired_at,environment_error,environment_retry_after,persisted_at
FROM conversations;
DROP TABLE conversations;
CREATE TABLE conversations(
    id TEXT PRIMARY KEY NOT NULL,
    slug TEXT NOT NULL UNIQUE CHECK(length(slug)>0),
    title TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    live_agent_id TEXT REFERENCES agents(id) ON DELETE SET NULL CHECK(live_agent_id=agent_id),
    project_id TEXT,
    live_project_id TEXT REFERENCES projects(id) ON DELETE SET NULL CHECK(live_project_id=project_id),
    run_id TEXT REFERENCES runs(id) ON DELETE SET NULL,
    paused INTEGER NOT NULL CHECK(paused IN (0,1)),
    lifecycle TEXT NOT NULL CHECK(lifecycle IN ('active','deleted','purging')),
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
    updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
    last_activity_at INTEGER CHECK(last_activity_at BETWEEN 0 AND 9007199254740991),
    revision TEXT NOT NULL CHECK(length(revision)>0),
    retry_after INTEGER CHECK(retry_after BETWEEN 0 AND 9007199254740991),
    lifecycle_error TEXT,
    cancelled_by_deletion INTEGER NOT NULL CHECK(cancelled_by_deletion IN (0,1)),
    agent_name TEXT,
    project_name TEXT,
    native_principals TEXT CHECK(native_principals IS NULL OR json_valid(native_principals)),
    native_authority_nodes TEXT CHECK(native_authority_nodes IS NULL OR json_valid(native_authority_nodes)),
    native_parent_run_id TEXT,
    native_parent_access TEXT,
    native_provenance_unknown INTEGER CHECK(native_provenance_unknown IN (0,1)),
    native_plugin_grants TEXT CHECK(native_plugin_grants IS NULL OR json_valid(native_plugin_grants)) ,
    environment_expired INTEGER NOT NULL CHECK(environment_expired IN (0,1)),
    environment_expired_at INTEGER CHECK(environment_expired_at BETWEEN 0 AND 9007199254740991),
    environment_error TEXT,
    environment_retry_after INTEGER CHECK(environment_retry_after BETWEEN 0 AND 9007199254740991),
    persisted_at INTEGER NOT NULL
);
INSERT INTO conversations(id,slug,title,agent_id,live_agent_id,project_id,live_project_id,run_id,paused,lifecycle,created_at,updated_at,last_activity_at,revision,retry_after,lifecycle_error,cancelled_by_deletion,agent_name,project_name,native_principals,native_authority_nodes,native_parent_run_id,native_parent_access,native_provenance_unknown,native_plugin_grants,environment_expired,environment_expired_at,environment_error,environment_retry_after,persisted_at)
SELECT * FROM temp.v42_conversations;
DROP TABLE temp.v42_conversations;
CREATE UNIQUE INDEX conversations_run ON conversations(run_id) WHERE run_id IS NOT NULL;
CREATE INDEX conversations_live_agent ON conversations(live_agent_id) WHERE live_agent_id IS NOT NULL;
CREATE INDEX conversations_live_project ON conversations(live_project_id) WHERE live_project_id IS NOT NULL;
CREATE INDEX conversations_updated ON conversations(persisted_at DESC,id);

-- Runs: the expired environment flag replaces its one-value state in each
-- boundary, including the null a fresh environment left behind.
UPDATE runs SET boundary=json_set(json_remove(boundary,'$.environmentState'),'$.environmentExpired',json('true'))
WHERE json_extract(boundary,'$.environmentState')='expired';
UPDATE runs SET boundary=json_remove(boundary,'$.environmentState')
WHERE json_type(boundary,'$.environmentState') IS NOT NULL;

-- Runs: every run is a conversation turn. Name the conversation column and
-- its indexes after the conversation, and store the frozen conversation of
-- each snapshot under chat, with its title, which the stored chat_title
-- column reads. Rewriting the snapshot changes a generated column, so
-- rebuild the table and its projection.
CREATE TEMP TABLE v42_runs AS
SELECT id,task_id,project_id,status,created_at,started_at,finished_at,summary,error,
       session_id,workspace,workspace_cleaned_at,recovery_pending,resume_available,
       resume_count,cancel_requested_at,account_id,account_name,account_wait_reason,
       account_required,capacity_wait_until,retry_attempt,retry_limit,retry_next_at,
       retry_started_at,retry_deadline_at,retry_cause,requested_by,
       CASE WHEN json_type(snapshot,'$.task')='object' THEN
         json_set(json_remove(snapshot,'$.task'),'$.chat',
           CASE WHEN json_type(snapshot,'$.task.name')='text'
             THEN json_set(json_remove(snapshot -> '$.task','$.name'),'$.title',snapshot ->> '$.task.name')
             ELSE json_remove(snapshot -> '$.task','$.name') END)
       ELSE snapshot END,
       boundary,placement_node_id,placement_node_state,placement_pinned_node_id,
       placement_preferred_node_id,placement_target_node_id,placement_required_tags,
       placement_resources,placement_native_mode,placement_native_mode_interruption,
       placement_execution_backend,placement_suspended_by_exclusive
FROM runs;
DROP VIEW run_views;
DROP TABLE runs;
CREATE TABLE runs(
  id TEXT PRIMARY KEY NOT NULL CHECK(length(id)>0),
  chat_id TEXT NOT NULL CHECK(length(chat_id)>0),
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
  chat_title TEXT GENERATED ALWAYS AS (coalesce(json_extract(snapshot,'$.chat.title'),'')) STORED,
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
INSERT INTO runs(id,chat_id,project_id,status,created_at,started_at,finished_at,summary,error,session_id,workspace,workspace_cleaned_at,recovery_pending,resume_available,resume_count,cancel_requested_at,account_id,account_name,account_wait_reason,account_required,capacity_wait_until,retry_attempt,retry_limit,retry_next_at,retry_started_at,retry_deadline_at,retry_cause,requested_by,snapshot,boundary,placement_node_id,placement_node_state,placement_pinned_node_id,placement_preferred_node_id,placement_target_node_id,placement_required_tags,placement_resources,placement_native_mode,placement_native_mode_interruption,placement_execution_backend,placement_suspended_by_exclusive)
SELECT * FROM temp.v42_runs;
DROP TABLE temp.v42_runs;
CREATE INDEX runs_placement_node ON runs(placement_node_id);
CREATE INDEX runs_status ON runs(status,created_at);
CREATE INDEX runs_agent ON runs(json_extract(snapshot,'$.agent.id'));
CREATE INDEX runs_chat ON runs(chat_id,created_at DESC);
CREATE INDEX runs_created ON runs(created_at DESC,id DESC);
CREATE UNIQUE INDEX runs_active_chat ON runs(chat_id) WHERE status IN ('queued','running','waiting');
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
  '$.chatId',chat_id,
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
  '$.chatId',chat_id,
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
,'$.chatTitle',chat_title,'$.agentName',agent_name,'$.provider',provider) AS summary_data
FROM runs;

-- Nodes: every node supports exclusive reservations, and runtime equality
-- alone matches a node to this manager, so disk observations carry no
-- protocol version. Drop it from the saved observations too, including the
-- one kept with a retirement baseline: they are read with no unknown field.
ALTER TABLE nodes DROP COLUMN exclusive_reservations;
UPDATE nodes SET disk_capacity=json_remove(disk_capacity,'$.protocol')
WHERE json_type(disk_capacity,'$.protocol') IS NOT NULL;
UPDATE records SET data=json_remove(data,'$.diskCapacity.protocol')
WHERE kind='native-capacity-retirement-baselines' AND json_type(data,'$.diskCapacity.protocol') IS NOT NULL;

-- Storage: a VM's image is a local disk; nothing loads on demand any more.
-- Name that storage mode after the image. A launch or placement also wrote
-- the old mode for a native run or volume until its node first reported it:
-- those take the native mode of their node.
UPDATE runs SET boundary=json_set(boundary,'$.storage.mode',
  CASE WHEN placement_execution_backend='native'
         OR (SELECT backend FROM nodes WHERE id=coalesce(runs.placement_node_id,'00000000-0000-4000-8000-000000000002'))='native'
       THEN 'native' ELSE 'vm-image' END)
WHERE json_extract(boundary,'$.storage.mode')='on-demand';
UPDATE records SET data=json_set(data,'$.storageMode',
  CASE WHEN (SELECT backend FROM nodes WHERE id=json_extract(records.data,'$.nodeId'))='native'
       THEN 'native' ELSE 'vm-image' END)
WHERE kind='node-volumes' AND json_extract(data,'$.storageMode')='on-demand';

PRAGMA user_version=42;
