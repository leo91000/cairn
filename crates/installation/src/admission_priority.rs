//! Which queued turns answer a person, and what background work leaves free for
//! them on each node (ADR-0104).
//!
//! The class of a turn is derived from who wrote its message, as Cairn recorded it when
//! it accepted the message. It decides scheduling only, never what a turn may do. A turn
//! without that record is background work.
use crate::{
    config::now,
    error::Result,
    nodes::{attempts::Attempt, placement},
    store::{Db, Store},
    validation::text,
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::{cell::Cell, collections::HashMap};

/// Background work that waited this long gets its guaranteed share of a node, even while
/// people keep writing.
pub(crate) const BACKGROUND_PATIENCE_MS: i64 = 10 * 60_000;

/// Time left for a queued turn below which it goes first. It has to prepare and retry a
/// refused admission within that time.
const EXPIRY_MARGIN_MS: i64 = 5 * 60_000;

/// Outlives any turn that can still start from the message.
const PLUGIN_PERSON_TTL_MS: i64 = 30 * 86_400_000;

/// Drops the record of a node that no longer takes work.
const LAST_START_TTL_MS: i64 = 30 * 86_400_000;

/// Whether a person wrote the message that entry `w` attests. `?1` is the current time.
macro_rules! by_person {
    () => {
        "(w.writer='person' OR w.writer='unknown' AND EXISTS(
           SELECT 1 FROM kv WHERE key='message-plugin-person:'||w.message_id
             AND (expires IS NULL OR expires>?1)))"
    };
}

/// Whether a person waits for the current turn of execution `e`: they wrote its message,
/// or one that this turn holds up, even if it was being handed to the turn when the turn
/// was interrupted. Continuations after a wait and compactions have no message of their
/// own. Without the named index, SQLite reads the whole conversation at every pass.
macro_rules! answers_person {
    () => {
        concat!(
            "(EXISTS(
               SELECT 1 FROM conversation_entry_writers w
               WHERE w.message_id=json_extract(e.boundary,'$.chatExecution.messageId')
                 AND w.chat_id=e.chat_id AND ",
            $crate::admission_priority::by_person!(),
            ") OR EXISTS(
               SELECT 1 FROM chat_messages m INDEXED BY chat_messages_pending
               JOIN conversations c ON c.id=m.chat_id
               JOIN conversation_entry_writers w ON w.message_id=m.id AND w.chat_id=m.chat_id
               WHERE m.chat_id=e.chat_id AND m.status IN ('queued','sending')
                 AND (c.paused=0 OR m.question_id IS NOT NULL) AND ",
            $crate::admission_priority::by_person!(),
            "))"
        )
    };
}

pub(crate) use by_person;

pub(crate) use answers_person;

/// The columns of a [`Turn`] for execution `e`, in the order of its fields. `?1` is the
/// current time. An execution from before `queuedAt` existed, or in its first turn, was
/// queued when it was created. The deadlines are those that end a queued turn. Its time
/// limit only does while it waits for another account after a quota failure, and then a
/// retry that already happened does not.
macro_rules! turn_columns {
    () => {
        concat!(
            $crate::admission_priority::answers_person!(),
            ",COALESCE(json_extract(e.boundary,'$.queuedAt'),e.created_at)
             ,COALESCE(json_extract(e.boundary,'$.requeuedAt'),
                       json_extract(e.boundary,'$.queuedAt'),e.created_at)
             ,(SELECT MIN(deadline) FROM (
                 SELECT e.retry_deadline_at AS deadline
                   WHERE e.retry_next_at IS NOT NULL OR NOT EXISTS(
                     SELECT 1 FROM conversation_checkpoints WHERE chat_id=e.chat_id
                       AND json_extract(state,'$.codexQuota'))
                 UNION ALL SELECT json_extract(state,'$.recoveryDeadlineMs')
                   FROM conversation_checkpoints WHERE chat_id=e.chat_id
                     AND json_extract(state,'$.codexQuota')
                 UNION ALL SELECT json_extract(state,'$.nativeResume.deadline')
                   FROM conversation_checkpoints WHERE chat_id=e.chat_id
                     AND json_extract(state,'$.nativeResume.state')='preparing'))"
        )
    };
}

