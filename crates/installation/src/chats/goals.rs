//! A conversation's goal: Cairn starts turn after turn until the agent reports it complete.
//!
//! Each continuation is a due wakeup, so it inherits a scheduled wait's guarantees: one per
//! conversation, durable across restarts, replaced by a person's message and held by a pause.
use super::*;
use cairn_contracts::{ChatGoal, ChatGoalAction, ChatGoalStatus, ChatWakeup, GOAL_CHARS};

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS conversation_goals(
 chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 message_id TEXT NOT NULL,
 objective TEXT NOT NULL CHECK(length(objective)>0),
 status TEXT NOT NULL CHECK(status IN ('active','paused','blocked','limited','completed')),
 note TEXT,
 turns INTEGER NOT NULL CHECK(turns>=0),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 activated_at INTEGER NOT NULL CHECK(activated_at BETWEEN 0 AND 9007199254740991),
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
 resume_message_id TEXT
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS conversation_goals_active ON conversation_goals(chat_id) WHERE status='active';
";

/// Automatic turns before a person must confirm that the goal is still worth pursuing.
const MAX_TURNS: u32 = 50;
const WAKEUP_PREFIX: &str = "goal:";
const RESUME_TEXT: &str = "Continue working toward the goal.";

struct Goal {
    /// The message that sets the goal: editing or withdrawing it changes the goal. Empty once it
    /// was returned unsent and another message pursued the goal instead.
    message_id: String,
    /// The message Cairn wrote to resume the goal.
    resume_message_id: Option<String>,
    activated_at: i64,
    view: ChatGoal,
}

fn load(db: &Db<'_>, chat_id: &str) -> Result<Option<Goal>> {
    let row =
        db.0.prepare_cached(
            "SELECT message_id,activated_at,objective,status,note,turns,created_at,updated_at,
             resume_message_id FROM conversation_goals WHERE chat_id=?",
        )?
        .query_row([chat_id], |row| {
            Ok((
                row.get::<_, String>(3)?,
                Goal {
                    message_id: row.get(0)?,
                    resume_message_id: row.get(8)?,
                    activated_at: row.get(1)?,
                    view: ChatGoal {
                        objective: row.get(2)?,
                        status: ChatGoalStatus::Paused,
                        note: row.get(4)?,
                        turns: row.get(5)?,
                        max_turns: MAX_TURNS,
                        created_at: row.get(6)?,
                        updated_at: row.get(7)?,
                    },
                },
            ))
        })
        .optional()?;
    row.map(|(status, mut goal)| {
        goal.view.status = ChatGoalStatus::parse(&status)
            .ok_or_else(|| Error::internal("Unknown goal status."))?;
        Ok(goal)
    })
    .transpose()
}

fn active(db: &Db<'_>, chat_id: &str) -> Result<Option<Goal>> {
    Ok(load(db, chat_id)?.filter(|goal| goal.view.status == ChatGoalStatus::Active))
}

pub(super) fn view(db: &Db<'_>, chat_id: &str) -> Result<Option<ChatGoal>> {
    Ok(load(db, chat_id)?.map(|goal| goal.view))
}

/// Whether this wakeup continues a goal rather than an agent's own wait.
pub(crate) fn owns(wakeup_id: &str) -> bool {
    wakeup_id.starts_with(WAKEUP_PREFIX)
}

pub(crate) fn set(db: &Db<'_>, chat_id: &str, message_id: &str, objective: &str) -> Result<()> {
    let time = now();
    db.0.prepare_cached(
        "INSERT INTO conversation_goals VALUES(?1,?2,?3,'active',NULL,0,?4,?4,?4,NULL)
         ON CONFLICT(chat_id) DO UPDATE SET message_id=excluded.message_id,
         objective=excluded.objective,status='active',note=NULL,turns=0,
         created_at=excluded.created_at,activated_at=excluded.activated_at,
         updated_at=excluded.updated_at,resume_message_id=NULL",
    )?
    .execute(rusqlite::params![chat_id, message_id, objective, time])?;
    Ok(())
}

/// The goal follows the message that sets it for as long as that message can be edited.
/// Returns whether this message sets the goal.
pub(super) fn edit(db: &Db<'_>, chat_id: &str, message: &Message) -> Result<bool> {
    let Some(goal) = load(db, chat_id)?.filter(|goal| goal.message_id == message.id) else {
        return Ok(false);
    };
    if message.text.is_empty() || message.text.chars().count() > GOAL_CHARS || message.plan {
        return Err(Error::bad(format!(
            "This message sets the goal. Describe it in 1 to {GOAL_CHARS} characters, without a plan turn."
        )));
    }
    // Sending the queued goal now, unchanged, would do nothing: say why.
    if goal.view.objective == message.text && message.mode == MessageMode::Steer {
        return Err(Error::conflict(
            "A goal starts with its own turn, after the current one. Stop the current turn to start it sooner.",
        ));
    }
    if goal.view.objective != message.text {
        db.0.prepare_cached(
            "UPDATE conversation_goals SET objective=?,updated_at=? WHERE chat_id=?",
        )?
        .execute(rusqlite::params![message.text, now(), chat_id])?;
    }
    Ok(true)
}

pub(super) fn withdraw(db: &Db<'_>, chat_id: &str, message_id: &str) -> Result<()> {
    db.0.prepare_cached("DELETE FROM conversation_goals WHERE chat_id=? AND message_id=?")?
        .execute([chat_id, message_id])?;
    Ok(())
}

fn transition(
    db: &Db<'_>,
    chat_id: &str,
    status: ChatGoalStatus,
    note: Option<&str>,
) -> Result<()> {
    db.0.prepare_cached(
        "UPDATE conversation_goals SET status=?,note=?,updated_at=? WHERE chat_id=?",
    )?
    .execute(rusqlite::params![status.as_str(), note, now(), chat_id])?;
    Ok(())
}

/// Detaches the goal from a setting message that went back to its author unsent, once another
/// message pursues it: their composer withdraws that message whenever it opens again.
pub(super) fn pursue(db: &Db<'_>, chat_id: &str, message_id: &str) -> Result<()> {
    let Some(goal) = active(db, chat_id)?.filter(|goal| goal.message_id != message_id) else {
        return Ok(());
    };
    detach_returned(db, chat_id, &goal, 0)
}

/// Pending messages written up to `returned_until` go back to their authors, too.
fn detach_returned(db: &Db<'_>, chat_id: &str, goal: &Goal, returned_until: i64) -> Result<()> {
    if find_message(db, chat_id, &goal.message_id)?.is_some_and(|message| {
        message.status == MessageStatus::Cancelled
            || (is_pending(&message) && message.created_at <= returned_until)
    }) {
        db.0.prepare_cached("UPDATE conversation_goals SET message_id='' WHERE chat_id=?")?
            .execute([chat_id])?;
    }
    Ok(())
}

fn is_pending(message: &Message) -> bool {
    matches!(
        message.status,
        MessageStatus::Queued | MessageStatus::Sending
    )
}

/// Cancels what would start the goal's next turn: its wakeup, or the message of a resume.
fn cancel_continuation(db: &Db<'_>, goal: &Goal, chat_id: &str) -> Result<()> {
    if let Some(id) = &goal.resume_message_id
        && let Some(message) = find_message(db, chat_id, id)?
        && message.status == MessageStatus::Queued
        // A turn admitted for it is the current one, which finishes.
        && db
            .run(chat_id)?
            .is_none_or(|run| run["chatExecution"]["messageId"] != message.id)
    {
        super::withdraw(db, chat_id, &message)?;
    }

    let mut chat = conversation(db, chat_id)?;
    if chat.wakeup.as_ref().is_some_and(|wakeup| owns(&wakeup.id)) {
        chat.wakeup = None;
        db.save_conversation(&chat)?;
    }
    Ok(())
}

/// Whether the conversation may still start turns by itself, now or once released.
pub(crate) fn is_active(db: &Db<'_>, chat_id: &str) -> Result<bool> {
    Ok(active(db, chat_id)?.is_some())
}

/// Holds the goal after a person stops the conversation or asks for it.
pub(crate) fn pause(db: &Db<'_>, chat_id: &str) -> Result<()> {
    let Some(goal) = active(db, chat_id)? else {
        return Ok(());
    };
    transition(db, chat_id, ChatGoalStatus::Paused, None)?;
    cancel_continuation(db, &goal, chat_id)
}

pub(crate) struct Updated {
    pub(crate) chat: Conversation,
    /// The conversation must leave its pause for the goal to continue.
    pub(crate) resume_chat: bool,
}

pub(crate) fn update(
    db: &Db<'_>,
    chat_id: &str,
    action: ChatGoalAction,
    origin: &crate::native::policy::Origin,
) -> Result<Updated> {
    let chat = conversation(db, chat_id)?;
    require_live(&chat)?;
    let Some(goal) = load(db, chat_id)? else {
        // A repeated clear already has its result.
        if action == ChatGoalAction::Clear {
            return Ok(Updated {
                chat,
                resume_chat: false,
            });
        }
        return Err(Error::conflict("This conversation has no goal."));
    };
    let mut resume_chat = false;
    match action {
        ChatGoalAction::Pause => pause(db, chat_id)?,
        ChatGoalAction::Clear => {
            cancel_continuation(db, &goal, chat_id)?;
            db.0.prepare_cached("DELETE FROM conversation_goals WHERE chat_id=?")?
                .execute([chat_id])?;
        }
        ChatGoalAction::Resume => {
            if goal.view.status == ChatGoalStatus::Completed {
                return Err(Error::conflict(
                    "This goal is complete. Set a new goal to continue.",
                ));
            }
            let run = db.run(chat_id)?;
            // A paused queue hides that the last turn was blocked or used the last automatic
            // turn: resuming settles that too.
            let held = chat.paused && !run.as_ref().is_some_and(run_is_active);
            if goal.view.status != ChatGoalStatus::Active || held {
                transition(db, chat_id, ChatGoalStatus::Active, None)?;
                db.0.prepare_cached(
                    "UPDATE conversation_goals SET turns=0,activated_at=? WHERE chat_id=?",
                )?
                .execute(rusqlite::params![now(), chat_id])?;
            }
            // Only a successful turn continues by itself. After a stop, even one still settling,
            // or a failure, a message starts the next one under the usual replay rules (ADR-0091).
            let ended_badly = run.as_ref().is_some_and(|run| {
                !run["cancelRequestedAt"].is_null()
                    || (!run_is_active(run) && run["status"] != RunStatus::Succeeded)
            });
            // Asking for it is also how a goal leaves a plan turn without approving a plan.
            let planned = run
                .as_ref()
                .is_some_and(|run| !run_is_active(run) && follows_plan(run));
            let needs_message =
                ended_badly || planned || never_started(db, &goal, chat_id, run.as_ref())?;
            let returned_until = returned_until(db, run.as_ref())?;
            if needs_message {
                detach_returned(db, chat_id, &goal, returned_until)?;
            }
            let starts_next = db
                .conversation_messages(chat_id)?
                .iter()
                .any(|message| is_pending(message) && message.created_at > returned_until);
            if needs_message && !starts_next {
                let message = id();
                send_as_in(
                    db,
                    chat_id,
                    json!({ "id": message, "text": RESUME_TEXT }),
                    origin,
                )?;
                db.0.prepare_cached(
                    "UPDATE conversation_goals SET resume_message_id=? WHERE chat_id=?",
                )?
                .execute([message.as_str(), chat_id])?;
            }
            resume_chat = chat.paused;
        }
    }
    // Live views follow the conversation's revision.
    let chat = db.save_conversation(&conversation(db, chat_id)?)?;
    Ok(Updated { chat, resume_chat })
}

/// Whether the goal has something to do now that the conversation is idle.
pub(super) fn continues(db: &Db<'_>, chat_id: &str) -> Result<bool> {
    let Some(goal) = active(db, chat_id)? else {
        return Ok(false);
    };
    Ok(idle_run(db, &goal, chat_id)?.is_some())
}

/// Until the last turn is settled, pending messages written up to this time may still go back
/// to their authors.
fn returned_until(db: &Db<'_>, run: Option<&Value>) -> Result<i64> {
    match run {
        Some(run) if !settled(db, run)? => turn_end(db, run),
        _ => Ok(0),
    }
}

/// Whether no turn ran since the message that sets the goal was cancelled, for example because
/// it was returned unsent. The goal is still its author's draft until they resume it.
fn never_started(db: &Db<'_>, goal: &Goal, chat_id: &str, run: Option<&Value>) -> Result<bool> {
    let last_turn = run.and_then(|run| run["finishedAt"].as_i64()).unwrap_or(0);
    if run.is_some_and(run_is_active) || last_turn >= goal.view.created_at {
        return Ok(false);
    }

    Ok(find_message(db, chat_id, &goal.message_id)?
        .is_some_and(|message| message.status == MessageStatus::Cancelled))
}

/// The conversation and its successful last turn, when nothing else should come first.
fn idle_run(db: &Db<'_>, goal: &Goal, chat_id: &str) -> Result<Option<(Conversation, Value)>> {
    let chat = conversation(db, chat_id)?;
    if chat.lifecycle != ConversationLifecycle::Active || chat.paused || chat.wakeup.is_some() {
        return Ok(None);
    }
    let Some(run) = db.run(chat_id)? else {
        return Ok(None);
    };
    // A plan waits for a person's approval, and a question for its answer.
    if run["status"] != RunStatus::Succeeded
        || !run["cancelRequestedAt"].is_null()
        || follows_plan(&run)
        || db.has_pending_messages(chat_id)?
        || db.has_open_questions(chat_id)?
    {
        return Ok(None);
    }
    if never_started(db, goal, chat_id, Some(&run))? {
        return Ok(None);
    }
    Ok(Some((chat, run)))
}

/// Schedules the goal's next turn once the previous one succeeded and nothing else comes
/// first, or ends the goal when its agent is blocked or its automatic turns ran out.
pub(crate) fn advance(db: &Db<'_>, chat_id: &str) -> Result<()> {
    let Some(goal) = active(db, chat_id)? else {
        return Ok(());
    };
    let Some((mut chat, run)) = idle_run(db, &goal, chat_id)? else {
        return Ok(());
    };
    let outcome = &run["outcome"];
    let turn = crate::waits::execution_id(&run);
    if outcome["status"] == "blocked"
        // A compaction keeps the outcome of the turn before it.
        && (outcome["messageId"] == *turn || is_compaction(&run))
        && outcome["reportedAt"].as_i64() >= Some(goal.activated_at)
    {
        return transition(
            db,
            chat_id,
            ChatGoalStatus::Blocked,
            Some(text(outcome, "reason")),
        );
    }
    if goal.view.turns >= MAX_TURNS {
        return transition(db, chat_id, ChatGoalStatus::Limited, None);
    }
    let time = now();
    chat.wakeup = Some(ChatWakeup {
        id: format!("{WAKEUP_PREFIX}{}", id()),
        message_id: turn.as_str().map(str::to_owned),
        reason: "Continue the goal".into(),
        seconds: 1,
        created_at: time,
        wake_at: time,
        condition: None,
        time_condition: None,
        members: None,
        progress: cairn_contracts::WaitMemberProgress::default(),
    });
    db.save_conversation(&chat)?;
    Ok(())
}

pub(super) fn count_turn(db: &Db<'_>, chat_id: &str) -> Result<()> {
    db.0.prepare_cached("UPDATE conversation_goals SET turns=turns+1 WHERE chat_id=?")?
        .execute([chat_id])?;
    Ok(())
}

/// How long the next turn lets the previous environment close. Its owner may retry an
/// unreachable node for 30 seconds first.
const CLOSE_GRACE_MS: i64 = 45_000;

/// A turn started in the previous environment shares its remaining time and cannot switch
/// account. Unless jobs or an agent's keep hold it, that environment is about to close:
/// wait for a new start.
fn closing_environment(db: &Db<'_>, chat_id: &str, wakeup: &ChatWakeup) -> Result<bool> {
    if now() >= wakeup.wake_at + CLOSE_GRACE_MS {
        return Ok(false);
    }
    let held = crate::worker::checkpoint::RunCheckpoint::load_in(db, chat_id)?
        .is_some_and(|saved| saved.held_environment.is_some());
    Ok(held
        && !crate::worker::jobs::has_pending_job(db, chat_id, None)?
        && crate::worker::keep::view(db, chat_id, now())?.is_none())
}

/// The input of the goal's next turn, or nothing if the goal ended since it was scheduled
/// or must first wait for the previous environment to close.
pub(super) fn message(
    db: &Db<'_>,
    chat: &Conversation,
    wakeup: &ChatWakeup,
) -> Result<Option<Value>> {
    let Some(goal) = active(db, &chat.id)? else {
        return Ok(None);
    };
    if closing_environment(db, &chat.id, wakeup)? {
        return Ok(None);
    }
    Ok(Some(json!({
        "id": wakeup.id,
        "text": continuation_prompt(&goal.view),
        "attachments": [],
        "wakeup": wakeup,
    })))
}

const PROTOCOL: &str = "Call cairn_workspace.update_goal with status complete only once every \
    requirement is met and verified against the current state, never because progress is good \
    or the turn is long. Report blocked only when no useful work remains without someone else; \
    if you need an answer, also ask with cairn_workspace.ask_questions: it continues the goal. \
    Otherwise end the turn when it makes sense: Cairn starts the next one. If you are waiting \
    for something external, use cairn_workspace.wait_for instead of ending the turn. Running \
    containers stop before the next turn unless a background job, a pending wait or \
    cairn_workspace.keep_environment holds the environment.";

fn continuation_prompt(goal: &ChatGoal) -> String {
    format!(
        "Cairn continues this conversation because its goal is not complete yet (automatic turn \
        {} of {}). This is not a new instruction or additional authorization.\n\n\
        <goal>\n{}\n</goal>\n\n\
        Check what is already done in the workspace and external state, then take the next \
        concrete step. Do not repeat completed work or narrow the goal to what is easy. {PROTOCOL}",
        goal.turns + 1,
        goal.max_turns,
        goal.objective
    )
}

/// Appended to a message sent while a goal is active, so the agent keeps it in view.
pub(super) fn reminder(db: &Db<'_>, chat_id: &str, message_id: &str) -> Result<Option<String>> {
    Ok(active(db, chat_id)?.map(|goal| {
        if goal.message_id == message_id {
            format!(
                "Cairn note: the message above is this conversation's goal. Work toward it over \
                as many turns as needed. {PROTOCOL}"
            )
        } else {
            format!(
                "Cairn note: this conversation still pursues the goal below. Handle the message \
                above first.\n\n<goal>\n{}\n</goal>\n\n{PROTOCOL}",
                goal.view.objective
            )
        }
    }))
}

pub(crate) fn tool() -> Value {
    json!({
        "name": "update_goal",
        "description": "Close this conversation's active Cairn goal. Use it only when Cairn told \
            you a goal is active. complete: every requirement is met and you verified it; give \
            that evidence. blocked: no useful work remains without the user or an external \
            change; it reports the turn as blocked, and the goal stops when the turn ends unless \
            a question or a message still waits. While the goal stays active, Cairn \
            starts another turn after each successful one.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "status": { "type": "string", "enum": ["complete", "blocked"] },
                "reason": { "type": "string", "minLength": 1, "maxLength": 4000 },
                "evidence": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 20,
                    "items": { "type": "string", "minLength": 1, "maxLength": 1000 }
                }
            },
            "required": ["status", "reason", "evidence"],
            "additionalProperties": false
        }
    })
}

