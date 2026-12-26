//! Current durable continuation SQL. Plugin input and typed result snapshots are the JSON boundaries.
use crate::store::columns;
use crate::{
    error::{Error, Result},
    store::Db,
};
use cairn_contracts::{
    ChatWakeup, PluginWaitData, TimeCondition, WaitCondition, WaitMemberProgress,
};
use rusqlite::{OptionalExtension, Row, params};
use std::collections::HashMap;

pub(crate) const SCHEMA: &str = "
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
CREATE TABLE conversation_lineage(
    chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    requester_chat_id TEXT NOT NULL,
    request_id TEXT
) WITHOUT ROWID;
-- One index serves requester lists and idempotent request lookup. SQLite keeps
-- NULL request IDs distinct, so unkeyed delegations remain unrestricted.
CREATE UNIQUE INDEX conversation_lineage_request ON conversation_lineage(requester_chat_id,request_id);
";

fn progress(row: &Row<'_>, start: usize) -> rusqlite::Result<WaitMemberProgress> {
    Ok(WaitMemberProgress {
        observation: columns::optional_json(row, start)?,
        display: columns::optional_json(row, start + 1)?,
        next_check_at: row.get(start + 2)?,
        last_error: row.get(start + 3)?,
    })
}

const WAKEUP_COLUMNS: &str = "w.id,w.message_id,w.reason,w.seconds,w.created_at,w.wake_at,w.group_mode,w.time_kind,w.time_seconds,w.time_date,w.observation,w.display,w.next_check_at,w.last_error";
const CONDITION_COLUMNS: &str = "c.kind,c.target_chat_id,c.plugin_id,c.condition_type,c.project_id,c.plugin_input,c.observation,c.display,c.next_check_at,c.last_error";

fn wakeup_row(row: &Row<'_>) -> rusqlite::Result<(String, Option<String>, ChatWakeup)> {
    let time_kind: Option<String> = row.get(8)?;
    let time_condition = match time_kind.as_deref() {
        Some("delay") => Some(TimeCondition::Delay {
            seconds: row.get(9)?,
        }),
        Some("at") => Some(TimeCondition::At { date: row.get(10)? }),
        _ => None,
    };
    Ok((
        row.get(0)?,
        row.get(7)?,
        ChatWakeup {
            id: row.get(1)?,
            message_id: row.get(2)?,
            reason: row.get(3)?,
            seconds: row.get(4)?,
            created_at: row.get(5)?,
            wake_at: row.get(6)?,
            condition: None,
            time_condition,
            members: None,
            progress: progress(row, 11)?,
        },
    ))
}

fn condition_row(
    row: &Row<'_>,
    start: usize,
) -> rusqlite::Result<(WaitCondition, WaitMemberProgress)> {
    let kind: String = row.get(start)?;
    let condition = match kind.as_str() {
        "task_finished" => WaitCondition::TaskFinished {
            chat_id: row.get(start + 1)?,
        },
        "job_finished" => WaitCondition::JobFinished {
            job_id: row.get(start + 3)?,
        },
        "delay" => {
            let seconds: String = row.get(start + 3)?;
            WaitCondition::Delay {
                seconds: seconds.parse().map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        start + 3,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?,
            }
        }
        "at" => WaitCondition::At {
            date: row.get(start + 3)?,
        },
        _ => WaitCondition::Plugin {
            plugin_id: row.get(start + 2)?,
            condition_type: row.get(start + 3)?,
            project_id: row.get(start + 4)?,
            input: columns::optional_json::<PluginWaitData>(row, start + 5)?.unwrap(),
        },
    };
    Ok((condition, progress(row, start + 6)?))
}

fn attach_conditions(
    wakeup: &mut ChatWakeup,
    mode: Option<String>,
    slots: Vec<(WaitCondition, WaitMemberProgress)>,
) {
    if let Some(mode) = mode {
        let (conditions, progress) = slots.into_iter().unzip();
        wakeup.condition = Some(WaitCondition::Group { mode, conditions });
        wakeup.members = Some(progress);
    } else {
        wakeup.condition = slots.into_iter().next().map(|(condition, _)| condition);
    }
}