pub(crate) use turn_columns;

fn plugin_person_key(message: &str) -> String {
    format!("message-plugin-person:{message}")
}

/// Records that a person admitted by a plugin connection wrote `message`. ADR-0075 keeps
/// such a writer `unknown`, because the platform account is not a Cairn account.
pub(crate) fn record_plugin_person(db: &Db<'_>, message: &str) -> Result<()> {
    db.set(
        &plugin_person_key(message),
        &true.into(),
        Some(now() + PLUGIN_PERSON_TTL_MS),
    )
}

/// The message changed or was withdrawn: whoever did that attests it again.
pub(crate) fn forget_plugin_person(db: &Db<'_>, message: &str) -> Result<()> {
    db.delete(&plugin_person_key(message))
}

/// The current turn of an execution, as admission sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Turn {
    /// A person waits for it. Delegated tasks, rules, schedules, continuations and
    /// anything unattributed are background work.
    person: bool,
    /// When it was first queued, which is its place: an interrupted turn keeps it.
    queued_at: i64,
    /// When its current wait started.
    waits_since: i64,
    /// When waiting ends it: it continues work under a deadline that keeps running.
    deadline: Option<i64>,
}

impl Turn {
    pub(crate) fn of(db: &Db<'_>, run: &str) -> Result<Self> {
        Ok(db
            .0
            .prepare_cached(concat!(
                "SELECT ",
                turn_columns!(),
                " FROM conversation_executions e WHERE e.chat_id=?2"
            ))?
            .query_row(params![now(), run], |row| Self::from_row(row, 0))
            .optional()?
            .unwrap_or(Self {
                person: false,
                queued_at: now(),
                waits_since: now(),
                deadline: None,
            }))
    }

    /// Reads the [`turn_columns`] that start at column `first`.
    pub(crate) fn from_row(row: &rusqlite::Row<'_>, first: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            person: row.get(first)?,
            queued_at: row.get(first + 1)?,
            waits_since: row.get(first + 2)?,
            deadline: row.get(first + 3)?,
        })
    }

    pub(crate) fn person(self) -> bool {
        self.person
    }

    fn overdue(self) -> bool {
        !self.person && now() - self.waits_since >= BACKGROUND_PATIENCE_MS
    }

    /// Little time is left before waiting ends it.
    fn expiring(self) -> bool {
        self.deadline
            .is_some_and(|deadline| deadline - now() <= EXPIRY_MARGIN_MS)
    }

    pub(crate) fn class(self) -> &'static str {
        if self.person { "person" } else { "background" }
    }
}

/// Reports how long an admitted turn stayed queued, without its content or its writer.
pub(crate) async fn log_wait(store: &Store, run: &str) {
    if !crate::performance::enabled() {
        return;
    }
    let id = run.to_owned();
    let Ok(turn) = store.read(move |db| Turn::of(db, &id)).await else {
        return;
    };
    tracing::info!(
        target: "cairn_performance",
        operation = "admission_wait",
        id = crate::performance::identity(run),
        class = turn.class(),
        wait_ms = u64::try_from(now() - turn.waits_since).unwrap_or_default()
    );
}

/// Slots that background work leaves free for people on a node of `capacity` slots.
/// Smaller nodes keep none: one slot would be a third or more of their throughput.
pub(crate) fn reserve(capacity: u64) -> u64 {
    if capacity < 4 {
        0
    } else {
        (capacity / 8).max(1)
    }
}

/// Slots that overdue background work may occupy ahead of people.
pub(crate) fn guaranteed(capacity: u64) -> u64 {
    (capacity / 4).max(1)
}

/// The slot that another run may take before this one.
#[derive(Clone)]
struct Promise {
    claims: Claims,
    /// Where that run may start.
    nodes: Vec<String>,
}

/// The runs that go before another one, first come first served.
#[derive(Clone, Default)]
pub(crate) struct Before {
    /// One that prepares, or people whose turn to prepare comes next. They may take a slot
    /// wherever they can start.
    pub preparing: Vec<String>,
    /// Background turns ahead of people that wait for another preparation, each with the
    /// node where it would start now.
    pub deferred: Vec<(String, String)>,
}

