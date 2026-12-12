-- Run inside one transaction with foreign_keys off on this connection.
-- Check PRAGMA foreign_key_check before committing.
-- Every rebuilt table uses its exact fresh v44 statement so an upgraded
-- installation matches a fresh database byte-for-byte.

-- Mapping from old runs.id to canonical conversations.id (only active/existing conversations).
CREATE TEMP TABLE v44_run_map AS
SELECT r.id AS run_id, r.chat_id AS chat_id
FROM runs r
JOIN conversations c ON c.id = r.chat_id;
CREATE UNIQUE INDEX temp.v44_run_map_run ON v44_run_map(run_id);
CREATE INDEX temp.v44_run_map_chat ON v44_run_map(chat_id);

-- Drop triggers and views referencing runs or old column names.
DROP TRIGGER IF EXISTS wait_history_runs_delete;
DROP TRIGGER IF EXISTS wait_history_conversation_lineage_update;
DROP VIEW IF EXISTS run_views;

-- 1. conversations: drop run_id, rename native_parent_run_id -> native_parent_chat_id.
CREATE TEMP TABLE v44_conversations AS
SELECT c.id, c.slug, c.title, c.agent_id, c.live_agent_id, c.project_id, c.live_project_id,
       c.paused, c.lifecycle, c.created_at, c.updated_at, c.last_activity_at, c.revision,
       c.retry_after, c.lifecycle_error, c.cancelled_by_deletion, c.agent_name, c.project_name,
       c.native_principals, c.native_authority_nodes,
       COALESCE((SELECT m.chat_id FROM temp.v44_run_map m WHERE m.run_id = c.native_parent_run_id), c.native_parent_run_id) AS native_parent_chat_id,
       c.native_parent_access, c.native_provenance_unknown, c.native_plugin_grants,
       c.environment_expired, c.environment_expired_at, c.environment_error, c.environment_retry_after,
       c.persisted_at
FROM conversations c;
DROP TABLE conversations;
CREATE TABLE conversations(
    id TEXT PRIMARY KEY NOT NULL,
    slug TEXT NOT NULL UNIQUE CHECK(length(slug)>0),
    title TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    live_agent_id TEXT REFERENCES agents(id) ON DELETE SET NULL CHECK(live_agent_id=agent_id),
    project_id TEXT,
    live_project_id TEXT REFERENCES projects(id) ON DELETE SET NULL CHECK(live_project_id=project_id),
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
    native_parent_chat_id TEXT,
    native_parent_access TEXT,
    native_provenance_unknown INTEGER CHECK(native_provenance_unknown IN (0,1)),
    native_plugin_grants TEXT CHECK(native_plugin_grants IS NULL OR json_valid(native_plugin_grants)),
    environment_expired INTEGER NOT NULL CHECK(environment_expired IN (0,1)),
    environment_expired_at INTEGER CHECK(environment_expired_at BETWEEN 0 AND 9007199254740991),
    environment_error TEXT,
    environment_retry_after INTEGER CHECK(environment_retry_after BETWEEN 0 AND 9007199254740991),
    persisted_at INTEGER NOT NULL
);
INSERT INTO conversations SELECT * FROM temp.v44_conversations;
DROP TABLE temp.v44_conversations;
CREATE INDEX conversations_live_agent ON conversations(live_agent_id) WHERE live_agent_id IS NOT NULL;
CREATE INDEX conversations_live_project ON conversations(live_project_id) WHERE live_project_id IS NOT NULL;
CREATE INDEX conversations_updated ON conversations(persisted_at DESC,id);

