pub(crate) mod coding_agent;
pub(crate) mod continuation;
pub(crate) mod followups;
pub mod github;
pub(crate) mod goals;
pub(crate) mod wait_activity;

use crate::worker::checkpoint::RunCheckpoint;
use cairn_contracts::EventKind;

mod fork;

pub(crate) use fork::fork;

mod handoff;
pub(crate) mod question_storage;
pub(crate) mod questions;
pub(crate) mod sensitive_text;
pub(crate) mod side_questions;

pub use crate::waits as wait_for;

use cairn_contracts::ConversationLifecycle;
pub use handoff::{PLAN_TURN, execution_text, with_invoked_skills};
pub use questions::{Question, QuestionField, QuestionStatus};
pub use side_questions::side_question_prefixes;

use crate::{
    config::{id, now},
    conversation_lifecycle::{is_active, require_active},
    error::{Error, Result, required},
    provider::Provider,
    run_status::RunStatus,
    service::{Service, chat_projects},
    store::Db,
    validation::text,
};
pub(crate) use handoff::{ItemId, handoff_context, item_id, manual_invocation, manual_mentions};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
pub use storage::{Conversation, Message, MessageAnswer};

pub mod engine_switch;
pub(crate) mod fallback;
#[cfg(test)]
pub(crate) mod list_measurements;
#[cfg(test)]
mod read_tests;
pub(crate) mod storage;

pub use cairn_contracts::{MessageMode, MessageStatus};

const MAX_UNDELIVERED: usize = 20;
const TITLE_CHARS: usize = 90;
const PRIVATE_ANSWER_TEXT: &str = "Answered a private question.";

use cairn_contracts::ChatExecution;

/// The `chatExecution.operation` of a context compaction.
pub(crate) const COMPACT: &str = "compact";

pub(crate) fn is_compaction(run: &Value) -> bool {
    run["chatExecution"]["operation"] == COMPACT
}

/// A compaction is not a reply: once it succeeds, the conversation keeps its last reply and
/// its outcome, and does not become newly finished. Resuming an interrupted compaction clears
/// the run's outcome, so it comes from what the compaction saved. Failures and stops still show
/// why it ended.
pub(crate) fn keep_reply_after_compaction(
    run: &Value,
    patch: &mut crate::runs::RunChanges,
) -> Result<()> {
    if !is_compaction(run) {
        return Ok(());
    }
    let previous = &run["chatExecution"]["previous"];
    patch.summary = Some(serde_json::from_value(previous["summary"].clone())?);
    patch.finished_at = Some(serde_json::from_value(previous["finishedAt"].clone())?);
    patch.boundary.get_or_insert_with(|| json!({}))["outcome"] = previous["outcome"].clone();
    Ok(())
}

/// Payload of the `chat.user` event recorded when a message reaches the agent.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UserMessageEvent<'a> {
    message_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    question_id: Option<&'a str>,
    text: &'a str,
    attachments: &'a [cairn_contracts::ChatAttachment],
    created_at: i64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    plan: bool,
}

/// Whether the run's current turn is a plan turn. Run grants are tied to that turn,
/// so its tools keep this restriction until the next turn replaces the grant.
pub(crate) fn planning(run: &Value) -> bool {
    run["chatExecution"]["plan"] == true
}

/// Whether the next turn of this run follows a plan turn, whose engine mode may persist.
/// A compaction in between starts no turn, so it carries the mark forward.
fn follows_plan(run: &Value) -> bool {
    planning(run) || (is_compaction(run) && run["chatExecution"]["afterPlan"] == true)
}

fn chat(db: &Db<'_>, id: &str) -> Result<Value> {
    required(db.conversation_boundary(id)?, "Chat not found")
}

pub(crate) fn conversation(db: &Db<'_>, id: &str) -> Result<Conversation> {
    required(db.conversation(id)?, "Chat not found")
}

fn require_live(chat: &Conversation) -> Result<()> {
    if chat.lifecycle != cairn_contracts::ConversationLifecycle::Active {
        return Err(Error::conflict("This conversation has been deleted."));
    }
    Ok(())
}

fn authorize_conversation(
    db: &Db<'_>,
    chat: &mut Conversation,
    origin: &crate::native::policy::Origin,
) -> Result<()> {
    let mut boundary = serde_json::to_value(&*chat)?;
    crate::native::policy::authorize_chat(db, &mut boundary, origin)?;
    *chat = serde_json::from_value(boundary)?;
    Ok(())
}

fn find_message(db: &Db<'_>, chat: &str, id: &str) -> Result<Option<Message>> {
    db.conversation_message(chat, id)
}

pub(crate) fn run_is_active(run: &Value) -> bool {
    RunStatus::of(run).is_some_and(RunStatus::is_active)
}

fn can_join_current_turn(db: &Db<'_>, run: &Value) -> Result<bool> {
    if !run_is_active(run) {
        return Ok(false);
    }
    let id = text(run, "chatId");
    if run["recoveryPending"] == true
        && RunCheckpoint::load_in(db, id)?.is_some_and(|saved| saved.settled().is_some())
    {
        return Ok(false);
    }
    Ok(!RunCheckpoint::held_deadline_elapsed_in(db, id, now())?)
}

fn touch(chat: &mut Conversation) {
    chat.updated_at = now();
    chat.last_activity_at = Some(chat.updated_at);
}

/// Same text, agent settings and attachments.
fn same_content(a: &Message, b: &Message) -> bool {
    same_request(a, b)
        && a.provider == b.provider
        && a.model == b.model
        && a.reasoning == b.reasoning
        && a.speed == b.speed
}

/// Same text and attachments, whatever the model.
fn same_request(a: &Message, b: &Message) -> bool {
    a.text == b.text && a.plan == b.plan && a.attachments == b.attachments
}

// Other domains still accept a JSON projection; current conversation decisions
// and views use the named state and public contract directly.
pub(crate) fn view(db: &Db<'_>, chat: Value) -> Result<Value> {
    Ok(serde_json::to_value(conversation_view(
        db,
        serde_json::from_value(chat)?,
    )?)?)
}

fn conversation_view(db: &Db<'_>, chat: Conversation) -> Result<cairn_contracts::Chat> {
    let run = db.conversation_run(&chat.id)?;
    conversation_view_with_run(db, chat, run.as_ref())
}

pub(crate) fn conversation_status(
    db: &Db<'_>,
    chat: &Conversation,
    run: Option<&Value>,
) -> Result<cairn_contracts::ConversationStatus> {
    use cairn_contracts::ConversationStatus;
    if let Some(run) = run {
        return Ok(serde_json::from_value(run["status"].clone())?);
    }
    if chat.requested_by.is_some() && db.has_pending_messages(&chat.id)? {
        return Ok(ConversationStatus::Queued);
    }
    Ok(ConversationStatus::Idle)
}

#[derive(Deserialize, Serialize)]
pub(crate) struct PreparationFailure {
    pub(crate) message: String,
    pub(crate) at: i64,
}

pub(crate) fn preparation_failure(
    db: &Db<'_>,
    chat: &Conversation,
) -> Result<Option<PreparationFailure>> {
    if chat.lifecycle != ConversationLifecycle::Active {
        return Ok(None);
    }
    db.kv(&format!("chat-error:{}", chat.id))?
        .map(|stored| match stored {
            Value::String(message) => Ok(PreparationFailure {
                message,
                at: chat.updated_at,
            }),
            value => serde_json::from_value(value).map_err(Into::into),
        })
        .transpose()
}

