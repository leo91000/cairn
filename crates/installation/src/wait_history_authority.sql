-- Retained wait results are projected against current source authorization.
CREATE INDEX IF NOT EXISTS events_wait_history ON events(run_id)
    WHERE type IN ('chat.wait','chat.wait_ready','chat.wakeup');

CREATE TRIGGER IF NOT EXISTS wait_history_plugin_instances_update AFTER UPDATE OF enabled, revision, plugin_id ON plugin_instances
WHEN OLD.enabled IS NOT NEW.enabled OR OLD.revision IS NOT NEW.revision OR OLD.plugin_id IS NOT NEW.plugin_id
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_plugin_instances_delete AFTER DELETE ON plugin_instances
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_plugin_packages_update AFTER UPDATE OF active_version ON plugin_packages
WHEN OLD.active_version IS NOT NEW.active_version
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_plugin_packages_delete AFTER DELETE ON plugin_packages
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_projects_update AFTER UPDATE OF origin ON projects
WHEN OLD.origin IS NOT NEW.origin
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_projects_delete AFTER DELETE ON projects
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_agents_update AFTER UPDATE OF revision ON agents
WHEN OLD.revision IS NOT NEW.revision
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_agents_delete AFTER DELETE ON agents
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_conversations_update AFTER UPDATE OF lifecycle ON conversations
WHEN OLD.lifecycle IS NOT NEW.lifecycle
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_runs_delete AFTER DELETE ON runs
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_conversation_lineage_update AFTER UPDATE OF requester_chat_id, requester_run_id ON conversation_lineage
WHEN OLD.requester_chat_id IS NOT NEW.requester_chat_id OR OLD.requester_run_id IS NOT NEW.requester_run_id
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_conversation_lineage_delete AFTER DELETE ON conversation_lineage
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_instance_grants_insert AFTER INSERT ON instance_grants
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_instance_grants_update AFTER UPDATE ON instance_grants
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_instance_grants_delete AFTER DELETE ON instance_grants
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_plugin_approvals_insert AFTER INSERT ON plugin_approvals
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_plugin_approvals_update AFTER UPDATE ON plugin_approvals
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_plugin_approvals_delete AFTER DELETE ON plugin_approvals
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_plugin_contribution_grants_insert AFTER INSERT ON plugin_contribution_grants
WHEN NEW.kind='condition'
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_plugin_contribution_grants_update AFTER UPDATE ON plugin_contribution_grants
WHEN OLD.kind='condition' OR NEW.kind='condition'
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_plugin_contribution_grants_delete AFTER DELETE ON plugin_contribution_grants
WHEN OLD.kind='condition'
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_plugin_grant_resources_insert AFTER INSERT ON plugin_grant_resources
WHEN NEW.kind='condition'
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_plugin_grant_resources_update AFTER UPDATE ON plugin_grant_resources
WHEN OLD.kind='condition' OR NEW.kind='condition'
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;

CREATE TRIGGER IF NOT EXISTS wait_history_plugin_grant_resources_delete AFTER DELETE ON plugin_grant_resources
WHEN OLD.kind='condition'
BEGIN
    INSERT INTO kv(key,data,expires)
        VALUES('wait-history-authority-revision',json_quote(lower(hex(randomblob(16)))),NULL)
        ON CONFLICT(key) DO UPDATE SET data=excluded.data;
END;