-- 2. conversation_executions + conversation_snapshots (replaces runs + run_views).
CREATE TABLE conversation_executions(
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

INSERT OR REPLACE INTO conversation_executions(
  chat_id,project_id,status,created_at,started_at,finished_at,summary,error,session_id,workspace,
  recovery_pending,resume_available,resume_count,cancel_requested_at,account_id,account_name,
  account_wait_reason,account_required,provider,capacity_wait_until,retry_attempt,retry_limit,
  retry_next_at,retry_started_at,retry_deadline_at,retry_cause,requested_by,boundary,
  placement_node_id,placement_node_state,placement_pinned_node_id,placement_preferred_node_id,
  placement_target_node_id,placement_required_tags,placement_resources,placement_native_mode,
  placement_native_mode_interruption,placement_execution_backend,placement_suspended_by_exclusive
)
SELECT
  r.chat_id, r.project_id, r.status, r.created_at, r.started_at, r.finished_at, r.summary, r.error,
  r.session_id, r.workspace, r.recovery_pending, r.resume_available, r.resume_count, r.cancel_requested_at,
  r.account_id, r.account_name, r.account_wait_reason, r.account_required,
  CASE WHEN r.provider IN ('codex','claude','opencode','antigravity') THEN r.provider ELSE NULL END,
  r.capacity_wait_until, r.retry_attempt, r.retry_limit, r.retry_next_at, r.retry_started_at,
  r.retry_deadline_at, r.retry_cause,
  CASE
    WHEN r.requested_by IS NULL THEN NULL
    ELSE json_object(
      'chatId', COALESCE(
        json_extract(r.requested_by,'$.chatId'),
        (SELECT m2.chat_id FROM temp.v44_run_map m2 WHERE m2.run_id = json_extract(r.requested_by,'$.runId')),
        json_extract(r.requested_by,'$.runId')
      )
    )
  END,
  CASE
    WHEN json_type(r.boundary,'$.nativeParentRunId')='text' THEN
      json_set(
        json_remove(r.boundary,'$.nativeParentRunId'),
        '$.nativeParentChatId',
        COALESCE((SELECT m3.chat_id FROM temp.v44_run_map m3 WHERE m3.run_id = json_extract(r.boundary,'$.nativeParentRunId')), json_extract(r.boundary,'$.nativeParentRunId'))
      )
    ELSE r.boundary
  END,
  r.placement_node_id, r.placement_node_state, r.placement_pinned_node_id, r.placement_preferred_node_id,
  r.placement_target_node_id, r.placement_required_tags, r.placement_resources, r.placement_native_mode,
  r.placement_native_mode_interruption, r.placement_execution_backend, r.placement_suspended_by_exclusive
FROM runs r
JOIN conversations c ON c.id = r.chat_id
ORDER BY r.created_at ASC, r.id ASC;

INSERT OR REPLACE INTO conversation_snapshots(chat_id, snapshot)
SELECT r.chat_id, r.snapshot
FROM runs r
JOIN conversations c ON c.id = r.chat_id
WHERE r.snapshot IS NOT NULL
ORDER BY r.created_at ASC, r.id ASC;

-- 3. events: run_id -> chat_id
CREATE TEMP TABLE v44_events AS
SELECT e.id, m.chat_id, e.created_at, e.type, e.text, e.payload
FROM events e
JOIN temp.v44_run_map m ON m.run_id = e.run_id;
DROP TABLE events;
CREATE TABLE IF NOT EXISTS events(id INTEGER PRIMARY KEY AUTOINCREMENT,chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),type TEXT NOT NULL CHECK(length(type)>0),text TEXT NOT NULL,payload TEXT CHECK(payload IS NULL OR json_valid(payload)));
INSERT INTO events(id,chat_id,created_at,type,text,payload) SELECT id,chat_id,created_at,type,text,payload FROM temp.v44_events;
DROP TABLE temp.v44_events;
CREATE INDEX IF NOT EXISTS events_chat ON events(chat_id,id);
CREATE INDEX IF NOT EXISTS events_turns ON events(chat_id,id) WHERE type='turn.started';
CREATE INDEX IF NOT EXISTS events_turn_boundaries ON events(chat_id,id) WHERE (type IN ('turn.started','turn.completed','turn.failed') OR (type='status' AND json_type(payload,'$.attempt')='true'));
CREATE INDEX IF NOT EXISTS events_user_input ON events(chat_id,id) WHERE type='chat.user';
CREATE INDEX IF NOT EXISTS events_messages ON events(chat_id,json_extract(payload,'$.item.id'),id) WHERE json_extract(payload,'$.item.type')='agent_message';
CREATE INDEX IF NOT EXISTS events_steps ON events(chat_id,json_extract(payload,'$.item.parent_id'),id) WHERE json_extract(payload,'$.item.parent_id') IS NOT NULL;
DELETE FROM stopped_turn_events WHERE event_id NOT IN (SELECT id FROM events);

-- 4. conversation_checkpoints (replaces run_checkpoints)
CREATE TABLE conversation_checkpoints(chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,state TEXT NOT NULL CHECK(json_valid(state) AND json_type(state)='object'));
INSERT OR REPLACE INTO conversation_checkpoints(chat_id, state)
SELECT m.chat_id, rc.state
FROM run_checkpoints rc
JOIN temp.v44_run_map m ON m.run_id = rc.run_id;
DROP TABLE run_checkpoints;

-- 5. conversation_progress (replaces run_progress)
CREATE TABLE conversation_progress(chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,state TEXT NOT NULL CHECK(json_valid(state) AND json_type(state)='object'));
INSERT OR REPLACE INTO conversation_progress(chat_id, state)
SELECT m.chat_id, rp.state
FROM run_progress rp
JOIN temp.v44_run_map m ON m.run_id = rp.run_id;
DROP TABLE run_progress;

-- 6. timeline_entries + timeline_state
CREATE TEMP TABLE v44_timeline_entries AS
SELECT m.chat_id, t.id, t.position, t.revision, t.source, t.turn, t.attempt, t.created_at, t.updated_at, t.kind, t.content
FROM timeline_entries t
JOIN temp.v44_run_map m ON m.run_id = t.run_id;
CREATE TEMP TABLE v44_timeline_state AS
SELECT m.chat_id, ts.state
FROM timeline_state ts
JOIN temp.v44_run_map m ON m.run_id = ts.run_id;
DROP TABLE timeline_entries;
DROP TABLE timeline_state;
CREATE TABLE timeline_entries(
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 id TEXT NOT NULL CHECK(length(id) BETWEEN 1 AND 1024),
 position INTEGER NOT NULL CHECK(position BETWEEN 1 AND 9007199254740991),
 revision INTEGER NOT NULL CHECK(revision BETWEEN position AND 9007199254740991),
 source INTEGER NOT NULL CHECK(source BETWEEN position AND revision),
 turn INTEGER NOT NULL CHECK(turn BETWEEN 0 AND 9007199254740991),
 attempt INTEGER NOT NULL CHECK(attempt BETWEEN 0 AND 9007199254740991),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
 kind TEXT NOT NULL CHECK(kind IN ('userMessage','agentMessage','notice')),
 content TEXT NOT NULL CHECK(json_valid(content) AND json_type(content)='object'),
 PRIMARY KEY(chat_id,id)
) WITHOUT ROWID;
CREATE INDEX timeline_entries_position ON timeline_entries(chat_id,position);
CREATE INDEX timeline_entries_revision ON timeline_entries(chat_id,revision);
CREATE TABLE timeline_state(
 chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 state TEXT NOT NULL CHECK(json_valid(state) AND json_type(state)='object')
) WITHOUT ROWID;
INSERT OR REPLACE INTO timeline_entries SELECT * FROM temp.v44_timeline_entries;
INSERT OR REPLACE INTO timeline_state SELECT * FROM temp.v44_timeline_state;
DROP TABLE temp.v44_timeline_entries;
DROP TABLE temp.v44_timeline_state;

