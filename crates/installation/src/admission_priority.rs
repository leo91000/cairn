//! Which queued turns answer a person, and what background work leaves free for
//! them on each node (ADR-0103).
//!
//! The class of a turn is derived from who wrote its message, as Cairn recorded it when
//! it accepted the message. It decides scheduling only, never what a turn may do. A turn
//! without that record is background work.
use crate::{
    config::now,
    error::{Error, Result},
    nodes::attempts::Attempt,
    store::{Db, Store},
    worker::checkpoint::RunCheckpoint,
};
use rusqlite::{OptionalExtension, params};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Background work that waited this long gets its guaranteed share of a node, even while
/// people keep writing.
pub(crate) const BACKGROUND_PATIENCE_MS: i64 = 10 * 60_000;

/// Outlives any turn that can still start from the message.
const PLUGIN_PERSON_TTL_MS: i64 = 30 * 86_400_000;

/// Whether a person wrote the message that entry `w` attests. `?1` is the current time.
macro_rules! by_person {
    () => {
        "(w.writer='person' OR w.writer='unknown' AND EXISTS(
           SELECT 1 FROM kv WHERE key='message-plugin-person:'||w.message_id
             AND (expires IS NULL OR expires>?1)))"
    };
}

/// Whether a person waits for the current turn of execution `e`: they wrote its message,
/// or one that this turn holds up. Continuations after a wait and compactions have no
/// message of their own.
macro_rules! answers_person {
    () => {
        concat!(
            "(EXISTS(
               SELECT 1 FROM conversation_entry_writers w
               WHERE w.message_id=json_extract(e.boundary,'$.chatExecution.messageId')
                 AND w.chat_id=e.chat_id AND ",
            $crate::admission_priority::by_person!(),
            ") OR EXISTS(
               SELECT 1 FROM chat_messages m
               JOIN conversations c ON c.id=m.chat_id
               JOIN conversation_entry_writers w ON w.message_id=m.id AND w.chat_id=m.chat_id
               WHERE m.chat_id=e.chat_id AND m.status='queued'
                 AND (c.paused=0 OR m.question_id IS NOT NULL) AND ",
            $crate::admission_priority::by_person!(),
            "))"
        )
    };
}

pub(crate) use by_person;

pub(crate) use answers_person;

/// When the current turn of execution `e` was first queued, which is its place in the
/// queue: an interrupted turn keeps it. Executions from before this record existed, or in
/// their first turn, fall back to their creation.
macro_rules! queued_since {
    () => {
        "COALESCE(json_extract(e.boundary,'$.queuedAt'),e.created_at)"
    };
}

pub(crate) use queued_since;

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
    pub person: bool,
    pub queued_at: i64,
}

impl Turn {
    pub(crate) fn of(db: &Db<'_>, run: &str) -> Result<Self> {
        Ok(db
            .0
            .prepare_cached(concat!(
                "SELECT ",
                answers_person!(),
                ",",
                queued_since!(),
                " FROM conversation_executions e WHERE e.chat_id=?2"
            ))?
            .query_row(params![now(), run], |row| {
                Ok(Self {
                    person: row.get(0)?,
                    queued_at: row.get(1)?,
                })
            })
            .optional()?
            .unwrap_or(Self {
                person: false,
                queued_at: now(),
            }))
    }