pub(crate) async fn report(s: &Service, bearer: &str, input: &Value) -> Result<Value> {
    if !jsonschema::is_valid(&tool()["inputSchema"], input)
        || text(input, "reason").trim().is_empty()
    {
        return Err(Error::bad(
            "Provide a valid goal status, a concrete reason and evidence.",
        ));
    }
    let input = crate::run_output::payload(input, &[]);
    let bearer = bearer.to_owned();
    s.store
        .transaction(move |db| {
            let run = crate::project_workspaces::authorize_in(db, &bearer)?;
            let chat_id = text(&run, "chatId");
            let complete = input["status"] == "complete";
            let goal = load(db, chat_id)?
                .filter(|goal| {
                    // Pausing lets the current turn finish, and it may finish the goal.
                    matches!(
                        goal.view.status,
                        ChatGoalStatus::Active | ChatGoalStatus::Paused
                    ) || (complete && goal.view.status == ChatGoalStatus::Completed)
                })
                .ok_or_else(|| Error::conflict("This conversation has no active goal."))?;
            if goal.view.status == ChatGoalStatus::Completed {
                // A repeated report already has its result.
                return Ok(json!({ "status": ChatGoalStatus::Completed.as_str() }));
            }
            // A goal set during this turn starts with its own message.
            if find_message(db, chat_id, &goal.message_id)?
                .is_some_and(|message| message.status == MessageStatus::Queued)
            {
                return Err(Error::conflict(
                    "A new goal replaced the one this turn pursued. It starts with the next turn.",
                ));
            }
            let reason = text(&input, "reason");
            db.update_run_boundary(
                chat_id,
                &json!({
                    "outcome": {
                        "status": if complete { "completed" } else { "blocked" },
                        "reason": reason,
                        "evidence": input["evidence"],
                        "reportedAt": now(),
                        "messageId": crate::waits::execution_id(&run),
                    }
                }),
            )?;
            // A blocked goal ends with its turn, in `advance`: a question asked in the same turn
            // or a person's message still lets it continue.
            if !complete {
                return Ok(json!({ "status": ChatGoalStatus::Blocked.as_str() }));
            }
            let status = ChatGoalStatus::Completed;
            transition(db, chat_id, status, Some(reason))?;
            Ok(json!({ "status": status.as_str() }))
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{run_fixture::DbRunFixture, runs::RunChanges, store::Store};

    fn running(db: &Db<'_>) -> Result<()> {
        db.save_conversation_boundary(&json!({
            "id": "chat", "agentId": crate::config::MAIN_AGENT_ID,
            "nativeProvenanceUnknown": false,
        }))?;
        let run = db.add_run_fixture(&json!({
            "chatId": "chat", "status": "running",
            "chatExecution": { "messageId": "turn", "text": "Ship it", "attachments": [] },
            "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID, "provider": "codex" } },
        }))?;
        db.save_agent(&serde_json::from_value(run["snapshot"]["agent"].clone())?)?;
        set(db, "chat", "turn", "Ship it")
    }

    fn finish(db: &Db<'_>, status: RunStatus) -> Result<()> {
        db.change_run(
            "chat",
            RunChanges {
                status: Some(status),
                finished_at: Some(Some(now())),
                ..Default::default()
            },
        )?;
        Ok(())
    }

    fn status(db: &Db<'_>) -> ChatGoalStatus {
        view(db, "chat").unwrap().unwrap().status
    }

    fn continuation(db: &Db<'_>) -> Option<ChatWakeup> {
        conversation(db, "chat").unwrap().wakeup
    }

    async fn scenario(test: impl FnOnce(&Db<'_>) -> Result<()> + Send + 'static) {
        let root = tempfile::tempdir().unwrap();
        Store::open(root.path())
            .unwrap()
            .transaction(move |db| {
                running(db)?;
                test(db)
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_successful_turn_schedules_the_next_in_the_same_transaction() {
        scenario(|db| {
            advance(db, "chat")?;
            assert!(continuation(db).is_none(), "The turn still runs");
            finish(db, RunStatus::Succeeded)?;

            let wakeup = continuation(db).unwrap();
            assert!(owns(&wakeup.id));
            assert_eq!(wakeup.message_id.as_deref(), Some("turn"));
            let chat = conversation(db, "chat")?;
            let run = db.run("chat")?;
            let input =
                crate::chats::continuation::message(db, &chat, run.as_ref(), now())?.unwrap();
            let prompt = text(&input, "text");
            assert!(prompt.contains("<goal>\nShip it\n</goal>"), "{prompt}");
            assert!(prompt.contains("turn 1 of 50"), "{prompt}");
            assert!(input["observation"].is_null());
            // A second settlement or tick keeps the scheduled continuation.
            advance(db, "chat")?;
            assert_eq!(continuation(db).unwrap().id, wakeup.id);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn the_next_turn_waits_for_the_previous_environment_to_close() {
        use crate::worker::checkpoint::{HeldEnvironment, RunCheckpoint};

        scenario(|db| {
            finish(db, RunStatus::Succeeded)?;
            let next = || -> Result<bool> {
                let (chat, run) = (conversation(db, "chat")?, db.run("chat")?);
                let message = crate::chats::continuation::message(db, &chat, run.as_ref(), now())?;
                Ok(message.is_some())
            };
            assert!(next()?);
            let mut saved = RunCheckpoint::fresh(None);
            saved.runner_id = Some(Some("attempt".into()));
            saved.held_environment = Some(HeldEnvironment {
                attempt: "attempt".into(),
                generation: "generation".into(),
                expires_at: now() + 60_000,
            });
            saved.store_in(db, "chat")?;
            assert!(!next()?);

            // An agent's keep holds it: the goal continues there at once.
            let keep = |seconds| crate::worker::keep::Application {
                chat: "chat".into(),
                attempt: "attempt".into(),
                deadline: now() + 60_000,
                call: format!("call-{seconds}"),
                arguments: format!("{seconds}"),
                request: crate::worker::keep::Request {
                    seconds,
                    reason: "Postgres".into(),
                },
            };
            crate::worker::keep::apply(db, keep(600), now())?;
            assert!(next()?);
            crate::worker::keep::apply(db, keep(0), now())?;
            assert!(!next()?);

            // Something else may keep it: the goal then continues there.
            let mut chat = conversation(db, "chat")?;
            chat.wakeup.as_mut().unwrap().wake_at -= CLOSE_GRACE_MS;
            db.save_conversation(&chat)?;
            assert!(next()?);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn only_a_successful_idle_turn_continues_the_goal() {
        for ended in [
            RunStatus::Failed,
            RunStatus::Cancelled,
            RunStatus::Interrupted,
        ] {
            scenario(move |db| {
                finish(db, ended)?;
                assert!(continuation(db).is_none());
                assert_eq!(status(db), ChatGoalStatus::Active);
                Ok(())
            })
            .await;
        }

        // A plan waits for its approval.
        scenario(|db| {
            db.update_run_boundary("chat", &json!({ "chatExecution": { "plan": true } }))?;
            finish(db, RunStatus::Succeeded)?;
            assert!(continuation(db).is_none());
            resume(db)?;
            assert_eq!(queued(db), [RESUME_TEXT]);
            Ok(())
        })
        .await;

        // A person's queued message comes first; withdrawing it lets the goal continue.
        scenario(|db| {
            db.put_message(&json!({
                "id": "next", "chatId": "chat", "text": "First this", "status": "queued", "createdAt": 1,
            }))?;
            finish(db, RunStatus::Succeeded)?;
            assert!(!continues(db, "chat")?);
            let message = find_message(db, "chat", "next")?.unwrap();
            crate::chats::withdraw(db, "chat", &message)?;
            assert!(continues(db, "chat")?);
            advance(db, "chat")?;
            assert!(continuation(db).is_some());
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn a_blocked_report_holds_the_goal_until_it_is_resumed() {
        scenario(|db| {
            db.update_run_boundary(
                "chat",
                &json!({ "outcome": {
                    "status": "blocked", "reason": "Needs a key", "evidence": [],
                    "messageId": "turn", "reportedAt": now(),
                } }),
            )?;
            finish(db, RunStatus::Succeeded)?;
            assert_eq!(status(db), ChatGoalStatus::Blocked);
            assert_eq!(
                view(db, "chat")?.unwrap().note.as_deref(),
                Some("Needs a key")
            );
            assert!(continuation(db).is_none());

            std::thread::sleep(std::time::Duration::from_millis(2));
            let resumed = update(
                db,
                "chat",
                ChatGoalAction::Resume,
                &crate::native::policy::Origin::default(),
            )?;
            assert!(!resumed.resume_chat);
            advance(db, "chat")?;
            assert_eq!(
                status(db),
                ChatGoalStatus::Active,
                "The old report is settled"
            );
            assert!(continuation(db).is_some());
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn automatic_turns_are_bounded_and_renewed_by_a_resume() {
        scenario(|db| {
            for _ in 0..MAX_TURNS {
                count_turn(db, "chat")?;
            }
            finish(db, RunStatus::Succeeded)?;
            assert_eq!(status(db), ChatGoalStatus::Limited);
            assert!(continuation(db).is_none());

            update(
                db,
                "chat",
                ChatGoalAction::Resume,
                &crate::native::policy::Origin::default(),
            )?;
            assert_eq!(view(db, "chat")?.unwrap().turns, 0);
            advance(db, "chat")?;
            assert!(continuation(db).is_some());
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn pausing_and_clearing_cancel_only_the_goals_own_continuation() {
        scenario(|db| {
            finish(db, RunStatus::Succeeded)?;
            update(
                db,
                "chat",
                ChatGoalAction::Pause,
                &crate::native::policy::Origin::default(),
            )?;
            assert!(continuation(db).is_none());
            assert!(!continues(db, "chat")?);

            let mut chat = conversation(db, "chat")?;
            chat.wakeup = Some(serde_json::from_value(json!({
                "id": "wait", "messageId": "turn", "reason": "CI",
                "seconds": 60, "createdAt": 1, "wakeAt": now() + 60_000,
            }))?);
            db.save_conversation(&chat)?;
            update(
                db,
                "chat",
                ChatGoalAction::Clear,
                &crate::native::policy::Origin::default(),
            )?;
            update(
                db,
                "chat",
                ChatGoalAction::Clear,
                &crate::native::policy::Origin::default(),
            )?;
            assert!(view(db, "chat")?.is_none());
            assert_eq!(continuation(db).unwrap().id, "wait");
            assert!(
                update(
                    db,
                    "chat",
                    ChatGoalAction::Resume,
                    &crate::native::policy::Origin::default()
                )
                .is_err()
            );
            Ok(())
        })
        .await;
    }

    fn resume(db: &Db<'_>) -> Result<Updated> {
        update(
            db,
            "chat",
            ChatGoalAction::Resume,
            &crate::native::policy::Origin::default(),
        )
    }

    fn goal_message(db: &Db<'_>, status: MessageStatus) -> Result<()> {
        db.put_message(&json!({
            "id": "turn", "chatId": "chat", "text": "Ship it", "status": status, "createdAt": 1,
        }))?;
        Ok(())
    }

    fn queued(db: &Db<'_>) -> Vec<String> {
        db.conversation_messages("chat")
            .unwrap()
            .into_iter()
            .filter(|message| message.status == MessageStatus::Queued)
            .map(|message| message.text.clone())
            .collect()
    }

    #[tokio::test]
    async fn stop_pauses_the_goal_and_a_resume_starts_it_again() {
        // Both while the stop settles and once it has.
        for settled in [false, true] {
            scenario(move |db| {
                goal_message(db, MessageStatus::Delivered)?;
                crate::worker::control::stop_chat_in(
                    db,
                    "chat",
                    &std::collections::HashSet::from(["chat".to_owned()]),
                )?;
                assert_eq!(status(db), ChatGoalStatus::Paused);
                assert!(!db.run("chat")?.unwrap()["cancelRequestedAt"].is_null());
                if settled {
                    finish(db, RunStatus::Cancelled)?;
                }

                std::thread::sleep(std::time::Duration::from_millis(2));
                assert!(resume(db)?.resume_chat, "Stop paused the conversation");
                assert_eq!(queued(db), [RESUME_TEXT]);
                resume(db)?;
                assert_eq!(queued(db), [RESUME_TEXT], "A repeated resume adds nothing");

                // Pausing again before it starts leaves nothing to run.
                pause(db, "chat")?;
                assert!(queued(db).is_empty());
                Ok(())
            })
            .await;
        }
    }

    #[tokio::test]
    async fn a_resume_does_not_rely_on_a_message_the_stop_returns() {
        // The second turn had succeeded and only its background work was stopped.
        for ended in [RunStatus::Running, RunStatus::Succeeded] {
            scenario(move |db| {
                goal_message(db, MessageStatus::Delivered)?;
                db.put_message(&json!({
                    "id": "next", "chatId": "chat", "text": "Then this",
                    "status": "queued", "createdAt": 2,
                }))?;
                let stopped = RunChanges {
                    status: Some(ended),
                    cancel_requested_at: Some(Some(now())),
                    ..Default::default()
                };
                db.change_run("chat", stopped)?;
                assert!(!continues(db, "chat")?);

                std::thread::sleep(std::time::Duration::from_millis(2));
                resume(db)?;
                assert_eq!(queued(db), ["Then this", RESUME_TEXT]);
                resume(db)?;
                assert_eq!(queued(db), ["Then this", RESUME_TEXT]);
                Ok(())
            })
            .await;
        }
    }

    #[tokio::test]
    async fn restoring_a_returned_message_keeps_a_goal_resumed_since() {
        for resumed in [false, true] {
            scenario(move |db| {
                goal_message(db, MessageStatus::Cancelled)?;
                finish(db, RunStatus::Failed)?;
                if resumed {
                    resume(db)?;
                }
                let message = find_message(db, "chat", "turn")?.unwrap();
                crate::chats::withdraw(db, "chat", &message)?;
                assert_eq!(view(db, "chat")?.is_some(), resumed);
                Ok(())
            })
            .await;
        }

        // An ordinary message that starts the next turn pursues the goal as well.
        scenario(|db| {
            goal_message(db, MessageStatus::Cancelled)?;
            pursue(db, "chat", "next")?;
            let message = find_message(db, "chat", "turn")?.unwrap();
            crate::chats::withdraw(db, "chat", &message)?;
            assert!(view(db, "chat")?.is_some());
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn a_resume_before_the_stop_settles_survives_the_returned_goal_message() {
        // Whether Cairn's own message or a person's newer one starts the next turn.
        for newer in [false, true] {
            scenario(move |db| {
                goal_message(db, MessageStatus::Queued)?;
                crate::conversation_writers::record_message(
                    db,
                    "chat",
                    "turn",
                    &crate::conversation_writers::EntryWriter::Person("alice".into()),
                )?;
                crate::worker::control::stop_chat_in(
                    db,
                    "chat",
                    &std::collections::HashSet::from(["chat".to_owned()]),
                )?;
                std::thread::sleep(std::time::Duration::from_millis(2));
                if newer {
                    db.put_message(&json!({
                        "id": "next", "chatId": "chat", "text": "Then this",
                        "status": "queued", "createdAt": now(),
                    }))?;
                }
                resume(db)?;

                finish(db, RunStatus::Cancelled)?;
                let ended = db.run("chat")?.unwrap();
                settle_turn(db, "chat", &ended)?;
                let message = find_message(db, "chat", "turn")?.unwrap();
                assert_eq!(message.status, MessageStatus::Cancelled);
                crate::chats::withdraw(db, "chat", &message)?;
                assert_eq!(status(db), ChatGoalStatus::Active);
                assert_eq!(queued(db), [if newer { "Then this" } else { RESUME_TEXT }]);
                Ok(())
            })
            .await;
        }
    }

    #[tokio::test]
    async fn one_resume_restarts_a_goal_that_ended_behind_a_paused_queue() {
        for blocked in [false, true] {
            scenario(move |db| {
                pause_in(db, "chat", true)?;
                if blocked {
                    db.update_run_boundary(
                        "chat",
                        &json!({ "outcome": {
                            "status": "blocked", "reason": "Needs a key", "evidence": [],
                            "messageId": "turn", "reportedAt": now(),
                        } }),
                    )?;
                } else {
                    for _ in 0..MAX_TURNS {
                        count_turn(db, "chat")?;
                    }
                }
                finish(db, RunStatus::Succeeded)?;
                assert_eq!(status(db), ChatGoalStatus::Active);

                std::thread::sleep(std::time::Duration::from_millis(2));
                assert!(resume(db)?.resume_chat);
                pause_in(db, "chat", false)?;
                advance(db, "chat")?;
                assert_eq!(status(db), ChatGoalStatus::Active);
                assert!(continuation(db).is_some());
                Ok(())
            })
            .await;
        }
    }

    #[tokio::test]
    async fn an_open_question_holds_the_goal_until_it_is_closed() {
        scenario(|db| {
            let mut question: Question = serde_json::from_value(json!({
                "id": "question", "chatId": "chat", "runId": "chat", "blocking": false,
                "status": "pending", "fields": [{ "id": "field", "title": "Which key?" }],
            }))?;
            db.save_question(&question)?;
            db.update_run_boundary(
                "chat",
                &json!({ "outcome": {
                    "status": "blocked", "reason": "Needs a key", "evidence": [],
                    "messageId": "turn", "reportedAt": now(),
                } }),
            )?;
            finish(db, RunStatus::Succeeded)?;
            assert_eq!(status(db), ChatGoalStatus::Active, "An answer continues it");
            assert!(!continues(db, "chat")?);

            // A compaction meanwhile keeps the blocked report.
            db.update_run_boundary(
                "chat",
                &json!({ "chatExecution": { "messageId": "compact:1", "operation": "compact" } }),
            )?;
            question.status = QuestionStatus::Cancelled;
            db.save_question(&question)?;
            assert!(continues(db, "chat")?);
            advance(db, "chat")?;
            assert_eq!(status(db), ChatGoalStatus::Blocked);
            Ok(())
        })
        .await;
    }

    /// Delegates the conversation from `parent`, directly or through another task.
    fn delegate(db: &Db<'_>, nested: bool) -> Result<()> {
        let requester = if nested { "middle" } else { "parent" };
        for id in ["parent", "middle"] {
            db.save_conversation_boundary(&json!({
                "id": id, "agentId": crate::config::MAIN_AGENT_ID,
                "nativeProvenanceUnknown": false,
            }))?;
        }
        for (id, requester) in [("middle", "parent"), ("chat", requester)] {
            let mut child = serde_json::to_value(conversation(db, id)?)?;
            child["requestedBy"] = json!({
                "agentId": crate::config::MAIN_AGENT_ID, "chatId": requester, "runId": requester,
            });
            db.save_conversation_boundary(&child)?;
        }
        Ok(())
    }

    fn end_requester(db: &Db<'_>, deleted: bool) -> Result<()> {
        if deleted {
            crate::conversation_lifecycle::delete(db, "parent", true)?;
        } else {
            let executing = std::collections::HashSet::default();
            let stopped =
                crate::worker::control::stop_descendants_in(db, "parent", &executing, |_| Ok(()))?;
            assert_eq!(stopped, ["chat"]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn stopping_or_deleting_the_requester_pauses_a_goal_held_by_a_question() {
        for (deleted, nested) in [(false, false), (false, true), (true, false), (true, true)] {
            scenario(move |db| {
                delegate(db, nested)?;
                let mut question: Question = serde_json::from_value(json!({
                    "id": "question", "chatId": "chat", "runId": "chat", "blocking": false,
                    "status": "pending", "fields": [{ "id": "field", "title": "Which key?" }],
                }))?;
                db.save_question(&question)?;
                finish(db, RunStatus::Succeeded)?;
                assert!(continuation(db).is_none());

                end_requester(db, deleted)?;
                assert_eq!(status(db), ChatGoalStatus::Paused);

                question.status = QuestionStatus::Cancelled;
                db.save_question(&question)?;
                assert!(!continues(db, "chat")?);
                Ok(())
            })
            .await;
        }
    }

    #[tokio::test]
    async fn stopping_or_deleting_the_requester_cancels_a_scheduled_goal_turn() {
        for (deleted, nested) in [(false, false), (false, true), (true, false), (true, true)] {
            scenario(move |db| {
                delegate(db, nested)?;
                finish(db, RunStatus::Succeeded)?;
                assert!(owns(&continuation(db).unwrap().id));

                end_requester(db, deleted)?;
                assert_eq!(status(db), ChatGoalStatus::Paused);
                assert!(continuation(db).is_none());
                assert!(!continues(db, "chat")?);
                Ok(())
            })
            .await;
        }
    }

    #[tokio::test]
    async fn a_message_reminds_the_agent_of_an_active_goal_only() {
        scenario(|db| {
            let own = reminder(db, "chat", "turn")?.unwrap();
            assert!(!own.contains("<goal>"), "{own}");
            let other = reminder(db, "chat", "next")?.unwrap();
            assert!(other.contains("<goal>\nShip it\n</goal>"), "{other}");
            pause(db, "chat")?;
            assert!(reminder(db, "chat", "next")?.is_none());
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn a_failed_turn_holds_the_goal_until_a_resume() {
        scenario(|db| {
            goal_message(db, MessageStatus::Delivered)?;
            finish(db, RunStatus::Failed)?;
            assert!(!continues(db, "chat")?);

            resume(db)?;
            assert_eq!(queued(db), [RESUME_TEXT]);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn a_goal_never_delivered_starts_only_when_it_is_resumed() {
        scenario(|db| {
            goal_message(db, MessageStatus::Cancelled)?;
            db.0.execute(
                "UPDATE conversation_goals SET created_at=?",
                [now() + 1_000],
            )?;
            finish(db, RunStatus::Succeeded)?;
            assert!(!continues(db, "chat")?, "That turn ended before the goal");

            resume(db)?;
            assert_eq!(queued(db), [RESUME_TEXT]);

            // Once a later turn succeeded, resuming no longer holds the goal back.
            db.0.execute("DELETE FROM chat_messages WHERE id<>'turn'", [])?;
            db.0.execute(
                "UPDATE conversation_goals SET created_at=1,activated_at=?",
                [now() + 1_000],
            )?;
            assert!(continues(db, "chat")?);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn editing_or_withdrawing_its_message_changes_the_goal() {
        scenario(|db| {
            let origin = crate::native::policy::Origin::default();
            goal_message(db, MessageStatus::Queued)?;
            let edited = edit_as(
                db,
                "chat",
                "turn",
                Some(json!({ "id": "turn", "text": "Ship it twice", "mode": "steer" })),
                &origin,
            )?;
            assert_eq!(edited["mode"], "queue", "A goal starts with its own turn");
            assert_eq!(view(db, "chat")?.unwrap().objective, "Ship it twice");
            let steered = edit_as(
                db,
                "chat",
                "turn",
                Some(json!({ "id": "turn", "text": "Ship it twice", "mode": "steer" })),
                &origin,
            );
            assert!(steered.is_err(), "Sending it now cannot start its turn");
            let too_long = "a".repeat(GOAL_CHARS + 1);
            assert!(
                edit_as(
                    db,
                    "chat",
                    "turn",
                    Some(json!({ "id": "turn", "text": too_long })),
                    &origin,
                )
                .is_err()
            );

            edit_as(db, "chat", "turn", None, &origin)?;
            assert!(view(db, "chat")?.is_none());
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn the_agents_own_wait_comes_before_the_goal() {
        scenario(|db| {
            let mut chat = conversation(db, "chat")?;
            chat.wakeup = Some(serde_json::from_value(json!({
                "id": "wait", "messageId": "turn", "reason": "CI",
                "seconds": 60, "createdAt": 1, "wakeAt": now() + 60_000,
            }))?);
            db.save_conversation(&chat)?;
            finish(db, RunStatus::Succeeded)?;
            assert_eq!(continuation(db).unwrap().id, "wait");
            Ok(())
        })
        .await;
    }
}