impl Before {
    pub(crate) fn is_empty(&self) -> bool {
        self.preparing.is_empty() && self.deferred.is_empty()
    }
}

/// What a placement decision needs to share the slots of a node.
#[derive(Clone)]
pub(crate) struct Claims {
    pub turn: Turn,
    /// Runs that go before this one, first come first served.
    promises: Vec<Promise>,
    /// Active background attempts per node, read only for overdue background work.
    background: HashMap<String, u64>,
}

impl Claims {
    pub(crate) fn load(db: &Db<'_>, run: &str, attempts: &[Attempt]) -> Result<Self> {
        let turn = Turn::of(db, run)?;
        Ok(Self {
            turn,
            promises: Vec::new(),
            background: if turn.overdue() {
                background_attempts(db, attempts)?
            } else {
                HashMap::new()
            },
        })
    }

    /// Accounts for the runs that go before this one on `nodes`. A run that holds its slot
    /// already counts.
    pub(crate) fn give_way(
        &mut self,
        db: &Db<'_>,
        before: &Before,
        nodes: &[Value],
        attempts: &[Attempt],
        configured: bool,
    ) -> Result<()> {
        let admitted = |run: &str| {
            attempts
                .iter()
                .any(|attempt| attempt.run_id == run && crate::nodes::is_active_attempt(attempt))
        };
        for run in before.preparing.iter().filter(|run| !admitted(run)) {
            self.promises.push(Promise {
                claims: Self::load(db, run, attempts)?,
                nodes: placement::nodes_for(db, run, nodes, attempts, configured)?,
            });
        }
        for (run, node) in before.deferred.iter().filter(|(run, _)| !admitted(run)) {
            self.promises.push(Promise {
                claims: Self::load(db, run, attempts)?,
                nodes: vec![node.clone()],
            });
        }
        Ok(())
    }

    /// How many of the `free` slots of a node this turn may take now.
    pub(crate) fn available(&self, node: &str, capacity: u64, free: u64) -> u64 {
        let mut free = free;
        let mut background_first = false;
        for Promise { claims, nodes } in &self.promises {
            // Overdue work takes turns with people: one goes first, not its whole backlog.
            let behind = background_first && !claims.turn.person && !claims.turn.expiring();
            if !behind
                && nodes.iter().any(|id| id == node)
                && claims.available(node, capacity, free) > 0
            {
                free -= 1;
                background_first |= !claims.turn.person;
            }
        }
        let background = self.background.get(node).copied().unwrap_or(0);
        if self.turn.person
            || self.turn.expiring()
            || self.turn.overdue() && background < guaranteed(capacity)
        {
            free
        } else {
            free.saturating_sub(reserve(capacity))
        }
    }
}

#[cfg(test)]
impl Default for Claims {
    /// Any free slot, as for a person's turn.
    fn default() -> Self {
        Self {
            turn: Turn {
                person: true,
                queued_at: 0,
                waits_since: 0,
                deadline: None,
            },
            promises: Vec::new(),
            background: HashMap::new(),
        }
    }
}

#[cfg(test)]
impl Claims {
    /// Only what the reserve leaves.
    pub(crate) fn background() -> Self {
        let mut claims = Self::default();
        claims.turn.person = false;
        claims.turn.waits_since = now();
        claims
    }
}

fn last_start_key(node: &str) -> String {
    format!("node-last-start:{node}")
}

/// Records the class of the turn that takes a slot. Its conversation may already wait with
/// a turn of the other class when the next one is chosen.
pub(crate) fn record_start(db: &Db<'_>, attempt: &Attempt) -> Result<()> {
    let person = Turn::of(db, &attempt.run_id)?.person;
    db.set(
        &last_start_key(&attempt.node_id),
        &json!({ "attemptId": attempt.id, "person": person }),
        Some(now() + LAST_START_TTL_MS),
    )
}

