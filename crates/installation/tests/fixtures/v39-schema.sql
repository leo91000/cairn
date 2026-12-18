-- SQLite schema for a fresh installation at 3155c12a3.
CREATE TABLE records(id TEXT PRIMARY KEY,kind TEXT NOT NULL CHECK(kind NOT IN ('node-attempts','node-exclusive-requests','agentAccounts','chats','nodes','projects','agents','tasks','mcps','plugin-connections','plugin-packages','plugin-requests','plugin-activity','plugin-timers','plugin-events','plugin-deliveries','plugin-storage','plugin-http-receipts')),data TEXT NOT NULL,updated_at INTEGER NOT NULL);
CREATE INDEX records_kind ON records(kind,updated_at DESC);
CREATE INDEX records_node_backups_run ON records(json_extract(data,'$.runId')) WHERE kind='node-backups';
CREATE TABLE events(id INTEGER PRIMARY KEY AUTOINCREMENT,run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),type TEXT NOT NULL CHECK(length(type)>0),text TEXT NOT NULL,payload TEXT CHECK(payload IS NULL OR json_valid(payload)));
CREATE TABLE run_checkpoints(run_id TEXT PRIMARY KEY NOT NULL REFERENCES runs(id) ON DELETE CASCADE,state TEXT NOT NULL CHECK(json_valid(state) AND json_type(state)='object'));
CREATE INDEX events_run ON events(run_id,id);
CREATE TABLE kv(key TEXT PRIMARY KEY CHECK(key NOT LIKE 'run-checkpoint:%' AND key NOT LIKE 'chat-coding-agent:%' AND key NOT LIKE 'chat-coding-agent-request:%' AND key NOT LIKE 'chat-question:%' AND key NOT LIKE 'chat-attachment:%' AND key!='conversation-expiration' AND key NOT LIKE 'read-since:%' AND key NOT LIKE 'read:%' AND key NOT LIKE 'dismissed:%' AND key NOT GLOB 'artifact:*' AND key NOT GLOB 'artifact-share:*' AND key NOT GLOB 'skill-source:*'),data TEXT NOT NULL,expires INTEGER);
CREATE TABLE audit(id INTEGER PRIMARY KEY AUTOINCREMENT,created_at INTEGER NOT NULL,action TEXT NOT NULL,detail TEXT NOT NULL);
CREATE INDEX events_turns ON events(run_id,id) WHERE type='turn.started';
CREATE INDEX events_turn_boundaries ON events(run_id,id) WHERE (type IN ('turn.started','turn.completed','turn.failed') OR (type='status' AND json_type(payload,'$.attempt')='true'));
CREATE INDEX events_user_input ON events(run_id,id) WHERE type='chat.user';
CREATE INDEX events_messages ON events(run_id,json_extract(payload,'$.item.id'),id) WHERE json_extract(payload,'$.item.type')='agent_message';
CREATE TABLE runs(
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
,'$.taskName',task_name,'$.agentName',agent_name,'$.provider',provider) AS summary_data
FROM runs;
CREATE TABLE run_progress(run_id TEXT PRIMARY KEY NOT NULL REFERENCES runs(id) ON DELETE CASCADE,state TEXT NOT NULL CHECK(json_valid(state) AND json_type(state)='object'));
CREATE TABLE coding_agent_accounts(
 id TEXT PRIMARY KEY NOT NULL,
 provider TEXT NOT NULL CHECK(provider IN ('codex','claude','opencode','antigravity')),
 name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 100),
 enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
 email TEXT, plan TEXT, identity TEXT,
 created_at INTEGER CHECK(created_at BETWEEN 0 AND 9007199254740991),
 checked_at INTEGER CHECK(checked_at BETWEEN 0 AND 9007199254740991),
 state TEXT NOT NULL CHECK(state IN ('pending','ready','error')),
 error TEXT NOT NULL,
 last_used_at INTEGER CHECK(last_used_at BETWEEN 0 AND 9007199254740991),
 max_concurrent_runs INTEGER CHECK(max_concurrent_runs BETWEEN 1 AND 9007199254740991),
 reset_error TEXT,
 priority INTEGER CHECK(priority BETWEEN 0 AND 9007199254740991),
 model_provider TEXT, model_provider_name TEXT,
 revision TEXT NOT NULL,
 updated_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX coding_agent_accounts_identity ON coding_agent_accounts(provider,identity) WHERE identity IS NOT NULL;
