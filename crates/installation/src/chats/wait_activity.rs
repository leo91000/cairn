//! Activity projected only while a conversation has a scheduled wait.
use crate::{
    error::Result,
    store::Db,
    worker::progress::{item_completed, item_fingerprint},
};
use cairn_contracts::{ChatWakeup, EventKind};
use rusqlite::{OptionalExtension, params};
use serde_json::Value;

pub(crate) const SCHEMA: &str = "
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
CREATE TABLE stopped_turn_events(
    event_id INTEGER PRIMARY KEY NOT NULL REFERENCES events(id) ON DELETE CASCADE,
    turn_id TEXT NOT NULL CHECK(length(turn_id)>0)
) WITHOUT ROWID;
CREATE TABLE wait_dependency_changes(
    chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE
) WITHOUT ROWID;
";

pub(super) struct Activity {
    pub advanced_at: i64,
    pub marker_at: i64,
    pub background: bool,
    pub open_tool: bool,
}

pub(crate) fn backfill(db: &Db<'_>) -> Result<()> {
    let chats =
        db.0.prepare("SELECT chat_id FROM durable_wakeups")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
    for chat in chats {
        bind(db, &chat, db.wakeup(&chat)?.as_ref())?;
    }
    Ok(())
}

pub(super) fn activity(db: &Db<'_>, chat_id: &str, wakeup_id: &str) -> Result<Option<Activity>> {
    Ok(db
        .0
        .prepare_cached(
            "SELECT advanced_at,marker_at,background,tool_structure_lost OR
             EXISTS(SELECT 1 FROM wait_turn_items WHERE chat_id=?1 AND open=1)
             FROM wait_turn_activity WHERE chat_id=?1 AND wakeup_id=?2",
        )?
        .query_row(params![chat_id, wakeup_id], |row| {
            Ok(Activity {
                advanced_at: row.get(0)?,
                marker_at: row.get(1)?,
                background: row.get(2)?,
                open_tool: row.get(3)?,
            })
        })
        .optional()?)
}