/// Whether a person's turn was the last to start on `node`, or none did.
fn person_started_last(db: &Db<'_>, node: &str, attempts: &[Attempt]) -> Result<bool> {
    // The most recent attempt comes first.
    let Some(last) = attempts.iter().find(|attempt| attempt.node_id == node) else {
        return Ok(true);
    };
    match db.kv(&last_start_key(node))? {
        Some(start) if start["attemptId"] == last.id => Ok(start["person"] == true),
        // An older version admitted it, or the record expired.
        _ => Ok(Turn::of(db, &last.run_id)?.person),
    }
}

/// Active attempts of background turns on each node. An idle environment has no turn,
/// and gives way to any that needs its slot.
fn background_attempts(db: &Db<'_>, attempts: &[Attempt]) -> Result<HashMap<String, u64>> {
    let mut nodes = HashMap::new();
    for attempt in attempts
        .iter()
        .filter(|attempt| crate::nodes::is_active_attempt(attempt))
    {
        if !Turn::of(db, &attempt.run_id)?.person
            && !crate::worker::idle::rests_in(db, &attempt.run_id, &attempt.id)?
        {
            *nodes.entry(attempt.node_id.clone()).or_default() += 1;
        }
    }
    Ok(nodes)
}

/// Places with a free slot where background work is below its guaranteed share, and did
/// not start last: it takes turns with people, or it would keep a single slot from them.
pub(crate) struct Owed {
    nodes: Vec<Value>,
    /// The other nodes with a free slot, where people go first.
    others: Vec<Value>,
    attempts: Vec<Attempt>,
    configured: bool,
    /// Turns that may still pass ahead of people on the host.
    host: Cell<u64>,
}

impl Owed {
    /// `hosted` lists the active executions of the host, which runs `concurrency` of them.
    pub(crate) fn load(
        db: &Db<'_>,
        hosted: &[String],
        concurrency: usize,
        configured: bool,
    ) -> Result<Self> {
        let attempts = db.attempts()?;
        let background = background_attempts(db, &attempts)?;
        let (mut nodes, mut others) = (Vec::new(), Vec::new());
        for (node, capacity) in placement::nodes_with_room(db, &attempts, configured)? {
            let id = text(&node, "id");
            let below = background.get(id).copied().unwrap_or(0) < guaranteed(capacity);
            if below && person_started_last(db, id, &attempts)? {
                nodes.push(node);
            } else {
                others.push(node);
            }
        }
        let mut hosted_background = 0;
        for run in hosted {
            hosted_background += u64::from(!Turn::of(db, run)?.person);
        }
        // Nothing records who started last here, so people keep a single slot.
        let host = if hosted.len() < concurrency && concurrency > 1 {
            guaranteed(concurrency as u64).saturating_sub(hosted_background)
        } else {
            0
        };
        Ok(Self {
            nodes,
            others,
            attempts,
            configured,
            host: Cell::new(host),
        })
    }

    /// Whether the queued `run` would start in one of these places. `hosted` runs start as
    /// processes of the host, others in a slot of a node their agent may use.
    pub(crate) fn covers(&self, db: &Db<'_>, run: &str, hosted: bool) -> Result<bool> {
        if hosted {
            let left = self.host.get();
            self.host.set(left.saturating_sub(1));
            return Ok(left > 0);
        }
        let among = |nodes: &[Value]| {
            if nodes.is_empty() {
                return Ok(Vec::new());
            }
            placement::nodes_for(db, run, nodes, &self.attempts, self.configured)
        };
        let owed = among(&self.nodes)?;
        if owed.is_empty() || among(&self.others)?.is_empty() {
            return Ok(!owed.is_empty());
        }
        // Passing ahead for one node must not take the slot of another from a person.
        Ok(placement::destination(db, run, self.configured)?.is_some_and(|id| owed.contains(&id)))
    }
}

