CREATE TABLE conversation_groups(
    account_id TEXT NOT NULL CHECK(length(account_id) BETWEEN 1 AND 200),
    id TEXT NOT NULL,
    name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 80),
    PRIMARY KEY(account_id,id)
) WITHOUT ROWID;
CREATE TABLE conversation_group_members(
    account_id TEXT NOT NULL,
    group_id TEXT NOT NULL,
    chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    PRIMARY KEY(account_id,group_id,chat_id),
    FOREIGN KEY(account_id,group_id) REFERENCES conversation_groups(account_id,id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX conversation_group_chat ON conversation_group_members(chat_id);

-- Keep only positions of completed top-level plans. Message positions already
-- belong to the timeline projection. No text goes into either index.
CREATE INDEX events_search_plans ON events(chat_id,id)
    WHERE type='item.completed' AND json_extract(payload,'$.item.type')='proposed_plan'
    AND COALESCE(json_extract(payload,'$.item.parent_id'),'')='';

ALTER TABLE account_snoozes ADD COLUMN wake_on TEXT CHECK(wake_on IN ('attention','quota'));
CREATE INDEX account_snoozes_wait ON account_snoozes(chat_id) WHERE wake_on IS NOT NULL;
