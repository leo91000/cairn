-- Run this batch inside one transaction with foreign_keys off on this
-- connection. Check PRAGMA foreign_key_check before committing.
DROP TABLE IF EXISTS release_migration_plugin_records;
DROP TABLE IF EXISTS release_migration_run_documents;
DROP TABLE question_legacy_answer_items;
-- Close retired native questions once, preserving their historical definitions.
UPDATE chat_questions SET status=CASE status WHEN 'pending' THEN 'cancelled' ELSE status END, blocking=0
WHERE source!='cairn' AND (status='pending' OR blocking=1);
DROP TABLE question_import_metadata;
DROP INDEX IF EXISTS hook_rule_migrated_history;

DELETE FROM kv
WHERE key GLOB 'migration:mission-rule:*'
   OR key IN ('agent-access-rollout','migration:local-conversation-disks:v1');

ALTER TABLE coding_agent_configurations DROP COLUMN legacy_baseline;
ALTER TABLE hook_rule_schedules DROP COLUMN legacy_chain_depth;
ALTER TABLE conversation_entry_writers DROP COLUMN written_at;
ALTER TABLE nodes DROP COLUMN ublk;
ALTER TABLE nodes DROP COLUMN storage_cache_mi_b;
ALTER TABLE nodes DROP COLUMN storage_backup_seconds;
ALTER TABLE nodes DROP COLUMN storage_max_dirty_seconds;
ALTER TABLE nodes DROP COLUMN vm_disks;

-- Retain the delivery, including its original privacy classification. The
-- old answer lists cannot distinguish option identities from free text.
DELETE FROM question_answer_choices
WHERE (message_id,field_id) IN (
    SELECT message_id,field_id FROM question_answers WHERE kind='legacy'
);
CREATE TEMP TABLE v40_question_answers AS
SELECT message_id,field_id,comment FROM question_answers WHERE kind='current';
DROP TABLE question_answers;
CREATE TABLE question_answers(
    message_id TEXT NOT NULL REFERENCES chat_messages(id) ON DELETE CASCADE,
    field_id TEXT NOT NULL,
    comment TEXT NOT NULL CHECK(length(comment)<=10000),
    PRIMARY KEY(message_id,field_id)
) WITHOUT ROWID;
INSERT INTO question_answers SELECT * FROM v40_question_answers;
DROP TABLE temp.v40_question_answers;

CREATE TEMP TABLE v40_wait_conditions AS
SELECT wakeup_key,position,
       CASE kind WHEN 'legacy_run_finished' THEN 'run_finished' ELSE kind END,
       target_run_id,target_chat_id,plugin_id,condition_type,project_id,plugin_input,
       observation,display,next_check_at,last_error
FROM wait_conditions;
DROP TABLE wait_conditions;
CREATE TABLE wait_conditions(
    wakeup_key INTEGER NOT NULL REFERENCES durable_wakeups(key) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position>=0),
    kind TEXT NOT NULL CHECK(kind IN ('run_finished','task_finished','job_finished','delay','at','plugin')),
    target_run_id TEXT,
    target_chat_id TEXT,
    plugin_id TEXT,
    condition_type TEXT,
    project_id TEXT,
    plugin_input TEXT CHECK(plugin_input IS NULL OR (json_valid(plugin_input) AND json_type(plugin_input)='object')),
    observation TEXT CHECK(observation IS NULL OR json_valid(observation)),
    display TEXT CHECK(display IS NULL OR json_valid(display)),
    next_check_at INTEGER CHECK(next_check_at BETWEEN 0 AND 9007199254740991),
    last_error TEXT,
    CHECK((kind='run_finished' AND target_run_id IS NOT NULL AND target_chat_id IS NULL AND plugin_id IS NULL AND condition_type IS NULL AND project_id IS NULL AND plugin_input IS NULL)
       OR (kind='task_finished' AND target_chat_id IS NOT NULL AND target_run_id IS NULL AND plugin_id IS NULL AND condition_type IS NULL AND project_id IS NULL AND plugin_input IS NULL)
       OR (kind IN ('job_finished','delay','at') AND target_run_id IS NULL AND target_chat_id IS NULL AND plugin_id IS NULL AND condition_type IS NOT NULL AND project_id IS NULL AND plugin_input IS NULL)
       OR (kind='plugin' AND target_run_id IS NULL AND target_chat_id IS NULL AND plugin_id IS NOT NULL AND condition_type IS NOT NULL AND plugin_input IS NOT NULL)),
    PRIMARY KEY(wakeup_key,position)
) WITHOUT ROWID;
INSERT INTO wait_conditions SELECT * FROM v40_wait_conditions;
DROP TABLE temp.v40_wait_conditions;