pub(crate) fn bind(db: &Db<'_>, chat_id: &str, wakeup: Option<&ChatWakeup>) -> Result<()> {
    let Some(wakeup) = wakeup else {
        db.0.prepare_cached("DELETE FROM wait_turn_activity WHERE chat_id=?")?
            .execute([chat_id])?;
        return Ok(());
    };
    if !db.has_run(chat_id)? {
        db.0.prepare_cached("DELETE FROM wait_turn_activity WHERE chat_id=?")?
            .execute([chat_id])?;
        return Ok(());
    }

    let current =
        db.0.prepare_cached("SELECT 1 FROM wait_turn_activity WHERE chat_id=? AND wakeup_id=?")?
            .exists(params![chat_id, wakeup.id])?;
    if current {
        return Ok(());
    }

    db.0.prepare_cached("DELETE FROM wait_turn_activity WHERE chat_id=?")?
        .execute([chat_id])?;
    db.0.prepare_cached("INSERT INTO wait_turn_activity(chat_id,wakeup_id) VALUES(?,?)")?
        .execute(params![chat_id, wakeup.id])?;
    // A tool can already be open when the wait is scheduled. Seed its state
    // from this attempt once; subsequent reads use the projection.
    let boundary: Option<(i64, String, i64)> =
        db.0.prepare_cached(
            "SELECT id,type,created_at FROM events WHERE chat_id=?
             AND (type IN ('turn.started','turn.completed','turn.failed')
             OR (type='status' AND json_type(payload,'$.attempt')='true'))
             ORDER BY id DESC LIMIT 1",
        )?
        .query_row([chat_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .optional()?;
    let start = boundary.as_ref().map_or(0, |(id, _, _)| *id);
    if let Some((_, kind, at)) = boundary
        && matches!(kind.as_str(), "turn.started" | "status")
    {
        mark(db, chat_id, at)?;
    }

    let mut statement = db.0.prepare_cached(
        "SELECT type,payload,created_at,id FROM events WHERE chat_id=? AND id>?
         AND (type IN ('item.started','item.updated','item.completed','turn.waiting','engine.retry','provider.limit')
              OR (type='error' AND json_type(payload,'$.willRetry')='true')
              OR json_type(payload,'$.waitToolStructureLost')='true'
              OR (instr(type,'[redacted]')>0 AND json_type(payload,'$.item')='object'))
         ORDER BY id",
    )?;
    let mut rows = statement.query(params![chat_id, start])?;
    while let Some(row) = rows.next()? {
        let kind: String = row.get(0)?;
        let payload = row.get::<_, Option<String>>(1)?;
        let payload = payload
            .as_deref()
            .map(serde_json::from_str::<Value>)
            .transpose()?;
        apply(
            db,
            chat_id,
            &kind,
            payload.as_ref(),
            row.get(2)?,
            row.get(3)?,
        )?;
    }
    Ok(())
}

pub(crate) fn record(
    db: &Db<'_>,
    chat_id: &str,
    kind: &EventKind,
    payload: Option<&Value>,
    time: i64,
    event_id: i64,
) -> Result<()> {
    let kind = kind.as_str();
    let opaque_tool = payload.is_some_and(|value| opaque_tool_structure(kind, value));
    if !opaque_tool
        && !codex_retry(kind, payload)
        && !matches!(
            kind,
            "item.started"
                | "item.updated"
                | "item.completed"
                | "turn.waiting"
                | "engine.retry"
                | "provider.limit"
                | "turn.started"
                | "turn.completed"
                | "turn.failed"
        )
        && !(kind == "status" && payload.is_some_and(|value| value["attempt"] == true))
    {
        return Ok(());
    }
    if db
        .0
        .prepare_cached("SELECT 1 FROM wait_turn_activity WHERE chat_id=?")?
        .exists([chat_id])?
    {
        apply(db, chat_id, kind, payload, time, event_id)?;
    }
    Ok(())
}

fn apply(
    db: &Db<'_>,
    chat_id: &str,
    kind: &str,
    payload: Option<&Value>,
    time: i64,
    event_id: i64,
) -> Result<()> {
    if payload.is_some_and(|value| opaque_tool_structure(kind, value)) {
        db.0.prepare_cached(
            "UPDATE wait_turn_activity SET tool_structure_lost=1 WHERE chat_id=? AND tool_structure_lost=0",
        )?.execute([chat_id])?;
        return Ok(());
    }

    match kind {
        "status" | "turn.started" | "turn.completed" | "turn.failed" => {
            db.0.prepare_cached("DELETE FROM wait_turn_items WHERE chat_id=?")?
                .execute([chat_id])?;
            let at = if matches!(kind, "status" | "turn.started") {
                time
            } else {
                0
            };
            db.0.prepare_cached(
                "UPDATE wait_turn_activity SET advanced_at=0,marker_at=?,background=0,
                 background_fingerprint=NULL,tool_structure_lost=0 WHERE chat_id=?",
            )?
            .execute(params![at, chat_id])?;
        }
        "turn.waiting" => {
            let mut tasks: Vec<_> = payload
                .and_then(|value| value["tasks"].as_array())
                .into_iter()
                .flatten()
                .map(Value::to_string)
                .collect();
            tasks.sort_unstable();
            tasks.dedup();
            let fingerprint = crate::auth::hex_digest(&serde_json::to_string(&tasks)?);
            db.0.prepare_cached(
                "UPDATE wait_turn_activity SET marker_at=max(marker_at,?1),background=?2,background_fingerprint=?3
                 WHERE chat_id=?4 AND background_fingerprint IS NOT ?3",
            )?.execute(params![time, !tasks.is_empty(), fingerprint, chat_id])?;
        }
        "engine.retry" | "provider.limit" => mark(db, chat_id, time)?,
        "error" if codex_retry(kind, payload) => mark(db, chat_id, time)?,
        _ => {
            if let Some(payload) = payload {
                record_item(db, chat_id, kind, &payload["item"], time, event_id)?;
            }
        }
    }
    Ok(())
}

fn codex_retry(kind: &str, payload: Option<&Value>) -> bool {
    kind == "error" && payload.is_some_and(|value| value["willRetry"] == true)
}

#[derive(Default, PartialEq)]
struct Item {
    fingerprint: Option<String>,
    completed: bool,
    open: bool,
    reasoning_bytes: i64,
    subagent: bool,
}

fn tracked_tool(kind: &str) -> bool {
    matches!(
        kind,
        "command_execution"
            | "mcp_tool_call"
            | "web_search"
            | "subagent"
            | "collab_tool_call"
            | "context_compaction"
            | "file_change"
    )
}

fn opaque_tool_structure(kind: &str, payload: &Value) -> bool {
    if payload["waitToolStructureLost"] == true {
        return true;
    }

    // v41 journal entries did not carry the writer's uncertainty marker.
    // Recognize redaction in protocol fields when seeding an existing wait.
    let item = &payload["item"];
    if !item.is_object() || (!kind.starts_with("item.") && !kind.contains("[redacted]")) {
        return false;
    }
    let tool = crate::validation::text(item, "type");
    tool.contains("[redacted]")
        || (tracked_tool(tool)
            && (kind.contains("[redacted]")
                || ["id", "parent_id", "replaces_id", "status"]
                    .iter()
                    .any(|field| crate::validation::text(item, field).contains("[redacted]"))))
}

/// The journal can lose a tool's identity through secret redaction. Its
/// resulting absence cannot establish that the tool has settled.
pub(crate) fn tool_structure_lost(source: &Value, stored: &Value) -> bool {
    let item = &source["item"];
    matches!(
        source["type"].as_str(),
        Some("item.started" | "item.updated" | "item.completed")
    ) && tracked_tool(crate::validation::text(item, "type"))
        && (source["type"] != stored["type"]
            || [
                "id",
                "parent_id",
                "replaces_id",
                "type",
                "status",
                "run_started",
            ]
            .iter()
            .any(|field| item[*field] != stored["item"][*field]))
}

/// Full reasoning can be revised with no increase in size. Check the original
/// rows only for a changed, non-growing snapshot that might be a replay.
fn seen_reasoning(db: &Db<'_>, chat: &str, item: &Value, event_id: i64) -> Result<bool> {
    Ok(db
        .0
        .prepare_cached(
            "SELECT 1 FROM events WHERE chat_id=?1 AND id<?2 AND id>coalesce((
           SELECT id FROM events WHERE chat_id=?1 AND id<?2
           AND (type IN ('turn.started','turn.completed','turn.failed')
                OR (type='status' AND json_type(payload,'$.attempt')='true'))
           ORDER BY id DESC LIMIT 1
         ),0)
         AND type IN ('item.started','item.updated','item.completed')
         AND json_extract(payload,'$.item.id')=?3
         AND coalesce(json_extract(payload,'$.item.parent_id'),'')=?4
         AND json_extract(payload,'$.item.type')='reasoning'
         AND json_type(payload,'$.item.details_truncated') IS NOT 'true'
         AND json_extract(payload,'$.item.status') IS ?5
         AND json_extract(payload,'$.item.text')=?6 LIMIT 1",
        )?
        .exists(params![
            chat,
            event_id,
            item["id"].as_str(),
            item["parent_id"].as_str().unwrap_or_default(),
            item["status"].as_str(),
            item["text"].as_str(),
        ])?)
}