-- 7. artifacts + artifact_versions (rewrite url to /api/chats/{chat_id}/artifacts/{id})
CREATE TEMP TABLE v44_artifacts AS
SELECT DISTINCT m.chat_id, a.key
FROM artifacts a
JOIN temp.v44_run_map m ON m.run_id = a.run_id;
CREATE TEMP TABLE v44_artifact_versions AS
SELECT v.id, m.chat_id, v.key, v.version, v.message_id, v.title, v.name, v.group_name, v.kind,
       v.media_type, v.size, v.digest, v.created_at,
       '/api/chats/' || m.chat_id || '/artifacts/' || v.id AS url,
       v.preview_status, v.width, v.height, v.duration, v.excerpt
FROM artifact_versions v
JOIN temp.v44_run_map m ON m.run_id = v.run_id;
CREATE TEMP TABLE v44_artifact_visibility AS
SELECT av.version_id, av.visibility, av.public_token, av.public_url
FROM artifact_visibility av
JOIN temp.v44_artifact_versions v ON v.id = av.version_id;
DROP TABLE artifact_visibility;
DROP TABLE artifact_versions;
DROP TABLE artifacts;
CREATE TABLE artifacts(
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 key TEXT NOT NULL CHECK(length(CAST(key AS BLOB)) BETWEEN 1 AND 160),
 PRIMARY KEY(chat_id,key)
) WITHOUT ROWID;
CREATE TABLE artifact_versions(
 id TEXT PRIMARY KEY NOT NULL,
 chat_id TEXT NOT NULL,
 key TEXT NOT NULL,
 version INTEGER NOT NULL CHECK(version BETWEEN 1 AND 9007199254740991),
 message_id TEXT,
 title TEXT NOT NULL CHECK(length(CAST(title AS BLOB)) BETWEEN 1 AND 160),
 name TEXT NOT NULL,
 group_name TEXT NOT NULL CHECK(length(CAST(group_name AS BLOB))<=160),
 kind TEXT NOT NULL CHECK(kind IN ('image','video','audio','pdf','markdown','code','file')),
 media_type TEXT NOT NULL,
 size INTEGER NOT NULL CHECK(size BETWEEN 0 AND 536870912),
 digest TEXT,
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 url TEXT NOT NULL,
 preview_status TEXT NOT NULL CHECK(preview_status IN ('pending','ready','unavailable','none')),
 width INTEGER CHECK(width BETWEEN 0 AND 4294967295),
 height INTEGER CHECK(height BETWEEN 0 AND 4294967295),
 duration REAL CHECK(duration>=0 AND duration<=1.7976931348623157e308),
 excerpt TEXT,
 FOREIGN KEY(chat_id,key) REFERENCES artifacts(chat_id,key) ON DELETE CASCADE,
 UNIQUE(chat_id,key,version)
);
CREATE INDEX artifact_versions_chat ON artifact_versions(chat_id,created_at,id);
CREATE TABLE artifact_visibility(
 version_id TEXT PRIMARY KEY NOT NULL REFERENCES artifact_versions(id) ON DELETE CASCADE,
 visibility TEXT NOT NULL CHECK(visibility IN ('private','public')),
 public_token TEXT,
 public_url TEXT,
 CHECK((visibility='public' AND public_token IS NOT NULL AND public_url IS NOT NULL)
    OR (visibility='private' AND public_token IS NULL AND public_url IS NULL))
) WITHOUT ROWID;
CREATE UNIQUE INDEX artifact_visibility_public_token ON artifact_visibility(public_token) WHERE public_token IS NOT NULL;
INSERT INTO artifacts SELECT * FROM temp.v44_artifacts;
INSERT OR IGNORE INTO artifact_versions SELECT * FROM temp.v44_artifact_versions;
INSERT OR IGNORE INTO artifact_visibility SELECT * FROM temp.v44_artifact_visibility;
DROP TABLE temp.v44_artifact_visibility;
DROP TABLE temp.v44_artifact_versions;
DROP TABLE temp.v44_artifacts;

-- 8. background_jobs
CREATE TEMP TABLE v44_background_jobs AS
SELECT b.request_id, m.chat_id, b.attempt_id, b.job_id, b.payload_hash, b.outcome
FROM background_jobs b
JOIN temp.v44_run_map m ON m.run_id = b.run_id;
DROP TABLE background_jobs;
CREATE TABLE background_jobs(
 request_id TEXT PRIMARY KEY NOT NULL,
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 attempt_id TEXT NOT NULL,
 job_id TEXT UNIQUE,
 payload_hash TEXT NOT NULL,
 outcome TEXT CHECK(outcome IS NULL OR json_valid(outcome))
) WITHOUT ROWID;
CREATE INDEX background_jobs_chat ON background_jobs(chat_id,attempt_id);
INSERT INTO background_jobs SELECT * FROM temp.v44_background_jobs;
DROP TABLE temp.v44_background_jobs;