impl Db<'_> {
    pub(super) fn group_wait_owners(&self) -> Result<Vec<super::Owner>> {
        self.wait_owners("w.group_mode IS NOT NULL", [])
    }

    pub(crate) fn plugin_wait_owners(
        &self,
        plugin: Option<&str>,
        time: i64,
    ) -> Result<Vec<super::Owner>> {
        // Singles use the header's progress. Groups additionally require a
        // pending member. Leave next_check_at to the per-owner poll clock and
        // to webhook hints, which can move a future check forward.
        self.wait_owners(
            "w.wake_at > ?1 AND EXISTS (
                SELECT 1 FROM wait_conditions m
                WHERE m.wakeup_key=w.key AND m.kind='plugin'
                  AND (?2 IS NULL OR m.plugin_id=?2)
                  AND (w.group_mode IS NULL OR m.observation IS NULL)
            )",
            params![time, plugin],
        )
    }

    /// Keep the conversation list's order and snapshot, including lineage and
    /// every member of each selected wakeup. Run and authorization checks stay live.
    fn wait_owners(
        &self,
        filter: &'static str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<super::Owner>> {
        self.read_consistent(|db| {
            let query = format!(
                "SELECT id FROM conversations
                 WHERE id IN (SELECT w.chat_id FROM durable_wakeups w
                              WHERE w.observation IS NULL AND {filter})
                 ORDER BY persisted_at DESC,id"
            );
            let mut statement = db.0.prepare_cached(&query)?;
            let mut owners = Vec::new();
            for id in statement.query_map(params, |row| row.get::<_, String>(0))? {
                if let Some(record) = db.conversation(&id?)? {
                    owners.push(super::Owner::conversation(record));
                }
            }
            Ok(owners)
        })
    }

    pub fn wakeup(&self, id: &str) -> Result<Option<ChatWakeup>> {
        // One statement gives point readers an atomic header/member snapshot.
        // Integer child keys avoid repeating external UUIDs in every condition.
        let query = format!(
            "SELECT w.chat_id,{WAKEUP_COLUMNS},{CONDITION_COLUMNS} FROM durable_wakeups w LEFT JOIN wait_conditions c ON c.wakeup_key=w.key WHERE w.chat_id=? ORDER BY c.position"
        );
        let mut statement = self.0.prepare_cached(&query)?;
        let mut rows = statement.query([id])?;
        let mut loaded = None;
        let mut mode = None;
        let mut slots = Vec::new();
        while let Some(row) = rows.next()? {
            if loaded.is_none() {
                let (_, group, wakeup) = wakeup_row(row)?;
                loaded = Some(wakeup);
                mode = group;
            }
            if row.get::<_, Option<String>>(15)?.is_some() {
                slots.push(condition_row(row, 15)?);
            }
        }
        if let Some(wakeup) = &mut loaded {
            attach_conditions(wakeup, mode, slots);
        }
        Ok(loaded)
    }

    pub fn wakeups(&self, id: Option<&str>) -> Result<HashMap<String, ChatWakeup>> {
        if let Some(id) = id {
            return Ok(self
                .wakeup(id)?
                .into_iter()
                .map(|w| (id.to_owned(), w))
                .collect());
        }
        self.read_consistent(|db| {
            let query = format!("SELECT w.chat_id,{WAKEUP_COLUMNS} FROM durable_wakeups w");
            let mut rows = db
                .0
                .prepare_cached(&query)?
                .query_map([], wakeup_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if rows.is_empty() {
                return Ok(HashMap::new());
            }
            let mut conditions = HashMap::<String, Vec<(WaitCondition, WaitMemberProgress)>>::new();
            let query = format!(
                "SELECT w.chat_id,{CONDITION_COLUMNS} FROM durable_wakeups w JOIN wait_conditions c ON c.wakeup_key=w.key ORDER BY w.chat_id,c.position"
            );
            let mut statement = db.0.prepare_cached(&query)?;
            for value in statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, condition_row(row, 1)?))
            })? {
                let (id, slot) = value?;
                conditions.entry(id).or_default().push(slot);
            }
            for (id, mode, wakeup) in &mut rows {
                attach_conditions(
                    wakeup,
                    mode.take(),
                    conditions.remove(id).unwrap_or_default(),
                );
            }
            Ok(rows
                .into_iter()
                .map(|(id, _, wakeup)| (id, wakeup))
                .collect())
        })
    }

    pub fn save_wakeup(&self, chat_id: &str, wakeup: Option<&ChatWakeup>) -> Result<()> {
        self.write_atomic(|db| {
            db.savepoint(|| {
                db.write_wakeup(chat_id, wakeup)
                    .and_then(|()| crate::chats::wait_activity::bind(db, chat_id, wakeup))
            })
        })
    }

    fn write_wakeup(&self, chat_id: &str, wakeup: Option<&ChatWakeup>) -> Result<()> {
        self.0
            .execute("DELETE FROM durable_wakeups WHERE chat_id=?", [chat_id])?;
        let Some(w) = wakeup else {
            return Ok(());
        };
        let (mode, conditions) = match &w.condition {
            Some(WaitCondition::Group { mode, conditions }) => {
                if !matches!(mode.as_str(), "all" | "any")
                    || conditions.len() < 2
                    || w.members
                        .as_ref()
                        .is_none_or(|m| m.len() != conditions.len())
                {
                    return Err(Error::bad("Invalid wait group."));
                }
                (Some(mode.as_str()), conditions.iter().collect::<Vec<_>>())
            }
            Some(condition) => (None, vec![condition]),
            None => (None, Vec::new()),
        };
        let (time_kind, time_seconds, time_date) = match &w.time_condition {
            Some(TimeCondition::Delay { seconds }) => (Some("delay"), Some(*seconds), None),
            Some(TimeCondition::At { date }) => (Some("at"), None, Some(date.as_str())),
            None => (None, None, None),
        };
        self.0
            .prepare_cached(
                "INSERT INTO durable_wakeups(chat_id,id,message_id,reason,seconds,created_at,wake_at,group_mode,time_kind,time_seconds,time_date,observation,display,next_check_at,last_error) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            )?
            .execute(params![
                chat_id,
                w.id,
                w.message_id,
                w.reason,
                w.seconds,
                w.created_at,
                w.wake_at,
                mode,
                time_kind,
                time_seconds,
                time_date,
                w.progress
                    .observation
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                w.progress
                    .display
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                w.progress.next_check_at,
                w.progress.last_error,
            ])?;
        let wakeup_key = self.0.last_insert_rowid();
        let empty_progress = WaitMemberProgress::default();
        for (position, condition) in conditions.into_iter().enumerate() {
            let temporal_value = match condition {
                WaitCondition::Delay { seconds } => Some(seconds.to_string()),
                WaitCondition::At { date } => Some(date.clone()),
                _ => None,
            };
            let (condition_kind, task, plugin, condition_type, project, input) = match condition {
                WaitCondition::TaskFinished { chat_id } => {
                    ("task_finished", Some(chat_id), None, None, None, None)
                }
                WaitCondition::JobFinished { job_id } => {
                    ("job_finished", None, None, Some(job_id), None, None)
                }
                WaitCondition::Delay { .. } => {
                    ("delay", None, None, temporal_value.as_ref(), None, None)
                }
                WaitCondition::At { .. } => ("at", None, None, temporal_value.as_ref(), None, None),
                WaitCondition::Plugin {
                    plugin_id,
                    condition_type,
                    project_id,
                    input,
                } => (
                    "plugin",
                    None,
                    Some(plugin_id),
                    Some(condition_type),
                    project_id.as_ref(),
                    Some(serde_json::to_string(input)?),
                ),
                WaitCondition::Group { .. } => {
                    return Err(Error::bad("Nested wait groups are unsupported."));
                }
            };
            let progress = w
                .members
                .as_ref()
                .and_then(|m| m.get(position))
                .unwrap_or(&empty_progress);
            self.0
                .prepare_cached("INSERT INTO wait_conditions VALUES(?,?,?,?,?,?,?,?,?,?,?,?)")?
                .execute(params![
                    wakeup_key,
                    position as i64,
                    condition_kind,
                    task,
                    plugin,
                    condition_type,
                    project,
                    input,
                    progress
                        .observation
                        .as_ref()
                        .map(serde_json::to_string)
                        .transpose()?,
                    progress
                        .display
                        .as_ref()
                        .map(serde_json::to_string)
                        .transpose()?,
                    progress.next_check_at,
                    progress.last_error,
                ])?;
        }
        Ok(())
    }
}