    pub(crate) fn overdue(self) -> bool {
        !self.person && now() - self.queued_at >= BACKGROUND_PATIENCE_MS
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
    let read = store.read(move |db| {
        // An interrupted turn already ran since it was first queued.
        let requeued: Option<i64> =
            db.0.prepare_cached(
                "SELECT json_extract(boundary,'$.requeuedAt') FROM conversation_executions WHERE chat_id=?",
            )?
            .query_row([&id], |row| row.get(0))
            .optional()?
            .flatten();
        let turn = Turn::of(db, &id)?;
        Ok((turn, requeued.unwrap_or(turn.queued_at)))
    });
    let Ok((turn, since)) = read.await else {
        return;
    };
    tracing::info!(
        target: "cairn_performance",
        operation = "admission_wait",
        id = crate::performance::identity(run),
        class = turn.class(),
        wait_ms = u64::try_from(now() - since).unwrap_or_default()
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

/// The slot that another run will take when it ends its preparation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Promise {
    turn: Turn,
    /// The only node it can use, when it is known.
    node: Option<String>,
}

impl Promise {
    /// Nothing is promised once `run` holds its slot: it already counts as used.
    fn load(db: &Db<'_>, run: &str, attempts: &[Attempt]) -> Result<Option<Self>> {
        if attempts
            .iter()
            .any(|attempt| attempt.run_id == run && crate::nodes::is_active_attempt(attempt))
        {
            return Ok(None);
        }
        Ok(Some(Self {
            turn: Turn::of(db, run)?,
            node: destination_node(db, run)?,
        }))
    }
}

/// The node where `run` has to start: its environment, a move or a restriction.
pub(crate) fn destination_node(db: &Db<'_>, run: &str) -> Result<Option<String>> {
    let current = db
        .run(run)?
        .ok_or_else(|| Error::not_found("Run not found"))?;
    let environment = RunCheckpoint::load_in(db, run)?
        .filter(|_| current["environmentExpired"] != true)
        .and_then(|saved| saved.node_id.flatten());
    Ok(environment.or_else(|| {
        ["targetNodeId", "pinnedNodeId"]
            .into_iter()
            .find_map(|field| current[field].as_str().map(str::to_owned))
    }))
}

/// What a placement decision needs to share the slots of a node.
pub(crate) struct Claims {
    pub turn: Turn,
    /// Waiting can end this turn: it continues work under a deadline that keeps running.
    expiring: bool,
    promise: Option<Promise>,
    /// Active background attempts per node, read only for overdue background work.
    background: HashMap<String, u64>,
}

impl Claims {
    pub(crate) fn load(
        db: &Db<'_>,
        run: &str,
        checkpoint: &Value,
        attempts: &[Attempt],
    ) -> Result<Self> {
        let turn = Turn::of(db, run)?;
        Ok(Self {
            turn,
            expiring: checkpoint["nativeResume"]["state"] == "preparing"
                || checkpoint["recoveryDeadlineMs"].is_number(),
            promise: None,
            background: if turn.overdue() {
                background_attempts(db, attempts)?
            } else {
                HashMap::new()
            },
        })
    }

    /// Accounts for `other`, which prepares at the same time as this run.
    pub(crate) fn beside(
        &mut self,
        db: &Db<'_>,
        other: Option<&str>,
        attempts: &[Attempt],
    ) -> Result<()> {
        self.promise = other
            .map(|run| Promise::load(db, run, attempts))
            .transpose()?
            .flatten();
        Ok(())
    }

    /// How many of the `free` slots of a node this turn may take now.
    pub(crate) fn available(&self, node: &str, capacity: u64, free: u64) -> u64 {
        let reserve = reserve(capacity);
        let promised = self.promise.as_ref().is_some_and(|other| {
            other.node.as_deref().is_none_or(|only| only == node)
                // Ordinary background work never takes the reserve.
                && (other.turn.person || other.turn.overdue() || free > reserve)
        });
        let free = free.saturating_sub(promised.into());
        let background = self.background.get(node).copied().unwrap_or(0);
        if self.turn.person
            || self.expiring
            || self.turn.overdue() && background < guaranteed(capacity)
        {
            free
        } else {
            free.saturating_sub(reserve)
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
            },
            expiring: false,
            promise: None,
            background: HashMap::new(),
        }
    }
}

/// Active attempts of background turns on each node.
fn background_attempts(db: &Db<'_>, attempts: &[Attempt]) -> Result<HashMap<String, u64>> {
    let mut nodes = HashMap::new();
    for attempt in attempts
        .iter()
        .filter(|attempt| crate::nodes::is_active_attempt(attempt))
    {
        if !Turn::of(db, &attempt.run_id)?.person {
            *nodes.entry(attempt.node_id.clone()).or_default() += 1;
        }
    }
    Ok(nodes)
}

/// Where a queued turn can start.
pub(crate) enum Destination {
    /// A slot of this node, or of any node.
    Node(Option<String>),
    /// A process of the host itself.
    Host,
}

/// Places with a free slot where background work is below its guaranteed share.
pub(crate) struct Owed {
    nodes: HashSet<String>,
    host: bool,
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
        let nodes = crate::nodes::placement::free_slots(db, &attempts, configured)?
            .into_iter()
            .filter(|(node, capacity, free)| {
                *free > 0 && background.get(node).copied().unwrap_or(0) < guaranteed(*capacity)
            })
            .map(|(node, ..)| node)
            .collect();
        let mut hosted_background = 0;
        for run in hosted {
            hosted_background += u64::from(!Turn::of(db, run)?.person);
        }
        Ok(Self {
            nodes,
            host: hosted.len() < concurrency && hosted_background < guaranteed(concurrency as u64),
        })
    }

    fn covers(&self, destination: &Destination) -> bool {
        match destination {
            Destination::Host => self.host,
            Destination::Node(Some(node)) => self.nodes.contains(node),
            Destination::Node(None) => !self.nodes.is_empty(),
        }
    }
}