-- Restore the explicit delay on timer-only wakeups, including their original
-- seconds and the fixed deadline. Groups already store their condition rows.
UPDATE durable_wakeups SET time_kind='delay',time_seconds=seconds
WHERE time_kind IS NULL AND group_mode IS NULL
  AND NOT EXISTS (SELECT 1 FROM wait_conditions WHERE wakeup_key=durable_wakeups.key);

UPDATE wait_conditions SET observation=json_set(observation,'$.outcomeStatus','blocked')
WHERE kind IN ('run_finished','task_finished')
  AND json_extract(observation,'$.outcomeStatus')='needs_input';

UPDATE durable_wakeups AS w SET observation=json_set(observation,'$.outcomeStatus','blocked')
WHERE json_extract(observation,'$.outcomeStatus')='needs_input'
  AND group_mode IS NULL
  AND EXISTS (SELECT 1 FROM wait_conditions WHERE wakeup_key=w.key AND kind IN ('run_finished','task_finished'));

UPDATE durable_wakeups AS w
SET observation=json_set(observation,'$.members',json((
    SELECT json_group_array(json(CASE
        WHEN c.kind IN ('run_finished','task_finished')
          AND json_extract(member.value,'$.result.outcomeStatus')='needs_input'
        THEN json_set(member.value,'$.result.outcomeStatus','blocked')
        ELSE member.value
    END) ORDER BY member.key)
    FROM json_each(w.observation,'$.members') AS member
    LEFT JOIN wait_conditions c ON c.wakeup_key=w.key AND c.position=member.key
)))
WHERE group_mode IS NOT NULL AND json_type(observation,'$.members')='array'
  AND EXISTS (
      SELECT 1 FROM json_each(w.observation,'$.members') AS member
      JOIN wait_conditions c ON c.wakeup_key=w.key AND c.position=member.key
      WHERE c.kind IN ('run_finished','task_finished')
        AND json_extract(member.value,'$.result.outcomeStatus')='needs_input'
  );

CREATE TEMP TABLE v40_hook_rule_versions AS
SELECT rule_id,version,definition,saved_by,
       CASE source WHEN 'migration' THEN 'app' ELSE source END,
       conversation_id,native_grant,saved_at