fn conversation_view_with_run(
    db: &Db<'_>,
    chat: Conversation,
    run: Option<&Value>,
) -> Result<cairn_contracts::Chat> {
    use cairn_contracts::{Chat, ChatRequester};
    let (pending_questions, question_at) = db.pending_question_summary(&chat.id)?;
    let last_activity_at = chat.last_activity_at.max(db.latest_question_at(&chat.id)?);
    let agent_name =
        db.0.query_row(
            "SELECT name FROM agents WHERE id=?",
            [&chat.agent_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .unwrap_or_else(|| {
            chat.agent_name
                .clone()
                .unwrap_or_else(|| "Deleted agent".into())
        });
    let project_name = chat
        .project_id
        .as_ref()
        .map(|id| {
            Ok::<_, Error>(
                db.0.query_row("SELECT name FROM projects WHERE id=?", [id], |row| {
                    row.get::<_, String>(0)
                })
                .optional()?
                .unwrap_or_else(|| {
                    chat.project_name
                        .clone()
                        .unwrap_or_else(|| "Deleted project".into())
                }),
            )
        })
        .transpose()?;
    let status = conversation_status(db, &chat, run)?;
    let requester = chat
        .requested_by
        .as_ref()
        .map(|requester| {
            Ok::<_, Error>(
                db.conversation(&requester.chat_id)?
                    .filter(|requester| requester.lifecycle == ConversationLifecycle::Active)
                    .map(|requester| ChatRequester {
                        chat_id: requester.id,
                        title: requester.title,
                    }),
            )
        })
        .transpose()?
        .flatten();
    let origin_rule = crate::rules::engine::conversations::origin_rule_for_chat(db, &chat.id)?;
    let person_participated = db.0.query_row(
        "SELECT EXISTS(SELECT 1 FROM conversation_entry_writers WHERE chat_id=? AND writer='person')",
        [&chat.id],
        |row| row.get::<_, bool>(0),
    )?;
    let compaction = Some(compaction_state(db, &chat, run)?);
    let coding_agent_switch = coding_agent::progress(db, &chat.id)?;
    let unfinished_wait = chat.wakeup.is_some()
        && run.is_some_and(|run| run["status"] != RunStatus::Succeeded || chat.environment_expired);
    let conditional_wait = chat
        .wakeup
        .as_ref()
        .is_some_and(|wakeup| wakeup.condition.is_some());
    // Both the state and permission checks can require the full run snapshot.
    let needs_wait_run = unfinished_wait || conditional_wait;
    let wait_run_owned = match run {
        Some(run) if needs_wait_run && !run["snapshot"]["agent"]["id"].is_string() => {
            db.run(text(run, "chatId"))?
        }
        _ => None,
    };
    let wait_run = wait_run_owned
        .as_ref()
        .or_else(|| run.filter(|run| needs_wait_run && run["snapshot"]["agent"]["id"].is_string()));
    let wait_resume = wait_run
        .filter(|_| unfinished_wait)
        .map(|run| continuation::resume_state(db, &chat, Some(run), now()))
        .transpose()
        .unwrap_or_else(|error| {
            tracing::warn!(chat_id = %chat.id, error = %error, "Wait resume state unavailable");
            None
        })
        .flatten();
    let failure = preparation_failure(db, &chat)?;
    let failure_at = failure.as_ref().map(|failure| failure.at);
    let error = failure.map(|failure| failure.message);
    // Run-owned fields remain at A5/A10's explicit projection boundary.
    let run_field = |field: &str| run.as_ref().map_or(Value::Null, |run| run[field].clone());
    let provider = run
        .as_ref()
        .and_then(|run| Provider::of_run(run).ok())
        .map(Into::into);
    let mut wakeup = chat.wakeup;
    if let Some(wakeup) = &mut wakeup {
        if wait_resume.as_ref().is_some_and(|resume| {
            resume.state == cairn_contracts::ChatWaitResumeState::EnvironmentLost
        }) {
            let run = required(wait_run, "Waiting run not found")?;
            continuation::retired_outcomes(db, &chat.id, run, wakeup);
        } else if conditional_wait {
            let run = required(wait_run, "Waiting run not found")?;
            wait_for::revalidate_wait_observations(db, run, wakeup);
        }
    }
    let goal = goals::view(db, &chat.id)?;
    let mut view = Chat {
        is_comparison: crate::delegation::comparison::is_parent(db, &chat.id)?,
        is_comparison_trial: chat.requested_by.is_some()
            && crate::delegation::comparison::trial(db, &chat.id)?,
        comparison_task_id: None,

        scheduled_times: followups::times(db, &chat.id)?,
        followups: None,
        next_selection: None,
        fallback: None,
        answers_held: None,
        turn_returned: run
            .map(|run| turn_returned(db, text(run, "chatId")))
            .transpose()?
            .unwrap_or(false),
        finished_at: serde_json::from_value(run_field("finishedAt"))?,
        read_at: question_at
            .max(run_field("finishedAt").as_i64())
            .max(failure_at),
        context_usage: serde_json::from_value(run_field("contextUsage"))?,
        account_wait_reason: serde_json::from_value(run_field("accountWaitReason"))?,
        account_required: serde_json::from_value(run_field("accountRequired"))?,
        suspended_by_exclusive: serde_json::from_value(run_field("suspendedByExclusive"))?,
        id: chat.id,
        slug: chat.slug,
        revision: chat.revision,
        title: chat.title,
        agent_id: chat.agent_id,
        project_id: chat.project_id,
        paused: chat.paused,
        lifecycle: chat.lifecycle,
        created_at: chat.created_at,
        updated_at: chat.updated_at,
        last_activity_at,
        unread: false,
        lifecycle_error: chat.lifecycle_error,
        environment_expired: chat.environment_expired,
        environment_expired_at: chat.environment_expired_at,
        environment_expiration_cause: serde_json::from_value(run_field(
            "environmentExpirationCause",
        ))
        .unwrap_or_default(),
        environment_error: chat.environment_error,
        requested_by: chat.requested_by,
        wakeup,
        wait_resume,
        goal,
        requester,
        origin_rule,
        person_participated,
        outcome: run
            .as_ref()
            .and_then(|run| run.get("outcome"))
            .filter(|value| !value.is_null())
            .cloned(),
        snoozed_until: None,
        snooze_trigger: None,
        provider,
        compaction,
        coding_agent_switch,
        error,
        pending_questions,
        pending_side_questions: 0,
        can_ask_side_question: false,
        side_question_reason: None,
        side_question_unavailable: None,
        agent_name,
        project_name,
        status,
        preview: None,
        questions: Vec::new(),
        side_questions: Vec::new(),
        messages: Vec::new(),
        resolved_delivery_ids: None,
        execution: None,
    };
    side_questions::view(db, &mut view, run)?;
    Ok(view)
}

/// Whether the conversation's coding agent can compact its context, whether it is
/// compacting now, and why a compaction cannot start when it cannot.
fn compaction_state(
    db: &Db<'_>,
    chat: &Conversation,
    run: Option<&Value>,
) -> Result<cairn_contracts::ChatCompaction> {
    let provider = run.and_then(|run| Provider::of_run(run).ok());
    let supported = provider.is_some_and(Provider::compacts_context)
        && (provider != Some(Provider::Antigravity)
            || run.is_some_and(antigravity_offers_compaction));
    let running = run.is_some_and(|run| run_is_active(run) && is_compaction(run));
    let blocker = if running {
        Some("The conversation is already compacting its context.".to_owned())
    } else {
        compaction_blocker(db, chat, run)?
    };
    Ok(cairn_contracts::ChatCompaction {
        supported,
        running,
        available: blocker.is_none(),
        reason: blocker,
    })
}

fn antigravity_offers_compaction(run: &Value) -> bool {
    run["sessionId"].is_string() && run["antigravityCompactSession"] == run["sessionId"]
}

/// Why the conversation cannot compact its native context now, if it cannot.
fn compaction_blocker(
    db: &Db<'_>,
    chat: &Conversation,
    run: Option<&Value>,
) -> Result<Option<String>> {
    if chat.lifecycle != cairn_contracts::ConversationLifecycle::Active {
        return Ok(Some("This conversation has been deleted.".into()));
    }
    if chat.environment_expired {
        return Ok(Some(
            "The working environment expired. Send a new message to start a fresh session.".into(),
        ));
    }
    let Some(run) = run else {
        return Ok(Some("Send a first message before compacting.".into()));
    };
    // The view of a run that names no coding agent still opens: it just cannot compact.
    let Ok(provider) = Provider::of_run(run) else {
        return Ok(Some(
            "This conversation's coding agent does not support context compaction.".into(),
        ));
    };
    if !provider.compacts_context() {
        return Ok(Some(format!(
            "{} does not support context compaction in Cairn.",
            provider.label()
        )));
    }
    // Codex replaces a running turn with its compaction, so compaction never overlaps a turn.
    if run_is_active(run) || run["recoveryPending"] == true {
        return Ok(Some(
            "Wait for the current turn to finish before compacting.".into(),
        ));
    }
    if run["status"] != RunStatus::Succeeded {
        return Ok(Some(
            "Continue or resolve the last turn before compacting.".into(),
        ));
    }
    if RunCheckpoint::held_deadline_elapsed_in(db, text(run, "chatId"), now())? {
        return Ok(Some(
            "Wait for the previous environment to stop before compacting.".into(),
        ));
    }
    if !run["sessionId"].is_string() {
        return Ok(Some(
            "This conversation has no saved native session to compact.".into(),
        ));
    }
    if chat.wakeup.is_some() {
        return Ok(Some(
            "Compact after the scheduled continuation resumes.".into(),
        ));
    }
    if provider == Provider::Antigravity {
        if !antigravity_offers_compaction(run) {
            return Ok(Some(
                "Antigravity context compaction requires ACP and a saved session that advertised /compact.".into(),
            ));
        }
        // Cards omit the frozen snapshot. Read just the native settings for
        // an otherwise eligible session so admission and the UI agree.
        let document: Option<String> =
            db.0.prepare_cached(
                "SELECT json_extract(snapshot, '$.nativeConfiguration.document')
                 FROM conversation_snapshots WHERE chat_id=?",
            )?
            .query_row([&chat.id], |row| row.get(0))
            .optional()?
            .flatten();
        if let Some(document) = document {
            let allows_acp = crate::coding_agent_configuration::parse(provider, &document)
                .is_ok_and(|settings| !crate::antigravity::restricted(&settings));
            if !allows_acp {
                return Ok(Some(
                    "Antigravity context compaction requires ACP, which this conversation's native settings prevent.".into(),
                ));
            }
        }
    }
    if db.has_pending_messages(&chat.id)? {
        return Ok(Some(
            "Wait for queued messages to be delivered before compacting.".into(),
        ));
    }
    Ok(None)
}

/// Starts compacting the conversation's native context in its retained session. The
/// compaction runs as its own execution of the conversation's run, never as a user message.
fn compact(db: &Db<'_>, chat_id: &str, origin: &crate::native::policy::Origin) -> Result<Value> {
    let mut chat = conversation(db, chat_id)?;
    authorize_conversation(db, &mut chat, origin)?;
    require_live(&chat)?;
    let run = db.run(&chat.id)?;
    if run
        .as_ref()
        .is_some_and(|run| run_is_active(run) && is_compaction(run))
    {
        // A retried request after a lost response keeps the compaction already started.
        return view(db, serde_json::to_value(chat)?);
    }
    if let Some(reason) = compaction_blocker(db, &chat, run.as_ref())? {
        return Err(Error::conflict(reason));
    }
    let run = run.unwrap();
    let execution = ChatExecution {
        message_id: format!("compact:{}", id()),
        text: String::new(),
        attachments: Vec::new(),
        recovery: false,
        context: None,
        plan: false,
        // Compacting delivers no turn: the turn after it still follows the plan turn.
        after_plan: follows_plan(&run),
        operation: Some(COMPACT.into()),
        previous: Some(serde_json::from_value(json!({
            "summary": run["summary"],
            "finishedAt": run["finishedAt"],
            "outcome": run["outcome"],
        }))?),
    };
    continue_run(db, &chat, &run, &run, execution, None)?;
    db.event(
        text(&run, "chatId"),
        &EventKind::Status,
        "Compacting the conversation context",
        Some(&json!({ "chatOperation": COMPACT })),
    )?;
    let saved = db.save_conversation(&chat)?;
    Ok(serde_json::to_value(conversation_view(db, saved)?)?)
}

/// Active conversations. Deleted ones are skipped before their view is built.
pub(crate) fn list(db: &Db<'_>) -> Result<Vec<Value>> {
    let mut runs = db.active_conversation_runs()?;
    db.conversations()?
        .into_iter()
        .filter(|chat| chat.lifecycle == cairn_contracts::ConversationLifecycle::Active)
        .map(|chat| {
            let run = runs.remove(&chat.id);
            Ok(serde_json::to_value(conversation_view_with_run(
                db,
                chat,
                run.as_ref(),
            )?)?)
        })
        .collect()
}

pub(crate) fn list_all(db: &Db<'_>) -> Result<Vec<Value>> {
    db.conversations()?
        .into_iter()
        .map(|chat| Ok(serde_json::to_value(conversation_view(db, chat)?)?))
        .collect()
}

pub(crate) fn detail(db: &Db<'_>, id: &str) -> Result<Value> {
    detail_messages(db, id, false)
}

fn detail_messages(db: &Db<'_>, id: &str, undelivered: bool) -> Result<Value> {
    let chat = conversation(db, id)?;
    let run = db.run(&chat.id)?;
    // An execution can have history without a frozen snapshot.
    let can_select = run.as_ref().is_none_or(|run| run["snapshot"].is_object());
    let next_selection =
        if chat.lifecycle == cairn_contracts::ConversationLifecycle::Active && can_select {
            crate::coding_agent_configuration::next_selection(db, &chat.agent_id, run.as_ref())?
        } else {
            None
        };
    let mut result = serde_json::to_value(conversation_view_with_run(db, chat, run.as_ref())?)?;
    if let Some(selection) = next_selection {
        result["nextSelection"] = serde_json::to_value(selection)?;
    }
    if let Some(fallback) = run
        .as_ref()
        .filter(|_| is_active(&result))
        .and_then(fallback::view)
    {
        result["fallback"] = serde_json::to_value(fallback)?;
    }
    if !is_active(&result) {
        result["questions"] = json!([]);
        result["sideQuestions"] = json!([]);
        result["messages"] = json!([]);
        result["execution"] = Value::Null;
        result["pendingQuestions"] = 0.into();
        result["pendingSideQuestions"] = 0.into();
        return Ok(result);
    }
    if result["isComparisonTrial"] == true
        && let Some(message) = crate::delegation::comparison::initial_message(db, id)?
    {
        result["comparisonTaskId"] = message.into();
    }
    let followups = followups::list(db, id)?;
    if !followups.is_empty() {
        result["followups"] = serde_json::to_value(followups)?;
    }
    result["questions"] = serde_json::to_value(db.questions(id)?)?;
    result["sideQuestions"] = serde_json::to_value(side_questions::side_questions(db, id)?)?;
    let mut messages = if undelivered {
        db.undelivered_messages(id)?
    } else {
        db.messages(id)?
    };
    // A reconnect can skip the entire queued -> cancelled -> resolved sequence.
    // Send only the original IDs so another client can retire its local copies.
    let resolved = db.resolved_delivery_ids(id)?;
    if !resolved.is_empty() {
        messages.retain(|message| !resolved.contains(text(message, "id")));
        result["resolvedDeliveryIds"] = serde_json::to_value(resolved)?;
    }
    result["messages"] = messages.into();
    if result["paused"] == true
        && !held_answers(db, id, true)?.is_empty()
        && !paused_answer_runnable(db, id)?
    {
        result["answersHeld"] = true.into();
    }
    result["execution"] = run.unwrap_or(Value::Null);
    Ok(result)
}

/// One redacted read for every transport. Answers stay in A8's delivery storage;
/// public history uses their structured text, with private replies masked.
pub(crate) fn public_detail(db: &Db<'_>, id: &str) -> Result<Value> {
    public_stream_detail(db, id, false)
}

/// A window already carries delivered input in its event history. Filter it in
/// SQL, before decoding message bodies and loading their attachments.
pub(crate) fn public_stream_detail(db: &Db<'_>, id: &str, window: bool) -> Result<Value> {
    if db.0.is_autocommit() {
        let transaction =
            rusqlite::Transaction::new_unchecked(db.0, rusqlite::TransactionBehavior::Deferred)?;
        let result = public_stream_detail(&Db(&transaction), id, window)?;
        transaction.commit()?;
        return Ok(result);
    }
    let mut result = detail_messages(db, id, window)?;
    if let Some(timing) = crate::timeline::turn_timing(db, &result["execution"])? {
        result["execution"]["turnTiming"] = serde_json::to_value(timing)?;
    }
    let private = db.private_answer_messages(id)?;
    if let Some(messages) = result["messages"].as_array_mut() {
        for message in messages {
            if message["id"]
                .as_str()
                .is_some_and(|id| private.contains(id))
            {
                message["text"] = "Private answer".into();
            }
            if let Some(fields) = message.as_object_mut() {
                fields.remove("answers");
            }
        }
    }
    Ok(result)
}

/// The conversation ID if an active conversation has execution history, empty otherwise.
pub(crate) fn history_run(db: &Db<'_>, id: &str) -> Result<String> {
    let chat = conversation(db, id)?;
    Ok(
        if chat.lifecycle == cairn_contracts::ConversationLifecycle::Active
            && (db.has_run(&chat.id)?
                || db
                    .0
                    .prepare_cached("SELECT 1 FROM events WHERE chat_id=? LIMIT 1")?
                    .exists([id])?)
        {
            chat.id
        } else {
            String::new()
        },
    )
}

/// Steering joins the running turn, whose provider, model, reasoning and speed are fixed.
fn changes_running_agent(message: &Message, run: &Value) -> Result<bool> {
    let agent = &run["snapshot"]["agent"];
    let differs = |choice: &str, current: &Value| {
        !choice.is_empty() && choice != current.as_str().unwrap_or("")
    };
    let provider_changed =
        !message.provider.is_empty() && message.provider != Provider::of_run(run)?.as_str();
    // A turn without a speed runs at Standard, so asking for Standard changes nothing.
    let running_speed = agent["speed"]
        .as_str()
        .filter(|speed| !speed.is_empty())
        .unwrap_or(crate::models::STANDARD_SPEED);
    Ok(provider_changed
        || differs(&message.model, &agent["model"])
        || differs(&message.reasoning, &agent["reasoning"])
        || (!message.speed.is_empty() && message.speed != running_speed))
}

// Older versions did not record which messages came from the Implement
// buttons. Protect both historical prompts when no explicit marker exists.
fn implementation_prompt(text: &str) -> bool {
    matches!(
        text,
        "Implement the plan you proposed." | "Implémente le plan que tu as proposé."
    )
}

fn retained_followup_key(message: &str) -> String {
    format!("retained-followup:{message}")
}

fn steering_requested(db: &Db<'_>, message: &Message) -> Result<bool> {
    Ok(message.mode == MessageMode::Steer && db.kv(&retained_followup_key(&message.id))?.is_none())
}

fn steering_fits_turn(db: &Db<'_>, message: &Message, run: &Value) -> Result<bool> {
    Ok(steering_requested(db, message)?
        && (!message.plan || planning(run))
        && !changes_running_agent(message, run)?)
}

/// The coding agent a message's turn runs with: the one it names, else the running turn's
/// for a steering message, else the one the queued messages ahead of it, the conversation's
/// latest turn or its agent select.
fn message_provider(db: &Db<'_>, chat: &Conversation, message: &Message) -> Result<String> {
    if !message.provider.is_empty() {
        return Ok(message.provider.clone());
    }
    let run = db.run(&chat.id)?;
    if steering_requested(db, message)?
        && let Some(run) = run.as_ref()
        && can_join_current_turn(db, run)?
    {
        return Ok(Provider::of_run(run)?.as_str().to_owned());
    }

    let ahead = db
        .conversation_messages(&chat.id)?
        .into_iter()
        .take_while(|queued| queued.id != message.id)
        .filter(|queued| {
            queued.status == MessageStatus::Queued || queued.status == MessageStatus::Sending
        })
        .filter(|queued| !queued.provider.is_empty())
        .last();
    if let Some(queued) = ahead {
        return Ok(queued.provider.clone());
    }

    if let Some(run) = run {
        return Ok(Provider::of_run(&run)?.as_str().to_owned());
    }
    let agent = required(
        db.agent_snapshot(&chat.agent_id)?,
        "This agent is no longer available.",
    )?;
    Ok(Provider::of_agent(&agent)?.as_str().to_owned())
}

/// Only Codex offers a speed choice; a turn with another coding agent cannot ask for one.
fn validate_speed(db: &Db<'_>, chat: &Conversation, message: &Message) -> Result<()> {
    if message.speed.is_empty() {
        return Ok(());
    }
    crate::models::validate_speed(&message.speed)?;
    if message_provider(db, chat, message)? != Provider::Codex.as_str() {
        return Err(Error::bad(
            "Speed applies only to Codex. Remove it or choose Codex for this message.",
        ));
    }
    Ok(())
}

fn validate_steer(db: &Db<'_>, chat: &Conversation, message: &Message) -> Result<()> {
    let run = db.run(&chat.id)?;
    let agent = match &run {
        Some(run) => run["snapshot"]["agent"].clone(),
        None => required(
            db.agent_snapshot(&chat.agent_id)?,
            "This agent is no longer available.",
        )?,
    };
    if agent["provider"] == "acp" || message.provider == "acp" {
        crate::coding_agent::catalog::validate_change(&agent, &message.provider, &message.model)?;
        let model = if message.model.is_empty() {
            text(&agent, "model")
        } else {
            &message.model
        };
        crate::coding_agent::catalog::validate_model(db, model, &agent)?;
        if !message.reasoning.is_empty()
            || !message.speed.is_empty()
            || steering_requested(db, message)?
            || message.plan
        {
            return Err(Error::bad(
                "ACP supports ordinary queued messages. Plan, steering, speed and reasoning are unavailable.",
            ));
        }
    }
    if !steering_requested(db, message)? {
        return Ok(());
    }
    let Some(run) = run else {
        return Ok(());
    };
    if !can_join_current_turn(db, &run)? {
        return Ok(());
    }
    if changes_running_agent(message, &run)? {
        return Err(Error::conflict(
            "Queue this message to change provider, model, reasoning or speed on the next turn.",
        ));
    }
    // Steering joins the running turn with its permissions: a plan request cannot
    // restrict a turn that may already change files.
    if message.plan && !planning(&run) {
        return Err(Error::conflict(
            "Queue this message to plan on the next turn: the running turn can change files.",
        ));
    }
    Ok(())
}

/// Plan turns need a coding agent whose read-only boundary Cairn enforces.
fn require_plan_support(db: &Db<'_>, chat: &Conversation, message: &Message) -> Result<()> {
    if !message.plan {
        return Ok(());
    }
    require_plan_turns(Provider::parse(&message_provider(db, chat, message)?)?)
}

pub(crate) fn require_plan_turns(provider: Provider) -> Result<()> {
    if provider.adapter().plan_turns() {
        return Ok(());
    }
    Err(Error::bad(format!(
        "{} does not support plan turns: Cairn cannot enforce a read-only boundary for it.",
        provider.label()
    )))
}

/// A new chat is named after its first message, or its first attachment.
fn title(message: &Message) -> String {
    let source = if message.text.is_empty() {
        message.attachments.first().map_or("", |a| a.name.as_str())
    } else {
        message.text.as_str()
    };
    source
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(TITLE_CHARS)
        .collect()
}

fn message_id_used(db: &Db<'_>, id: &str) -> Result<bool> {
    Ok(db.0.query_row(
        "SELECT EXISTS(SELECT 1 FROM chat_messages WHERE id=?)",
        [id],
        |row| row.get::<_, bool>(0),
    )?)
}

fn require_sendable(
    db: &Db<'_>,
    chat: &Conversation,
    messages: &[Message],
    id: &str,
) -> Result<()> {
    if crate::delegation::comparison::is_parent(db, &chat.id)? {
        return Err(Error::conflict("Continue in a comparison candidate."));
    }

    let undelivered = messages
        .iter()
        .filter(|message| {
            matches!(
                message.status,
                MessageStatus::Queued | MessageStatus::Sending
            )
        })
        .count();
    if undelivered >= MAX_UNDELIVERED {
        return Err(Error::conflict(
            "The queue is full. Wait for a reply or remove a queued message.",
        ));
    }
    if message_id_used(db, id)? {
        return Err(Error::conflict(
            "This message identifier has already been used.",
        ));
    }
    let agent = required(
        db.agent_snapshot(&chat.agent_id)?,
        "This agent is no longer available.",
    )?;
    crate::nodes::require_node(&agent)?;
    chat_projects(&agent, &serde_json::to_value(chat)?, &db.projects()?)?;
    Ok(())
}

pub(crate) fn require_workspace_access(run: &Value, agent: &Value) -> Result<()> {
    // The workspace retains what earlier turns could reach.
    if !crate::service::covers(agent, &run["snapshot"]["agent"]) {
        return Err(Error::conflict(
            "Agent access was reduced. Start a new chat with the updated permissions.",
        ));
    }
    Ok(())
}

/// Called inside the same manager write transaction as queue insertion. A delayed client
/// cannot approve a proposal after another writer accepted a revision or implementation.
fn require_current_proposal(
    db: &Db<'_>,
    chat: &Conversation,
    messages: &[Message],
    message: &Message,
    approval: &cairn_contracts::PlanApproval,
) -> Result<()> {
    struct Proposal {
        event_id: i64,
        kind: String,
        has_content: bool,
        request_id: Option<String>,
    }
    let stale = || {
        Error::conflict(
            "The proposed plan changed. Refresh the conversation and review it before implementing.",
        )
    };
    if message.plan
        || message.mode != MessageMode::Queue
        || chat.revision != approval.revision
        || messages
            .iter()
            .any(|m| matches!(m.status, MessageStatus::Queued | MessageStatus::Sending))
    {
        return Err(stale());
    }
    let chat_id = chat.id.as_str();
    let run = db.run(chat_id)?.ok_or_else(stale)?;
    if run_is_active(&run) || run["recoveryPending"] == true {
        return Err(stale());
    }
    let event: Option<Proposal> =
        db.0.query_row(
            "SELECT id,type,CASE WHEN json_type(payload,'$.item.text')='text'
         THEN length(trim(json_extract(payload,'$.item.text'),char(9)||char(10)||char(13)||' '))>0
         ELSE 0 END,CASE WHEN json_type(payload,'$.item.request_id')='text'
         THEN json_extract(payload,'$.item.request_id') END
         FROM events WHERE chat_id=?
         AND type IN ('item.started','item.updated','item.completed')
         AND json_extract(payload,'$.item.type')='proposed_plan'
         AND COALESCE(json_extract(payload,'$.item.parent_id'),'')=''
         ORDER BY id DESC LIMIT 1",
            [chat_id],
            |row| {
                Ok(Proposal {
                    event_id: row.get(0)?,
                    kind: row.get(1)?,
                    has_content: row.get(2)?,
                    request_id: row.get(3)?,
                })
            },
        )
        .optional()?;
    let Proposal {
        event_id,
        kind,
        has_content,
        request_id,
    } = event.ok_or_else(stale)?;
    if kind != "item.completed"
        || !has_content
        || approval.source_id != format!("{chat_id}:{event_id}")
    {
        return Err(stale());
    }
    let request_id = request_id.filter(|id| !id.is_empty()).ok_or_else(|| {
        Error::conflict(
            "This proposal has no authored request ID. Ask for a fresh Plan proposal before approving.",
        )
    })?;
    let latest_request: Option<(i64, Option<String>)> =
        db.0.query_row(
            "SELECT id,CASE WHEN json_type(payload,'$.messageId')='text'
             THEN json_extract(payload,'$.messageId') END
             FROM events WHERE chat_id=? AND type='chat.user' ORDER BY id DESC LIMIT 1",
            [chat_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if !latest_request.is_some_and(|(source, latest)| {
        source < event_id && latest.as_deref() == Some(request_id.as_str())
    }) {
        return Err(stale());
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivery {
    AsRequested,
    /// MCP promises a next-turn fallback unless the provider is already open.
    PreferSteer,
    /// Thread replies can wait in the steering inbox while the agent starts.
    SteerWhenReady,
}

/// Decide in the insertion transaction. Recording steering intent is separate
/// from claiming the message for an admitted provider in the worker.
fn can_steer(
    db: &Db<'_>,
    chat: &Conversation,
    message: &Message,
    delivery: Delivery,
) -> Result<bool> {
    use crate::worker::progress::Phase;

    if chat.paused || message_provider(db, chat, message)? == "acp" {
        return Ok(false);
    }
    let wait_for_start = delivery == Delivery::SteerWhenReady;
    let Some(run) = db.run(&chat.id)? else {
        // Two Discord messages may arrive before the first scheduler tick.
        return Ok(wait_for_start && db.has_pending_messages(&chat.id)?);
    };
    let starting = wait_for_start && run["status"] == RunStatus::Queued;
    if (!starting && run["status"] != RunStatus::Running)
        || !run["cancelRequestedAt"].is_null()
        || run["providerTurnTerminal"] == true
        || continuation::suspended(&run)
        || run["sideQuestionsClosed"] == true
        || run["sideQuestionsCompacting"] == true
        || is_compaction(&run)
        || crate::environment_expiration::pending(db, &chat.id)?
        || db
            .engine_switch(&chat.id)?
            .is_some_and(|switch| switch.pending)
    {
        return Ok(false);
    }

    let Ok(provider) = Provider::of_run(&run) else {
        return Ok(false);
    };
    if !can_join_current_turn(db, &run)? || !steering_fits_turn(db, message, &run)? {
        return Ok(false);
    }
    // Like Send now, follow the initial message through workspace preparation.
    // The usual worker admission checks still gate the actual inbox write.
    if wait_for_start
        && let Some(id) = run["chatExecution"]["messageId"].as_str()
        && db.conversation_message(&chat.id, id)?.is_some_and(|first| {
            matches!(first.status, MessageStatus::Queued | MessageStatus::Sending)
        })
    {
        return Ok(true);
    }
    if starting {
        return Ok(false);
    }

    // A resumed message can retain its previous launch while a replacement
    // prepares. Only this attempt's provider can receive steering.
    let checkpoint = RunCheckpoint::load_in(db, &chat.id)?;
    if checkpoint
        .as_ref()
        .is_some_and(|saved| saved.turn_pending == Some(true))
    {
        return Ok(false);
    }
    if let Some(progress) = checkpoint
        .as_ref()
        .and_then(|saved| saved.progress.as_ref())
    {
        if !progress.bound_in(db, &chat.id)? || progress.phase == Phase::Finalizing {
            return Ok(false);
        }
        // A replayed receipt can produce completed items without starting a
        // provider. Claude announces side question availability (even false)
        // at session initialization instead of emitting turn.started.
        let started = match provider {
            Provider::Acp => false,
            Provider::Claude => run["sideQuestions"].is_boolean(),
            Provider::Codex | Provider::Opencode | Provider::Antigravity => {
                continuation::latest_turn_boundary(db, &chat.id)?.is_some_and(|(_, kind, at)| {
                    kind == "turn.started" && at >= progress.started_at
                })
            }
        };
        if !started {
            return Ok(false);
        }
    } else if never_received(checkpoint.as_ref(), &run) {
        return Ok(false);
    }

    Ok(!RunCheckpoint::held_steering_blocked_in(
        db,
        &chat.id,
        crate::waits::execution_id(&run).as_str(),
        now(),
    )?)
}

pub(crate) fn send(
    db: &Db<'_>,
    chat_id: &str,
    values: Value,
    answer: Option<(Question, Value)>,
    origin: &crate::native::policy::Origin,
) -> Result<Value> {
    send_with_delivery(db, chat_id, values, answer, origin, Delivery::AsRequested)
}

pub(crate) fn send_with_delivery(
    db: &Db<'_>,
    chat_id: &str,
    mut values: Value,
    answer: Option<(Question, Value)>,
    origin: &crate::native::policy::Origin,
    delivery: Delivery,
) -> Result<Value> {
    let mut chat = conversation(db, chat_id)?;
    authorize_conversation(db, &mut chat, origin)?;
    require_live(&chat)?;
    crate::attachments::message(db, chat_id, &mut values)?;
    let approval: Option<cairn_contracts::PlanApproval> = values
        .get("planApproval")
        .filter(|value| !value.is_null())
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()?;
    let goal = values["goal"] == true;
    let mut values: Message = serde_json::from_value(values)?;
    let messages = db.conversation_messages(chat_id)?;
    // Retried submissions are idempotent; a reused identifier with other content is not.
    if let Some(existing) = messages.iter().find(|m| m.id == values.id) {
        let same_answer = answer
            .as_ref()
            .is_none_or(|(question, _)| existing.question_id.as_deref() == Some(&question.id));
        // A move to the fallback rewrote the choices of waiting messages: the rest still tells
        // a retry, whatever its client knew of the move.
        let same_message = same_content(existing, &values)
            || same_request(existing, &values) && fallback::moved(db, chat_id)?;
        if !same_message || !same_answer {
            return Err(Error::conflict(
                "This message identifier has already been used.",
            ));
        }
        // A retry must not report a message that went back to its author, or was withdrawn,
        // as accepted (ADR-0091).
        if existing.status == MessageStatus::Cancelled {
            let reason = if existing.returned_to.is_some() {
                "This message was cancelled and returned unsent. Its author can send the draft as a new message."
            } else {
                "Delivery was unconfirmed. Do not retry with a new ID. Check the conversation. Use resolve_chat_delivery only on explicit request if the notice is still open."
            };
            return Err(Error::conflict(reason));
        }
        return Ok(serde_json::to_value(existing)?);
    }
    if let Some(approval) = &approval {
        require_current_proposal(db, &chat, &messages, &values, approval)?;
    }
    require_sendable(db, &chat, &messages, &values.id)?;
    // Questionnaire answers continue an accepted plan turn even if the feature was disabled.
    if values.plan && answer.is_none() {
        crate::chat_plan_settings::require_enabled(db)?;
    }
    if goal {
        if crate::delegation::comparison::trial(db, chat_id)? {
            return Err(Error::conflict(
                "Choose this candidate before starting an automatic goal.",
            ));
        }
        // The running turn answers another request: the goal starts with its own.
        values.mode = MessageMode::Queue;
    } else if delivery != Delivery::AsRequested {
        values.mode = MessageMode::Steer;
        if !can_steer(db, &chat, &values, delivery)? {
            values.mode = MessageMode::Queue;
        }
    }
    validate_speed(db, &chat, &values)?;
    validate_steer(db, &chat, &values)?;
    require_plan_support(db, &chat, &values)?;
    // The first message names the conversation, unless a person already did.
    if messages.is_empty() && !crate::chat_titles::is_manual(db, &chat.id)? {
        let private_answer = answer
            .as_ref()
            .is_some_and(|(question, _)| question.is_private());
        chat.title = if private_answer {
            PRIVATE_ANSWER_TEXT.into()
        } else {
            title(&values)
        };
    }
    touch(&mut chat);
    let created_at = now();
    let retired_followup = if RunCheckpoint::retained_input_deadline_in(db, &chat.id)?
        .is_some_and(|deadline| created_at >= deadline)
    {
        RunCheckpoint::held_deadline_elapsed_in(db, &chat.id, created_at)?
            || db
                .run_state(&chat.id)?
                .is_some_and(|run| run.recovery_pending)
    } else {
        false
    };
    let expiry_owns_wait = chat.wakeup.is_some()
        && RunCheckpoint::expired_hold_owns_wait_in(db, &chat.id, created_at)?;
    if !expiry_owns_wait {
        continuation::supersede_retired_wait(db, &chat)?;
        chat.wakeup = None;
    }
    db.save_conversation(&chat)?;
    if let Some((mut question, answers)) = answer {
        question.status = QuestionStatus::Answering;
        question.message_id = Some(values.id.clone());
        db.save_question(&question)?;
        values.question_id = Some(question.id);
        values.answers = Some(serde_json::from_value(answers)?);
    }
    values.chat_id = chat_id.to_owned();
    values.status = MessageStatus::Queued;
    values.created_at = created_at;
    let saved = db.save_message(&values)?;
    if goal {
        goals::set(db, chat_id, &saved.id, &saved.text)?;
    }
    // Only a marker survives. Never retain or reuse the transient approval.
    // Mark manually written copies of the old button labels as ordinary too.
    if approval.is_some() || implementation_prompt(&saved.text) {
        db.set(
            &format!("message-approval:{}", saved.id),
            &Value::Bool(approval.is_some()),
            None,
        )?;
    }
    if retired_followup && saved.mode == MessageMode::Steer {
        // Keep the submitted mode for idempotent retries while the queue retains
        // the original admission decision through later provider turns.
        db.set(&retained_followup_key(&saved.id), &Value::Bool(true), None)?;
    }
    finish_message_write(db, chat_id, saved, origin)
}

fn finish_message_write(
    db: &Db<'_>,
    chat_id: &str,
    saved: Message,
    origin: &crate::native::policy::Origin,
) -> Result<Value> {
    crate::conversation_writers::record_message(
        db,
        chat_id,
        &saved.id,
        &crate::conversation_writers::EntryWriter::of(origin),
    )?;
    // Cairn hooks retain the writer of the turn as well as its attestation.
    crate::rules::engine::conversations::record_input(db, chat_id, &saved.id, origin)?;
    Ok(serde_json::to_value(saved)?)
}

/// Decide once, inside the send transaction. Keep the original as an idempotency
/// record: a late retry of its original UUID must never submit it again.
pub(crate) fn resolve_delivery(
    db: &Db<'_>,
    chat_id: &str,
    message_id: &str,
    resend: bool,
    origin: &crate::native::policy::Origin,
) -> Result<Value> {
    let chat = conversation(db, chat_id)?;
    // Checking access must not add a directing principal on dismissal or
    // idempotent retries. Only a new send commits execution provenance.
    crate::native::policy::chat_grant(db, &serde_json::to_value(&chat)?, origin)?;
    require_live(&chat)?;
    let source = required(find_message(db, chat_id, message_id)?, "Message not found")?;
    if source.status != MessageStatus::Cancelled || source.returned_to.is_some() {
        return Err(Error::conflict("This message has no unconfirmed delivery."));
    }

    let key = format!("delivery-resolved:{message_id}");
    if let Some(previous) = db.kv(&key)? {
        if previous["resentMessageId"].is_string() != resend {
            return Err(Error::conflict("This delivery was already resolved."));
        }
        return Ok(previous);
    }

    let resent_message_id = if resend {
        if source.requires_plan_approval {
            return Err(Error::conflict(
                "Review and approve the current plan again before implementing it.",
            ));
        }
        if source.question_id.is_some() {
            return Err(Error::conflict(
                "A questionnaire answer cannot be resent as a message.",
            ));
        }
        let input = parse_message(json!({
            "id": id(),
            "text": source.text,
            "attachmentIds": source.attachments.iter().map(|file| &file.id).collect::<Vec<_>>(),
            "provider": source.provider,
            "model": source.model,
            "reasoning": source.reasoning,
            "speed": source.speed,
            "plan": source.plan,
            "mode": "queue",
        }))?;
        let sent = send(db, chat_id, input, None, origin)?;
        Some(text(&sent, "id").to_owned())
    } else {
        // Refresh live views without changing queue order or resuming a paused chat.
        db.save_conversation(&chat)?;
        None
    };
    let decision =
        serde_json::to_value(cairn_contracts::ChatDeliveryResolution { resent_message_id })?;
    db.set(&key, &decision, None)?;
    Ok(decision)
}

/// Deletes a queued ordinary message. Submitted questionnaire answers are immutable.
fn withdraw(db: &Db<'_>, chat_id: &str, message: &Message) -> Result<Value> {
    if message.question_id.is_some() {
        return Err(Error::conflict(
            "A submitted answer cannot be removed. Send a new message to correct it.",
        ));
    }
    db.delete(&retained_followup_key(&message.id))?;
    db.delete(&format!("message-approval:{}", message.id))?;
    crate::admission_priority::forget_plugin_person(db, &message.id)?;
    goals::withdraw(db, chat_id, &message.id)?;
    crate::delegation::comparison::withdrawn(db, chat_id, &message.id)?;
    db.0.execute(
        "DELETE FROM chat_messages WHERE chat_id=? AND id=?",
        rusqlite::params![chat_id, &message.id],
    )?;
    db.refresh_dependency_after_queue_change(chat_id, true)?;
    Ok(json!({ "deleted": true }))
}

/// Decode and validate the Rust-owned message contract at every transport boundary.
pub(crate) fn parse_message(input: Value) -> Result<Value> {
    let mut input: cairn_contracts::ChatMessageInput =
        serde_json::from_value(input).map_err(|e| Error::bad(e.to_string()))?;
    input.validate().map_err(Error::bad)?;
    Ok(serde_json::to_value(input)?)
}

/// Parses an edited message. A speed or plan request the editor did not send stays as
/// stored.
pub(crate) fn parse_edit(input: Value) -> Result<Value> {
    let kept = ["speed", "plan"].map(|field| input.get(field).is_none());
    let mut values = parse_message(input)?;
    if let Some(values) = values.as_object_mut() {
        for (field, kept) in ["speed", "plan"].into_iter().zip(kept) {
            if kept {
                values.remove(field);
            }
        }
    }
    Ok(values)
}

#[cfg(test)]
pub(crate) fn edit(
    db: &Db<'_>,
    chat_id: &str,
    message_id: &str,
    values: Option<Value>,
) -> Result<Value> {
    edit_as(
        db,
        chat_id,
        message_id,
        values,
        &crate::native::policy::Origin::default(),
    )
}

pub(crate) fn edit_as(
    db: &Db<'_>,
    chat_id: &str,
    message_id: &str,
    values: Option<Value>,
    origin: &crate::native::policy::Origin,
) -> Result<Value> {
    let mut chat = conversation(db, chat_id)?;
    if values.is_some() {
        if crate::delegation::comparison::initial_message(db, chat_id)?.as_deref()
            == Some(message_id)
        {
            return Err(Error::conflict(
                "A comparison trial's initial task and settings are fixed.",
            ));
        }
        authorize_conversation(db, &mut chat, origin)?;
        db.save_conversation(&chat)?;
    }
    require_live(&chat)?;
    let mut current = required(find_message(db, chat_id, message_id)?, "Message not found")?;
    // A returned message is its author's draft: only their composer takes it back.
    let author = if current.status == MessageStatus::Cancelled && values.is_none() {
        db.kv(&returned_key(&current.id))?
    } else {
        None
    };
    let returned = author.is_some();
    if current.status == MessageStatus::Cancelled && !returned {
        return Err(Error::conflict(
            "This message was cancelled and can no longer be changed.",
        ));
    }
    if let Some(author) = author {
        let allowed = match origin {
            crate::native::policy::Origin::Human(account)
            | crate::native::policy::Origin::PublicAccount(account) => author == account.as_str(),
            _ => false,
        };
        if !allowed {
            return Err(Error::conflict(
                "This message went back to the person who wrote it.",
            ));
        }
        db.delete(&returned_key(&current.id))?;
    }
    if current.status != MessageStatus::Queued && !returned {
        return Err(Error::conflict("This message is already being sent."));
    }
    crate::conversation_writers::record_message_before_change(db, &current)?;
    if let Some(run) = db.run(&chat.id)?
        && run["chatExecution"]["messageId"] == current.id
        && (run["chatMessageDigest"].is_string()
            || Provider::of_run(&run).is_ok_and(Provider::uses_acp_receipts))
    {
        // Reusing an ID or reverting an edit does not restore the execution
        // that froze the earlier input and its writer.
        db.change_run(
            &chat.id,
            crate::runs::RunChanges {
                boundary: Some(json!({ "chatMessageChanged": true })),
                ..Default::default()
            },
        )?;
    }
    let Some(mut values) = values else {
        // Withdrawing a queued message is an entry of whoever withdraws it.
        crate::conversation_writers::record_entry(
            db,
            chat_id,
            &crate::conversation_writers::EntryWriter::of(origin),
        )?;
        return withdraw(db, chat_id, &current);
    };
    if current.question_id.is_some() {
        return Err(Error::conflict("A submitted answer cannot be edited."));
    }
    crate::attachments::message(db, chat_id, &mut values)?;
    // An edit without a speed keeps the stored one while the
    // message still goes to Codex.
    let kept_speed = values.get("speed").is_none();
    let kept_plan = values.get("plan").is_none();
    let was_plan = current.plan;
    let next: cairn_contracts::ChatMessage = serde_json::from_value(values)?;

    // The fallback for older messages follows the original button label.
    // Preserve that decision if an edit crosses the label boundary.
    let was_implementation = implementation_prompt(&current.text);
    if was_implementation != implementation_prompt(&next.text) {
        let key = format!("message-approval:{}", current.id);
        if db.kv(&key)?.is_none() {
            db.set(&key, &Value::Bool(was_implementation), None)?;
        }
    }

    current.text = next.text;
    current.provider = next.provider;
    current.model = next.model;
    current.reasoning = next.reasoning;
    current.mode = next.mode;
    current.attachments = next.attachments;
    if !kept_speed {
        current.speed = next.speed;
    }
    if !kept_plan {
        current.plan = next.plan;
    }
    if kept_speed && message_provider(db, &chat, &current)? != Provider::Codex.as_str() {
        current.speed.clear();
    }
    if goals::edit(db, chat_id, &current)? {
        // As when it was sent, the goal starts with its own turn.
        current.mode = MessageMode::Queue;
    }
    // Steering joins the running turn with the message as edited, including a kept speed.
    validate_steer(db, &chat, &current)?;
    validate_speed(db, &chat, &current)?;
    if current.plan && !was_plan {
        crate::chat_plan_settings::require_enabled(db)?;
    }
    require_plan_support(db, &chat, &current)?;
    // Steering joins the running turn: like a new message, it replaces the scheduled wait.
    if steering_requested(db, &current)?
        && chat.wakeup.is_some()
        && let Some(run) = db.run(&chat.id)?
        && can_join_current_turn(db, &run)?
        && !RunCheckpoint::expired_hold_owns_wait_in(db, &chat.id, now())?
    {
        continuation::supersede_wakeup(db, chat_id)?;
    }
    let saved = db.save_message(&current)?;
    // An edit counts as an entry of whoever edits.
    crate::admission_priority::forget_plugin_person(db, &saved.id)?;
    finish_message_write(db, chat_id, saved, origin)
}

mod service;
mod turns;

use turns::*;
pub(crate) use turns::{
    resume_native_queue, returned_key, select_agent, settle_turn, skips_replay, turn_held,
    turn_returned,
};

pub(crate) fn create_as(
    db: &Db<'_>,
    input: Value,
    origin: &crate::native::policy::Origin,
) -> Result<Value> {
    create_as_writer(
        db,
        input,
        origin,
        &crate::conversation_writers::EntryWriter::of(origin),
    )
}

/// Native authority and the writer of the entry are distinct: a rule carries its
/// saved native grant, but never becomes the person who saved it.
pub(crate) fn create_as_writer(
    db: &Db<'_>,
    input: Value,
    origin: &crate::native::policy::Origin,
    writer: &crate::conversation_writers::EntryWriter,
) -> Result<Value> {
    let input: cairn_contracts::CreateChatInput =
        serde_json::from_value(input).map_err(|e| Error::bad(e.to_string()))?;
    let agent = required(
        db.agent_snapshot(&input.agent_id.to_string())?,
        "Agent not found",
    )?;
    crate::native::policy::authorize_origin(db, &agent, origin)?;
    let created_at = now();
    let mut chat = json!({
        "id": id(),
        "title": "New chat",
        "agentId": input.agent_id,
        "projectId": input.project_id,
        "paused": false,
        "createdAt": created_at,
        "updatedAt": created_at,
        "lastActivityAt": created_at,
    });
    crate::native::policy::authorize_chat(db, &mut chat, origin)?;
    chat_projects(&agent, &chat, &db.projects()?)?;
    let chat: Conversation = serde_json::from_value(chat)?;
    let saved = db.save_conversation(&chat)?;
    crate::conversation_writers::record_creation(db, &saved, writer)?;
    Ok(serde_json::to_value(saved)?)
}

pub(crate) fn send_as_in(
    db: &Db<'_>,
    chat: &str,
    input: Value,
    origin: &crate::native::policy::Origin,
) -> Result<Value> {
    send(db, chat, parse_message(input)?, None, origin)
}

pub(crate) fn held_answers_key(id: &str) -> String {
    format!("stopped-answers:{id}")
}

/// Explicit Stop holds answers already in the queue. A new answer can still
/// start a turn during an ordinary pause.
pub(crate) fn hold_queued_answers(db: &Db<'_>, id: &str) -> Result<()> {
    let answers: Vec<_> = db
        .conversation_messages(id)?
        .into_iter()
        .filter(|message| {
            message.question_id.is_some()
                && matches!(
                    message.status,
                    MessageStatus::Queued | MessageStatus::Sending
                )
        })
        .map(|message| message.id.clone())
        .collect();
    if !answers.is_empty() {
        db.set(&held_answers_key(id), &json!(answers), None)?;
    }
    Ok(())
}

fn held_answers(db: &Db<'_>, id: &str, paused: bool) -> Result<HashSet<String>> {
    if paused && let Some(entries) = db.kv(&held_answers_key(id))? {
        return Ok(serde_json::from_value(entries)?);
    }
    Ok(HashSet::new())
}

/// A fresh answer may start a turn during an ordinary queue pause. The
/// scheduler holds even answers after a failed turn unless a wait preserves
/// the queue. Explicit Stop also holds the answers it found in flight.
pub(crate) fn paused_answer_runnable(db: &Db<'_>, id: &str) -> Result<bool> {
    let chat = conversation(db, id)?;
    if let Some(run) = db.run(id)?
        && !run_is_active(&run)
        && needs_attention(&chat, Some(&run))
        && !continuation::preserves_queue(db, &chat, &run)?
    {
        return Ok(false);
    }

    let held = held_answers(db, id, chat.paused)?;
    let mut statement = db.0.prepare_cached(
        "SELECT id FROM chat_messages WHERE chat_id=? AND status IN ('queued','sending') AND question_id IS NOT NULL",
    )?;
    for answer in statement.query_map([id], |row| row.get::<_, String>(0))? {
        if !held.contains(&answer?) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn pause_in(db: &Db<'_>, id: &str, paused: bool) -> Result<Value> {
    let mut chat = conversation(db, id)?;
    require_live(&chat)?;
    // Resume can arrive between the terminal update and the next tick.
    // Settle now so the tick cannot undo the accepted unpause.
    if !paused
        && let Some(run) = db.run(id)?
        && needs_attention(&chat, Some(&run))
        && resume_native_queue(db, &run)?
    {
        settle_turn(db, id, &run)?;
        // Settlement can pause the held input and advance this revision.
        chat = conversation(db, id)?;
    }
    if chat.last_activity_at.is_none() {
        chat.last_activity_at = Some(chat.updated_at);
    }
    if !paused {
        db.delete(&held_answers_key(id))?;
        crate::delegation::comparison::mark_stop(db, id, false)?;
    }
    chat.paused = paused;
    chat.updated_at = now();
    let saved = serde_json::to_value(db.save_conversation(&chat)?)?;
    // A rule that cancels pauses again after this; any other pause or resumption
    // takes the conversation back from the rule's cancellation.
    Ok(saved)
}

/// Preparation happens outside the writer. A merge may have transferred the
/// conversation since it was read; that stale attempt must simply retry next tick.
fn preparation_failed(db: &Db<'_>, prepared: &Conversation, error: Error) -> Result<()> {
    let id = &prepared.id;
    let chat = conversation(db, id)?;
    if chat.agent_id != prepared.agent_id {
        return Ok(());
    }
    let shown = if error.status < 500 {
        error.message
    } else {
        "Unable to prepare this conversation.".into()
    };
    // A pause does not hold answers: every tick tries them again. The same failure keeps its
    // time, and its notice, until someone writes again.
    if chat.paused
        && let Some(failure) = preparation_failure(db, &chat)?
        && failure.message == shown
        && db.last_pending_message_at(id)? <= Some(failure.at)
    {
        return Ok(());
    }
    db.set(
        &format!("chat-error:{id}"),
        &serde_json::to_value(PreparationFailure {
            message: shown,
            at: now(),
        })?,
        None,
    )?;
    db.wake_snoozes(id, cairn_contracts::SnoozeTrigger::Attention)?;
    pause_in(db, id, true)?;
    crate::notifications::turn_ended(db, id)
}

#[cfg(test)]
use crate::run_fixture::DbRunFixture;

#[cfg(test)]
mod tests;