CREATE INDEX coding_agent_accounts_updated ON coding_agent_accounts(updated_at DESC,id);
CREATE TABLE account_usage(
 account_id TEXT NOT NULL REFERENCES coding_agent_accounts(id) ON DELETE CASCADE,
 phase TEXT NOT NULL CHECK(phase IN ('current','exhausted')),
 allowed INTEGER NOT NULL CHECK(allowed IN (0,1)),
 checked_at INTEGER CHECK(checked_at BETWEEN 0 AND 9007199254740991),
 attempted_at INTEGER CHECK(attempted_at BETWEEN 0 AND 9007199254740991),
 error TEXT, use_balance INTEGER NOT NULL CHECK(use_balance IN (0,1)),
 resets_available INTEGER CHECK(resets_available BETWEEN 0 AND 9007199254740991),
 credits TEXT CHECK(credits IS NULL OR (json_valid(credits) AND json_type(credits)='array')),
 PRIMARY KEY(account_id,phase)
) WITHOUT ROWID;
CREATE TABLE account_usage_windows(
 account_id TEXT NOT NULL, phase TEXT NOT NULL,
 position INTEGER NOT NULL CHECK(position>=0),
 id TEXT NOT NULL, label TEXT NOT NULL,
 used_percent TEXT CHECK(used_percent IS NULL OR (json_valid(used_percent) AND json_type(used_percent) IN ('integer','real'))),
 resets_at INTEGER CHECK(resets_at BETWEEN 0 AND 9007199254740991),
 duration_mins INTEGER,
 models TEXT NOT NULL CHECK(json_valid(models) AND json_type(models)='array'),
 reached INTEGER NOT NULL CHECK(reached IN (0,1)),
 PRIMARY KEY(account_id,phase,position),
 FOREIGN KEY(account_id,phase) REFERENCES account_usage(account_id,phase) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE account_exhaustion(
 account_id TEXT PRIMARY KEY NOT NULL REFERENCES coding_agent_accounts(id) ON DELETE CASCADE,
 at INTEGER NOT NULL CHECK(at BETWEEN 0 AND 9007199254740991),
 model TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE account_leases(
 run_id TEXT PRIMARY KEY NOT NULL,
 account_id TEXT NOT NULL REFERENCES coding_agent_accounts(id) ON DELETE RESTRICT,
 provider TEXT NOT NULL CHECK(provider IN ('codex','claude','opencode','antigravity')),
 model TEXT NOT NULL, home TEXT NOT NULL
);
CREATE INDEX account_leases_account ON account_leases(account_id,run_id);
CREATE TABLE projects(
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 100),
    path TEXT NOT NULL CHECK(length(path) BETWEEN 1 AND 2000),
    source_mode TEXT NOT NULL CHECK(source_mode IN ('remote','local')),
    base_branch TEXT NOT NULL CHECK(length(base_branch)>0),
    description TEXT NOT NULL CHECK(length(description)<=500),
    origin TEXT NOT NULL,
    source_plugin_id TEXT,
    source_name TEXT,
    source_instance_id TEXT,
    source_item_id TEXT,
    revision TEXT NOT NULL CHECK(length(revision)>0),
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
    updated_at INTEGER NOT NULL,
    CHECK((source_plugin_id IS NULL AND source_name IS NULL AND source_instance_id IS NULL AND source_item_id IS NULL)
       OR (source_plugin_id IS NOT NULL AND source_name IS NOT NULL AND source_instance_id IS NOT NULL AND source_item_id IS NOT NULL))
);
CREATE INDEX projects_updated ON projects(updated_at DESC,id);
CREATE INDEX projects_source ON projects(source_plugin_id,source_item_id);
CREATE TABLE nodes(
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 100),
    revision TEXT NOT NULL CHECK(length(revision)>0),
    local INTEGER NOT NULL CHECK(local IN (0,1)),
    accepting INTEGER NOT NULL CHECK(accepting IN (0,1)),
    revoked INTEGER NOT NULL CHECK(revoked IN (0,1)),
    cap_os TEXT NOT NULL,
    cap_arch TEXT NOT NULL,
    backend TEXT NOT NULL CHECK(backend IN ('firecracker','native')),
    kvm INTEGER NOT NULL CHECK(kvm IN (0,1)),
    ublk INTEGER NOT NULL CHECK(ublk IN (0,1)),
    native_mode_protocol INTEGER NOT NULL,
    capacity_cpu INTEGER NOT NULL CHECK(capacity_cpu BETWEEN 0 AND 1099511627776),
    capacity_memory_mi_b INTEGER NOT NULL CHECK(capacity_memory_mi_b BETWEEN 0 AND 1099511627776),
    capacity_disk_mi_b INTEGER NOT NULL CHECK(capacity_disk_mi_b BETWEEN 0 AND 1099511627776),
    capacity_disk_total_mi_b INTEGER NOT NULL CHECK(capacity_disk_total_mi_b BETWEEN 0 AND 1099511627776),
    limit_cpu INTEGER NOT NULL CHECK(limit_cpu BETWEEN 1 AND 4096),
    limit_memory_mi_b INTEGER NOT NULL CHECK(limit_memory_mi_b BETWEEN 128 AND 1073741824),
    limit_disk_mi_b INTEGER NOT NULL CHECK(limit_disk_mi_b BETWEEN 128 AND 1099511627776),
    slots INTEGER CHECK(slots IS NULL OR slots BETWEEN 1 AND 4096),
    runtime_slots INTEGER CHECK(runtime_slots IS NULL OR runtime_slots BETWEEN 1 AND 4096),
    native_enabled INTEGER NOT NULL CHECK(native_enabled IN (0,1)),
    native_mode_request TEXT CHECK(native_mode_request IS NULL OR json_valid(native_mode_request)),
    native_mode_observed TEXT CHECK(native_mode_observed IS NULL OR json_valid(native_mode_observed)),
    native_mode_proposal TEXT CHECK(native_mode_proposal IS NULL OR json_valid(native_mode_proposal)),
    native_mode_status TEXT CHECK(native_mode_status IS NULL OR native_mode_status IN ('pending','applied','failed')),
    exclusive_reservations INTEGER NOT NULL CHECK(exclusive_reservations IN (0,1)),
    usage TEXT CHECK(usage IS NULL OR json_valid(usage)),
    budget_error TEXT ,
    pressure TEXT ,
    execution_ready INTEGER NOT NULL CHECK(execution_ready IN (0,1)),
    maintenance TEXT ,
    maintenance_error TEXT ,
    maintenance_generation TEXT ,
    maintenance_started_at INTEGER CHECK(maintenance_started_at IS NULL OR maintenance_started_at BETWEEN 0 AND 9007199254740991),
    image_digest TEXT ,
    update_error TEXT ,
    runtime_id TEXT NOT NULL,
    last_seen INTEGER CHECK(last_seen IS NULL OR last_seen BETWEEN 0 AND 9007199254740991),
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
    storage_generation INTEGER NOT NULL DEFAULT 0 CHECK(storage_generation BETWEEN 0 AND 9007199254740991),
    storage_cache_mi_b INTEGER NOT NULL,
    storage_memory_cache_mi_b INTEGER NOT NULL,
    storage_reserve_mi_b INTEGER NOT NULL,
    storage_reserve_percent INTEGER NOT NULL,
    storage_backup_seconds INTEGER NOT NULL,
    storage_max_dirty_seconds INTEGER NOT NULL,
    disk_growth_protocol INTEGER ,
    retained_runs TEXT CHECK(retained_runs IS NULL OR json_valid(retained_runs)),
    disk_capacity TEXT CHECK(disk_capacity IS NULL OR json_valid(disk_capacity)),
    updated_at INTEGER NOT NULL,
    vm_disks INTEGER NOT NULL DEFAULT 0 CHECK(vm_disks IN (0,1))
);
CREATE INDEX nodes_inventory ON nodes(updated_at DESC,id);
CREATE TABLE node_tags(
    node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    system INTEGER NOT NULL CHECK(system IN (0,1)),
    position INTEGER NOT NULL CHECK(position>=0),
    tag TEXT NOT NULL CHECK(length(tag) BETWEEN 1 AND 40 AND tag NOT GLOB '*[^A-Za-z0-9_:./-]*'),
    PRIMARY KEY(node_id,system,position)
) WITHOUT ROWID;
CREATE TABLE node_trusted_accounts(
    node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 99),
    account_id TEXT NOT NULL CHECK(length(account_id) BETWEEN 1 AND 200),
    PRIMARY KEY(node_id,position)
) WITHOUT ROWID;
CREATE TABLE node_reviewed_agents(
    node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position>=0),
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED,
    PRIMARY KEY(node_id,position)
) WITHOUT ROWID;
CREATE TABLE placements(
    id TEXT PRIMARY KEY NOT NULL CHECK(length(id)>0),
    run_id TEXT NOT NULL,
    -- Keep historical ownership when its conversation is purged, like the old records.
    live_run_id TEXT REFERENCES runs(id) ON DELETE SET NULL CHECK(live_run_id IS NULL OR live_run_id=run_id),
    node_id TEXT NOT NULL CHECK(length(node_id)>0),
    -- The virtual development runner is usable before its first inventory observation.
    inventory_node_id TEXT GENERATED ALWAYS AS (nullif(node_id,'00000000-0000-4000-8000-000000000002')) VIRTUAL REFERENCES nodes(id),
    role TEXT NOT NULL CHECK(role IN ('execution','destination')),
    cpu INTEGER NOT NULL CHECK(cpu BETWEEN 1 AND 4096),
    memory_mi_b INTEGER NOT NULL CHECK(memory_mi_b BETWEEN 128 AND 1073741824),
    disk_mi_b INTEGER NOT NULL CHECK(disk_mi_b BETWEEN 0 AND 1099511627776),
    runtime_id TEXT NOT NULL,
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
CREATE INDEX placements_run ON placements(run_id);
CREATE INDEX placements_live_run ON placements(live_run_id) WHERE live_run_id IS NOT NULL;
CREATE INDEX placements_node ON placements(node_id);
CREATE TABLE attempts(
    id TEXT PRIMARY KEY NOT NULL REFERENCES placements(id) ON DELETE CASCADE,
    lease_expires_at INTEGER CHECK(lease_expires_at BETWEEN 0 AND 9007199254740991),
    released INTEGER NOT NULL CHECK(released IN (0,1)),
    native_mode TEXT CHECK(native_mode IN ('protected','administrator')),
    native_generation TEXT,
    additional_disk_mi_b INTEGER NOT NULL CHECK(additional_disk_mi_b BETWEEN 0 AND 1099511627776),
    disk_materialized INTEGER NOT NULL CHECK(disk_materialized IN (0,1)),
    released_at INTEGER CHECK(released_at BETWEEN 0 AND 9007199254740991),
    lease_required INTEGER NOT NULL CHECK(lease_required IN (0,1)),
    lease_duration_ms INTEGER CHECK(lease_duration_ms BETWEEN 0 AND 9007199254740991),
    CHECK(native_mode IS NOT NULL OR native_generation IS NULL)
) WITHOUT ROWID;
CREATE INDEX attempts_released ON attempts(released_at);
CREATE TABLE exclusive_reservations(
    id TEXT PRIMARY KEY NOT NULL,
    node_id TEXT NOT NULL REFERENCES nodes(id),
    owner_run_id TEXT NOT NULL,
    live_owner_run_id TEXT REFERENCES runs(id) ON DELETE SET NULL CHECK(live_owner_run_id IS NULL OR live_owner_run_id=owner_run_id),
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
CREATE INDEX exclusive_live_owner_run ON exclusive_reservations(live_owner_run_id) WHERE live_owner_run_id IS NOT NULL;
CREATE INDEX exclusive_live_owner_attempt ON exclusive_reservations(live_owner_attempt_id) WHERE live_owner_attempt_id IS NOT NULL;
CREATE INDEX exclusive_pending ON exclusive_reservations(node_id,queue_order) WHERE state IN ('queued','acquiring','acquired','releasing');
CREATE INDEX exclusive_owner ON exclusive_reservations(owner_run_id,created_at DESC);
CREATE TABLE exclusive_members(
    reservation_id TEXT NOT NULL REFERENCES exclusive_reservations(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 15),
    run_id TEXT NOT NULL,
    live_run_id TEXT REFERENCES runs(id) ON DELETE SET NULL CHECK(live_run_id IS NULL OR live_run_id=run_id),
    attempt_id TEXT NOT NULL,
    live_attempt_id TEXT REFERENCES attempts(id) ON DELETE SET NULL CHECK(live_attempt_id IS NULL OR live_attempt_id=attempt_id),
    PRIMARY KEY(reservation_id,position), UNIQUE(reservation_id,run_id)
) WITHOUT ROWID;
CREATE INDEX exclusive_members_live_run ON exclusive_members(live_run_id) WHERE live_run_id IS NOT NULL;
CREATE INDEX exclusive_members_live_attempt ON exclusive_members(live_attempt_id) WHERE live_attempt_id IS NOT NULL;
CREATE TABLE exclusive_paused_runs(
    reservation_id TEXT NOT NULL REFERENCES exclusive_reservations(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position>=0),
    run_id TEXT NOT NULL,
    live_run_id TEXT REFERENCES runs(id) ON DELETE SET NULL CHECK(live_run_id IS NULL OR live_run_id=run_id),
    PRIMARY KEY(reservation_id,position)
) WITHOUT ROWID;
CREATE INDEX exclusive_paused_live_run ON exclusive_paused_runs(live_run_id) WHERE live_run_id IS NOT NULL;
CREATE TABLE exclusive_sequence(
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    queue_order INTEGER NOT NULL CHECK(queue_order BETWEEN 0 AND 9007199254740991),
    epoch INTEGER NOT NULL CHECK(epoch BETWEEN 0 AND 9007199254740991)
);
CREATE TABLE agents(
 id TEXT PRIMARY KEY NOT NULL,
 name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 100),
 provider TEXT NOT NULL CHECK(provider IN ('codex','claude','opencode','antigravity')),
 description TEXT NOT NULL CHECK(length(description)<=500),
 model TEXT NOT NULL CHECK(length(model)<=100),
 reasoning TEXT NOT NULL CHECK(length(reasoning)<=40),
 speed TEXT NOT NULL CHECK(length(speed)<=40),
 instructions TEXT NOT NULL CHECK(length(instructions)<=20000),
 timeout_minutes INTEGER NOT NULL CHECK(timeout_minutes BETWEEN 0 AND 720),
 revision TEXT NOT NULL CHECK(length(revision)>0),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 updated_at INTEGER NOT NULL,
 avatar_status TEXT CHECK(avatar_status IN ('generating','ready','failed')),
 avatar_revision TEXT,
 avatar_url TEXT,
 avatar_error TEXT,
 CHECK((avatar_status IS NULL AND avatar_revision IS NULL AND avatar_url IS NULL AND avatar_error IS NULL) OR (avatar_status IS NOT NULL AND avatar_revision IS NOT NULL))
);
CREATE INDEX agents_updated ON agents(updated_at DESC,id);
CREATE TABLE agent_account_access(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 account_id TEXT NOT NULL CHECK(length(account_id) BETWEEN 1 AND 100),
 access_id TEXT NOT NULL CHECK(length(access_id) BETWEEN 1 AND 300),
 granted_at INTEGER NOT NULL CHECK(granted_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(agent_id,account_id)
) WITHOUT ROWID;
CREATE INDEX agent_account_access_account ON agent_account_access(account_id);
CREATE TABLE coding_agent_configurations(
 scope TEXT NOT NULL,
 provider TEXT NOT NULL CHECK(provider IN ('codex','claude','opencode','antigravity')),
 agent_id TEXT REFERENCES agents(id) ON DELETE CASCADE,
 document TEXT NOT NULL,
 presentation TEXT NOT NULL,
 removed TEXT NOT NULL CHECK(json_valid(removed) AND json_type(removed)='array'),
 revision TEXT NOT NULL,
 legacy_baseline TEXT CHECK(legacy_baseline IS NULL OR (json_valid(legacy_baseline) AND json_type(legacy_baseline)='object')),
 PRIMARY KEY(scope,provider),
 CHECK(scope=coalesce(agent_id,''))
);
CREATE TABLE mcp_servers(
 id TEXT PRIMARY KEY NOT NULL,
 name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 100),
 transport TEXT NOT NULL CHECK(transport IN ('http','stdio')),
 url TEXT NOT NULL CHECK(length(url)<=2000),
 command TEXT NOT NULL CHECK(length(command)<=1000),
 auth TEXT NOT NULL CHECK(auth IN ('none','bearer','oauth')),
 client_id TEXT NOT NULL CHECK(length(client_id)<=500),
 allow_private_network INTEGER NOT NULL CHECK(allow_private_network IN (0,1)),
 enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
 all_tools INTEGER NOT NULL CHECK(all_tools IN (0,1)),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 revision INTEGER NOT NULL CHECK(revision BETWEEN 0 AND 9007199254740991),
 state TEXT NOT NULL CHECK(state IN ('untested','connected','needs-auth','error')),
 checked_at INTEGER CHECK(checked_at BETWEEN 0 AND 9007199254740991),
 error TEXT NOT NULL,
 updated_at INTEGER NOT NULL,
 CHECK(transport!='stdio' OR (length(trim(command))>0 AND auth='none'))
);
CREATE INDEX mcp_servers_updated ON mcp_servers(updated_at DESC,id);
CREATE TABLE mcp_args(server_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 99),value TEXT NOT NULL CHECK(length(value)<=4000),PRIMARY KEY(server_id,position)) WITHOUT ROWID;
CREATE TABLE mcp_scopes(server_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,position INTEGER NOT NULL CHECK(position>=0),value TEXT NOT NULL CHECK(length(value)>0),PRIMARY KEY(server_id,position)) WITHOUT ROWID;
CREATE TABLE mcp_enabled_tools(server_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 499),name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 200),PRIMARY KEY(server_id,position)) WITHOUT ROWID;
CREATE TABLE mcp_discovery_cache(server_id TEXT PRIMARY KEY NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,tools TEXT NOT NULL CHECK(json_valid(tools) AND json_type(tools)='array'));
CREATE TABLE mcp_credentials(server_id TEXT PRIMARY KEY NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,ciphertext BLOB NOT NULL CHECK(length(ciphertext)>=28)) WITHOUT ROWID;
CREATE TABLE mcp_run_grants(digest TEXT PRIMARY KEY NOT NULL,run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,message_id TEXT,workspace INTEGER NOT NULL CHECK(workspace IN (0,1)),installation INTEGER NOT NULL CHECK(installation IN (0,1)),expires_at INTEGER) WITHOUT ROWID;
CREATE INDEX mcp_run_grants_run ON mcp_run_grants(run_id);
CREATE TABLE mcp_grant_servers(digest TEXT NOT NULL REFERENCES mcp_run_grants(digest) ON DELETE CASCADE,server_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,revision INTEGER NOT NULL CHECK(revision>=0),all_tools INTEGER NOT NULL CHECK(all_tools IN (0,1)),PRIMARY KEY(digest,server_id)) WITHOUT ROWID;
CREATE TABLE mcp_grant_tools(digest TEXT NOT NULL,server_id TEXT NOT NULL,position INTEGER NOT NULL CHECK(position>=0),name TEXT NOT NULL,PRIMARY KEY(digest,server_id,position),FOREIGN KEY(digest,server_id) REFERENCES mcp_grant_servers(digest,server_id) ON DELETE CASCADE) WITHOUT ROWID;
CREATE TABLE mcp_pending_oauth(digest TEXT PRIMARY KEY NOT NULL,server_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,revision INTEGER NOT NULL CHECK(revision>=0),session TEXT NOT NULL,nonce TEXT NOT NULL,native INTEGER NOT NULL CHECK(native IN (0,1)),expires_at INTEGER NOT NULL,callback BLOB CHECK(callback IS NULL OR length(callback)>=28)) WITHOUT ROWID;
CREATE INDEX mcp_pending_server_session ON mcp_pending_oauth(server_id,session);
CREATE TABLE plugin_instances(
 id TEXT PRIMARY KEY NOT NULL CHECK(length(id)=36),
 plugin_id TEXT NOT NULL REFERENCES plugin_packages(id) CHECK(length(plugin_id) BETWEEN 1 AND 80),
 name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 100),
 enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
 revision TEXT NOT NULL CHECK(length(revision)>0),
 settings TEXT NOT NULL CHECK(json_valid(settings) AND json_type(settings)='object'),
 secret_keys TEXT NOT NULL CHECK(json_valid(secret_keys) AND json_type(secret_keys)='array'),
 owner_access_id TEXT,
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
 state TEXT NOT NULL DEFAULT 'disconnected' CHECK(state IN ('disconnected','connecting','connected','needs_review','ready')),
 state_message TEXT,
 state_updated_at INTEGER
) WITHOUT ROWID;
CREATE INDEX plugin_instances_updated ON plugin_instances(updated_at DESC,id);
CREATE INDEX plugin_instances_package ON plugin_instances(plugin_id,id);
CREATE TABLE external_delegations(
 instance_id TEXT PRIMARY KEY NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 agent_id TEXT NOT NULL REFERENCES agents(id),
 project_id TEXT REFERENCES projects(id),
 granted_access TEXT NOT NULL CHECK(json_valid(granted_access) AND json_type(granted_access)='object'),
 native_authority TEXT CHECK(native_authority IS NULL OR (json_valid(native_authority) AND json_type(native_authority)='object')),
 access_mode TEXT NOT NULL CHECK(access_mode IN ('allowlist','requests','everyone')),
 max_messages_per_hour INTEGER NOT NULL CHECK(max_messages_per_hour BETWEEN 1 AND 100),
 max_per_person_per_hour INTEGER NOT NULL CHECK(max_per_person_per_hour BETWEEN 1 AND 50)
) WITHOUT ROWID;
CREATE INDEX external_delegations_agent ON external_delegations(agent_id,instance_id);
CREATE INDEX external_delegations_project ON external_delegations(project_id,instance_id);
CREATE TABLE instance_people(
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 user_id TEXT NOT NULL CHECK(length(user_id) BETWEEN 1 AND 64),
 name TEXT NOT NULL CHECK(length(name)<=100),
 position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 99),
 PRIMARY KEY(instance_id,user_id), UNIQUE(instance_id,position)
) WITHOUT ROWID;
CREATE TABLE plugin_packages(
 id TEXT PRIMARY KEY NOT NULL CHECK(length(id) BETWEEN 1 AND 80),
 active_version TEXT,
 revision TEXT NOT NULL CHECK(length(revision)>0),
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
 FOREIGN KEY(id,active_version) REFERENCES plugin_versions(plugin_id,version) DEFERRABLE INITIALLY DEFERRED
) WITHOUT ROWID;
CREATE TABLE plugin_versions(
 plugin_id TEXT NOT NULL REFERENCES plugin_packages(id) ON DELETE CASCADE,
 version TEXT NOT NULL CHECK(length(version) BETWEEN 1 AND 80),
 digest TEXT NOT NULL CHECK(length(digest)=64),
 PRIMARY KEY(plugin_id,version)
) WITHOUT ROWID;
CREATE TABLE plugin_approvals(
 plugin_id TEXT NOT NULL,
 version TEXT NOT NULL,
 digest TEXT NOT NULL CHECK(length(digest)=64),
 PRIMARY KEY(plugin_id,version),
 FOREIGN KEY(plugin_id,version) REFERENCES plugin_versions(plugin_id,version) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE plugin_requests(
 id TEXT PRIMARY KEY NOT NULL CHECK(length(id)=36),
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 user_id TEXT NOT NULL CHECK(length(user_id) BETWEEN 1 AND 64),
 name TEXT NOT NULL CHECK(length(name)<=100),
 status TEXT NOT NULL CHECK(status IN ('pending','denied')),
 mentions INTEGER NOT NULL CHECK(mentions BETWEEN 1 AND 4294967295),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
 UNIQUE(instance_id,user_id)
) WITHOUT ROWID;
CREATE INDEX plugin_requests_updated ON plugin_requests(updated_at DESC,id);
CREATE TABLE plugin_activity(
 id TEXT PRIMARY KEY NOT NULL CHECK(length(id)=36),
 delivery_id TEXT NOT NULL,
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 chat_id TEXT NOT NULL,
 user_id TEXT NOT NULL,
 name TEXT NOT NULL,
 preview TEXT NOT NULL CHECK(length(preview)<=200),
 status TEXT NOT NULL CHECK(status IN ('working','replied','failed','stopped')),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
CREATE INDEX plugin_activity_recent ON plugin_activity(instance_id,created_at DESC,id);
CREATE INDEX plugin_activity_delivery ON plugin_activity(delivery_id,id);
CREATE TABLE plugin_timers(
 id TEXT PRIMARY KEY NOT NULL CHECK(length(id)=36),
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 revision TEXT NOT NULL CHECK(length(revision)>0),
 name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 64),
 payload TEXT NOT NULL CHECK(json_valid(payload) AND length(CAST(payload AS BLOB))<=4096),
 at INTEGER NOT NULL CHECK(at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
CREATE INDEX plugin_timers_due ON plugin_timers(instance_id,at,id);
CREATE TABLE plugin_events(
 id TEXT PRIMARY KEY NOT NULL,
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 revision TEXT NOT NULL CHECK(length(revision)>0),
 name TEXT NOT NULL,
 payload TEXT NOT NULL CHECK(json_valid(payload)),
 author_id TEXT CHECK(author_id IS NULL OR length(author_id) BETWEEN 1 AND 64),
 attempts INTEGER NOT NULL CHECK(attempts BETWEEN 0 AND 5),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 next_attempt_at INTEGER NOT NULL CHECK(next_attempt_at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
CREATE INDEX plugin_events_instance ON plugin_events(instance_id,created_at,id,next_attempt_at);
CREATE TABLE plugin_deliveries(
 id TEXT PRIMARY KEY NOT NULL,
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 revision TEXT NOT NULL CHECK(length(revision)>0),
 chat_id TEXT NOT NULL,
 thread TEXT NOT NULL,
 user_id TEXT NOT NULL CHECK(length(user_id) BETWEEN 1 AND 64),
 reply TEXT NOT NULL CHECK(json_valid(reply)),
 state TEXT NOT NULL CHECK(json_valid(state)),
 asked TEXT NOT NULL CHECK(json_valid(asked) AND json_type(asked)='array'),
 question_retry_at TEXT NOT NULL CHECK(json_valid(question_retry_at) AND json_type(question_retry_at)='object'),
 progress_at INTEGER NOT NULL CHECK(progress_at BETWEEN 0 AND 9007199254740991),
 attempts INTEGER NOT NULL CHECK(attempts BETWEEN 0 AND 5),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 next_attempt_at INTEGER NOT NULL CHECK(next_attempt_at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
CREATE INDEX plugin_deliveries_instance ON plugin_deliveries(instance_id,created_at,id,next_attempt_at);
CREATE TABLE plugin_http_receipts(
 id TEXT PRIMARY KEY NOT NULL,
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 fingerprint TEXT NOT NULL CHECK(length(fingerprint)=64),
 response TEXT CHECK(response IS NULL OR json_valid(response)),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
CREATE INDEX plugin_http_receipts_instance ON plugin_http_receipts(instance_id,id);
CREATE TABLE plugin_storage(
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 key TEXT NOT NULL CHECK(length(key) BETWEEN 1 AND 200),
 value TEXT NOT NULL CHECK(json_valid(value) AND length(CAST(value AS BLOB))<=65536),
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(instance_id,key)
) WITHOUT ROWID;
CREATE TABLE plugin_hook_events(
 id TEXT PRIMARY KEY NOT NULL,
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 revision TEXT NOT NULL,
 package_digest TEXT NOT NULL CHECK(length(package_digest)=64),
 external_id TEXT NOT NULL CHECK(length(external_id) BETWEEN 1 AND 200),
 name TEXT NOT NULL,
 payload TEXT NOT NULL CHECK(json_valid(payload) AND json_type(payload)='object' AND length(CAST(payload AS BLOB))<=262144),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
CREATE INDEX plugin_hook_events_instance ON plugin_hook_events(instance_id,created_at,id);
CREATE TABLE plugin_hook_receipts(
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 external_id TEXT NOT NULL CHECK(length(external_id) BETWEEN 1 AND 200),
 expires_at INTEGER NOT NULL,
 PRIMARY KEY(instance_id,external_id)
) WITHOUT ROWID;
CREATE INDEX plugin_hook_receipts_expiry ON plugin_hook_receipts(expires_at);
CREATE TABLE agent_permissions(
 agent_id TEXT PRIMARY KEY NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 backend TEXT NOT NULL CHECK(backend IN ('auto','firecracker','native')),
 sandbox TEXT NOT NULL CHECK(sandbox IN ('yolo','workspace-write','read-only')),
 installation INTEGER NOT NULL CHECK(installation IN (0,1)),
 delegation INTEGER NOT NULL CHECK(delegation IN (0,1)),
 all_projects INTEGER NOT NULL CHECK(all_projects IN (0,1)),
 all_skills INTEGER NOT NULL CHECK(all_skills IN (0,1)),
 all_nodes INTEGER NOT NULL CHECK(all_nodes IN (0,1)),
 all_mcps INTEGER NOT NULL CHECK(all_mcps IN (0,1))
) WITHOUT ROWID;
CREATE TABLE agent_projects(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE RESTRICT,
 position INTEGER NOT NULL CHECK(position>=0),
 PRIMARY KEY(agent_id,project_id), UNIQUE(agent_id,position)
) WITHOUT ROWID;
CREATE INDEX agent_projects_resource ON agent_projects(project_id,agent_id);
CREATE TABLE agent_skills(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 skill TEXT NOT NULL CHECK(length(skill)<=160),
 position INTEGER NOT NULL CHECK(position>=0),
 PRIMARY KEY(agent_id,skill), UNIQUE(agent_id,position)
) WITHOUT ROWID;
CREATE TABLE agent_nodes(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 node_id TEXT NOT NULL CHECK(length(node_id)=36),
 position INTEGER NOT NULL CHECK(position>=0),
 PRIMARY KEY(agent_id,node_id), UNIQUE(agent_id,position)
) WITHOUT ROWID;
CREATE INDEX agent_nodes_resource ON agent_nodes(node_id,agent_id);
CREATE TABLE agent_node_priorities(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 node_id TEXT NOT NULL,
 position INTEGER NOT NULL CHECK(position>=0),
 PRIMARY KEY(agent_id,node_id), UNIQUE(agent_id,position)
) WITHOUT ROWID;
CREATE TABLE agent_mcps(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 mcp_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE RESTRICT CHECK(length(mcp_id)=36),
 position INTEGER NOT NULL CHECK(position>=0),
 PRIMARY KEY(agent_id,mcp_id), UNIQUE(agent_id,position)
) WITHOUT ROWID;
CREATE INDEX agent_mcps_resource ON agent_mcps(mcp_id,agent_id);
CREATE TABLE agent_mcp_selections(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 mcp_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE RESTRICT CHECK(length(mcp_id)=36),
 PRIMARY KEY(agent_id,mcp_id)
) WITHOUT ROWID;
CREATE TABLE agent_mcp_tools(
 agent_id TEXT NOT NULL,
 mcp_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE RESTRICT,
 tool TEXT NOT NULL CHECK(length(tool) BETWEEN 1 AND 200),
 position INTEGER NOT NULL CHECK(position>=0),
 PRIMARY KEY(agent_id,mcp_id,tool), UNIQUE(agent_id,mcp_id,position),
 FOREIGN KEY(agent_id,mcp_id) REFERENCES agent_mcp_selections(agent_id,mcp_id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE instance_grants(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) CHECK(length(instance_id)=36),
 position INTEGER NOT NULL CHECK(position>=0),
 PRIMARY KEY(agent_id,instance_id), UNIQUE(agent_id,position)
) WITHOUT ROWID;
CREATE INDEX instance_grants_resource ON instance_grants(instance_id,agent_id);
CREATE TABLE agent_exclusive_nodes(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 node_id TEXT NOT NULL CHECK(length(node_id)=36),
 position INTEGER NOT NULL CHECK(position>=0),
 PRIMARY KEY(agent_id,node_id), UNIQUE(agent_id,position)
) WITHOUT ROWID;
CREATE INDEX agent_exclusive_nodes_resource ON agent_exclusive_nodes(node_id,agent_id);
CREATE TABLE plugin_contribution_grants(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 kind TEXT NOT NULL CHECK(kind IN ('tool','command','hook','runCredentials','instructions','condition','projectSource','skillSource')),
 name TEXT NOT NULL CHECK(length(name)<=200),
 PRIMARY KEY(agent_id,instance_id,kind,name)
) WITHOUT ROWID;
CREATE INDEX plugin_contribution_instances ON plugin_contribution_grants(instance_id,agent_id);
CREATE TABLE plugin_grant_resources(
 agent_id TEXT NOT NULL,
 instance_id TEXT NOT NULL,
 kind TEXT NOT NULL,
 name TEXT NOT NULL,
 resource_type TEXT NOT NULL CHECK(length(resource_type) BETWEEN 1 AND 40),
 resource_id TEXT NOT NULL CHECK(length(resource_id) BETWEEN 1 AND 200),
 PRIMARY KEY(agent_id,instance_id,kind,name,resource_type,resource_id),
 FOREIGN KEY(agent_id,instance_id,kind,name) REFERENCES plugin_contribution_grants(agent_id,instance_id,kind,name) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE plugin_credential_suppliers(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 plugin_id TEXT NOT NULL REFERENCES plugin_packages(id) ON DELETE CASCADE,
 instance_id TEXT REFERENCES plugin_instances(id) ON DELETE SET NULL,
 PRIMARY KEY(agent_id,plugin_id)
) WITHOUT ROWID;
CREATE TABLE hook_rules(
 id TEXT PRIMARY KEY NOT NULL,
 creator_account_id TEXT NOT NULL CHECK(length(creator_account_id) BETWEEN 1 AND 100),
 creator_access_id TEXT CHECK(creator_access_id IS NULL OR length(creator_access_id) BETWEEN 1 AND 300),
 creator_owner INTEGER NOT NULL CHECK(creator_owner IN (0,1)),
 revision TEXT NOT NULL CHECK(length(revision) BETWEEN 1 AND 100),
 version INTEGER NOT NULL CHECK(version>=1),
 disabled_at INTEGER CHECK(disabled_at BETWEEN 0 AND 9007199254740991),
 emergency_paused_at INTEGER CHECK(emergency_paused_at BETWEEN 0 AND 9007199254740991),
 budget_exhausted_at INTEGER CHECK(budget_exhausted_at BETWEEN 0 AND 9007199254740991),
 budget_reason TEXT CHECK(budget_reason IS NULL OR length(budget_reason)<=500),
 membership_ended_at INTEGER CHECK(membership_ended_at BETWEEN 0 AND 9007199254740991),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
CREATE INDEX hook_rules_creator ON hook_rules(creator_account_id);
CREATE TABLE hook_rule_versions(
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 version INTEGER NOT NULL CHECK(version>=1),
 definition TEXT NOT NULL CHECK(json_valid(definition) AND json_type(definition)='object' AND length(CAST(definition AS BLOB))<=524288),
 saved_by TEXT NOT NULL CHECK(length(saved_by) BETWEEN 1 AND 100),
 source TEXT NOT NULL CHECK(source IN ('app','publicMcp','installationAgent','duplicate','template','migration')),
 conversation_id TEXT CHECK(conversation_id IS NULL OR length(conversation_id) BETWEEN 1 AND 100),
 native_grant TEXT NOT NULL CHECK(json_valid(native_grant) AND json_type(native_grant)='object'),
 saved_at INTEGER NOT NULL CHECK(saved_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(rule_id,version)
) WITHOUT ROWID;
CREATE TABLE hook_rule_uses(
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 kind TEXT NOT NULL CHECK(kind IN ('executionAgent','startedAgent','hook','tool','cairnHook','clock')),
 agent_id TEXT NOT NULL,
 instance_id TEXT NOT NULL,
 name TEXT NOT NULL CHECK(length(name)<=200),
 PRIMARY KEY(rule_id,kind,agent_id,instance_id,name)
) WITHOUT ROWID;
CREATE INDEX hook_rule_uses_agent ON hook_rule_uses(agent_id,kind);
CREATE INDEX hook_rule_uses_instance ON hook_rule_uses(instance_id,kind);
CREATE TABLE hook_rule_schedules(
 rule_id TEXT PRIMARY KEY NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 next_run INTEGER CHECK(next_run BETWEEN 0 AND 9007199254740991),
 last_scheduled_for INTEGER CHECK(last_scheduled_for BETWEEN 0 AND 9007199254740991),
 fired_at INTEGER CHECK(fired_at BETWEEN 0 AND 9007199254740991),
 legacy_chain_depth INTEGER NOT NULL DEFAULT 0 CHECK(legacy_chain_depth BETWEEN 0 AND 8)
) WITHOUT ROWID;
CREATE INDEX hook_rule_schedules_due ON hook_rule_schedules(next_run) WHERE next_run IS NOT NULL;
CREATE TABLE hook_rule_admissions(
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 event_id TEXT NOT NULL,
 version INTEGER NOT NULL CHECK(version>=1),
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 event TEXT NOT NULL CHECK(json_valid(event) AND json_type(event)='object'),
 event_bytes INTEGER GENERATED ALWAYS AS(length(CAST(event AS BLOB))+length(CAST(fields AS BLOB))) STORED,
 fields TEXT NOT NULL CHECK(json_valid(fields) AND json_type(fields)='array'),
 created_at INTEGER NOT NULL,
 CHECK(length(CAST(event AS BLOB))+length(CAST(fields AS BLOB))<=983040),
 PRIMARY KEY(rule_id,event_id)
) WITHOUT ROWID;
CREATE INDEX hook_rule_admissions_order ON hook_rule_admissions(created_at,event_id);
CREATE TABLE hook_rule_triggerings(
 id TEXT PRIMARY KEY NOT NULL,
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 version INTEGER NOT NULL CHECK(version>=1),
 event_id TEXT NOT NULL CHECK(length(event_id) BETWEEN 1 AND 300),
 event TEXT NOT NULL CHECK(json_valid(event) AND json_type(event)='object'),
 event_bytes INTEGER GENERATED ALWAYS AS(length(CAST(event AS BLOB))) STORED,
 status TEXT NOT NULL CHECK(status IN ('running','waiting','retrying','completed','failed','stopped')),
 cursor TEXT NOT NULL CHECK(json_valid(cursor) AND json_type(cursor)='object'),
 pending TEXT CHECK(pending IS NULL OR json_valid(pending)),
 in_flight INTEGER NOT NULL CHECK(in_flight IN (0,1)),
 actions INTEGER NOT NULL CHECK(actions>=0),
 tool_calls INTEGER NOT NULL CHECK(tool_calls>=0),
 counted_at INTEGER CHECK(counted_at BETWEEN 0 AND 9007199254740991),
 verify INTEGER NOT NULL CHECK(verify IN (0,1)),
 verify_since INTEGER CHECK(verify_since BETWEEN 0 AND 9007199254740991),
 next_at INTEGER CHECK(next_at BETWEEN 0 AND 9007199254740991),
 lease_until INTEGER CHECK(lease_until BETWEEN 0 AND 9007199254740991),
 error TEXT CHECK(error IS NULL OR length(error)<=4000),
 recorded_bytes INTEGER NOT NULL DEFAULT 0 CHECK(recorded_bytes>=0 AND recorded_bytes<=1048576),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
 finished_at INTEGER CHECK(finished_at BETWEEN 0 AND 9007199254740991),
 UNIQUE(rule_id,event_id)
);
CREATE INDEX hook_rule_triggerings_rule ON hook_rule_triggerings(rule_id,created_at DESC);
CREATE INDEX hook_rule_triggerings_due ON hook_rule_triggerings(status,next_at);
CREATE INDEX hook_rule_triggerings_lease ON hook_rule_triggerings(status,lease_until);
CREATE INDEX hook_rule_triggerings_active ON hook_rule_triggerings(rule_id,version) WHERE status IN ('running','waiting','retrying');
CREATE TABLE hook_rule_receipts(
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 event_id TEXT NOT NULL,
 counted_at INTEGER CHECK(counted_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(rule_id,event_id)
) WITHOUT ROWID;
CREATE INDEX hook_rule_receipts_counted ON hook_rule_receipts(rule_id,counted_at) WHERE counted_at IS NOT NULL;
CREATE TABLE hook_rule_steps(
 triggering_id TEXT NOT NULL REFERENCES hook_rule_triggerings(id) ON DELETE CASCADE,
 position INTEGER NOT NULL CHECK(position>=0),
 node_id TEXT NOT NULL,
 label TEXT NOT NULL,
 kind TEXT NOT NULL,
 status TEXT NOT NULL CHECK(status IN ('running','completed','failed','retrying','waiting')),
 input TEXT CHECK(input IS NULL OR json_valid(input)),
 result TEXT CHECK(result IS NULL OR json_valid(result)),
 error TEXT CHECK(error IS NULL OR length(error)<=4000),
 attempts INTEGER NOT NULL CHECK(attempts>=1),
 started_at INTEGER NOT NULL CHECK(started_at BETWEEN 0 AND 9007199254740991),
 finished_at INTEGER CHECK(finished_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(triggering_id,position)
) WITHOUT ROWID;
CREATE INDEX hook_rule_steps_latest ON hook_rule_steps(triggering_id,node_id,position DESC) WHERE status='completed';
CREATE TABLE hook_rule_values(
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 40),
 value TEXT NOT NULL CHECK(json_valid(value) AND length(CAST(value AS BLOB))<=65536),
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(rule_id,name)
) WITHOUT ROWID;
CREATE TABLE hook_rule_quiet_hours(
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 hour INTEGER NOT NULL CHECK(hour>=0),
 count INTEGER NOT NULL CHECK(count>=0),
 not_admitted INTEGER NOT NULL DEFAULT 0 CHECK(not_admitted>=0),
 CHECK(count+not_admitted>=1),
 PRIMARY KEY(rule_id,hour)
) WITHOUT ROWID;
CREATE TABLE conversation_writers(
 chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 account_id TEXT CHECK(account_id IS NULL OR length(account_id) BETWEEN 1 AND 100),
 agent_id TEXT NOT NULL,
 plugin_instructions TEXT NOT NULL,
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 instruction_tainted INTEGER NOT NULL DEFAULT 0 CHECK(instruction_tainted IN (0,1)),
 reached_at INTEGER CHECK(reached_at BETWEEN 0 AND 9007199254740991),
 reached_by TEXT CHECK(reached_by IN ('person','rule','agent','unknown')),
 reached_account_id TEXT CHECK(reached_account_id IS NULL OR length(reached_account_id) BETWEEN 1 AND 100),
 reached_rule_id TEXT CHECK(reached_rule_id IS NULL OR length(reached_rule_id) BETWEEN 1 AND 100),
 CHECK((reached_by IS 'person')=(reached_account_id IS NOT NULL)),
 CHECK((reached_by IS 'rule')=(reached_rule_id IS NOT NULL))
) WITHOUT ROWID;
CREATE INDEX conversation_writers_agent ON conversation_writers(agent_id);
CREATE TABLE conversation_entry_writers(
 message_id TEXT PRIMARY KEY NOT NULL REFERENCES chat_messages(id) ON DELETE CASCADE,
 chat_id TEXT NOT NULL,
 digest TEXT NOT NULL CHECK(length(digest)=64),
 writer TEXT NOT NULL CHECK(writer IN ('person','rule','agent','unknown')),
 account_id TEXT,
 rule_id TEXT,
 written_at INTEGER NOT NULL CHECK(written_at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
CREATE INDEX conversation_entry_writers_chat ON conversation_entry_writers(chat_id);
CREATE TABLE conversation_turn_entries(
 run_id TEXT NOT NULL,
 message_id TEXT NOT NULL,
 grant_digest TEXT,
 instruction_source TEXT NOT NULL CHECK(json_valid(instruction_source)),
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 PRIMARY KEY(run_id,message_id)
) WITHOUT ROWID;
CREATE INDEX conversation_turn_entries_chat ON conversation_turn_entries(chat_id);
CREATE TABLE conversation_skill_sources(
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 scope TEXT NOT NULL,
 name TEXT NOT NULL,
 path TEXT NOT NULL,
 revision TEXT NOT NULL,
 writer_key INTEGER NOT NULL,
 PRIMARY KEY(chat_id,scope,name,path,revision)
) WITHOUT ROWID;
CREATE TABLE agent_instruction_writers(
 key INTEGER PRIMARY KEY,
 agent_id TEXT NOT NULL,
 digest TEXT NOT NULL CHECK(length(digest)=64),
 writer TEXT NOT NULL CHECK(writer IN ('person','rule','agent','unknown')),
 account_id TEXT,
 written_at INTEGER NOT NULL CHECK(written_at BETWEEN 0 AND 9007199254740991)
);
CREATE INDEX agent_instruction_writers_agent ON agent_instruction_writers(agent_id,key);
CREATE TABLE native_instruction_writers(
 key INTEGER PRIMARY KEY,
 scope TEXT NOT NULL,
 provider TEXT NOT NULL,
 digest TEXT NOT NULL CHECK(length(digest)=64),
 writer TEXT NOT NULL CHECK(writer IN ('person','rule','agent','unknown')),
 account_id TEXT,
 written_at INTEGER NOT NULL CHECK(written_at BETWEEN 0 AND 9007199254740991)
);
CREATE INDEX native_instruction_writers_scope ON native_instruction_writers(scope,provider,key);
CREATE TABLE skill_writers(
 key INTEGER PRIMARY KEY,
 scope TEXT NOT NULL,
 root TEXT,
 name TEXT NOT NULL,
 revision TEXT NOT NULL,
 writer TEXT NOT NULL CHECK(writer IN ('person','rule','agent','unknown')),
 account_id TEXT,
 written_at INTEGER NOT NULL CHECK(written_at BETWEEN 0 AND 9007199254740991)
);
CREATE INDEX skill_writers_scope_name ON skill_writers(scope,name,key);
CREATE INDEX skill_writers_root_name ON skill_writers(root,name,key);
CREATE TABLE conversation_retention(singleton INTEGER PRIMARY KEY CHECK(singleton=1),inactivity_days INTEGER NOT NULL CHECK(inactivity_days BETWEEN 0 AND 36500));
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
    environment_state TEXT CHECK(environment_state IN ('cleaning','expired')),
    environment_expired_at INTEGER CHECK(environment_expired_at BETWEEN 0 AND 9007199254740991),
    environment_error TEXT,
    environment_retry_after INTEGER CHECK(environment_retry_after BETWEEN 0 AND 9007199254740991),
    account_id TEXT,
    persisted_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX conversations_run ON conversations(run_id) WHERE run_id IS NOT NULL;
CREATE INDEX conversations_live_agent ON conversations(live_agent_id) WHERE live_agent_id IS NOT NULL;
CREATE INDEX conversations_live_project ON conversations(live_project_id) WHERE live_project_id IS NOT NULL;
CREATE INDEX conversations_updated ON conversations(persisted_at DESC,id);
CREATE TABLE chat_messages(
    id TEXT PRIMARY KEY NOT NULL,
    chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    revision TEXT NOT NULL CHECK(length(revision)>0),
    text TEXT NOT NULL,
    provider TEXT NOT NULL CHECK(provider IN ('','codex','claude','opencode','antigravity')),
    model TEXT NOT NULL,
    reasoning TEXT NOT NULL,
    speed TEXT NOT NULL,
    mode TEXT NOT NULL CHECK(mode IN ('queue','steer')),
    status TEXT NOT NULL CHECK(status IN ('queued','sending','delivered','cancelled')),
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
    question_id TEXT,
    plan INTEGER NOT NULL DEFAULT 0 CHECK(plan IN (0,1))
);
CREATE INDEX chat_messages_chat ON chat_messages(chat_id,created_at);
CREATE INDEX chat_messages_pending ON chat_messages(chat_id,status,created_at);
CREATE TABLE message_attachments(
    message_id TEXT NOT NULL REFERENCES chat_messages(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 7),
    attachment_id TEXT NOT NULL,
    chat_id TEXT NOT NULL,
    name TEXT NOT NULL,
    size INTEGER NOT NULL CHECK(size BETWEEN 0 AND 41943040),
    media_type TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('image','file')),
    width INTEGER CHECK(width>0),
    height INTEGER CHECK(height>0),
    digest TEXT NOT NULL,
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
    PRIMARY KEY(message_id,position),
    UNIQUE(message_id,attachment_id)
) WITHOUT ROWID;
CREATE TABLE chat_questions(
    key INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE CHECK(length(id)>0),
    chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    blocking INTEGER NOT NULL CHECK(blocking IN (0,1)),
    source TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','answering','answered','cancelled')),
    created_at INTEGER CHECK(created_at BETWEEN 0 AND 9007199254740991),
    message_id TEXT,
    plan INTEGER NOT NULL DEFAULT 0 CHECK(plan IN (0,1))
);
CREATE INDEX chat_questions_chat ON chat_questions(chat_id,created_at,id);
CREATE INDEX chat_questions_run ON chat_questions(run_id,status);
CREATE TABLE question_import_metadata(
    question_id TEXT PRIMARY KEY NOT NULL REFERENCES chat_questions(id) ON DELETE CASCADE,
    expires INTEGER,
    metadata TEXT NOT NULL CHECK(json_valid(metadata) AND json_type(metadata)='object')
) WITHOUT ROWID;
CREATE TABLE question_fields(
    question_key INTEGER NOT NULL REFERENCES chat_questions(key) ON DELETE CASCADE,
    id TEXT NOT NULL CHECK(length(id) BETWEEN 1 AND 200),
    position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 19),
    title TEXT NOT NULL CHECK(length(title) BETWEEN 1 AND 10000),
    secret INTEGER NOT NULL CHECK(secret IN (0,1)),
    mode TEXT NOT NULL CHECK(mode IN ('single','multiple')),
    min_choices INTEGER CHECK(min_choices BETWEEN 1 AND 30),
    max_choices INTEGER CHECK(max_choices BETWEEN 1 AND 30),
    CHECK(min_choices IS NULL OR max_choices IS NULL OR min_choices<=max_choices),
    CHECK(mode!='single' OR max_choices IS NULL OR max_choices=1),
    PRIMARY KEY(question_key,id), UNIQUE(question_key,position)
) WITHOUT ROWID;
CREATE TABLE question_options(
    question_key INTEGER NOT NULL,
    field_id TEXT NOT NULL,
    id TEXT NOT NULL CHECK(length(id)<=200),
    position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 29),
    label TEXT NOT NULL CHECK(length(label) BETWEEN 1 AND 2000),
    description TEXT NOT NULL CHECK(length(description)<=4000),
    recommended INTEGER NOT NULL CHECK(recommended IN (0,1)),
    PRIMARY KEY(question_key,field_id,position),
    FOREIGN KEY(question_key,field_id) REFERENCES question_fields(question_key,id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE question_answers(
    message_id TEXT NOT NULL REFERENCES chat_messages(id) ON DELETE CASCADE,
    field_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('current','legacy')),
    comment TEXT,
    CHECK((kind='current' AND comment IS NOT NULL AND length(comment)<=10000)
       OR (kind='legacy' AND comment IS NULL)),
    PRIMARY KEY(message_id,field_id)
) WITHOUT ROWID;
CREATE TABLE question_answer_choices(
    message_id TEXT NOT NULL,
    field_id TEXT NOT NULL,
    position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 29),
    option_id TEXT NOT NULL,
    PRIMARY KEY(message_id,field_id,position),
    FOREIGN KEY(message_id,field_id) REFERENCES question_answers(message_id,field_id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE question_legacy_answer_items(
    message_id TEXT NOT NULL,
    field_id TEXT NOT NULL,
    position INTEGER NOT NULL CHECK(position>=0),
    text TEXT NOT NULL,
    PRIMARY KEY(message_id,field_id,position),
    FOREIGN KEY(message_id,field_id) REFERENCES question_answers(message_id,field_id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE question_answer_deliveries(
    message_id TEXT PRIMARY KEY NOT NULL REFERENCES chat_messages(id) ON DELETE CASCADE,
    text TEXT NOT NULL,
    private INTEGER NOT NULL CHECK(private IN (0,1))
);
CREATE TABLE hook_rule_conversations(
 chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 creator_account_id TEXT NOT NULL CHECK(length(creator_account_id) BETWEEN 1 AND 100),
 key TEXT CHECK(key IS NULL OR length(key) BETWEEN 1 AND 200),
 agent_id TEXT NOT NULL,
 rule_id TEXT NOT NULL,
 author TEXT CHECK(author IS NULL OR length(author) BETWEEN 1 AND 200),
 origin TEXT NOT NULL CHECK(json_valid(origin) AND json_type(origin)='object'),
 run_id TEXT,
 cursor INTEGER NOT NULL DEFAULT 0 CHECK(cursor>=0),
 watch TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(watch) AND json_type(watch)='object' AND length(watch)<=65536),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 UNIQUE(creator_account_id,key)
) WITHOUT ROWID;
CREATE INDEX hook_rule_conversations_rule ON hook_rule_conversations(rule_id);
CREATE INDEX hook_rule_migrated_history
 ON hook_rule_conversations(rule_id,created_at DESC,chat_id DESC)
 WHERE json_type(origin,'$.legacyRun')='object';
CREATE TABLE hook_rule_conversation_values(
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 40),
 value TEXT NOT NULL CHECK(json_valid(value) AND length(CAST(value AS BLOB))<=65536),
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(chat_id,name)
) WITHOUT ROWID;
CREATE TABLE hook_rule_turn_origins(
 message_id TEXT PRIMARY KEY NOT NULL,
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 origin TEXT NOT NULL CHECK(json_valid(origin) AND json_type(origin)='object'),
 depth INTEGER NOT NULL CHECK(depth BETWEEN 0 AND 8)
) WITHOUT ROWID;
CREATE INDEX hook_rule_turn_origins_chat ON hook_rule_turn_origins(chat_id);
CREATE TABLE hook_rule_chain_depths(
 chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 depth INTEGER NOT NULL CHECK(depth BETWEEN 0 AND 8)
) WITHOUT ROWID;
CREATE TABLE hook_rule_run_depths(
 run_id TEXT PRIMARY KEY NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
 depth INTEGER NOT NULL CHECK(depth BETWEEN 0 AND 8)
) WITHOUT ROWID;
CREATE TABLE hook_rule_reported_questions(
 question_id TEXT PRIMARY KEY NOT NULL REFERENCES chat_questions(id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE hook_rule_question_order(
 question_id TEXT PRIMARY KEY NOT NULL REFERENCES chat_questions(id) ON DELETE CASCADE,
 event_cursor INTEGER NOT NULL CHECK(event_cursor>=0)
) WITHOUT ROWID;
CREATE TABLE hook_rule_author_triggerings(
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 author TEXT NOT NULL CHECK(length(author) BETWEEN 1 AND 200),
 triggering_id TEXT NOT NULL,
 at INTEGER NOT NULL CHECK(at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(rule_id,author,triggering_id)
) WITHOUT ROWID;
CREATE INDEX hook_rule_author_triggerings_at ON hook_rule_author_triggerings(at);
CREATE TABLE hook_rule_conversation_counts(
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 triggering_id TEXT NOT NULL,
 position INTEGER NOT NULL CHECK(position>=0),
 counted_at INTEGER NOT NULL CHECK(counted_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(rule_id,triggering_id,position)
) WITHOUT ROWID;
CREATE TABLE attachment_quotas(
    chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    committed_bytes INTEGER NOT NULL DEFAULT 0 CHECK(committed_bytes >= 0),
    reserved_bytes INTEGER NOT NULL DEFAULT 0 CHECK(reserved_bytes >= 0),
    CHECK(committed_bytes + reserved_bytes <= 209715200)
) WITHOUT ROWID;
CREATE TABLE attachments(
    id TEXT NOT NULL CHECK(length(id) BETWEEN 32 AND 45),
    chat_id TEXT NOT NULL REFERENCES attachment_quotas(chat_id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK(length(name)>0),
    size INTEGER NOT NULL CHECK(size BETWEEN 0 AND 10485760),
    media_type TEXT NOT NULL CHECK(length(media_type)>0),
    kind TEXT NOT NULL CHECK(kind IN ('image','file')),
    digest TEXT NOT NULL CHECK(length(digest)=64 AND digest NOT GLOB '*[^0-9a-f]*'),
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
    width INTEGER CHECK(width BETWEEN 1 AND 4294967295),
    height INTEGER CHECK(height BETWEEN 1 AND 4294967295),
    storage_name TEXT NOT NULL CHECK(length(storage_name) BETWEEN 32 AND 82 AND instr(storage_name,'/')=0 AND instr(storage_name,char(92))=0),
    PRIMARY KEY(chat_id,id)
) WITHOUT ROWID;
CREATE INDEX attachments_order ON attachments(chat_id,created_at,id);
CREATE TABLE attachment_reservations(
    chat_id TEXT NOT NULL REFERENCES attachment_quotas(chat_id) ON DELETE CASCADE,
    id TEXT NOT NULL CHECK(length(id) BETWEEN 32 AND 45),
    token TEXT NOT NULL UNIQUE CHECK(length(token)=36),
    digest TEXT NOT NULL CHECK(length(digest)=64 AND digest NOT GLOB '*[^0-9a-f]*'),
    size INTEGER NOT NULL CHECK(size BETWEEN 0 AND 10485760),
    name TEXT NOT NULL CHECK(length(name)>0),
    expires_at INTEGER NOT NULL CHECK(expires_at BETWEEN 0 AND 9007199254740991),
    PRIMARY KEY(chat_id,id)
) WITHOUT ROWID;
CREATE INDEX attachment_reservations_expiry ON attachment_reservations(expires_at);
CREATE TRIGGER attachments_added AFTER INSERT ON attachments BEGIN
    UPDATE attachment_quotas SET committed_bytes=committed_bytes+NEW.size WHERE chat_id=NEW.chat_id;
END;
CREATE TRIGGER attachments_removed AFTER DELETE ON attachments BEGIN
    UPDATE attachment_quotas SET committed_bytes=committed_bytes-OLD.size WHERE chat_id=OLD.chat_id;
END;
CREATE TRIGGER attachment_reserved AFTER INSERT ON attachment_reservations BEGIN
    UPDATE attachment_quotas SET reserved_bytes=reserved_bytes+NEW.size WHERE chat_id=NEW.chat_id;
END;
CREATE TRIGGER attachment_released AFTER DELETE ON attachment_reservations BEGIN
    UPDATE attachment_quotas SET reserved_bytes=reserved_bytes-OLD.size WHERE chat_id=OLD.chat_id;
END;
CREATE TRIGGER attachments_immutable BEFORE UPDATE ON attachments BEGIN
    SELECT RAISE(ABORT,'Committed attachments are immutable');
END;
CREATE TRIGGER attachment_reservations_immutable BEFORE UPDATE OF chat_id,id,token,digest,size,name ON attachment_reservations BEGIN
    SELECT RAISE(ABORT,'Attachment reservation identity and bytes are immutable');
END;
CREATE TABLE account_read_starts(
    account_id TEXT PRIMARY KEY NOT NULL CHECK(length(account_id) BETWEEN 1 AND 200),
    started_at INTEGER NOT NULL CHECK(started_at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
CREATE TABLE account_reads(
    account_id TEXT NOT NULL CHECK(length(account_id) BETWEEN 1 AND 200),
    chat_id TEXT NOT NULL CHECK(length(chat_id) BETWEEN 32 AND 45),
    finished_at INTEGER NOT NULL CHECK(finished_at BETWEEN 0 AND 9007199254740991),
    PRIMARY KEY(account_id,chat_id)
) WITHOUT ROWID;
CREATE TABLE account_snoozes(
    account_id TEXT NOT NULL CHECK(length(account_id) BETWEEN 1 AND 200),
    chat_id TEXT NOT NULL CHECK(length(chat_id) BETWEEN 32 AND 45),
    finished_at INTEGER NOT NULL CHECK(finished_at BETWEEN 1 AND 9007199254740991),
    snoozed_until INTEGER NOT NULL CHECK(snoozed_until BETWEEN finished_at + 1 AND 9007199254740991),
    PRIMARY KEY(account_id,chat_id)
) WITHOUT ROWID;
CREATE TABLE artifacts(
 run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
 key TEXT NOT NULL CHECK(length(CAST(key AS BLOB)) BETWEEN 1 AND 160),
 PRIMARY KEY(run_id,key)
) WITHOUT ROWID;
CREATE TABLE artifact_versions(
 id TEXT PRIMARY KEY NOT NULL,
 run_id TEXT NOT NULL,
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
 FOREIGN KEY(run_id,key) REFERENCES artifacts(run_id,key) ON DELETE CASCADE,
 UNIQUE(run_id,key,version)
);
CREATE INDEX artifact_versions_run ON artifact_versions(run_id,created_at,id);
CREATE TABLE artifact_visibility(
 version_id TEXT PRIMARY KEY NOT NULL REFERENCES artifact_versions(id) ON DELETE CASCADE,
 visibility TEXT NOT NULL CHECK(visibility IN ('private','public')),
 public_token TEXT,
 public_url TEXT,
 CHECK((visibility='public' AND public_token IS NOT NULL AND public_url IS NOT NULL)
    OR (visibility='private' AND public_token IS NULL AND public_url IS NULL))
) WITHOUT ROWID;
CREATE UNIQUE INDEX artifact_visibility_public_token ON artifact_visibility(public_token) WHERE public_token IS NOT NULL;
CREATE TABLE skill_sources(
 scope TEXT NOT NULL,
 name TEXT NOT NULL,
 project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
 plugin_id TEXT NOT NULL,
 source TEXT NOT NULL,
 recorded_instance TEXT NOT NULL,
 location TEXT NOT NULL CHECK(json_valid(location) AND json_type(location)='object'),
 folder TEXT NOT NULL,
 version TEXT NOT NULL,
 label TEXT NOT NULL,
 url TEXT,
 imported_at INTEGER NOT NULL CHECK(imported_at BETWEEN 0 AND 9007199254740991),
 revision TEXT NOT NULL,
 PRIMARY KEY(scope,name),
 CHECK((scope='global' AND project_id IS NULL) OR (scope!='global' AND (project_id IS NULL OR scope=project_id)))
) WITHOUT ROWID;
CREATE TABLE skill_source_refs(
 scope TEXT NOT NULL,
 name TEXT NOT NULL,
 instance_id TEXT REFERENCES plugin_instances(id) ON DELETE SET NULL,
 PRIMARY KEY(scope,name),
 FOREIGN KEY(scope,name) REFERENCES skill_sources(scope,name) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE durable_wakeups(
    key INTEGER PRIMARY KEY,
    chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    id TEXT NOT NULL CHECK(length(id)>0),
    message_id TEXT,
    reason TEXT NOT NULL,
    seconds INTEGER NOT NULL CHECK(seconds BETWEEN 1 AND 86400),
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
    wake_at INTEGER NOT NULL CHECK(wake_at BETWEEN 0 AND 9007199254740991),
    group_mode TEXT CHECK(group_mode IN ('all','any')),
    time_kind TEXT CHECK(time_kind IN ('delay','at')),
    time_seconds INTEGER CHECK(time_seconds BETWEEN 1 AND 86400),
    time_date TEXT,
    observation TEXT CHECK(observation IS NULL OR json_valid(observation)),
    display TEXT CHECK(display IS NULL OR json_valid(display)),
    next_check_at INTEGER CHECK(next_check_at BETWEEN 0 AND 9007199254740991),
    last_error TEXT,
    CHECK((time_kind IS NULL AND time_seconds IS NULL AND time_date IS NULL) OR (time_kind='delay' AND time_seconds IS NOT NULL AND time_date IS NULL) OR (time_kind='at' AND time_date IS NOT NULL AND time_seconds IS NULL))
);
CREATE UNIQUE INDEX durable_wakeups_chat ON durable_wakeups(chat_id);
CREATE TABLE wait_conditions(
    wakeup_key INTEGER NOT NULL REFERENCES durable_wakeups(key) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position>=0),
    kind TEXT NOT NULL CHECK(kind IN ('run_finished','legacy_run_finished','task_finished','job_finished','delay','at','plugin')),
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
    CHECK((kind IN ('run_finished','legacy_run_finished') AND target_run_id IS NOT NULL AND target_chat_id IS NULL AND plugin_id IS NULL AND condition_type IS NULL AND project_id IS NULL AND plugin_input IS NULL)
       OR (kind='task_finished' AND target_chat_id IS NOT NULL AND target_run_id IS NULL AND plugin_id IS NULL AND condition_type IS NULL AND project_id IS NULL AND plugin_input IS NULL)
       OR (kind IN ('job_finished','delay','at') AND target_run_id IS NULL AND target_chat_id IS NULL AND plugin_id IS NULL AND condition_type IS NOT NULL AND project_id IS NULL AND plugin_input IS NULL)
       OR (kind='plugin' AND target_run_id IS NULL AND target_chat_id IS NULL AND plugin_id IS NOT NULL AND condition_type IS NOT NULL AND plugin_input IS NOT NULL)),
    PRIMARY KEY(wakeup_key,position)
) WITHOUT ROWID;
CREATE TABLE conversation_lineage(
    chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    requester_chat_id TEXT NOT NULL,
    requester_run_id TEXT NOT NULL,
    request_id TEXT
) WITHOUT ROWID;
CREATE UNIQUE INDEX conversation_lineage_request ON conversation_lineage(requester_chat_id,request_id);
CREATE TABLE background_jobs(
 request_id TEXT PRIMARY KEY NOT NULL,
 run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
 attempt_id TEXT NOT NULL,
 job_id TEXT UNIQUE,
 payload_hash TEXT NOT NULL,
 outcome TEXT CHECK(outcome IS NULL OR json_valid(outcome))
) WITHOUT ROWID;
CREATE INDEX background_jobs_run ON background_jobs(run_id,attempt_id);
CREATE TABLE conversation_engine_switches(
    chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    request_id TEXT NOT NULL,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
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
CREATE TABLE timeline_entries(
 run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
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
 PRIMARY KEY(run_id,id)
) WITHOUT ROWID;
CREATE INDEX timeline_entries_position ON timeline_entries(run_id,position);
CREATE INDEX timeline_entries_revision ON timeline_entries(run_id,revision);
CREATE TABLE timeline_state(
 run_id TEXT PRIMARY KEY NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
 state TEXT NOT NULL CHECK(json_valid(state) AND json_type(state)='object')
) WITHOUT ROWID;
PRAGMA user_version=39;