fn record_item(
    db: &Db<'_>,
    chat: &str,
    event: &str,
    item: &Value,
    time: i64,
    event_id: i64,
) -> Result<()> {
    let Some(id) = item["id"].as_str().filter(|id| !id.is_empty()) else {
        return Ok(());
    };
    let parent = item["parent_id"].as_str().unwrap_or_default();
    if let Some(replaced) = item["replaces_id"]
        .as_str()
        .filter(|replaced| *replaced != id)
    {
        replace_item(db, chat, parent, replaced, id)?;
    }
    let kind = item["type"].as_str().unwrap_or_default();
    let tool = tracked_tool(kind);
    let reasoning_bytes = if kind == "reasoning" {
        if item["details_truncated"] == true {
            item["reasoning_bytes"].as_i64().unwrap_or_default()
        } else {
            crate::validation::text(item, "text").len() as i64
        }
    } else {
        0
    };
    let fingerprint = (item["details_truncated"] != true
        && (kind != "reasoning" || reasoning_bytes > 0))
        .then(|| item_fingerprint(item))
        .flatten();
    if !tool && fingerprint.is_none() && reasoning_bytes == 0 {
        return Ok(());
    }

    let previous =
        db.0.prepare_cached(
            "SELECT fingerprint,completed,open,reasoning_bytes,subagent FROM wait_turn_items
         WHERE chat_id=? AND parent=? AND item_id=?",
        )?
        .query_row(params![chat, parent, id], |row| {
            Ok(Item {
                fingerprint: row.get(0)?,
                completed: row.get(1)?,
                open: row.get(2)?,
                reasoning_bytes: row.get(3)?,
                subagent: row.get(4)?,
            })
        })
        .optional()?;
    if previous.is_none()
        && kind == "todo_list"
        && item["items"].as_array().is_some_and(Vec::is_empty)
    {
        return Ok(());
    }
    let previous = previous.unwrap_or_default();
    let fingerprint = if kind == "reasoning"
        && reasoning_bytes <= previous.reasoning_bytes
        && fingerprint.is_some()
        && fingerprint != previous.fingerprint
        && seen_reasoning(db, chat, item, event_id)?
    {
        None
    } else {
        fingerprint
    };
    let ended = item_completed(event, item)
        || matches!(item["status"].as_str(), Some("stopped" | "cancelled"));
    // Codex can report the child as running in the spawn tool's completion.
    // Only an adapter-confirmed new run can reopen an already settled child.
    let subagent_running = kind == "subagent" && item["status"] == "in_progress";
    let reopened = subagent_running && item["run_started"] == true;
    if previous.completed && !reopened {
        return Ok(());
    }
    let mut next = Item {
        fingerprint: fingerprint.or_else(|| previous.fingerprint.clone()),
        completed: ended || (previous.completed && !reopened),
        open: !ended
            && (subagent_running
                || previous.open
                || (tool && (event == "item.started" || item["status"] == "in_progress"))),
        reasoning_bytes: reasoning_bytes.max(previous.reasoning_bytes),
        subagent: kind == "subagent",
    };
    // A buffered start can have an ID that did not exist when the child ended.
    // Tombstone that item without advancing the clock. A verified child restart
    // can reopen the child itself and then record its genuine new activity.
    let late_start = next.open
        && !previous.open
        && !reopened
        && !parent.is_empty()
        && closed_parent(db, chat, parent)?;
    if late_start {
        next.open = false;
        next.completed = true;
        next.fingerprint.clone_from(&previous.fingerprint);
        next.reasoning_bytes = previous.reasoning_bytes;
    }
    if next == previous {
        return Ok(());
    }

    db.0.prepare_cached(
        "INSERT INTO wait_turn_items(chat_id,parent,item_id,fingerprint,completed,open,reasoning_bytes,subagent)
         VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(chat_id,parent,item_id) DO UPDATE SET
         fingerprint=excluded.fingerprint,completed=excluded.completed,open=excluded.open,
         reasoning_bytes=excluded.reasoning_bytes,subagent=excluded.subagent",
    )?.execute(params![chat, parent, id, next.fingerprint, next.completed, next.open, next.reasoning_bytes, next.subagent])?;
    if late_start {
        return Ok(());
    }
    if kind == "subagent" && ended {
        close_nested_tools(db, chat, id)?;
    }
    advance(db, chat, time)
}

