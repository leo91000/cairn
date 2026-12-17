//! The direct requester owns the tools. Its entire lineage shares execution capacity.
use super::*;
use std::collections::HashSet;

pub(crate) fn key(id: &str) -> String {
    format!("delegation-tree:{id}")
}

/// Nearest first. A missing link must never turn an orphan into a new authority.
pub(crate) fn ancestors(db: &Db<'_>, id: &str) -> Result<Vec<Conversation>> {
    let mut seen = HashSet::from([id.to_owned()]);
    let mut current = id.to_owned();
    let mut parents = Vec::new();
    while let Some(edge) = db.lineage(&current)? {
        if !seen.insert(edge.chat_id.clone()) {
            return Err(Error::forbidden("Cyclic delegation lineage."));
        }
        let Some(parent) = db
            .conversation(&edge.chat_id)?
            .filter(|chat| chat.lifecycle == ConversationLifecycle::Active)
        else {
            // Before task fingerprints, deletion left the old edge behind.
            // Keep its provenance, but a former task now uses its own agent.
            if db
                .kv(&key(&current))?
                .is_none_or(|record| record["task"].is_null())
            {
                break;
            }
            return Err(Error::forbidden("A requesting conversation was removed."));
        };
        current = parent.id.clone();
        parents.push(parent);
    }
    // A real root never has a task fingerprint. An intentionally detached
    // task carries formerTask instead, even after it starts its own tree.
    if db
        .kv(&key(&current))?
        .is_some_and(|entry| entry["task"].is_string())
    {
        return Err(Error::forbidden("Missing delegation lineage."));
    }
    Ok(parents)
}

/// UNION visits each identity once even if the stored graph is corrupt.
const TREE: &str = "WITH RECURSIVE tree(id) AS (
    VALUES (?1)
    UNION
    SELECT l.chat_id FROM conversation_lineage l JOIN tree t ON l.requester_chat_id=t.id
)";