impl Db<'_> {
    pub fn lineage(&self, id: &str) -> Result<Option<cairn_contracts::ConversationRequester>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT requester_chat_id,request_id FROM conversation_lineage WHERE chat_id=?",
            )?
            .query_row([id], |row| {
                Ok(cairn_contracts::ConversationRequester {
                    chat_id: row.get(0)?,
                    request_id: row.get(1)?,
                })
            })
            .optional()?)
    }

    pub fn lineages(&self) -> Result<HashMap<String, cairn_contracts::ConversationRequester>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT chat_id,requester_chat_id,request_id FROM conversation_lineage",
            )?
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    cairn_contracts::ConversationRequester {
                        chat_id: row.get(1)?,
                        request_id: row.get(2)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn save_lineage(
        &self,
        id: &str,
        requester: Option<&cairn_contracts::ConversationRequester>,
    ) -> Result<()> {
        if let Some(requester) = requester {
            self.0.prepare_cached("INSERT INTO conversation_lineage VALUES(?,?,?) ON CONFLICT(chat_id) DO UPDATE SET requester_chat_id=excluded.requester_chat_id,request_id=excluded.request_id")?
                .execute(params![id,requester.chat_id,requester.request_id])?;
        } else {
            self.0
                .execute("DELETE FROM conversation_lineage WHERE chat_id=?", [id])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{store::Store, waits::Owner};
    use serde_json::json;

    #[tokio::test]
    async fn wait_candidates_keep_order_lineage_and_complete_groups() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store.transaction(|db| {
            let github = json!({
                "type": "plugin", "pluginId": "github", "conditionType": "github_workflow", "input": {}
            });
            let other = json!({
                "type": "plugin", "pluginId": "other", "conditionType": "other_ready", "input": {}
            });
            let group = json!({
                "type": "group", "mode": "all",
                "conditions": [other, github, { "type": "delay", "seconds": 1 }]
            });
            let done = json!({ "observation": { "state": "completed" } });

            db.save_conversation_boundary(&json!({ "id": "idle" }))?;
            let mut expected_mixed: Option<super::ChatWakeup> = None;
            for (id, condition, members) in [
                ("single", github, None),
                ("other", other, None),
                ("mixed", group.clone(), Some(json!([done, { "nextCheckAt": 900 }, {}]))),
                ("partial", group.clone(), Some(json!([{}, done, {}]))),
                ("elapsed", group.clone(), Some(json!([{}, {}, {}]))),
                ("observed", group, Some(json!([{}, {}, {}]))),
                ("timer", json!({ "type": "delay", "seconds": 1 }), None),
            ] {
                let mut wakeup = json!({
                    "id": id, "reason": "test", "seconds": 1, "createdAt": 0,
                    "wakeAt": 1000, "condition": condition, "members": members
                });
                match id {
                    "single" => wakeup["nextCheckAt"] = json!(900),
                    "mixed" => expected_mixed = Some(serde_json::from_value(wakeup.clone())?),
                    "elapsed" => wakeup["wakeAt"] = json!(500),
                    "observed" => wakeup["observation"] = done["observation"].clone(),
                    _ => {}
                }
                db.save_conversation_boundary(&json!({
                    "id": id, "wakeup": wakeup, "requestedBy": { "chatId": "parent", "requestId": id }
                }))?;
            }
            db.0.execute("UPDATE conversations SET persisted_at=(id='single')", [])?;

            let ids = |owners: Vec<Owner>| {
                owners.into_iter().map(|o| o.conversation.id).collect::<Vec<_>>()
            };
            let hints = db.plugin_wait_owners(Some("github"), 500)?;
            let mixed = &hints[1];
            assert_eq!(mixed.conversation.requested_by.as_ref().unwrap().chat_id, "parent");
            assert_eq!(mixed.wakeup.as_ref().unwrap(), &expected_mixed.unwrap());
            assert_eq!(ids(hints), ["single", "mixed"]);
            assert_eq!(ids(db.plugin_wait_owners(None, 500)?), ["single", "mixed", "other", "partial"]);
            assert_eq!(ids(db.group_wait_owners()?), ["elapsed", "mixed", "partial"]);
            Ok(())
        }).await.unwrap();
    }
}
