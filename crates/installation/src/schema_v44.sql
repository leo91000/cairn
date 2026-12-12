-- A subagent's steps are read apart from its parent's history, by the subagent's item ID.
CREATE INDEX IF NOT EXISTS events_steps ON events(run_id,json_extract(payload,'$.item.parent_id'),id)
 WHERE json_extract(payload,'$.item.parent_id') IS NOT NULL;