pub(crate) fn descendants(db: &Db<'_>, id: &str) -> Result<Vec<String>> {
    Ok(db
        .0
        .prepare_cached(&format!("{TREE} SELECT id FROM tree WHERE id<>?1"))?
        .query_map([id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

// A restart can put both an unlaunched turn and a completed turn awaiting
// cleanup back in the queue. Only the former needs a new provider slot.
enum Recovery {
    Pending,
    Unfenced,
    Settling(RunStatus),
}

fn recovery(db: &Db<'_>, id: &str) -> Result<Recovery> {
    let Some(saved) = crate::worker::checkpoint::RunCheckpoint::load_in(db, id)? else {
        return Ok(Recovery::Pending);
    };
    if saved.launched() && !saved.completed() {
        return Ok(Recovery::Unfenced);
    }
    if saved.turn_pending == Some(true) {
        return Ok(Recovery::Pending);
    }
    if let Some(outcome) = saved.settled() {
        return Ok(Recovery::Settling(outcome.status));
    }
    if saved.completed() && !saved.provider_failed() {
        return Ok(Recovery::Settling(RunStatus::Succeeded));
    }
    Ok(Recovery::Pending)
}

fn queue_needs_slot(db: &Db<'_>, id: &str, outcome: Option<RunStatus>) -> Result<bool> {
    let Some(chat) = db.conversation(id)?.filter(|chat| chat.wakeup.is_some()) else {
        return Ok(true);
    };
    let Some(mut run) = db.run(id)? else {
        return Ok(true);
    };
    // Estimate which input can run once cleanup finishes. Only the local copy
    // changes. The scheduler still requires recovery to actually finish.
    run["recoveryPending"] = false.into();
    if let Some(status) = outcome {
        run["status"] = status.as_str().into();
    }
    Ok(
        !chats::continuation::retirement_blocks_wait(db, &chat, &run)?
            && !chats::continuation::holds_queue(db, &chat, Some(&run))?,
    )
}

// Keep historical tasks out of the hot path. Waiting without queued input
// still delays task_finished, but consumes no execution capacity.
fn demand(db: &Db<'_>, root: &str, caller: &str) -> Result<usize> {
    let query = format!(
        "{TREE}
        SELECT t.id, e.status,
            coalesce(e.recovery_pending=1 AND e.status<>'waiting',0) AS recovering,
            c.paused=0 AND EXISTS(
                SELECT 1 FROM chat_messages m WHERE m.chat_id=t.id
                AND m.status IN ('queued','sending')) AS pending_input
        FROM tree t JOIN conversations c ON c.id=t.id
        LEFT JOIN conversation_executions e ON e.chat_id=t.id
        WHERE t.id NOT IN (?1,?2) AND c.lifecycle='active'
        AND (e.status IN ('running','queued') OR recovering OR pending_input)"
    );
    let mut statement = db.0.prepare_cached(&query)?;
    let mut rows = statement.query([root, caller])?;
    let mut busy = 0;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let status: Option<String> = row.get(1)?;
        let recovering: bool = row.get(2)?;
        let pending: bool = row.get(3)?;
        let outcome = if recovering {
            match recovery(db, &id)? {
                Recovery::Unfenced => {
                    busy += 1;
                    continue;
                }
                Recovery::Settling(status) => Some(status),
                Recovery::Pending => None,
            }
        } else {
            None
        };
        let executing = status.as_deref() == Some("running")
            || (status.as_deref() == Some("queued") && outcome.is_none());
        if executing || (pending && queue_needs_slot(db, &id, outcome)?) {
            busy += 1;
        }
    }
    Ok(busy)
}

fn fingerprint(task: &str) -> String {
    crate::auth::digest(
        &task
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase(),
    )
}

fn limit(db: &Db<'_>, root: &str) -> Result<Option<usize>> {
    Ok(db
        .kv(&key(root))?
        .and_then(|record| record["limit"].as_u64())
        .map(|n| n as usize))
}

/// Called under the writer transaction. The first root request sets the budget.
/// Legacy trees that already have children keep the original default.
pub(super) fn check(
    db: &Db<'_>,
    caller: &Conversation,
    input: &DelegateTaskInput,
) -> Result<(usize, bool)> {
    let parents = ancestors(db, &caller.id)?;
    let root = parents.last().unwrap_or(caller);
    let busy = demand(db, &root.id, &caller.id)?;
    let saved = limit(db, &root.id)?;
    let mut maximum = saved.unwrap_or(MAX_ACTIVE);
    if let Some(selected) = input.max_concurrent_tasks {
        let started = db
            .0
            .prepare_cached("SELECT 1 FROM conversation_lineage WHERE requester_chat_id=? LIMIT 1")?
            .exists([&root.id])?;
        if !parents.is_empty() || ((saved.is_some() || started) && usize::from(selected) != maximum)
        {
            return Err(Error::bad(
                "Only the root can set maxConcurrentTasks on its first delegation.",
            ));
        }
        maximum = selected.into();
    }
    let digest = fingerprint(&input.task);
    for task in std::iter::once(caller).chain(&parents) {
        if task.requested_by.is_some()
            && db
                .kv(&key(&task.id))?
                .is_some_and(|entry| entry["task"] == digest)
        {
            return Err(Error::conflict(
                "This task already occurs in the delegation chain. Complete it here or delegate a distinct subtask.",
            ));
        }
    }

    // One queued successor can inherit the caller's slot after it parks. The
    // scheduler still enforces the hard limit, including on resumes and retries.
    if busy >= maximum {
        return Err(Error::conflict(format!(
            "The delegation tree has reached its limit of {maximum} tasks. Wait for work to finish or complete the task here."
        )));
    }
    Ok((maximum, parents.is_empty()))
}

pub(super) fn record(
    db: &Db<'_>,
    caller: &Conversation,
    child: &str,
    task: &str,
    (maximum, is_root): (usize, bool),
) -> Result<()> {
    if is_root && limit(db, &caller.id)?.is_none() {
        let root_key = key(&caller.id);
        let mut record = db.kv(&root_key)?.unwrap_or_else(|| json!({}));
        record["limit"] = maximum.into();
        db.set(&root_key, &record, None)?;
    }
    db.set(&key(child), &json!({ "task": fingerprint(task) }), None)
}

/// The worker holds its registration mutex until it has reserved this slot.
/// Parked waits and retained environments without a provider hold no slots.
pub(crate) fn can_launch(db: &Db<'_>, id: &str, active: &HashSet<String>) -> Result<bool> {
    // Capacity is separate from permission. Leave a corrupt chain to
    // Execution::refresh_access, which fails just that turn before launch.
    // Propagating the denial here would abort the entire scheduler tick.
    let parents = match ancestors(db, id) {
        Err(error) if error.status == 403 => return Ok(true),
        other => other?,
    };
    let Some(parent) = parents.last() else {
        return Ok(true);
    };
    let root = &parent.id;
    let maximum = limit(db, root)?.unwrap_or(MAX_ACTIVE);
    // A restart drops the in-memory registrations before the old remote
    // providers are fenced. A parked wait or an unlaunched recovery uses no slot.
    let mut statement = db.0.prepare_cached(&format!(
        "{TREE} SELECT t.id, coalesce(e.recovery_pending=1 AND e.status<>'waiting',0)
         FROM tree t LEFT JOIN conversation_executions e ON e.chat_id=t.id
         WHERE t.id NOT IN (?1,?2)"
    ))?;
    let mut rows = statement.query([root.as_str(), id])?;
    let mut occupied = 0;
    while let Some(row) = rows.next()? {
        let child: String = row.get(0)?;
        if active.contains(&child)
            || (row.get::<_, bool>(1)? && matches!(recovery(db, &child)?, Recovery::Unfenced))
        {
            occupied += 1;
            if occupied >= maximum {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