-- 9. mcp_chat_grants (replaces mcp_run_grants)
CREATE TEMP TABLE v44_mcp_chat_grants AS
SELECT g.digest, m.chat_id, g.message_id, g.workspace, g.installation, g.expires_at
FROM mcp_run_grants g
JOIN temp.v44_run_map m ON m.run_id = g.run_id;
CREATE TEMP TABLE v44_mcp_grant_servers AS
SELECT s.digest, s.server_id, s.revision, s.all_tools
FROM mcp_grant_servers s
JOIN temp.v44_mcp_chat_grants g ON g.digest = s.digest;
CREATE TEMP TABLE v44_mcp_grant_tools AS
SELECT t.digest, t.server_id, t.position, t.name
FROM mcp_grant_tools t
JOIN temp.v44_mcp_grant_servers s ON s.digest = t.digest AND s.server_id = t.server_id;
DROP TABLE mcp_grant_tools;
DROP TABLE mcp_grant_servers;
DROP TABLE mcp_run_grants;
CREATE TABLE mcp_chat_grants(digest TEXT PRIMARY KEY NOT NULL,chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,message_id TEXT,workspace INTEGER NOT NULL CHECK(workspace IN (0,1)),installation INTEGER NOT NULL CHECK(installation IN (0,1)),expires_at INTEGER) WITHOUT ROWID;
CREATE INDEX mcp_chat_grants_chat ON mcp_chat_grants(chat_id);
CREATE TABLE mcp_grant_servers(digest TEXT NOT NULL REFERENCES mcp_chat_grants(digest) ON DELETE CASCADE,server_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,revision INTEGER NOT NULL CHECK(revision>=0),all_tools INTEGER NOT NULL CHECK(all_tools IN (0,1)),PRIMARY KEY(digest,server_id)) WITHOUT ROWID;
CREATE TABLE mcp_grant_tools(digest TEXT NOT NULL,server_id TEXT NOT NULL,position INTEGER NOT NULL CHECK(position>=0),name TEXT NOT NULL,PRIMARY KEY(digest,server_id,position),FOREIGN KEY(digest,server_id) REFERENCES mcp_grant_servers(digest,server_id) ON DELETE CASCADE) WITHOUT ROWID;
INSERT INTO mcp_chat_grants SELECT * FROM temp.v44_mcp_chat_grants;
INSERT INTO mcp_grant_servers SELECT * FROM temp.v44_mcp_grant_servers;
INSERT INTO mcp_grant_tools SELECT * FROM temp.v44_mcp_grant_tools;
DROP TABLE temp.v44_mcp_grant_tools;
DROP TABLE temp.v44_mcp_grant_servers;
DROP TABLE temp.v44_mcp_chat_grants;

-- 10. conversation_engine_switches: drop redundant run_id
CREATE TEMP TABLE v44_engine_switches AS
SELECT chat_id, request_id, turn_id, provider, model, pending, error, retry_at, receipt_expires_at, current_expires_at, is_current, revision
FROM conversation_engine_switches;
DROP TABLE conversation_engine_switches;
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
INSERT INTO conversation_engine_switches SELECT * FROM temp.v44_engine_switches;
DROP TABLE temp.v44_engine_switches;

-- 11. wait_turn_activity, wait_turn_items, wait_observation_sources
CREATE TEMP TABLE v44_wait_turn_activity AS
SELECT chat_id, wakeup_id, advanced_at, marker_at, background, background_fingerprint, tool_structure_lost
FROM wait_turn_activity;
CREATE TEMP TABLE v44_wait_turn_items AS
SELECT a.chat_id, i.parent, i.item_id, i.fingerprint, i.completed, i.open, i.reasoning_bytes, i.subagent
FROM wait_turn_items i
JOIN wait_turn_activity a ON a.run_id = i.run_id;
CREATE TEMP TABLE v44_wait_observation_sources AS
SELECT m.chat_id, o.wakeup_id, o.observation_digest, o.source, o.latest_display_source, o.resumed_display_source
FROM wait_observation_sources o
JOIN temp.v44_run_map m ON m.run_id = o.run_id;
DROP TABLE wait_turn_items;
DROP TABLE wait_turn_activity;
DROP TABLE wait_observation_sources;
CREATE TABLE wait_turn_activity(
    chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    wakeup_id TEXT NOT NULL,
    advanced_at INTEGER NOT NULL DEFAULT 0,
    marker_at INTEGER NOT NULL DEFAULT 0,
    background INTEGER NOT NULL DEFAULT 0 CHECK(background IN (0,1)),
    background_fingerprint TEXT,
    tool_structure_lost INTEGER NOT NULL DEFAULT 0 CHECK(tool_structure_lost IN (0,1))
) WITHOUT ROWID;
CREATE TABLE wait_turn_items(
    chat_id TEXT NOT NULL REFERENCES wait_turn_activity(chat_id) ON DELETE CASCADE,
    parent TEXT NOT NULL,
    item_id TEXT NOT NULL,
    fingerprint TEXT,
    completed INTEGER NOT NULL CHECK(completed IN (0,1)),
    open INTEGER NOT NULL CHECK(open IN (0,1)),
    reasoning_bytes INTEGER NOT NULL,
    subagent INTEGER NOT NULL DEFAULT 0 CHECK(subagent IN (0,1)),
    PRIMARY KEY(chat_id,parent,item_id)
) WITHOUT ROWID;
CREATE INDEX wait_turn_open_items ON wait_turn_items(chat_id) WHERE open=1;
CREATE INDEX wait_turn_item_identity ON wait_turn_items(chat_id,item_id);
CREATE TABLE wait_observation_sources(
    chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    wakeup_id TEXT NOT NULL,
    observation_digest TEXT NOT NULL,
    source TEXT NOT NULL CHECK(json_valid(source)),
    latest_display_source TEXT CHECK(latest_display_source IS NULL OR json_valid(latest_display_source)),
    resumed_display_source TEXT CHECK(resumed_display_source IS NULL OR json_valid(resumed_display_source)),
    PRIMARY KEY(chat_id,wakeup_id,observation_digest)
) WITHOUT ROWID;
INSERT OR REPLACE INTO wait_turn_activity SELECT * FROM temp.v44_wait_turn_activity;
INSERT OR REPLACE INTO wait_turn_items SELECT * FROM temp.v44_wait_turn_items;
INSERT OR REPLACE INTO wait_observation_sources SELECT * FROM temp.v44_wait_observation_sources;
DROP TABLE temp.v44_wait_turn_activity;
DROP TABLE temp.v44_wait_turn_items;
DROP TABLE temp.v44_wait_observation_sources;