FROM hook_rule_versions;
DROP TABLE hook_rule_versions;
CREATE TABLE hook_rule_versions(
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 version INTEGER NOT NULL CHECK(version>=1),
 definition TEXT NOT NULL CHECK(json_valid(definition) AND json_type(definition)='object' AND length(CAST(definition AS BLOB))<=524288),
 saved_by TEXT NOT NULL CHECK(length(saved_by) BETWEEN 1 AND 100),
 source TEXT NOT NULL CHECK(source IN ('app','publicMcp','installationAgent','duplicate','template')),
 conversation_id TEXT CHECK(conversation_id IS NULL OR length(conversation_id) BETWEEN 1 AND 100),
 native_grant TEXT NOT NULL CHECK(json_valid(native_grant) AND json_type(native_grant)='object'),
 saved_at INTEGER NOT NULL CHECK(saved_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(rule_id,version)
) WITHOUT ROWID;
INSERT INTO hook_rule_versions SELECT * FROM v40_hook_rule_versions;
DROP TABLE temp.v40_hook_rule_versions;

-- Older rule history was projected directly from conversation origins.
-- Only materialize entries with the same execution-agent visibility as before.
-- Keep conversation origins even when there is no accessible rule history.
CREATE TEMP TABLE v40_history AS
SELECT h.chat_id,h.rule_id,h.created_at,h.origin,h.run_id,
       json_extract(h.origin,'$.legacyRun') AS result,
       json_extract(h.origin,'$.legacyRun.finishedAt') AS finished_at,
       CASE json_extract(h.origin,'$.legacyRun.status')
           WHEN 'succeeded' THEN 'completed'
           WHEN 'cancelled' THEN 'stopped'
           ELSE 'failed'
       END AS status
FROM hook_rule_conversations h
JOIN hook_rule_versions v ON v.rule_id=h.rule_id AND v.version=1
WHERE json_extract(h.origin,'$.legacyRun.status') IS NOT NULL
  AND json_extract(v.definition,'$.executionAgentId')=h.agent_id
  AND NOT EXISTS (SELECT 1 FROM hook_rule_triggerings t WHERE t.id=h.chat_id);

INSERT INTO hook_rule_triggerings(
    id,rule_id,version,event_id,event,status,cursor,in_flight,actions,tool_calls,
    verify,error,created_at,updated_at,finished_at
)
SELECT chat_id,rule_id,1,'conversation:'||chat_id,
       json_object('hook',json_extract(origin,'$.hook'),'receivedAt',created_at,'payload',json_object()),
       status,'{}',0,1,0,0,substr(json_extract(result,'$.error'),1,4000),
       created_at,coalesce(finished_at,created_at),finished_at
FROM v40_history;

INSERT INTO hook_rule_steps(
    triggering_id,position,node_id,label,kind,status,input,result,attempts,started_at,finished_at
)
SELECT h.chat_id,0,'conversation','Start conversation','startAgent','completed',
       CASE WHEN json_type(r.boundary,'$.sourceTaskPrompt')='text'
            THEN json_object('message',json_extract(r.boundary,'$.sourceTaskPrompt')) END,
       json_object('conversationId',h.chat_id,'summary',json_extract(h.result,'$.summary'),
                   'outcome',json_extract(h.result,'$.outcome')),
       1,h.created_at,h.finished_at
FROM v40_history h LEFT JOIN runs r ON r.id=h.run_id;

DROP TABLE temp.v40_history;
UPDATE hook_rule_conversations SET origin=json_remove(origin,'$.legacyRun','$.retentionStartedAt')
WHERE json_type(origin,'$.legacyRun') IS NOT NULL OR json_type(origin,'$.retentionStartedAt') IS NOT NULL;

UPDATE runs SET boundary=json_remove(
    boundary,'$.sourceTaskId','$.sourceTaskPrompt','$.sourceSessionId','$.sourceTaskInitialTurn',
    '$.retiredSharedCheckout','$.missionTurnId','$.sessionHandoff','$.waitContinuation',
    '$.backendMigration','$.backendMigrationError','$.resumeMissionAfterConversion'
)
WHERE EXISTS (
    SELECT 1 FROM json_each(runs.boundary)
    WHERE key IN ('sourceTaskId','sourceTaskPrompt','sourceSessionId','sourceTaskInitialTurn',
                  'retiredSharedCheckout','missionTurnId','sessionHandoff','waitContinuation',
                  'backendMigration','backendMigrationError','resumeMissionAfterConversion')
);

UPDATE run_checkpoints SET state=json_remove(state,'$.migratedMissionWakeupId','$.antigravityReceiptConfirmed')
WHERE json_type(state,'$.migratedMissionWakeupId') IS NOT NULL
   OR json_type(state,'$.antigravityReceiptConfirmed') IS NOT NULL;

UPDATE conversations SET environment_state='expired' WHERE environment_state='cleaning';
UPDATE runs SET boundary=json_set(boundary,'$.environmentState','expired')
WHERE json_extract(boundary,'$.environmentState')='cleaning';
-- Expirations before causes were recorded, and those of the retired storage
-- migration, become inactivity expirations: the cause only words the notice.
UPDATE runs SET boundary=json_set(boundary,'$.environmentExpirationCause','inactivity')
WHERE json_type(boundary,'$.environmentExpiredAt') IS NOT NULL
  AND (json_type(boundary,'$.environmentExpirationCause') IS NULL
       OR json_extract(boundary,'$.environmentExpirationCause')='storage-migration');
CREATE TEMP TABLE v40_conversations AS
SELECT * FROM conversations;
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
    lifecycle TEXT NOT NULL CHECK(lifecycle IN ('active','trash','purging')),
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
    updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
    last_activity_at INTEGER CHECK(last_activity_at BETWEEN 0 AND 9007199254740991),
    revision TEXT NOT NULL CHECK(length(revision)>0),
    trashed_at INTEGER CHECK(trashed_at BETWEEN 0 AND 9007199254740991),
    purge_at INTEGER CHECK(purge_at BETWEEN 0 AND 9007199254740991),
    restored_at INTEGER CHECK(restored_at BETWEEN 0 AND 9007199254740991),
    retry_after INTEGER CHECK(retry_after BETWEEN 0 AND 9007199254740991),
    lifecycle_error TEXT,
    previous_lifecycle TEXT CHECK(previous_lifecycle IN ('active','trash','purging')),
    session_restart_requested INTEGER NOT NULL CHECK(session_restart_requested IN (0,1)),
    cancelled_by_deletion INTEGER NOT NULL CHECK(cancelled_by_deletion IN (0,1)),
    agent_name TEXT,
    project_name TEXT,
    native_principals TEXT CHECK(native_principals IS NULL OR json_valid(native_principals)),
    native_authority_nodes TEXT CHECK(native_authority_nodes IS NULL OR json_valid(native_authority_nodes)),
    native_parent_run_id TEXT,
    native_parent_access TEXT,
    native_provenance_unknown INTEGER CHECK(native_provenance_unknown IN (0,1)),
    native_plugin_grants TEXT CHECK(native_plugin_grants IS NULL OR json_valid(native_plugin_grants)) ,
    environment_state TEXT CHECK(environment_state ='expired'),
    environment_expired_at INTEGER CHECK(environment_expired_at BETWEEN 0 AND 9007199254740991),
    environment_error TEXT,
    environment_retry_after INTEGER CHECK(environment_retry_after BETWEEN 0 AND 9007199254740991),
    account_id TEXT,
    persisted_at INTEGER NOT NULL
);
INSERT INTO conversations SELECT * FROM v40_conversations;
DROP TABLE temp.v40_conversations;
CREATE UNIQUE INDEX conversations_run ON conversations(run_id) WHERE run_id IS NOT NULL;
CREATE INDEX conversations_live_agent ON conversations(live_agent_id) WHERE live_agent_id IS NOT NULL;
CREATE INDEX conversations_live_project ON conversations(live_project_id) WHERE live_project_id IS NOT NULL;
CREATE INDEX conversations_updated ON conversations(persisted_at DESC,id);

-- Node changes expire the environment instead of moving it; drop the old
-- move bookkeeping. The run projection reads these columns, so rebuild it.
DROP VIEW run_views;
DROP INDEX runs_placement_move_reservation;
ALTER TABLE runs DROP COLUMN placement_move_request;
ALTER TABLE runs DROP COLUMN placement_move_reservation;
ALTER TABLE runs DROP COLUMN placement_movement_error;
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
,'$.taskName',task_name,'$.agentName',agent_name,'$.provider',provider) AS summary_data
FROM runs;

CREATE TABLE hook_rule_conversation_deliveries(
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 deduplication_key TEXT NOT NULL CHECK(length(deduplication_key) BETWEEN 1 AND 200),
 delivered_at INTEGER NOT NULL CHECK(delivered_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(chat_id,deduplication_key)
) WITHOUT ROWID;

PRAGMA user_version=40;