fn closed_parent(db: &Db<'_>, chat: &str, parent: &str) -> Result<bool> {
    Ok(db
        .0
        .prepare_cached(
            "SELECT count(*)=1 AND coalesce(max(subagent=1 AND completed=1),0)=1
         FROM wait_turn_items WHERE chat_id=? AND item_id=?",
        )?
        .query_row(params![chat, parent], |row| row.get(0))?)
}

fn replace_item(
    db: &Db<'_>,
    chat_id: &str,
    parent: &str,
    previous: &str,
    replacement: &str,
) -> Result<()> {
    let unique_parent = db
        .0
        .prepare_cached(
            "SELECT count(*)=1 AND max(parent=?2)=1 FROM wait_turn_items WHERE chat_id=?1 AND item_id=?3",
        )?
        .query_row(params![chat_id, parent, previous], |row| row.get::<_, Option<bool>>(0))?
        .unwrap_or(false);
    if unique_parent {
        // A provisional subagent's existing tools start reporting under the
        // replacement ID. Keep any activity already recorded under that ID.
        db.0.prepare_cached(
            "INSERT INTO wait_turn_items(chat_id,parent,item_id,fingerprint,completed,open,reasoning_bytes,subagent)
             SELECT chat_id,?3,item_id,fingerprint,completed,open,reasoning_bytes,subagent
             FROM wait_turn_items WHERE chat_id=?1 AND parent=?2
             ON CONFLICT(chat_id,parent,item_id) DO NOTHING",
        )?.execute(params![chat_id, previous, replacement])?;
        db.0.prepare_cached("DELETE FROM wait_turn_items WHERE chat_id=? AND parent=?")?
            .execute(params![chat_id, previous])?;
    }

    db.0.prepare_cached(
        "UPDATE wait_turn_items SET open=0,completed=1 WHERE chat_id=? AND parent=? AND item_id=?",
    )?
    .execute(params![chat_id, parent, previous])?;
    Ok(())
}