-- 12. wait_conditions (drop run_finished / target_run_id) + conversation_lineage (drop requester_run_id)
CREATE TEMP TABLE v44_wait_conditions AS
SELECT wakeup_key, position,
       CASE WHEN kind='run_finished' THEN 'task_finished' ELSE kind END AS kind,
       CASE WHEN kind='run_finished' THEN COALESCE((SELECT m.chat_id FROM temp.v44_run_map m WHERE m.run_id = target_run_id), target_run_id) ELSE target_chat_id END AS target_chat_id,
       plugin_id, condition_type, project_id, plugin_input, observation, display, next_check_at, last_error
FROM wait_conditions;
DROP TABLE wait_conditions;
CREATE TABLE wait_conditions(
    wakeup_key INTEGER NOT NULL REFERENCES durable_wakeups(key) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position>=0),
    kind TEXT NOT NULL CHECK(kind IN ('task_finished','job_finished','delay','at','plugin')),
    target_chat_id TEXT,
    plugin_id TEXT,
    condition_type TEXT,
    project_id TEXT,
    plugin_input TEXT CHECK(plugin_input IS NULL OR (json_valid(plugin_input) AND json_type(plugin_input)='object')),
    observation TEXT CHECK(observation IS NULL OR json_valid(observation)),
    display TEXT CHECK(display IS NULL OR json_valid(display)),
    next_check_at INTEGER CHECK(next_check_at BETWEEN 0 AND 9007199254740991),
    last_error TEXT,
    CHECK((kind='task_finished' AND target_chat_id IS NOT NULL AND plugin_id IS NULL AND condition_type IS NULL AND project_id IS NULL AND plugin_input IS NULL)
       OR (kind IN ('job_finished','delay','at') AND target_chat_id IS NULL AND plugin_id IS NULL AND condition_type IS NOT NULL AND project_id IS NULL AND plugin_input IS NULL)
       OR (kind='plugin' AND target_chat_id IS NULL AND plugin_id IS NOT NULL AND condition_type IS NOT NULL AND plugin_input IS NOT NULL)),
    PRIMARY KEY(wakeup_key,position)
) WITHOUT ROWID;
CREATE INDEX wait_conditions_target_chat ON wait_conditions(target_chat_id) WHERE target_chat_id IS NOT NULL AND observation IS NULL;
INSERT INTO wait_conditions SELECT * FROM temp.v44_wait_conditions;
DROP TABLE temp.v44_wait_conditions;

CREATE TEMP TABLE v44_conversation_lineage AS
SELECT chat_id, requester_chat_id, request_id FROM conversation_lineage;
DROP TABLE conversation_lineage;
CREATE TABLE conversation_lineage(
    chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    requester_chat_id TEXT NOT NULL,
    request_id TEXT
) WITHOUT ROWID;
CREATE UNIQUE INDEX conversation_lineage_request ON conversation_lineage(requester_chat_id,request_id);
INSERT INTO conversation_lineage SELECT * FROM temp.v44_conversation_lineage;
DROP TABLE temp.v44_conversation_lineage;

-- 13. chat_questions: drop redundant run_id
CREATE TEMP TABLE v44_chat_questions AS
SELECT key, id, chat_id, blocking, source, status, created_at, message_id, plan
FROM chat_questions;
DROP TABLE chat_questions;
CREATE TABLE chat_questions(
    key INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE CHECK(length(id)>0),
    chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    blocking INTEGER NOT NULL CHECK(blocking IN (0,1)),
    source TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','answering','answered','cancelled')),
    created_at INTEGER CHECK(created_at BETWEEN 0 AND 9007199254740991),
    message_id TEXT,
    plan INTEGER NOT NULL DEFAULT 0 CHECK(plan IN (0,1))
);
CREATE INDEX chat_questions_chat ON chat_questions(chat_id,created_at,id);
INSERT INTO chat_questions SELECT * FROM temp.v44_chat_questions;
DROP TABLE temp.v44_chat_questions;