/// Orders a scheduling pass: people first, then background work, each by how long the
/// turn has waited. Where background work is below its guaranteed share, its overdue
/// turns pass ahead of people.
pub(crate) fn order<T>(
    queue: &mut [T],
    turn: impl Fn(&T) -> Turn,
    owed: impl FnOnce() -> Result<Owed>,
    destination: impl Fn(&T) -> Result<Destination>,
) -> Result<()> {
    queue.sort_by_key(|entry| {
        let turn = turn(entry);
        (!turn.person, turn.queued_at)
    });
    let people = queue.partition_point(|entry| turn(entry).person);
    let overdue = queue[people..].partition_point(|entry| turn(entry).overdue());
    if people == 0 || overdue == 0 {
        return Ok(());
    }
    let owed = owed()?;
    let mut ahead = 0;
    for index in people..people + overdue {
        if owed.covers(&destination(&queue[index])?) {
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
    };
    use serde_json::json;

    fn turn(person: bool, waited: i64) -> Turn {
        Turn {
            person,
            queued_at: now() - waited,
        }
    }

    fn claims(person: bool, waited: i64, background: u64, promise: Option<&Promise>) -> Claims {
        Claims {
            turn: turn(person, waited),
            expiring: false,
            promise: promise.cloned(),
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
        let promise = |person, waited| Promise {
            turn: turn(person, waited),
            node: None,
        };
        let (ordinary, overdue, person) =
            (promise(false, 0), promise(false, late), promise(true, 0));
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
            (claims(false, 0, 0, Some(&person)), 2, 0),
            (claims(false, 0, 0, Some(&person)), 3, 1),
        ] {
            assert_eq!(claims.available("node", 8, free), available);
        }
        // Without a reserve, both preparations could need the last slot, unless the
        // other one has to start elsewhere.
        assert_eq!(
            claims(true, 0, 0, Some(&ordinary)).available("node", 2, 1),
            0
        );
        let elsewhere = Promise {
            node: Some("other".into()),
            ..ordinary
        };
        assert_eq!(
            claims(true, 0, 0, Some(&elsewhere)).available("node", 2, 1),
            1
        );
        // Work that a deadline would end does not wait for the reserve.
        let mut expiring = claims(false, 0, 7, None);
        expiring.expiring = true;
        assert_eq!(expiring.available("node", 8, 1), 1);
    }

    #[tokio::test]
    async fn a_reserved_slot_is_not_promised_twice() {
        use crate::attempt_fixture::DbAttemptFixture;
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.save_conversation_boundary(&json!({
                    "id": "chat", "agentId": crate::config::MAIN_AGENT_ID,
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": "chat", "status": "running", "pinnedNodeId": "titan",
                    "snapshot": { "agent": { "provider": "codex" } },
                }))?;
                let promise = Promise::load(db, "chat", &db.attempts()?)?.unwrap();
                assert_eq!(promise.node.as_deref(), Some("titan"));
                db.put_attempt_fixture(&json!({ "runId": "chat" }))?;
                assert_eq!(Promise::load(db, "chat", &db.attempts()?)?, None);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn a_pass_serves_people_then_background_work_by_time_waited() {
        let queue = || {
            vec![
                ("recent task", turn(false, 10)),
                ("second person", turn(true, 20)),
                ("overdue task", turn(false, 2 * BACKGROUND_PATIENCE_MS)),
                ("first person", turn(true, 30)),
                ("overdue elsewhere", turn(false, 3 * BACKGROUND_PATIENCE_MS)),
            ]
        };
        let names = |owed: &[&str]| {
            let mut queue = queue();
            order(
                &mut queue,
                |entry| entry.1,
                || {
                    Ok(Owed {
                        nodes: owed.iter().map(|node| (*node).to_owned()).collect(),
                        host: false,
                    })
                },
                |entry| {
                    Ok(Destination::Node(Some(
                        if entry.0 == "overdue elsewhere" {
                            "full"
                        } else {
                            "titan"
                        }
                        .into(),
                    )))
                },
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
            names(&["titan"]),
            [
                "overdue task",
                "first person",
                "second person",
                "overdue elsewhere",
                "recent task"
            ]
        );
        let mut alone = vec![("task", turn(false, 2 * BACKGROUND_PATIENCE_MS))];
        order(
            &mut alone,
            |entry| entry.1,
            || panic!("nobody waits: shares are not needed"),
            |_| Ok(Destination::Host),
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
                let chat = db.conversation_boundary("chat")?.unwrap();
                let mut paused = chat.clone();
                paused["paused"] = true.into();
                db.save_conversation_boundary(&paused)?;
                assert!(!person(db)?, "the queue of the conversation is paused");
                db.save_conversation_boundary(&chat)?;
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
                let requeued = |db: &Db<'_>| {
                    Ok::<_, Error>(db.run_record("chat")?.unwrap().boundary["requeuedAt"].clone())
                };
                db.update_run_boundary("chat", &json!({ "queuedAt": 7 }))?;
                db.change_run("chat", set(RunStatus::Running))?;
                db.change_run("chat", set(RunStatus::Queued))?;
                assert_eq!(Turn::of(db, "chat")?.queued_at, 7);
                assert!(requeued(db)?.as_i64().unwrap() >= before);

                // The next input of the conversation goes to the back.
                db.change_run("chat", set(RunStatus::Running))?;
                db.change_run(
                    "chat",
                    crate::runs::RunChanges {
                        boundary: Some(json!({ "chatExecution": { "messageId": "next" } })),
                        ..set(RunStatus::Queued)
                    },
                )?;
                assert!(Turn::of(db, "chat")?.queued_at >= before);
                assert!(requeued(db)?.is_null());
                Ok(())
            })
            .await
            .unwrap();
    }
}
