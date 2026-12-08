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

-- Runs: name the SQL columns and indexes after the conversation. The view
-- preserves the established run API fields, and SQLite updates its references.
ALTER TABLE runs RENAME COLUMN task_id TO chat_id;
ALTER TABLE runs RENAME COLUMN task_name TO chat_title;
DROP INDEX runs_task;
DROP INDEX runs_active_task;
CREATE INDEX runs_chat ON runs(chat_id,created_at DESC);
CREATE UNIQUE INDEX runs_active_chat ON runs(chat_id) WHERE status IN ('queued','running','waiting');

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

-- Jobs and foreground recovery notices keep readable outcomes after the
-- controller stops producing the old unsupported state. Preserve each receipt
-- and notice, with the current result for a quota increase that was unavailable.
UPDATE background_jobs SET outcome=json_set(outcome,'$.diskRecovery.state','capacity_unavailable')
WHERE json_extract(outcome,'$.diskRecovery.state')='unsupported';
UPDATE events SET payload=json_set(payload,'$.diskRecovery.state','capacity_unavailable')
WHERE type='engine.notice' AND json_extract(payload,'$.diskRecovery.state')='unsupported';

PRAGMA user_version=42;