-- 14. conversation_turn_entries: drop redundant run_id
CREATE TEMP TABLE v44_turn_entries AS
SELECT chat_id, message_id, grant_digest, instruction_source
FROM conversation_turn_entries;
DROP TABLE conversation_turn_entries;
CREATE TABLE IF NOT EXISTS conversation_turn_entries(
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 message_id TEXT NOT NULL,
 grant_digest TEXT,
 instruction_source TEXT NOT NULL CHECK(json_valid(instruction_source)),
 PRIMARY KEY(chat_id,message_id)
) WITHOUT ROWID;
INSERT OR REPLACE INTO conversation_turn_entries SELECT * FROM temp.v44_turn_entries;
DROP TABLE temp.v44_turn_entries;

-- 15. hook_rule_conversations (drop run_id) + fold hook_rule_run_depths into hook_rule_chain_depths
CREATE TEMP TABLE v44_hook_rule_conversations AS
SELECT chat_id, creator_account_id, key, agent_id, rule_id, author, origin, cursor, watch, created_at
FROM hook_rule_conversations;
DROP TABLE hook_rule_conversations;
CREATE TABLE IF NOT EXISTS hook_rule_conversations(
 chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 creator_account_id TEXT NOT NULL CHECK(length(creator_account_id) BETWEEN 1 AND 100),
 key TEXT CHECK(key IS NULL OR length(key) BETWEEN 1 AND 200),
 agent_id TEXT NOT NULL,
 rule_id TEXT NOT NULL,
 author TEXT CHECK(author IS NULL OR length(author) BETWEEN 1 AND 200),
 origin TEXT NOT NULL CHECK(json_valid(origin) AND json_type(origin)='object'),
 cursor INTEGER NOT NULL DEFAULT 0 CHECK(cursor>=0),
 watch TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(watch) AND json_type(watch)='object' AND length(watch)<=65536),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 UNIQUE(creator_account_id,key)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS hook_rule_conversations_rule ON hook_rule_conversations(rule_id);
INSERT INTO hook_rule_conversations SELECT * FROM temp.v44_hook_rule_conversations;
DROP TABLE temp.v44_hook_rule_conversations;

CREATE TEMP TABLE v44_chain_depths AS
SELECT chat_id, depth FROM hook_rule_chain_depths;
CREATE TEMP TABLE v44_run_depths AS
SELECT m.chat_id, max(d.depth) AS active_depth
FROM hook_rule_run_depths d
JOIN temp.v44_run_map m ON m.run_id = d.run_id
GROUP BY m.chat_id;
DROP TABLE hook_rule_chain_depths;
DROP TABLE hook_rule_run_depths;
CREATE TABLE IF NOT EXISTS hook_rule_chain_depths(
 chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 depth INTEGER NOT NULL CHECK(depth BETWEEN 0 AND 8),
 active_depth INTEGER CHECK(active_depth IS NULL OR active_depth BETWEEN 0 AND 8)
) WITHOUT ROWID;
INSERT INTO hook_rule_chain_depths(chat_id, depth, active_depth)
SELECT c.chat_id, c.depth, r.active_depth
FROM temp.v44_chain_depths c
LEFT JOIN temp.v44_run_depths r ON r.chat_id = c.chat_id;
INSERT OR IGNORE INTO hook_rule_chain_depths(chat_id, depth, active_depth)
SELECT chat_id, active_depth, active_depth
FROM temp.v44_run_depths;
DROP TABLE temp.v44_chain_depths;
DROP TABLE temp.v44_run_depths;

-- 16. account_leases: run_id -> chat_id
CREATE TEMP TABLE v44_account_leases AS
SELECT COALESCE((SELECT m.chat_id FROM temp.v44_run_map m WHERE m.run_id = l.run_id), l.run_id) AS chat_id,
       l.account_id, l.provider, l.model, l.home
FROM account_leases l;
DROP TABLE account_leases;
CREATE TABLE account_leases(
 chat_id TEXT PRIMARY KEY NOT NULL,
 account_id TEXT NOT NULL REFERENCES coding_agent_accounts(id) ON DELETE RESTRICT,
 provider TEXT NOT NULL CHECK(provider IN ('codex','claude','opencode','antigravity')),
 model TEXT NOT NULL, home TEXT NOT NULL
);
CREATE INDEX account_leases_account ON account_leases(account_id,chat_id);
INSERT OR REPLACE INTO account_leases SELECT * FROM temp.v44_account_leases;
DROP TABLE temp.v44_account_leases;

-- 17. placements: run_id/live_run_id -> chat_id/live_chat_id
CREATE TEMP TABLE v44_placements AS
SELECT p.id,
       COALESCE((SELECT m.chat_id FROM temp.v44_run_map m WHERE m.run_id = p.run_id), p.run_id) AS chat_id,
       CASE WHEN p.live_run_id IS NULL THEN NULL ELSE (SELECT m.chat_id FROM temp.v44_run_map m WHERE m.run_id = p.live_run_id) END AS live_chat_id,
       p.node_id, p.cpu, p.memory_mi_b, p.disk_mi_b, p.runtime_id, p.created_at