fn close_nested_tools(db: &Db<'_>, chat_id: &str, subagent: &str) -> Result<()> {
    // A terminal child owns no more activity. A provider ID reused under
    // several parents cannot identify a subtree, so leave that branch alone.
    db.0.prepare_cached(
        "WITH RECURSIVE ended(item_id) AS (
           SELECT ?2 WHERE (SELECT COUNT(*) FROM wait_turn_items WHERE chat_id=?1 AND item_id=?2)=1
           UNION
           SELECT child.item_id FROM wait_turn_items child JOIN ended ON child.parent=ended.item_id
           WHERE child.chat_id=?1
           AND (SELECT COUNT(*) FROM wait_turn_items peer WHERE peer.chat_id=?1 AND peer.item_id=child.item_id)=1
         )
         UPDATE wait_turn_items SET open=0,completed=1 WHERE chat_id=?1 AND parent IN ended AND open=1",
    )?.execute(params![chat_id, subagent])?;
    Ok(())
}

fn advance(db: &Db<'_>, chat_id: &str, time: i64) -> Result<()> {
    db.0.prepare_cached(
        "UPDATE wait_turn_activity SET advanced_at=max(advanced_at,?) WHERE chat_id=?",
    )?
    .execute(params![time, chat_id])?;
    Ok(())
}

fn mark(db: &Db<'_>, chat_id: &str, time: i64) -> Result<()> {
    db.0.prepare_cached(
        "UPDATE wait_turn_activity SET marker_at=max(marker_at,?) WHERE chat_id=?",
    )?
    .execute(params![time, chat_id])?;
    Ok(())
}

/// Time a suspended turn could work again, even if the chat tick never saw it held.
pub(crate) fn release_suspension(db: &Db<'_>, chat_id: &str) -> Result<()> {
    mark(db, chat_id, crate::config::now())
}
