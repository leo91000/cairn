-- A current answer alongside a retired answer, and a settled scheduled run.
INSERT INTO runs(id,task_id,status,trigger,created_at,recovery_pending,resume_available,resume_count,boundary)
VALUES ('run','00000000-0000-4000-8000-000000000001','succeeded','chat',100,0,0,0,
        '{"sourceTaskId":"mission","sourceTaskPrompt":"Check the deployment","missionTurnId":"turn","retiredSharedCheckout":true,"backendMigration":null,"chatExecution":{"messageId":"turn"},"environmentState":"cleaning","environmentExpiredAt":130,"environmentExpirationCause":"storage-migration","restoredAt":90,"storage":{"mode":"on-demand","localBytes":4096}}');
-- A run admitted by a mission schedule, paused while its node saved it.
-- It ran on a native node, which never reported the storage its launch named.
INSERT INTO runs(id,task_id,status,trigger,created_at,recovery_pending,resume_available,resume_count,snapshot,boundary,placement_node_id,placement_node_state,dedupe)
VALUES ('mission-run','mission','failed','chat',90,0,0,0,
        '{"task":{"id":"mission","name":"Mission","worktree":true},"agent":{"id":"agent","name":"Agent","provider":"codex"}}',
        '{"environmentState":null,"storage":{"mode":"on-demand"}}','00000000-0000-4000-8000-000000000004','saving','mission:90');
INSERT INTO run_checkpoints VALUES ('run','{"migratedMissionWakeupId":"wait","antigravityReceiptConfirmed":true,"moveRecoveryReservation":"attempt","freshSession":true,"remainingMs":100}');
INSERT INTO records VALUES ('volume','node-volumes','{"nodeId":"00000000-0000-4000-8000-000000000002","storageMode":"on-demand"}',100),
                           ('native-volume','node-volumes','{"nodeId":"00000000-0000-4000-8000-000000000004","storageMode":"on-demand"}',100),
                           ('backup','node-backups','{"runId":"run"}',100),
                           ('grant','node-disk-grants','{"runId":"run"}',100),
                           ('retirement','environment-retirements','{"id":"retirement","runId":"run","cause":"storage-migration","nodes":[],"expiredAt":90,"isolated":false,"workspaces":[],"projects":[],"fenced":true,"local":true,"diskAttempts":[{"id":"attempt","nodeId":"node"}]}',100),
                           ('baseline','native-capacity-retirement-baselines','{"id":"baseline","diskCapacity":{"protocol":1,"capturedAt":100}}',100);
-- A native node whose saved disk observation names its protocol version.
INSERT INTO nodes(id,name,revision,local,accepting,revoked,cap_os,cap_arch,backend,kvm,ublk,native_mode_protocol,
                  capacity_cpu,capacity_memory_mi_b,capacity_disk_mi_b,capacity_disk_total_mi_b,limit_cpu,limit_memory_mi_b,
                  limit_disk_mi_b,native_enabled,exclusive_reservations,execution_ready,runtime_id,created_at,
                  storage_cache_mi_b,storage_memory_cache_mi_b,storage_reserve_mi_b,storage_reserve_percent,
                  storage_backup_seconds,storage_max_dirty_seconds,disk_capacity,updated_at)
VALUES ('00000000-0000-4000-8000-000000000004','Desk','revision',0,1,0,'linux','x86_64','native',0,0,1,
        8,16384,65536,65536,8,16384,65536,1,1,1,'runtime',100,0,0,10240,5,0,0,
        '{"protocol":1,"capturedAt":100,"usedBytes":1,"freeBytes":2,"ownedBytes":{},"retainedBytes":{},"requests":[]}',100);
INSERT INTO placements(id,run_id,node_id,role,cpu,memory_mi_b,disk_mi_b,runtime_id,created_at)
VALUES ('execution','run','00000000-0000-4000-8000-000000000002','execution',1,128,128,'runtime',100),
       ('destination','run','00000000-0000-4000-8000-000000000002','destination',1,128,128,'runtime',100);