FROM placements p;
DROP TABLE placements;
CREATE TABLE placements(
    id TEXT PRIMARY KEY NOT NULL CHECK(length(id)>0),
    chat_id TEXT NOT NULL,
    -- Keep historical ownership when its conversation is purged, like the old records.
    live_chat_id TEXT REFERENCES conversations(id) ON DELETE SET NULL CHECK(live_chat_id IS NULL OR live_chat_id=chat_id),
    node_id TEXT NOT NULL CHECK(length(node_id)>0),
    -- The virtual development runner is usable before its first inventory observation.
    inventory_node_id TEXT GENERATED ALWAYS AS (nullif(node_id,'00000000-0000-4000-8000-000000000002')) VIRTUAL REFERENCES nodes(id),
    cpu INTEGER NOT NULL CHECK(cpu BETWEEN 1 AND 4096),
    memory_mi_b INTEGER NOT NULL CHECK(memory_mi_b BETWEEN 128 AND 1073741824),
    disk_mi_b INTEGER NOT NULL CHECK(disk_mi_b BETWEEN 0 AND 1099511627776),
    runtime_id TEXT NOT NULL,
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
CREATE INDEX placements_chat ON placements(chat_id);
CREATE INDEX placements_live_chat ON placements(live_chat_id) WHERE live_chat_id IS NOT NULL;
CREATE INDEX placements_node ON placements(node_id);
INSERT INTO placements(id,chat_id,live_chat_id,node_id,cpu,memory_mi_b,disk_mi_b,runtime_id,created_at)
SELECT * FROM temp.v44_placements;
DROP TABLE temp.v44_placements;

-- 18. exclusive_reservations, exclusive_members, exclusive_paused_chats
CREATE TEMP TABLE v44_exclusive_reservations AS
SELECT r.id, r.node_id,
       COALESCE((SELECT m.chat_id FROM temp.v44_run_map m WHERE m.run_id = r.owner_run_id), r.owner_run_id) AS owner_chat_id,
       CASE WHEN r.live_owner_run_id IS NULL THEN NULL ELSE (SELECT m.chat_id FROM temp.v44_run_map m WHERE m.run_id = r.live_owner_run_id) END AS live_owner_chat_id,
       r.owner_attempt_id, r.live_owner_attempt_id, r.message_id, r.reason, r.duration_seconds,
       r.wait_seconds, r.acquisition_timeout_seconds, r.minimum_memory_mi_b, r.created_at,
       r.queue_order, r.wait_until, r.state, r.epoch, r.expires_at, r.requested_expires_at,
       r.acquisition_started_at, r.acquired_at, r.release_requested_at, r.error
FROM exclusive_reservations r;
CREATE TEMP TABLE v44_exclusive_members AS
SELECT em.reservation_id, em.position,
       COALESCE((SELECT m.chat_id FROM temp.v44_run_map m WHERE m.run_id = em.run_id), em.run_id) AS chat_id,
       CASE WHEN em.live_run_id IS NULL THEN NULL ELSE (SELECT m.chat_id FROM temp.v44_run_map m WHERE m.run_id = em.live_run_id) END AS live_chat_id,
       em.attempt_id, em.live_attempt_id
FROM exclusive_members em;
CREATE TEMP TABLE v44_exclusive_paused_chats AS
SELECT ep.reservation_id, ep.position,
       COALESCE((SELECT m.chat_id FROM temp.v44_run_map m WHERE m.run_id = ep.run_id), ep.run_id) AS chat_id,
       CASE WHEN ep.live_run_id IS NULL THEN NULL ELSE (SELECT m.chat_id FROM temp.v44_run_map m WHERE m.run_id = ep.live_run_id) END AS live_chat_id
FROM exclusive_paused_runs ep;
DROP TABLE exclusive_paused_runs;
DROP TABLE exclusive_members;
DROP TABLE exclusive_reservations;
CREATE TABLE exclusive_reservations(
    id TEXT PRIMARY KEY NOT NULL,
    node_id TEXT NOT NULL REFERENCES nodes(id),
    owner_chat_id TEXT NOT NULL,
    live_owner_chat_id TEXT REFERENCES conversations(id) ON DELETE SET NULL CHECK(live_owner_chat_id IS NULL OR live_owner_chat_id=owner_chat_id),
    owner_attempt_id TEXT NOT NULL,
    live_owner_attempt_id TEXT REFERENCES attempts(id) ON DELETE SET NULL CHECK(live_owner_attempt_id IS NULL OR live_owner_attempt_id=owner_attempt_id),
    message_id TEXT,
    reason TEXT NOT NULL CHECK(length(CAST(trim(reason) AS BLOB))>=1),
    duration_seconds INTEGER NOT NULL CHECK(duration_seconds BETWEEN 1 AND 900),
    wait_seconds INTEGER NOT NULL CHECK(wait_seconds BETWEEN 0 AND 3600),
    acquisition_timeout_seconds INTEGER NOT NULL CHECK(acquisition_timeout_seconds BETWEEN 1 AND 3600),
    minimum_memory_mi_b INTEGER NOT NULL CHECK(minimum_memory_mi_b BETWEEN 0 AND 1073741824),
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
    queue_order INTEGER NOT NULL UNIQUE CHECK(queue_order BETWEEN 1 AND 9007199254740991),
    wait_until INTEGER NOT NULL CHECK(wait_until BETWEEN 0 AND 9007199254740991),
    state TEXT NOT NULL CHECK(state IN ('queued','acquiring','acquired','releasing','released','failed','expired')),
    epoch INTEGER CHECK(epoch BETWEEN 1 AND 9007199254740991),
    expires_at INTEGER CHECK(expires_at BETWEEN 0 AND 9007199254740991),
    requested_expires_at INTEGER CHECK(requested_expires_at BETWEEN 0 AND 9007199254740991),
    acquisition_started_at INTEGER CHECK(acquisition_started_at BETWEEN 0 AND 9007199254740991),
    acquired_at INTEGER CHECK(acquired_at BETWEEN 0 AND 9007199254740991),
    release_requested_at INTEGER CHECK(release_requested_at BETWEEN 0 AND 9007199254740991),
    error TEXT
);
CREATE INDEX exclusive_live_owner_chat ON exclusive_reservations(live_owner_chat_id) WHERE live_owner_chat_id IS NOT NULL;
CREATE INDEX exclusive_live_owner_attempt ON exclusive_reservations(live_owner_attempt_id) WHERE live_owner_attempt_id IS NOT NULL;
CREATE INDEX exclusive_pending ON exclusive_reservations(node_id,queue_order) WHERE state IN ('queued','acquiring','acquired','releasing');
CREATE INDEX exclusive_owner ON exclusive_reservations(owner_chat_id,created_at DESC);
CREATE TABLE exclusive_members(
    reservation_id TEXT NOT NULL REFERENCES exclusive_reservations(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 15),
    chat_id TEXT NOT NULL,
    live_chat_id TEXT REFERENCES conversations(id) ON DELETE SET NULL CHECK(live_chat_id IS NULL OR live_chat_id=chat_id),
    attempt_id TEXT NOT NULL,
    live_attempt_id TEXT REFERENCES attempts(id) ON DELETE SET NULL CHECK(live_attempt_id IS NULL OR live_attempt_id=attempt_id),
    PRIMARY KEY(reservation_id,position), UNIQUE(reservation_id,chat_id)
) WITHOUT ROWID;
CREATE INDEX exclusive_members_live_chat ON exclusive_members(live_chat_id) WHERE live_chat_id IS NOT NULL;
CREATE INDEX exclusive_members_live_attempt ON exclusive_members(live_attempt_id) WHERE live_attempt_id IS NOT NULL;
CREATE TABLE exclusive_paused_chats(
    reservation_id TEXT NOT NULL REFERENCES exclusive_reservations(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position>=0),
    chat_id TEXT NOT NULL,
    live_chat_id TEXT REFERENCES conversations(id) ON DELETE SET NULL CHECK(live_chat_id IS NULL OR live_chat_id=chat_id),
    PRIMARY KEY(reservation_id,position)
) WITHOUT ROWID;
CREATE INDEX exclusive_paused_live_chat ON exclusive_paused_chats(live_chat_id) WHERE live_chat_id IS NOT NULL;
INSERT INTO exclusive_reservations SELECT * FROM temp.v44_exclusive_reservations;
INSERT INTO exclusive_members SELECT * FROM temp.v44_exclusive_members;
INSERT INTO exclusive_paused_chats SELECT * FROM temp.v44_exclusive_paused_chats;
DROP TABLE temp.v44_exclusive_reservations;
DROP TABLE temp.v44_exclusive_members;
DROP TABLE temp.v44_exclusive_paused_chats;

-- Rewrite nativeParentRunId -> nativeParentChatId in plugin external_delegations and hook_rule_versions.
UPDATE external_delegations
SET native_authority = json_set(
    json_remove(native_authority, '$.nativeParentRunId'),
    '$.nativeParentChatId',
    COALESCE(
        (SELECT m.chat_id FROM temp.v44_run_map m WHERE m.run_id = json_extract(native_authority, '$.nativeParentRunId')),
        json_extract(native_authority, '$.nativeParentRunId')
    )
)
WHERE native_authority IS NOT NULL
  AND json_type(native_authority, '$.nativeParentRunId') = 'text';

UPDATE external_delegations
SET native_authority = json_remove(native_authority, '$.nativeParentRunId')
WHERE native_authority IS NOT NULL
  AND json_type(native_authority, '$.nativeParentRunId') IS NOT NULL
  AND json_type(native_authority, '$.nativeParentRunId') != 'text';

UPDATE hook_rule_versions
SET native_grant = json_set(
    json_remove(native_grant, '$.nativeParentRunId'),
    '$.nativeParentChatId',
    COALESCE(
        (SELECT m.chat_id FROM temp.v44_run_map m WHERE m.run_id = json_extract(native_grant, '$.nativeParentRunId')),
        json_extract(native_grant, '$.nativeParentRunId')
    )
)
WHERE json_type(native_grant, '$.nativeParentRunId') = 'text';

UPDATE hook_rule_versions
SET native_grant = json_remove(native_grant, '$.nativeParentRunId')
WHERE json_type(native_grant, '$.nativeParentRunId') IS NOT NULL
  AND json_type(native_grant, '$.nativeParentRunId') != 'text';

-- Finally drop runs and the temporary map.
DROP TABLE runs;
DROP TABLE temp.v44_run_map;

PRAGMA user_version=45;