/// Orders a scheduling pass: people first, then background work, each by its place.
/// Where background work is below its guaranteed share, its overdue turns pass ahead of
/// people. Turns that waiting would soon end come before all others.
pub(crate) fn order<T, O>(
    queue: &mut [T],
    turn: impl Fn(&T) -> Turn,
    owed: impl FnOnce() -> Result<O>,
    covers: impl Fn(&O, &T) -> Result<bool>,
) -> Result<()> {
    queue.sort_by_cached_key(|entry| {
        let turn = turn(entry);
        (!turn.expiring(), !turn.person, turn.queued_at)
    });
    let person = |entry: &T| turn(entry).person;
    let Some(mut ahead) = queue
        .iter()
        .position(|entry| person(entry) && !turn(entry).expiring())
    else {
        return Ok(());
    };
    let overdue: Vec<_> = (ahead..queue.len())
        .filter(|index| turn(&queue[*index]).overdue())
        .collect();
    if overdue.is_empty() {
        return Ok(());
    }
    let owed = owed()?;
    for index in overdue {
        if covers(&owed, &queue[index])? {
            queue[ahead..=index].rotate_right(1);
            ahead += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        conversation_writers::{EntryWriter, record_message},
        run_fixture::DbRunFixture,
        run_status::RunStatus,
        worker::checkpoint::RunCheckpoint,
    };

    fn turn(person: bool, waited: i64) -> Turn {
        let since = now() - waited;
        Turn {
            person,
            queued_at: since,
            waits_since: since,
            deadline: None,
        }
    }

    fn claims(person: bool, waited: i64, background: u64, promise: Option<&Promise>) -> Claims {
        Claims {
            turn: turn(person, waited),
            promises: promise.cloned().into_iter().collect(),
            background: HashMap::from([("node".to_owned(), background)]),
        }
    }

    #[test]
    fn the_reserve_scales_with_the_node_and_spares_small_ones() {
        let shares = [1, 2, 3, 4, 8, 15, 16, 32].map(|slots| (reserve(slots), guaranteed(slots)));
        assert_eq!(
            shares,
            [
                (0, 1),
                (0, 1),
                (0, 1),
                (1, 1),
                (1, 2),
                (1, 3),
                (2, 4),
                (4, 8)
            ]
        );
    }

    #[test]
    fn slots_are_shared_by_class_wait_and_ongoing_preparations() {
        let late = BACKGROUND_PATIENCE_MS;
        let promise = |person, waited, background| Promise {
            claims: claims(person, waited, background, None),
            nodes: vec!["node".into()],
        };
        let (ordinary, person) = (promise(false, 0, 0), promise(true, 0, 0));
        let (overdue, served) = (promise(false, late, 1), promise(false, late, 2));
        let left = |ms| {
            let mut claims = claims(false, 0, 7, None);
            claims.turn.deadline = Some(now() + ms);
            claims
        };
        let expiring = Promise {
            claims: left(EXPIRY_MARGIN_MS),
            nodes: vec!["node".into()],
        };
        for (claims, free, available) in [
            (claims(true, 0, 0, None), 1, 1),
            (claims(false, 0, 0, None), 1, 0),
            (claims(false, 0, 0, None), 2, 1),
            // Overdue work takes the reserve only below its share of two slots.
            (claims(false, late, 1, None), 1, 1),
            (claims(false, late, 2, None), 1, 0),
            // A background preparation never takes the reserve, so a person can.
            (claims(true, 0, 0, Some(&ordinary)), 1, 1),
            (claims(true, 0, 0, Some(&ordinary)), 2, 1),
            (claims(true, 0, 0, Some(&overdue)), 1, 0),
            (claims(true, 0, 0, Some(&served)), 1, 1),
            (claims(true, 0, 0, Some(&expiring)), 1, 0),
            // Work that a deadline would soon end does not wait for the reserve.
            (left(EXPIRY_MARGIN_MS), 1, 1),
            (left(2 * EXPIRY_MARGIN_MS), 1, 0),
            (claims(false, 0, 0, Some(&person)), 2, 0),
            (claims(false, 0, 0, Some(&person)), 3, 1),
        ] {
            assert_eq!(claims.available("node", 8, free), available);
        }
        // Of the overdue turns ahead of a person, only one goes first. Deadlines do not wait.
        for (ahead, free, available) in [
            ([&overdue, &overdue], 2, 1),
            ([&overdue, &overdue], 1, 0),
            ([&ordinary, &overdue], 2, 1),
            ([&overdue, &expiring], 2, 0),
            ([&expiring, &expiring], 3, 1),
        ] {
            let mut person = claims(true, 0, 0, None);
            person.promises = ahead.map(Clone::clone).into();
            assert_eq!(person.available("node", 8, free), available);
        }
        // Without a reserve, both preparations could need the last slot, unless the
        // other one has to start elsewhere.
        assert_eq!(
            claims(true, 0, 0, Some(&ordinary)).available("node", 2, 1),
            0
        );
        let elsewhere = Promise {
            nodes: vec!["other".into()],
            ..ordinary
        };
        assert_eq!(
            claims(true, 0, 0, Some(&elsewhere)).available("node", 2, 1),
            1
        );
    }

    #[tokio::test]
    async fn a_run_counts_once_and_only_where_it_may_start() {
        use crate::{attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture};
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let ids = [crate::config::id(), crate::config::id()];
                let agent = crate::agent_fixture::profile(json!({
                    "id": crate::config::id(), "access": { "backend": "auto", "nodes": ids },
                }))?;
                db.save_agent(&agent)?;
                db.save_conversation_boundary(&json!({
                    "id": "chat", "agentId": agent.id,
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": "chat", "status": "running", "pinnedNodeId": ids[0],
                    "snapshot": { "agent": agent },
                }))?;
                let nodes = ids.each_ref().map(|id| {
                    json!({
                        "id": id, "accepting": true, "executionReady": true, "lastSeen": now(),
                        "runtimeId": crate::nodes::component_runtime(),
                        "capabilities": { "kvm": true },
                    })
                });
                let behind = |db: &Db<'_>, run: &str| {
                    let mut claims = claims(true, 0, 0, None);
                    let before = Before {
                        preparing: vec![run.into()],
                        ..Default::default()
                    };
                    claims.give_way(db, &before, &nodes, &db.attempts()?, true)?;
                    Ok::<_, crate::error::Error>(
                        ids.each_ref().map(|node| claims.available(node, 1, 1)),
                    )
                };
                assert_eq!(behind(db, "chat")?, [0, 1]);
                assert_eq!(behind(db, "deleted")?, [1, 1]);
                db.put_node_fixture(&nodes[0])?;
                db.put_attempt_fixture(&json!({ "runId": "chat", "nodeId": ids[0] }))?;
                assert_eq!(behind(db, "chat")?, [1, 1]);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_idle_environment_is_no_background_turn() {
        use crate::{attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture};
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let (node, attempt) = (crate::config::id(), crate::config::id());
                db.put_node_fixture(&json!({ "id": node }))?;
                db.add_run_fixture(&json!({ "chatId": "task", "status": "succeeded" }))?;
                db.put_attempt_fixture(&json!({
                    "id": attempt, "runId": "task", "nodeId": node,
                }))?;
                let held = |db: &Db<'_>| {
                    Ok::<_, crate::error::Error>(
                        background_attempts(db, &db.attempts()?)?
                            .get(&node)
                            .copied(),
                    )
                };
                assert_eq!(held(db)?, Some(1));
                let marker = crate::worker::idle::marker("task");
                db.set(&marker, &json!({ "attempt": attempt }), None)?;
                assert_eq!(held(db)?, None);
                // The environment took another message, so it works again.
                db.set(&marker, &json!({ "message": "next" }), None)?;
                assert_eq!(held(db)?, Some(1));
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn a_pass_serves_people_then_background_work_by_time_waited() {
        let queue = || {
            vec![
                ("recent task", turn(false, 60_000)),
                ("second person", turn(true, 120_000)),
                ("overdue task", turn(false, 2 * BACKGROUND_PATIENCE_MS)),
                ("first person", turn(true, 180_000)),
                ("overdue elsewhere", turn(false, 3 * BACKGROUND_PATIENCE_MS)),
            ]
        };
        let names = |owed: &[&str]| {
            let mut queue = queue();
            order(
                &mut queue,
                |entry| entry.1,
                || Ok(owed),
                |owed, entry| Ok(owed.contains(&entry.0)),
            )
            .unwrap();
            queue.into_iter().map(|entry| entry.0).collect::<Vec<_>>()
        };
        let by_age = [
            "first person",
            "second person",
            "overdue elsewhere",
            "overdue task",
            "recent task",
        ];
        assert_eq!(names(&[]), by_age);
        assert_eq!(
            names(&["overdue task", "recent task"]),
            [
                "overdue task",
                "first person",
                "second person",
                "overdue elsewhere",
                "recent task"
            ]
        );
        let mut last_chance = turn(false, 0);
        last_chance.deadline = Some(now() + EXPIRY_MARGIN_MS);
        let mut urgent = vec![("person", turn(true, 9)), ("last chance", last_chance)];
        order(&mut urgent, |entry| entry.1, || Ok(()), |(), _| Ok(false)).unwrap();
        assert_eq!(urgent[0].0, "last chance");

        let mut alone = vec![("task", turn(false, 2 * BACKGROUND_PATIENCE_MS))];
        order(
            &mut alone,
            |entry| entry.1,
            || -> Result<()> { panic!("nobody waits: shares are not needed") },
            |(), _| Ok(true),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn only_a_recorded_person_gets_priority() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.save_conversation_boundary(&json!({
                    "id": "chat",
                    "agentId": crate::config::MAIN_AGENT_ID,
                    "nativeProvenanceUnknown": false,
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": "chat", "createdAt": 5, "status": "succeeded",
                    "chatExecution": { "messageId": "turn", "text": "Turn" },
                    "snapshot": { "agent": { "provider": "codex" } },
                }))?;
                db.put_message(&json!({
                    "id": "turn", "chatId": "chat", "text": "Turn", "status": "sending", "createdAt": 1,
                }))?;
                let person = |db: &Db<'_>| Turn::of(db, "chat").map(|turn| turn.person);
                assert!(!person(db)?, "no attestation");
                for (writer, expected) in [
                    (EntryWriter::Person("alice".into()), true),
                    (EntryWriter::Rule("rule".into()), false),
                    (EntryWriter::Agent, false),
                    (EntryWriter::Unknown, false),
                ] {
                    record_message(db, "chat", "turn", &writer)?;
                    assert_eq!(person(db)?, expected, "{writer:?}");
                }
                // A plugin admitted the person behind an unattributed message.
                record_plugin_person(db, "turn")?;
                assert!(person(db)?);
                record_message(db, "chat", "turn", &EntryWriter::Agent)?;
                assert!(!person(db)?, "an agent rewrote the message");
                record_message(db, "chat", "turn", &EntryWriter::Unknown)?;
                forget_plugin_person(db, "turn")?;
                assert!(!person(db)?);

                // A continuation carries the identity of its wakeup, not of a message.
                record_message(db, "chat", "turn", &EntryWriter::Person("alice".into()))?;
                db.put_message(&json!({
                    "id": "turn", "chatId": "chat", "text": "Turn", "status": "delivered", "createdAt": 1,
                }))?;
                db.update_run_boundary("chat", &json!({ "chatExecution": { "messageId": "wakeup" } }))?;
                assert!(!person(db)?);

                // It has priority again while it holds up what a person wrote since.
                let next = |status: &str| {
                    json!({
                        "id": "next", "chatId": "chat", "text": "Any news?",
                        "status": status, "createdAt": 2,
                    })
                };
                db.put_message(&next("queued"))?;
                record_message(db, "chat", "next", &EntryWriter::Agent)?;
                assert!(!person(db)?);
                record_message(db, "chat", "next", &EntryWriter::Person("alice".into()))?;
                assert!(person(db)?);
                let pause = |db: &Db<'_>, paused: bool| {
                    db.0.execute("UPDATE conversations SET paused=?", [paused])
                };
                pause(db, true)?;
                assert!(!person(db)?, "the queue of the conversation is paused");
                let mut answer = next("queued");
                answer["questionId"] = "question".into();
                db.put_message(&answer)?;
                assert!(person(db)?, "an answer passes the pause");
                pause(db, false)?;
                db.put_message(&next("sending"))?;
                assert!(person(db)?, "the interrupted turn did not read it yet");
                db.put_message(&next("delivered"))?;
                assert!(!person(db)?);

                // Each turn waits from when it was queued, not from its first turn.
                assert_eq!(Turn::of(db, "chat")?.queued_at, 5);
                let before = now();
                let set = |status| crate::runs::RunChanges::status(status);
                db.change_run("chat", set(RunStatus::Queued))?;
                let first = Turn::of(db, "chat")?.queued_at;
                assert!(first >= before);

                // An interrupted turn keeps its place, and its next wait starts anew.
                db.update_run_boundary("chat", &json!({ "queuedAt": 7 }))?;
                db.change_run("chat", set(RunStatus::Running))?;
                db.change_run("chat", set(RunStatus::Queued))?;
                let interrupted = Turn::of(db, "chat")?;
                assert_eq!(interrupted.queued_at, 7);
                assert!(interrupted.waits_since >= before);
                assert!(!Turn::of(db, "chat")?.overdue(), "the time it ran is no wait");

                // So does one whose failure is still being recovered, unlike a turn that
                // failed for good and that someone resumes.
                for recovering in [true, false] {
                    db.change_run(
                        "chat",
                        crate::runs::RunChanges {
                            recovery_pending: Some(recovering),
                            ..set(RunStatus::Failed)
                        },
                    )?;
                    db.change_run("chat", set(RunStatus::Queued))?;
                    assert_eq!(Turn::of(db, "chat")?.queued_at == 7, recovering);
                }

                // The next input of the conversation goes to the back.
                db.change_run("chat", set(RunStatus::Running))?;
                db.change_run(
                    "chat",
                    crate::runs::RunChanges {
                        boundary: Some(json!({ "chatExecution": { "messageId": "next" } })),
                        ..set(RunStatus::Queued)
                    },
                )?;
                let next = Turn::of(db, "chat")?;
                assert!(next.queued_at >= before);
                assert_eq!(next.waits_since, next.queued_at);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn the_nearest_deadline_that_ends_a_queued_turn_counts() {
        use crate::{run_retry::Retry, worker::checkpoint::NativeResume};
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.save_conversation_boundary(&json!({
                    "id": "chat", "agentId": crate::config::MAIN_AGENT_ID,
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": "chat", "status": "queued",
                    "snapshot": { "agent": { "provider": "codex" } },
                }))?;
                let deadline = |db: &Db<'_>| Turn::of(db, "chat").map(|turn| turn.deadline);
                assert_eq!(deadline(db)?, None);
                for (saved, expected) in [
                    (RunCheckpoint::default(), None),
                    (
                        RunCheckpoint {
                            recovery_deadline_ms: Some(900),
                            ..Default::default()
                        },
                        None,
                    ),
                    (
                        RunCheckpoint {
                            recovery_deadline_ms: Some(900),
                            codex_quota: Some(true),
                            ..Default::default()
                        },
                        Some(900),
                    ),
                    (
                        RunCheckpoint {
                            recovery_deadline_ms: Some(900),
                            codex_quota: Some(true),
                            native_resume: Some(NativeResume::Preparing { deadline: 800 }),
                            ..Default::default()
                        },
                        Some(800),
                    ),
                    (
                        RunCheckpoint {
                            native_resume: Some(NativeResume::WaitingForStorage { deadline: 800 }),
                            ..Default::default()
                        },
                        None,
                    ),
                ] {
                    saved.store_in(db, "chat")?;
                    assert_eq!(deadline(db)?, expected);
                }
                let cause = serde_json::from_value(json!({
                    "kind": "server", "message": "Overloaded",
                }))?;
                let retry = Retry::next(None, cause, now()).unwrap();
                let ends = retry.deadline_at;
                db.change_run(
                    "chat",
                    crate::runs::RunChanges {
                        retry: Some(Some(retry)),
                        ..Default::default()
                    },
                )?;
                assert!(ends.is_some());
                assert_eq!(deadline(db)?, ends);
                assert_eq!(db.queued_run_candidates()?[0].turn.deadline, ends);

                // That retry has run since, then the quota of its account ran out.
                RunCheckpoint {
                    codex_quota: Some(true),
                    ..Default::default()
                }
                .store_in(db, "chat")?;
                assert_eq!(deadline(db)?, ends);
                db.0.execute("UPDATE conversation_executions SET retry_next_at=NULL", [])?;
                assert_eq!(deadline(db)?, None);
                Ok(())
            })
            .await
            .unwrap();
    }
}