INSERT INTO attempts(id,released,additional_disk_mi_b,disk_materialized,lease_required)
VALUES ('execution',1,0,1,0),('destination',0,0,0,1);
INSERT INTO conversations(id,slug,title,agent_id,run_id,paused,lifecycle,created_at,updated_at,revision,
                          session_restart_requested,cancelled_by_deletion,environment_state,environment_expired_at,account_id,persisted_at)
VALUES ('00000000-0000-4000-8000-000000000001','scheduled','Scheduled','agent','run',0,'active',100,100,
        'revision',1,0,'cleaning',130,'account',100);
-- A conversation deleted while restorable trash still existed.
INSERT INTO conversations(id,slug,title,agent_id,paused,lifecycle,created_at,updated_at,revision,
                          trashed_at,purge_at,previous_lifecycle,session_restart_requested,cancelled_by_deletion,persisted_at)
VALUES ('00000000-0000-4000-8000-000000000003','trashed','Trashed','agent',1,'trash',100,100,
        'revision',110,120,'active',0,0,110);
INSERT INTO chat_messages(id,chat_id,revision,text,provider,model,reasoning,speed,mode,status,created_at)
VALUES ('answer','00000000-0000-4000-8000-000000000001','revision','','','','','','queue','delivered',100);
INSERT INTO chat_questions(id,chat_id,run_id,blocking,source,status)
VALUES ('retired-question','00000000-0000-4000-8000-000000000001','run',1,'codex','pending');
INSERT INTO question_answers VALUES ('answer','retired','legacy',NULL),('answer','current','current','A comment');
INSERT INTO question_legacy_answer_items VALUES ('answer','retired',0,'Ambiguous input');
INSERT INTO question_answer_choices VALUES ('answer','current',0,'selected');
INSERT INTO question_answer_deliveries VALUES ('answer','Original private delivery text',1);
INSERT INTO durable_wakeups(chat_id,id,reason,seconds,created_at,wake_at)
VALUES ('00000000-0000-4000-8000-000000000001','wait','Wait for the result',1,100,1100);
INSERT INTO wait_conditions(wakeup_key,position,kind,target_run_id)
SELECT key,0,'legacy_run_finished','run' FROM durable_wakeups;
INSERT INTO hook_rules(id,creator_account_id,creator_owner,revision,version,created_at,updated_at)
VALUES ('rule','owner',1,'revision',1,100,100);
INSERT INTO hook_rule_versions(rule_id,version,definition,saved_by,source,native_grant,saved_at)
VALUES ('rule',1,'{"executionAgentId":"agent"}','owner','migration','{}',100);
INSERT INTO hook_rule_schedules(rule_id,next_run,legacy_chain_depth) VALUES ('rule',300,2);
INSERT INTO hook_rule_conversations(chat_id,creator_account_id,agent_id,rule_id,origin,run_id,created_at)
VALUES ('00000000-0000-4000-8000-000000000001','owner','agent','rule',
        '{"hook":"clock","ruleName":"Monitor","schedule":true,"retentionStartedAt":1,"legacyRun":{"status":"succeeded","finishedAt":125,"summary":"Healthy","outcome":{"status":"done"}}}',
        'run',100);
INSERT INTO coding_agent_configurations(scope,provider,document,presentation,removed,revision,legacy_baseline)
VALUES ('','codex','model = "configured"','model = "configured"','[]','revision','{"model":"previous"}');
INSERT INTO kv VALUES ('migration:mission-rule:mission','"rule"',NULL),
                      ('agent-access-rollout','{}',NULL),('retained-fixture','true',NULL);
CREATE TABLE release_migration_plugin_records(id TEXT PRIMARY KEY);
INSERT INTO release_migration_plugin_records VALUES ('retired-plugin');
CREATE TABLE release_migration_run_documents(id TEXT PRIMARY KEY);
INSERT INTO release_migration_run_documents VALUES ('retired-run');
