CREATE TABLE wait_turn_activity(
    run_id TEXT PRIMARY KEY NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    chat_id TEXT NOT NULL UNIQUE REFERENCES conversations(id) ON DELETE CASCADE,
    wakeup_id TEXT NOT NULL,
    advanced_at INTEGER NOT NULL DEFAULT 0,
    marker_at INTEGER NOT NULL DEFAULT 0,
    background INTEGER NOT NULL DEFAULT 0 CHECK(background IN (0,1)),
    background_fingerprint TEXT,
    tool_structure_lost INTEGER NOT NULL DEFAULT 0 CHECK(tool_structure_lost IN (0,1))
) WITHOUT ROWID;

CREATE TABLE wait_turn_items(
    run_id TEXT NOT NULL REFERENCES wait_turn_activity(run_id) ON DELETE CASCADE,
    parent TEXT NOT NULL,
    item_id TEXT NOT NULL,
    fingerprint TEXT,
    completed INTEGER NOT NULL CHECK(completed IN (0,1)),
    open INTEGER NOT NULL CHECK(open IN (0,1)),
    reasoning_bytes INTEGER NOT NULL,
    subagent INTEGER NOT NULL DEFAULT 0 CHECK(subagent IN (0,1)),
    PRIMARY KEY(run_id,parent,item_id)
) WITHOUT ROWID;
CREATE INDEX wait_turn_open_items ON wait_turn_items(run_id) WHERE open=1;
CREATE INDEX wait_turn_item_identity ON wait_turn_items(run_id,item_id);

CREATE TABLE wait_observation_sources(
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    wakeup_id TEXT NOT NULL,
    observation_digest TEXT NOT NULL,
    source TEXT NOT NULL CHECK(json_valid(source)),
    latest_display_source TEXT CHECK(latest_display_source IS NULL OR json_valid(latest_display_source)),
    resumed_display_source TEXT CHECK(resumed_display_source IS NULL OR json_valid(resumed_display_source)),
    PRIMARY KEY(run_id,wakeup_id,observation_digest)
) WITHOUT ROWID;
CREATE TABLE stopped_turn_events(
    event_id INTEGER PRIMARY KEY NOT NULL REFERENCES events(id) ON DELETE CASCADE,
    turn_id TEXT NOT NULL CHECK(length(turn_id)>0)
) WITHOUT ROWID;

CREATE INDEX wait_conditions_target_run
    ON wait_conditions(target_run_id) WHERE target_run_id IS NOT NULL AND observation IS NULL;
CREATE INDEX wait_conditions_target_chat
    ON wait_conditions(target_chat_id) WHERE target_chat_id IS NOT NULL AND observation IS NULL;

CREATE TABLE wait_dependency_changes(
    chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE
) WITHOUT ROWID;
