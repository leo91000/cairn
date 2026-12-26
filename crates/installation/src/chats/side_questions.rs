//! Side questions: explanations the running agent answers from its current context,
//! beside its reply. They never join the queue, steer the turn or enter the native
//! session's history. Stored as `chat-side-question:{chatId}:{id}` key-value records,
//! with a small `chat-side-question-open:{chatId}:{id}` marker while the reply may still
//! receive the question or its withdrawal, so ticks and lists never read past answers.
//!
//! The adapter of a running reply announces `chat.side.available` once its native
//! session can answer one with the engine's own side mechanism, which never runs a
//! tool: Claude Code's `side_question` control request, Codex's `thread/sample` and
//! Antigravity's tool-less copy (ADR-0093). OpenCode has none, so its adapter never
//! announces it. Adapters that do not announce it never receive side questions in their
//! inbox and cannot mistake one for steering.
use super::{chat_for_run, conversation, is_compaction, require_live};
use crate::platform::libc;
use crate::{
    config::now,
    error::{Error, Result, required},
    provider::Provider,
    run_status::RunStatus,
    service::Service,
    store::Db,
    validation::text,
};
use cairn_contracts::{
    ChatSideQuestion, SideQuestionInput, SideQuestionStatus, SideQuestionUnavailable,
};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

/// Unanswered side questions a conversation can hold at once.
const MAX_PENDING: usize = 5;
/// Open side questions one reply holds at once: waiting, or withdrawn while it runs (its
/// inbox carries each withdrawal until it ends). Keeps the inbox and reads bounded.
const MAX_OPEN: usize = 10;
/// Side questions kept per conversation; the oldest settled ones are forgotten first.
/// Conversation views carry them all, with their answers.
const MAX_KEPT: usize = 30;
/// Answers longer than this are cut, as no explanation needs more.
const MAX_ANSWER: usize = 20_000;
/// How much of a reply a question about the whole reply carries to the agent.
const MAX_ABOUT: usize = 2_000;
const MAX_ERROR: usize = 1_000;

/// Shorten only after the worker has redacted complete secrets.
fn bounded_answer(answer: &str) -> String {
    if answer.chars().count() > MAX_ANSWER {
        format!("{}…", answer.chars().take(MAX_ANSWER).collect::<String>())
    } else {
        answer.to_owned()
    }
}

fn bounded_error(error: &str) -> String {
    error.chars().take(MAX_ERROR).collect()
}

/// An adapter does not have the worker's redaction secrets. It must omit an oversized
/// field whole rather than cut through a secret before sending it to the worker.
pub(crate) fn answer_fits(answer: &str) -> bool {
    answer.chars().count() <= MAX_ANSWER
}

pub(crate) fn error_fits(error: &str) -> bool {
    error.chars().count() <= MAX_ERROR
}

/// The adapter event that settles a question with its answer.
pub(crate) fn answered_event(id: &str, answer: &str) -> Value {
    if !answer_fits(answer) {
        return failed_event(id, "The side answer exceeded the size limit.");
    }
    json!({ "type": "chat.side.answered", "sideQuestionId": id, "text": answer })
}

/// The adapter event that settles a question without an answer.
pub(crate) fn failed_event(id: &str, error: &str) -> Value {
    let error = if error_fits(error) {
        error
    } else {
        "The side question error exceeded the size limit."
    };
    json!({ "type": "chat.side.failed", "sideQuestionId": id, "error": error })
}

pub(crate) const EXPIRED: &str = "The reply stopped before this side question was answered. Ask it again while the agent works, or ask in the conversation.";

const OPEN: &str = "chat-side-question-open:";

/// A question the reply may still receive: pending, or withdrawn while it runs.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Open {
    run_id: String,
    /// The turn asked about: its run continues with other turns under the same identifier.
    #[serde(default)]
    turn: String,
    /// The start of the reply a question without a quoted passage is about.
    #[serde(default)]
    about: String,
    status: SideQuestionStatus,
}

/// The turn a run is working on.
fn turn(run: &Value) -> &str {
    text(&run["chatExecution"], "messageId")
}

/// Whether `run` is still running the turn an open question was asked during. One that
/// waits, retries later, stopped or moved on to another turn no longer answers it.
fn answers(run: Option<&Value>, open: &Open) -> bool {
    run.is_some_and(|run| {
        RunStatus::of(run) == Some(RunStatus::Running)
            && run["sideQuestionsClosed"] != true
            && text(run, "chatId") == open.run_id
            && turn(run) == open.turn
    })
}

fn side_question_prefix(chat: &str) -> String {
    format!("chat-side-question:{chat}:")
}

fn open_prefix(chat: &str) -> String {
    format!("{OPEN}{chat}:")
}

/// Key prefixes of a conversation's side-question records.
pub fn side_question_prefixes(chat: &str) -> [String; 3] {
    [
        side_question_prefix(chat),
        open_prefix(chat),
        used_prefix(chat),
    ]
}

fn used_prefix(chat: &str) -> String {
    format!("chat-side-question-used:{chat}:")
}

fn used_key(chat: &str, id: &str) -> String {
    format!("{}{id}", used_prefix(chat))
}

fn key(chat: &str, id: &str) -> String {
    format!("{}{id}", side_question_prefix(chat))
}

fn open_key(chat: &str, id: &str) -> String {
    format!("{}{id}", open_prefix(chat))
}

/// The conversation's open questions by identifier.
fn open(db: &Db<'_>, chat: &str) -> Result<Vec<(String, Open)>> {
    let prefix = open_prefix(chat);
    Ok(db
        .keys_as::<Open>(&prefix)?
        .into_iter()
        .map(|(key, open)| (key[prefix.len()..].to_owned(), open))
        .collect())
}

pub(crate) fn side_questions(db: &Db<'_>, chat: &str) -> Result<Vec<ChatSideQuestion>> {
    let mut questions = db
        .keys_as::<ChatSideQuestion>(&side_question_prefix(chat))?
        .into_iter()
        .map(|(_, question)| question)
        .collect::<Vec<_>>();
    questions.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(questions)
}

fn find(db: &Db<'_>, chat: &str, id: &str) -> Result<Option<ChatSideQuestion>> {
    db.kv_as(&key(chat, id))
}

/// Saves a question asked during `turn` of its run, and what the reply receives about it.
fn open_question(db: &Db<'_>, question: &ChatSideQuestion, turn: &str, about: &str) -> Result<()> {
    db.set_as(&key(&question.chat_id, &question.id), question, None)?;
    if !matches!(
        question.status,
        SideQuestionStatus::Pending | SideQuestionStatus::Cancelled
    ) {
        return Ok(());
    }
    let open = Open {
        run_id: question.chat_id.clone(),
        turn: turn.to_owned(),
        about: about.to_owned(),
        status: question.status,
    };
    db.set_as(&open_key(&question.chat_id, &question.id), &open, None)
}

/// Saves a question's new state. It keeps its open marker only while the reply may still
/// receive it or its withdrawal.
fn save(db: &Db<'_>, question: &ChatSideQuestion) -> Result<()> {
    db.set_as(&key(&question.chat_id, &question.id), question, None)?;
    let open_key = open_key(&question.chat_id, &question.id);
    let open = db.kv_as::<Open>(&open_key)?;
    match (question.status, open) {
        (SideQuestionStatus::Pending | SideQuestionStatus::Cancelled, Some(mut open)) => {
            open.status = question.status;
            db.set_as(&open_key, &open, None)
        }
        _ => db.delete(&open_key),
    }
}

/// The start of the agent reply `item_id`, so the agent knows which reply a question is
/// about when it quotes no passage. Native turn boundaries and the manager's attempt
/// markers both stop the lookup: recovery can replace a reply without a native turn marker.
fn reply_start(
    db: &Db<'_>,
    run_id: &str,
    item_id: &str,
    event_id: Option<i64>,
) -> Result<(String, Option<i64>)> {
    if item_id.is_empty() {
        return Ok((String::new(), None));
    }
    let mut resolved = event_id;
    if event_id.is_none() {
        let turns: i64 = db.0.query_row(
            "SELECT COUNT(DISTINCT COALESCE((SELECT MAX(t.id) FROM events t WHERE t.chat_id=e.chat_id AND (t.type IN ('turn.started','turn.completed','turn.failed') OR (t.type='status' AND json_type(t.payload,'$.attempt')='true')) AND t.id<e.id),0))
             FROM events e WHERE e.chat_id=?1 AND json_extract(e.payload,'$.item.type')='agent_message' AND json_extract(e.payload,'$.item.id')=?2",
            rusqlite::params![run_id, item_id],
            |row| row.get(0),
        )?;
        if turns == 0 {
            return Err(Error::bad("Reply not found in this conversation."));
        }
        if turns > 1 {
            return Err(Error::conflict(
                "This reply ID is ambiguous. Include replyEventId to identify the reply.",
            ));
        }
        resolved = db.0.query_row(
            "SELECT MIN(id) FROM events WHERE chat_id=?1 AND json_extract(payload,'$.item.type')='agent_message' AND json_extract(payload,'$.item.id')=?2",
            rusqlite::params![run_id, item_id],
            |row| row.get(0),
        )?;
    }
    let reply: Option<String> = if let Some(event_id) = event_id {
        db.0.prepare_cached(
            "SELECT COALESCE(json_extract(e.payload,'$.item.text'),e.text) FROM events e
             WHERE e.chat_id=?1 AND e.id>=?2
               AND e.id<COALESCE((SELECT MIN(t.id) FROM events t WHERE t.chat_id=?1 AND (t.type IN ('turn.started','turn.completed','turn.failed') OR (t.type='status' AND json_type(t.payload,'$.attempt')='true')) AND t.id>?2),9223372036854775807)
               AND json_extract(e.payload,'$.item.type')='agent_message' AND json_extract(e.payload,'$.item.id')=?3
               AND COALESCE(json_extract(e.payload,'$.item.text'),e.text)!=''
               AND EXISTS (SELECT 1 FROM events a WHERE a.chat_id=?1 AND a.id=?2 AND json_extract(a.payload,'$.item.type')='agent_message' AND json_extract(a.payload,'$.item.id')=?3)
             ORDER BY e.id DESC LIMIT 1",
        )?
        .query_row(rusqlite::params![run_id, event_id, item_id], |row| row.get(0))
        .optional()?
        .flatten()
    } else {
        db
        .0
        .prepare_cached(
            "SELECT COALESCE(json_extract(payload,'$.item.text'),text) FROM events WHERE chat_id=?1 AND json_extract(payload,'$.item.type')='agent_message' AND json_extract(payload,'$.item.id')=?2 ORDER BY id DESC LIMIT 1",
        )?
        .query_row(rusqlite::params![run_id, item_id], |row| row.get(0))
        .optional()?
        .flatten()
    };
    let reply = if event_id.is_some() {
        reply.ok_or_else(|| Error::bad("Reply event not found in this conversation."))?
    } else {
        reply.unwrap_or_default()
    };
    let reply = reply.trim();
    if reply.chars().count() <= MAX_ABOUT {
        return Ok((reply.to_owned(), resolved));
    }
    Ok((
        format!("{}…", reply.chars().take(MAX_ABOUT).collect::<String>()),
        resolved,
    ))
}

/// The first Claude Code release qualified for side questions; CI qualifies each later
/// release it ships (ADR-0093).
pub(crate) const CLAUDE_MINIMUM: [u64; 3] = [2, 1, 308];
/// The first Codex release whose `thread/sample` was qualified for side questions.
pub(crate) const CODEX_MINIMUM: [u64; 3] = [0, 172, 0];

/// Whether `release`, a plain `major.minor.patch` version, is `minimum` or later.
/// Pre-releases and builds are not qualified.
pub(crate) fn qualified(release: &str, minimum: [u64; 3]) -> bool {
    let parts = release
        .split('.')
        .map(|part| {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            part.parse::<u64>().ok()
        })
        .collect::<Option<Vec<_>>>();
    matches!(parts.as_deref(), Some(&[major, minor, patch]) if [major, minor, patch] >= minimum)
}

/// Why the chat's current reply cannot take a side question, if it cannot.
pub(crate) fn unavailable(run: Option<&Value>) -> Option<SideQuestionUnavailable> {
    // Queued and recovering runs have no adapter that announced it yet.
    let executing = |run: &&Value| RunStatus::of(run) == Some(RunStatus::Running);
    let Some(run) = run
        .filter(executing)
        .filter(|run| run["sideQuestionsClosed"] != true)
    else {
        return Some(SideQuestionUnavailable::BetweenReplies);
    };
    let provider = match Provider::of_run(run) {
        Ok(Provider::Opencode) => return Some(SideQuestionUnavailable::Opencode),
        Ok(provider) => provider,
        Err(_) => return Some(SideQuestionUnavailable::UnknownAgent),
    };
    if !run["cancelRequestedAt"].is_null() {
        return Some(SideQuestionUnavailable::Stopping);
    }
    if is_compaction(run) || run["sideQuestionsCompacting"] == true {
        return Some(SideQuestionUnavailable::Compacting);
    }
    if run["sideQuestions"] == false {
        return Some(if provider == Provider::Codex {
            SideQuestionUnavailable::CodexRelease
        } else {
            SideQuestionUnavailable::ClaudeRelease
        });
    }
    if run["sideQuestions"] != true {
        return Some(SideQuestionUnavailable::NotOffered);
    }
    None
}

/// What the API and tools say for each reason.
pub(crate) fn reason(unavailable: SideQuestionUnavailable) -> &'static str {
    match unavailable {
        SideQuestionUnavailable::BetweenReplies => {
            "Side questions are answered while the agent works on a reply. Send a message instead."
        }
        SideQuestionUnavailable::CodexRelease => {
            "This Codex release cannot answer side questions in Cairn: they need a stable release, 0.172.0 or later. Ask in the conversation instead."
        }
        SideQuestionUnavailable::Opencode => {
            "OpenCode cannot answer side questions in Cairn yet. Ask in the conversation instead."
        }
        SideQuestionUnavailable::UnknownAgent => {
            "This agent cannot answer side questions in Cairn. Ask in the conversation instead."
        }
        SideQuestionUnavailable::Stopping => {
            "The reply is stopping. Ask in the conversation once it continues."
        }
        SideQuestionUnavailable::Compacting => {
            "The conversation is compacting its context. Try again once it finishes."
        }
        SideQuestionUnavailable::ClaudeRelease => {
            "This Claude Code release cannot answer side questions in Cairn: they need a stable release, 2.1.308 or later. Ask in the conversation instead."
        }
        SideQuestionUnavailable::NotOffered => {
            "The agent has not offered side questions for this reply yet. Try again in a moment; if it never does, its runtime may need an update."
        }
    }
}

/// The question as the agent receives it, with the passage or reply it is about.
fn wire_text(question: &ChatSideQuestion, about: &str) -> String {
    let (heading, excerpt) = if !question.quote.is_empty() {
        ("About this passage of your reply:", question.quote.as_str())
    } else if !about.is_empty() {
        ("About this reply of yours:", about)
    } else {
        return question.text.clone();
    };
    let quoted = excerpt
        .lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{heading}\n{quoted}\n\n{}", question.text)
}

fn same_question(existing: &ChatSideQuestion, input: &SideQuestionInput) -> bool {
    existing.text == input.text
        && existing.quote == input.quote
        && existing.item_id == input.item_id
        && (input.reply_event_id.is_empty() || existing.reply_event_id == input.reply_event_id)
}

/// Forgets the oldest settled side questions beyond what a conversation keeps.
fn prune(db: &Db<'_>, chat_id: &str) -> Result<()> {
    let questions = side_questions(db, chat_id)?;
    let excess = questions.len().saturating_sub(MAX_KEPT);
    // A withdrawal the reply has not received yet stays until it does.
    let open = open(db, chat_id)?
        .into_iter()
        .map(|(id, _)| id)
        .collect::<HashSet<_>>();
    let settled = questions
        .iter()
        .filter(|question| !open.contains(&question.id))
        .take(excess);
    for question in settled {
        // Retain only the identity once the displayed content is pruned, so an
        // arbitrarily delayed retry cannot execute the same native request again.
        db.set(&used_key(chat_id, &question.id), &json!(true), None)?;
        db.delete(&key(chat_id, &question.id))?;
        db.delete(&open_key(chat_id, &question.id))?;
    }
    Ok(())
}

fn ask(
    db: &Db<'_>,
    chat_id: &str,
    input: SideQuestionInput,
    origin: &crate::native::policy::Origin,
) -> Result<ChatSideQuestion> {
    let chat = conversation(db, chat_id)?;
    // Check the caller and the running environment without retaining this
    // non-directing interaction as authority for future turns.
    crate::native::policy::chat_grant(db, &serde_json::to_value(&chat)?, origin)?;
    require_live(&chat)?;

    // Retried submissions are idempotent; a reused identifier with other content is not.
    if let Some(existing) = find(db, chat_id, &input.id)? {
        if !same_question(&existing, &input) {
            return Err(Error::conflict(
                "This side question identifier has already been used.",
            ));
        }
        return Ok(existing);
    }
    if db.kv(&used_key(chat_id, &input.id))?.is_some() {
        return Err(Error::conflict(
            "This side question is no longer retained; its identifier cannot be reused.",
        ));
    }

    let run = db.run(&chat.id)?;
    if let Some(unavailable) = unavailable(run.as_ref()) {
        return Err(Error::conflict(reason(unavailable)));
    }
    let Some(run) = run else {
        return Err(Error::conflict(reason(
            SideQuestionUnavailable::BetweenReplies,
        )));
    };
    // This reply's open questions; those of an earlier turn expire with its next tick.
    let open = open(db, chat_id)?
        .into_iter()
        .filter(|(_, open)| answers(Some(&run), open))
        .collect::<Vec<_>>();
    let pending = open
        .iter()
        .filter(|(_, open)| open.status == SideQuestionStatus::Pending)
        .count();
    if pending >= MAX_PENDING {
        return Err(Error::conflict(
            "Wait for an answer before asking more side questions.",
        ));
    }
    if open.len() >= MAX_OPEN {
        return Err(Error::conflict(
            "This reply already holds as many open side questions as it can, withdrawn ones included. Ask in the conversation, or again during the next reply.",
        ));
    }

    let provider = Provider::of_run(&run)
        .ok()
        .map(|provider| serde_json::from_value(Value::from(provider.as_str())))
        .transpose()?;
    let mut question = ChatSideQuestion {
        id: input.id,
        chat_id: chat_id.to_owned(),
        text: input.text,
        quote: input.quote,
        item_id: input.item_id,
        reply_event_id: input.reply_event_id,
        provider,
        status: SideQuestionStatus::Pending,
        answer: None,
        error: None,
        created_at: now(),
        settled_at: None,
    };
    let (reply, resolved_event) = reply_start(
        db,
        &question.chat_id,
        &question.item_id,
        question.reply_event_id.parse().ok(),
    )?;
    if question.reply_event_id.is_empty() {
        question.reply_event_id = resolved_event.map(|id| id.to_string()).unwrap_or_default();
    }
    let about = if question.quote.is_empty() {
        reply
    } else {
        String::new()
    };
    open_question(db, &question, turn(&run), &about)?;
    prune(db, chat_id)?;
    Ok(question)
}

fn cancel(db: &Db<'_>, chat_id: &str, id: &str) -> Result<ChatSideQuestion> {
    require_live(&conversation(db, chat_id)?)?;
    let mut question = required(find(db, chat_id, id)?, "Side question not found")?;
    match question.status {
        // Already settled without an answer: there is nothing left to withdraw.
        SideQuestionStatus::Cancelled | SideQuestionStatus::Failed => Ok(question),
        SideQuestionStatus::Pending => {
            question.status = SideQuestionStatus::Cancelled;
            question.settled_at = Some(now());
            save(db, &question)?;
            Ok(question)
        }
        _ => Err(Error::conflict("This side question already has an answer.")),
    }
}

/// Inbox entries for the running reply: side questions to answer and withdrawals of
/// questions it may still be answering. Adapters answer each identifier once.
pub(crate) fn deliveries(db: &Db<'_>, chat_id: &str, run: &Value) -> Result<Vec<Value>> {
    let announced = run["sideQuestions"] == true
        && RunStatus::of(run) == Some(RunStatus::Running)
        && matches!(
            Provider::of_run(run),
            Ok(Provider::Claude | Provider::Codex | Provider::Antigravity)
        );
    if !announced {
        return Ok(Vec::new());
    }
    let mut questions = Vec::new();
    for (id, open) in open(db, chat_id)? {
        if !answers(Some(run), &open) {
            continue;
        }
        if let Some(question) = find(db, chat_id, &id)? {
            questions.push((question, open.about));
        }
    }
    // In the order they were asked.
    questions.sort_by(|(a, _), (b, _)| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut entries = Vec::new();
    for (question, about) in questions {
        match question.status {
            SideQuestionStatus::Pending if run["sideQuestionsCompacting"] != true => {
                entries.push(json!({
                    "id": format!("side-question:{}", question.id),
                    "sideQuestion": {
                        "id": question.id,
                        "text": wire_text(&question, &about),
                    },
                }));
            }
            SideQuestionStatus::Cancelled => entries.push(json!({
                "id": format!("withdraw-side-question:{}", question.id),
                "sideQuestionId": question.id,
                "sideQuestionCancelled": true,
            })),
            _ => {}
        }
    }
    Ok(entries)
}

/// Records the agent's answer, or why it could not answer. Settled questions keep
/// their first outcome: a withdrawal or a repeated answer after restart changes nothing.
fn settle(
    db: &Db<'_>,
    run_id: &str,
    id: &str,
    outcome: std::result::Result<&str, &str>,
) -> Result<()> {
    let Some(chat) = chat_for_run(db, run_id)? else {
        return Ok(());
    };
    let Some(mut question) = find(db, text(&chat, "id"), id)? else {
        return Ok(());
    };
    if question.status != SideQuestionStatus::Pending || question.chat_id != run_id {
        return Ok(());
    }
    // Only the turn it was asked during answers it; it expires otherwise.
    let open = db.kv_as::<Open>(&open_key(&question.chat_id, id))?;
    let run = db.run(run_id)?;
    if !open.is_some_and(|open| answers(run.as_ref(), &open)) {
        return Ok(());
    }
    match outcome {
        Ok(answer) => {
            question.status = SideQuestionStatus::Answered;
            question.answer = Some(bounded_answer(answer));
        }
        Err(error) => {
            question.status = SideQuestionStatus::Failed;
            question.error = Some(bounded_error(error));
        }
    }
    question.settled_at = Some(now());
    save(db, &question)
}

/// Conversations with a side question their reply may still receive.
pub(crate) fn open_chats(db: &Db<'_>) -> Result<HashSet<String>> {
    Ok(db
        .keys_as::<Open>(OPEN)?
        .into_iter()
        .filter_map(|(key, _)| Some(key[OPEN.len()..].split_once(':')?.0.to_owned()))
        .collect())
}

/// Whether some open side question's turn is not running any more.
pub(crate) fn expiring(db: &Db<'_>, chat_id: &str) -> Result<bool> {
    let chat = conversation(db, chat_id)?;
    let run = db.run(&chat.id)?;
    Ok(open(db, chat_id)?
        .iter()
        .any(|(_, open)| !answers(run.as_ref(), open)))
}

/// Side questions the chat's reply can no longer answer or withdraw: the turn they were
/// asked during is not running any more.
pub(crate) fn expire(db: &Db<'_>, chat_id: &str) -> Result<()> {
    let chat = conversation(db, chat_id)?;
    let run = db.run(&chat.id)?;
    for (id, open) in open(db, chat_id)? {
        if answers(run.as_ref(), &open) {
            continue;
        }
        expire_question(db, chat_id, &id)?;
    }
    Ok(())
}

fn expire_question(db: &Db<'_>, chat_id: &str, id: &str) -> Result<()> {
    let question = find(db, chat_id, id)?;
    let Some(mut question) =
        question.filter(|question| question.status == SideQuestionStatus::Pending)
    else {
        return db.delete(&open_key(chat_id, id));
    };
    question.status = SideQuestionStatus::Failed;
    question.error = Some(EXPIRED.into());
    question.settled_at = Some(now());
    save(db, &question)
}

fn expire_attempt(db: &Db<'_>, chat_id: &str, run_id: &str) -> Result<()> {
    for (question_id, marker) in open(db, chat_id)? {
        if marker.run_id == run_id {
            expire_question(db, chat_id, &question_id)?;
        }
    }
    Ok(())
}

/// What the conversation view shows about side questions.
pub(crate) fn view(
    db: &Db<'_>,
    chat: &mut cairn_contracts::Chat,
    run: Option<&Value>,
) -> Result<()> {
    chat.pending_side_questions = open(db, &chat.id)?
        .iter()
        .filter(|(_, open)| open.status == SideQuestionStatus::Pending)
        .count() as u32;
    let unavailable = unavailable(run);
    chat.can_ask_side_question = unavailable.is_none();
    chat.side_question_reason = unavailable.map(|unavailable| reason(unavailable).to_owned());
    chat.side_question_unavailable = unavailable;
    Ok(())
}

/// Serialises inbox writes with the attempts that withdraw an announcement, so a write
/// decided before an attempt never restores side questions it removed.
static INBOX: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn is_side(entry: &Value) -> bool {
    entry["sideQuestion"].is_object() || entry["sideQuestionCancelled"] == true
}

/// Removes side questions from a run's inbox.
pub(crate) async fn forget_deliveries(run_directory: &std::path::Path) -> Result<()> {
    let directory = run_directory.join("chat-input");
    // An inbox beyond the transport limit is unreadable, by adapters too.
    let Ok(Some(bytes)) =
        crate::chat_inbox::messages(&directory, crate::chat_inbox::TRANSPORT_LIMIT).await
    else {
        return Ok(());
    };
    let inbox = directory.join("messages.json");
    let Ok(Value::Array(entries)) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(());
    };
    let kept = entries
        .iter()
        .filter(|entry| !is_side(entry))
        .collect::<Vec<_>>();
    if kept.len() == entries.len() {
        return Ok(());
    }
    crate::chat_inbox::publish(run_directory, &inbox, serde_json::to_vec(&kept)?).await
}

/// End an attempt's side-question capability and fail its pending questions before a
/// replacement attempt can announce support, even if the run and turn are unchanged.
pub(crate) async fn withdraw_announcement(
    store: &crate::store::Store,
    run_id: &str,
    run_directory: &std::path::Path,
) -> Result<()> {
    retire_announcement(store, run_id, run_directory, false).await
}

/// Retire the current native consumer, or reset it before the next attempt starts.
async fn retire_announcement(
    store: &crate::store::Store,
    run_id: &str,
    run_directory: &std::path::Path,
    closed: bool,
) -> Result<()> {
    let _inbox = INBOX.lock().await;
    let id = run_id.to_owned();
    store
        .transaction(move |db| {
            db.update_run_boundary(
                &id,
                &json!({
                    "sideQuestions": null,
                    "sideQuestionsCompacting": null,
                    "sideQuestionsClosed": if closed { json!(true) } else { Value::Null },
                }),
            )?;
            if let Some(chat) = chat_for_run(db, &id)? {
                expire_attempt(db, text(&chat, "id"), &id)?;
            }
            Ok(())
        })
        .await?;
    forget_deliveries(run_directory).await
}

/// Only reuse the canonical file in a private inbox. Any uncertainty takes
/// the normal claim and atomic replacement path, including a missing file.
pub(super) async fn inbox_already_empty(directory: &std::path::Path) -> Result<bool> {
    let directory = directory.to_owned();
    tokio::task::spawn_blocking(move || empty_inbox(&directory).unwrap_or(false))
        .await
        .map_err(Error::internal)
}

/// The optimization relies on Unix ownership. The normal path is always valid.
#[cfg(windows)]
#[expect(clippy::unnecessary_wraps, reason = "Linux reads the directory")]
fn empty_inbox(_directory: &std::path::Path) -> std::io::Result<bool> {
    Ok(false)
}

#[cfg(unix)]
fn empty_inbox(directory: &std::path::Path) -> std::io::Result<bool> {
    use crate::platform::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::io::Read;

    let owner = unsafe { libc::geteuid() };
    let parent = std::fs::symlink_metadata(directory)?;
    if !parent.is_dir() || parent.uid() != owner || parent.mode() & 0o7777 != 0o700 {
        return Ok(false);
    }

    let path = directory.join("messages.json");
    let entry = std::fs::symlink_metadata(&path)?;
    if !entry.is_file() || entry.len() != 2 {
        return Ok(false);
    }

    let mut file = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(&path)?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.uid() != owner
        || meta.mode() & 0o7777 != 0o600
        || meta.len() != 2
    {
        return Ok(false);
    }

    let mut bytes = [0; 2];
    file.read_exact(&mut bytes)?;
    Ok(bytes == *b"[]")
}

pub(super) struct SteeringClaim {
    pub run: Value,
    pub chat_id: String,
    pub candidates: Vec<Value>,
}

/// Writes the run's inbox, with side questions only while its announcement stands and it
/// still runs `side_turn`, the turn they were chosen for.
pub(super) async fn publish_inbox(
    store: &crate::store::Store,
    run_id: &str,
    side_turn: &str,
    directory: &std::path::Path,
    mut entries: Vec<Value>,
    claim: Option<SteeringClaim>,
) -> Result<()> {
    // Without side questions, nothing can be restored: no lock or run read.
    let _inbox = if entries.iter().any(is_side) {
        let inbox = INBOX.lock().await;
        let id = run_id.to_owned();
        let expected_turn = side_turn.to_owned();
        let current = store
            .read(move |db| {
                let Some(run) = db.run(&id)? else {
                    return Ok(Vec::new());
                };
                if run["sideQuestions"] != true || turn(&run) != expected_turn {
                    return Ok(Vec::new());
                }
                let Some(chat) = chat_for_run(db, &id)? else {
                    return Ok(Vec::new());
                };
                deliveries(db, text(&chat, "id"), &run)
            })
            .await?;
        // A replacement adapter may have announced on the same turn after retiring
        // the old attempt. Never restore entries selected before that retirement.
        entries.retain(|entry| !is_side(entry) || current.contains(entry));
        Some(inbox)
    } else {
        None
    };
    crate::skills::private_dir(directory).await?;
    let target = directory.join("messages.json");
    let bytes = serde_json::to_vec(&entries)?;
    let staging = directory
        .parent()
        .ok_or_else(|| Error::bad("The steering inbox needs a run directory."))?;
    let Some(claim) = claim else {
        return crate::chat_inbox::publish(staging, &target, bytes).await;
    };

    let revision = crate::chat_inbox::staged_revision(&target, &bytes);
    let staged = crate::chat_inbox::stage(staging, bytes).await?;

    // The writer serializes the durable claim, rename and any compensation with
    // Stop settlement. A failed rename means these newly claimed messages could
    // not have reached the inbox. Previously claimed messages remain uncertain.
    store
        .write(move |db| {
            let tx = db.0.unchecked_transaction()?;
            let data = Db(&tx);
            let Some(current) = super::steering_run(&data, &claim.run)? else {
                return Ok(());
            };
            let Some(claimed) =
                super::claim_steering(&data, &claim.chat_id, &current, &claim.candidates)?
            else {
                return Ok(());
            };
            tx.commit()?;
            if let Err(error) = staged.persist(&target) {
                let tx = db.0.unchecked_transaction()?;
                let data = Db(&tx);
                for id in claimed {
                    let mut message =
                        super::find_message(&data, &claim.chat_id, &id)?.ok_or_else(|| {
                            Error::conflict("A claimed steering message disappeared.")
                        })?;
                    message.status = cairn_contracts::MessageStatus::Queued;
                    data.save_message(&message)?;
                }
                tx.commit()?;
                return Err(Error::io_at("publish steering inbox", &target)(error.error));
            }
            crate::chat_inbox::published(&target, revision.as_deref());
            Ok(())
        })
        .await
}

impl Service {
    /// Native completion closes admission before context reporting or process cleanup.
    /// A later announcement cannot reopen it; only a fresh turn/attempt resets closure.
    pub(crate) async fn side_questions_closed(&self, run_id: &str) -> Result<()> {
        let directory = self.config.data_dir.join("runs").join(run_id);
        retire_announcement(&self.store, run_id, &directory, true).await
    }

    pub(crate) async fn side_question_ask_live(
        &self,
        chat_id: &str,
        mut input: SideQuestionInput,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        authorize.recheck().await?;
        let origin = crate::native::policy::origin();
        if origin.known() {
            crate::native::policy::refresh_chat(self, chat_id).await?;
        }
        input.validate().map_err(Error::bad)?;
        let chat_id = chat_id.to_owned();
        authorize.recheck().await?;
        let question = self
            .store
            .transaction(move |db| {
                authorize.authorize(db)?;
                ask(db, &chat_id, input, &origin)
            })
            .await?;
        self.worker.notify();
        Ok(serde_json::to_value(question)?)
    }

    pub(crate) async fn side_question_cancel_live(
        &self,
        chat_id: &str,
        id: &str,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        authorize.recheck().await?;
        let origin = crate::native::policy::origin();
        if origin.known() {
            crate::native::policy::refresh_chat(self, chat_id).await?;
        }
        let (chat_id, id) = (chat_id.to_owned(), id.to_owned());
        authorize.recheck().await?;
        let question = self
            .store
            .transaction(move |db| {
                authorize.authorize(db)?;
                let chat = conversation(db, &chat_id)?;
                crate::native::policy::chat_grant(db, &serde_json::to_value(&chat)?, &origin)?;
                cancel(db, &chat_id, &id)
            })
            .await?;
        self.worker.notify();
        Ok(serde_json::to_value(question)?)
    }

    /// Records whether the run's current attempt answers side questions: its adapter says
    /// so once its native session started.
    pub async fn side_questions_available(&self, run_id: &str, available: bool) -> Result<()> {
        self.store
            .update_run_boundary(
                run_id,
                json!({ "sideQuestions": available, "sideQuestionsCompacting": false }),
            )
            .await?;
        Ok(())
    }

    /// Native automatic compaction temporarily stops new side requests without
    /// withdrawing the release qualification or blocking an existing request's cancellation.
    pub async fn side_questions_compacting(&self, run_id: &str, compacting: bool) -> Result<()> {
        self.store
            .update_run_boundary(run_id, json!({ "sideQuestionsCompacting": compacting }))
            .await?;
        Ok(())
    }

    pub async fn side_question_settle(&self, run_id: &str, event: &Value) -> Result<()> {
        let id = text(event, "sideQuestionId");
        if crate::validation::uuid(id).is_err() {
            return Ok(());
        }
        let (run_id, id) = (run_id.to_owned(), id.to_owned());
        let answered = event["type"] == "chat.side.answered";
        let body = if answered {
            text(event, "text").to_owned()
        } else {
            text(event, "error").to_owned()
        };
        self.store
            .transaction(move |db| {
                let outcome = if answered && !body.trim().is_empty() {
                    Ok(body.as_str())
                } else if answered {
                    Err("The agent returned an empty answer.")
                } else if body.is_empty() {
                    Err("The agent could not answer this side question.")
                } else {
                    Err(body.as_str())
                };
                settle(db, &run_id, &id, outcome)
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_fixture::DbRunFixture;

    fn question(quote: &str) -> ChatSideQuestion {
        ChatSideQuestion {
            id: "a".into(),
            chat_id: "c".into(),
            text: "Why this order?".into(),
            quote: quote.into(),
            item_id: String::new(),
            reply_event_id: String::new(),
            provider: None,
            status: SideQuestionStatus::Pending,
            answer: None,
            error: None,
            created_at: 0,
            settled_at: None,
        }
    }

    #[test]
    fn quotes_each_line_of_the_passage_before_the_question() {
        assert_eq!(wire_text(&question(""), ""), "Why this order?");
        assert_eq!(
            wire_text(&question("first\nsecond"), "the whole reply"),
            "About this passage of your reply:\n> first\n> second\n\nWhy this order?"
        );
        // Without a passage, the agent still learns which reply the question is about.
        assert_eq!(
            wire_text(&question(""), "I traced it.\nThen I fixed it."),
            "About this reply of yours:\n> I traced it.\n> Then I fixed it.\n\nWhy this order?"
        );
    }

    #[tokio::test]
    async fn reply_event_distinguishes_reused_native_item_ids() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store.transaction(|db| {
            db.add_run_fixture(&json!({ "id": "r", "taskId": "r", "createdAt": 0, "status": "running" }))?;
            for (id, text) in [(11, "First draft"), (12, "First reply"), (14, "Later reply")] {
                db.0.execute(
                    "INSERT INTO events(id,chat_id,created_at,type,text,payload) VALUES(?1,'r',0,'item.completed','',?2)",
                    rusqlite::params![id, json!({ "item": { "type": "agent_message", "id": "reused", "text": text } }).to_string()],
                )?;
            }
            db.0.execute("INSERT INTO events(id,chat_id,created_at,type,text) VALUES(13,'r',0,'turn.completed','')", [])?;
            assert_eq!(reply_start(db, "r", "reused", Some(11))?, ("First reply".to_owned(), Some(11)));
            assert_eq!(reply_start(db, "r", "reused", Some(14))?, ("Later reply".to_owned(), Some(14)));
            assert!(reply_start(db, "r", "another", Some(11)).is_err());
            assert!(reply_start(db, "r", "reused", None).is_err());
            // A fresh history page keeps the first snapshot's identity even though
            // it only returns the latest text snapshot for each turn.
            let (history, _) = db.events_before("r", i64::MAX)?;
            let first = history.iter().find(|event| event.id == 12).unwrap();
            let later = history.iter().find(|event| event.id == 14).unwrap();
            assert_eq!(first.display_id, Some(11));
            assert_eq!(later.display_id, None);
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn reply_lookup_stays_with_its_timeline_attempt_without_native_turn_markers() {
        use cairn_contracts::EventKind;

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.add_run_fixture(&json!({
                    "id": "r",
                    "taskId": "r",
                    "createdAt": 0,
                    "status": "running",
                }))
            })
            .await
            .unwrap();
        let reply = |text| {
            json!({
                "item": {
                    "id": "reused",
                    "type": "agent_message",
                    "text": text,
                },
            })
        };
        for (kind, payload) in [
            (EventKind::Status, json!({ "attempt": true })),
            (EventKind::ItemUpdated, reply("First draft")),
            (EventKind::ItemCompleted, reply("First reply")),
            (EventKind::Status, json!({ "attempt": true })),
            (EventKind::ItemUpdated, reply("Later reply")),
        ] {
            store.event("r", &kind, "", Some(payload)).await.unwrap();
        }
        store
            .read(|db| {
                let (first, last): (i64, i64) = db.0.query_row(
                    "SELECT MIN(id),MAX(id) FROM events WHERE chat_id='r' AND json_extract(payload,'$.item.id')='reused'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                let cards: i64 = db.0.query_row(
                    "SELECT COUNT(*) FROM timeline_entries WHERE chat_id='r' AND kind='agentMessage'",
                    [],
                    |row| row.get(0),
                )?;
                assert_eq!(cards, 2, "The production timeline keeps these attempts distinct.");
                assert_eq!(
                    reply_start(db, "r", "reused", Some(first))?,
                    ("First reply".to_owned(), Some(first)),
                );
                assert_eq!(
                    reply_start(db, "r", "reused", Some(last))?,
                    ("Later reply".to_owned(), Some(last)),
                );
                assert!(
                    reply_start(db, "r", "reused", None).is_err(),
                    "An event-less reused identity is ambiguous across attempts.",
                );
                let (history, _) = db.events_before("r", i64::MAX)?;
                let earlier = history.iter().find(|event| event.display_id == Some(first));
                assert!(
                    earlier.is_some(),
                    "History must retain the first attempt's final snapshot and anchor.",
                );
                assert!(history.iter().any(|event| event.id == last));
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn only_a_running_announced_reply_takes_side_questions() {
        let running = |provider: &str, announced: bool| {
            json!({
                "status": "running",
                "sideQuestions": announced,
                "snapshot": { "agent": { "provider": provider } },
            })
        };
        assert!(unavailable(None).is_some());
        assert!(unavailable(Some(&json!({ "status": "succeeded" }))).is_some());
        assert!(unavailable(Some(&running("claude", false))).is_some());
        // OpenCode has no tool-less side mechanism: never offered, even if announced.
        assert!(unavailable(Some(&running("opencode", true))).is_some());
        assert!(unavailable(Some(&running("claude", true))).is_none());
        assert!(unavailable(Some(&running("codex", true))).is_none());
        assert!(unavailable(Some(&running("antigravity", true))).is_none());
        // A release the adapter declined is named by its engine.
        assert_eq!(
            unavailable(Some(&running("codex", false))),
            Some(SideQuestionUnavailable::CodexRelease)
        );
        assert_eq!(
            unavailable(Some(&running("claude", false))),
            Some(SideQuestionUnavailable::ClaudeRelease)
        );
        // A run whose engine cannot be read is refused without naming another engine.
        let unknown = unavailable(Some(&running("", true))).unwrap();
        assert_eq!(unknown, SideQuestionUnavailable::UnknownAgent);
        assert!(reason(unknown).starts_with("This agent"));
    }

    #[test]
    fn a_release_qualifies_from_its_engine_minimum_onwards() {
        for release in ["2.1.308", "2.1.311", "2.2.0", "3.0.0", "2.1.1000"] {
            assert!(qualified(release, CLAUDE_MINIMUM), "{release}");
        }
        for release in [
            "",
            "2.1.307",
            "2.0.999",
            "1.9.400",
            "2.1",
            "2.1.308.1",
            "2.1.308-rc.1",
            "2.1.308+build",
            "v2.1.308",
            "2.1.x",
            "2..308",
            " 2.1.308",
        ] {
            assert!(!qualified(release, CLAUDE_MINIMUM), "{release}");
        }
        assert!(qualified("0.172.0", CODEX_MINIMUM));
        assert!(qualified("0.180.2", CODEX_MINIMUM));
        assert!(!qualified("0.171.9", CODEX_MINIMUM));
        // The reasons name the minimum releases they enforce.
        let minimum =
            |release: [u64; 3]| format!("{}.{}.{} or later", release[0], release[1], release[2]);
        assert!(reason(SideQuestionUnavailable::ClaudeRelease).contains(&minimum(CLAUDE_MINIMUM)));
        assert!(reason(SideQuestionUnavailable::CodexRelease).contains(&minimum(CODEX_MINIMUM)));
    }

    #[tokio::test]
    async fn only_open_questions_keep_a_marker_until_their_reply_stops() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        crate::chats::list_measurements::seed_chats(&store).await;
        let chat = crate::chats::list_measurements::chat_id(0);
        let other = crate::chats::list_measurements::chat_id(1);
        let (opened, kept, expired, after) = store
            .transaction(move |db| {
                let ask = |id: &str, chat: &str, status| {
                    let mut question = question("");
                    question.id = id.into();
                    question.chat_id = chat.into();
                    question.status = status;
                    open_question(db, &question, "", "")
                };
                ask("pending", &chat, SideQuestionStatus::Pending)?;
                ask("withdrawn", &chat, SideQuestionStatus::Cancelled)?;
                ask("answered", &chat, SideQuestionStatus::Answered)?;
                ask("elsewhere", &other, SideQuestionStatus::Answered)?;
                let opened = open_chats(db)?;
                let kept = open(db, &chat)?
                    .into_iter()
                    .map(|(id, _)| id)
                    .collect::<Vec<_>>();

                // The chat has no running reply: nothing can receive them any more.
                expire(db, &chat)?;
                let expired = find(db, &chat, "pending")?.unwrap();
                Ok((
                    opened,
                    kept,
                    expired,
                    (open_chats(db)?, side_questions(db, &chat)?.len()),
                ))
            })
            .await
            .unwrap();
        assert_eq!(
            opened,
            HashSet::from([crate::chats::list_measurements::chat_id(0)])
        );
        assert_eq!(kept, ["pending", "withdrawn"]);
        assert_eq!(expired.status, SideQuestionStatus::Failed);
        assert_eq!(expired.error.as_deref(), Some(EXPIRED));
        assert_eq!(after, (HashSet::new(), 3));
    }

    #[tokio::test]
    async fn compaction_defers_pending_deliveries_but_not_withdrawals() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                for (id, status) in [
                    ("pending", SideQuestionStatus::Pending),
                    ("withdrawn", SideQuestionStatus::Cancelled),
                ] {
                    let mut entry = question("");
                    entry.id = id.into();
                    entry.status = status;
                    open_question(db, &entry, "turn", "")?;
                }
                let mut run = json!({
                    "chatId": "c",
                    "status": "running",
                    "chatExecution": { "messageId": "turn" },
                    "snapshot": { "agent": { "provider": "claude" } },
                    "sideQuestions": true,
                    "sideQuestionsCompacting": true,
                });
                let held = deliveries(db, "c", &run)?;
                assert_eq!(held.len(), 1);
                assert_eq!(held[0]["sideQuestionCancelled"], true);
                assert_eq!(held[0]["sideQuestionId"], "withdrawn");
                run["sideQuestionsCompacting"] = json!(false);
                assert_eq!(deliveries(db, "c", &run)?.len(), 2);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn only_engines_that_announced_side_questions_receive_them() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                open_question(db, &question(""), "turn", "")?;
                let run = |provider: &str, announced: bool| {
                    json!({
                        "chatId": "c",
                        "status": "running",
                        "chatExecution": { "messageId": "turn" },
                        "snapshot": { "agent": { "provider": provider } },
                        "sideQuestions": announced,
                    })
                };
                for provider in ["claude", "codex", "antigravity"] {
                    let delivered = deliveries(db, "c", &run(provider, true))?;
                    assert_eq!(delivered.len(), 1, "{provider}");
                    assert_eq!(delivered[0]["sideQuestion"]["id"], "a", "{provider}");
                    assert!(deliveries(db, "c", &run(provider, false))?.is_empty());
                }
                // OpenCode has no side mechanism, whatever its adapter says.
                assert!(deliveries(db, "c", &run("opencode", true))?.is_empty());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn ending_an_attempt_fails_its_questions_before_the_same_turn_resumes() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        let chat = crate::chats::list_measurements::chat_id(0);
        let chat_for_assertions = chat.clone();
        let chat_for_tx = chat.clone();
        store
            .transaction(move |db| {
                let conversation: crate::chats::Conversation = serde_json::from_value(json!({
                    "id": chat_for_tx, "slug": "test-chat", "title": "Test", "agentId": "agent",
                    "createdAt": 0, "updatedAt": 0,
                }))?;
                db.save_conversation(&conversation)?;
                db.add_run_fixture(
                    &json!({
                        "chatId": chat_for_tx, "createdAt": 0, "status": "running",
                        "snapshot": { "agent": { "provider": "claude" } },
                        "chatExecution": { "messageId": "same-turn" }, "sideQuestions": true, "sideQuestionsCompacting": false,
                    }),
                )?;
                for (id, status) in [
                    ("pending", SideQuestionStatus::Pending),
                    ("withdrawn", SideQuestionStatus::Cancelled),
                    ("answered", SideQuestionStatus::Answered),
                ] {
                    let mut entry = question("");
                    entry.id = id.into();
                    entry.chat_id = chat_for_tx.clone();
                    entry.status = status;
                    open_question(db, &entry, "same-turn", "")?;
                }
                Ok(())
            })
            .await
            .unwrap();
        let inbox = root.path().join("chat-input");
        std::fs::create_dir(&inbox).unwrap();
        let selected_chat = chat_for_assertions.clone();
        let old_delivery = store
            .read(move |db| deliveries(db, &selected_chat, &db.run(&selected_chat)?.unwrap()))
            .await
            .unwrap()
            .into_iter()
            .find(|entry| entry["sideQuestion"]["id"] == "pending")
            .unwrap();
        std::fs::write(
            inbox.join("messages.json"),
            json!([
                old_delivery,
                { "id": "steer", "text": "continue" },
            ])
            .to_string(),
        )
        .unwrap();
        // The inbox entry predates compaction, which must also be cleared when
        // a replacement attempt withdraws the old execution's announcement.
        store
            .update_run_boundary(&chat, json!({ "sideQuestionsCompacting": true }))
            .await
            .unwrap();
        withdraw_announcement(&store, &chat, root.path())
            .await
            .unwrap();
        let run = store.run(&chat).await.unwrap();
        assert!(run["sideQuestions"].is_null());
        assert!(run["sideQuestionsCompacting"].is_null());
        assert!(unavailable(Some(&run)).is_some());
        let cleaned: Value =
            serde_json::from_slice(&std::fs::read(inbox.join("messages.json")).unwrap()).unwrap();
        assert_eq!(cleaned, json!([{ "id": "steer", "text": "continue" }]));
        // A later adapter can announce again on the same run and turn, but cannot
        // receive or settle a question belonging to the exhausted attempt.
        store
            .update_run_boundary(&chat, json!({ "sideQuestions": true }))
            .await
            .unwrap();
        publish_inbox(
            &store,
            &chat,
            "same-turn",
            &inbox,
            vec![old_delivery, json!({ "id": "steer", "text": "continue" })],
            None,
        )
        .await
        .unwrap();
        let inbox_after: Value =
            serde_json::from_slice(&std::fs::read(inbox.join("messages.json")).unwrap()).unwrap();
        assert_eq!(inbox_after, json!([{ "id": "steer", "text": "continue" }]));
        store
            .read(move |db| {
                let failed = find(db, &chat_for_assertions, "pending")?.unwrap();
                assert_eq!(failed.status, SideQuestionStatus::Failed);
                assert_eq!(failed.error.as_deref(), Some(EXPIRED));
                assert_eq!(
                    find(db, &chat_for_assertions, "withdrawn")?.unwrap().status,
                    SideQuestionStatus::Cancelled
                );
                assert_eq!(
                    find(db, &chat_for_assertions, "answered")?.unwrap().status,
                    SideQuestionStatus::Answered
                );
                assert!(open(db, &chat_for_assertions)?.is_empty());
                assert!(
                    deliveries(
                        db,
                        &chat_for_assertions,
                        &db.run(&chat_for_assertions)?.unwrap()
                    )?
                    .is_empty()
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_new_execution_reads_no_side_question_left_in_the_inbox() {
        let root = tempfile::tempdir().unwrap();
        let inbox = root.path().join("chat-input");
        std::fs::create_dir(&inbox).unwrap();
        let entries = json!([
            { "id": "message-1", "text": "Steer" },
            { "id": "side-question:a", "sideQuestion": { "id": "a", "text": "Why?" } },
            { "id": "withdraw-side-question:b", "sideQuestionId": "b", "sideQuestionCancelled": true },
        ]);
        std::fs::write(inbox.join("messages.json"), entries.to_string()).unwrap();
        forget_deliveries(root.path()).await.unwrap();
        let kept: Value =
            serde_json::from_slice(&std::fs::read(inbox.join("messages.json")).unwrap()).unwrap();
        assert_eq!(kept, json!([{ "id": "message-1", "text": "Steer" }]));
        // A run without an inbox yet has nothing to forget.
        forget_deliveries(&root.path().join("missing"))
            .await
            .unwrap();
    }

    #[test]
    fn an_open_question_belongs_to_the_turn_it_was_asked_during() {
        let open = Open {
            run_id: "run".into(),
            turn: "message-1".into(),
            about: String::new(),
            status: SideQuestionStatus::Pending,
        };
        let run = |status: &str, turn: &str| json!({ "chatId": "run", "status": status, "chatExecution": { "messageId": turn } });
        assert!(answers(Some(&run("running", "message-1")), &open));
        // Retrying later, waiting, finishing or another turn does not.
        assert!(!answers(Some(&run("queued", "message-1")), &open));
        assert!(!answers(Some(&run("waiting", "message-1")), &open));
        assert!(!answers(Some(&run("succeeded", "message-1")), &open));
        assert!(!answers(Some(&run("running", "message-2")), &open));
        assert!(!answers(None, &open));
    }

    /// Local side-question record measurement against the conversation list
    /// without them (`list_measurements` runs unchanged on the reference commit).
    #[tokio::test]
    #[ignore = "explicit local side-question storage measurement"]
    async fn side_question_storage_measurements() {
        use crate::chats::list_measurements::{CHATS, chat_id, cpu_ms, distribution, measure_list};
        use crate::store::Store;
        use std::time::Instant;

        const PER_CHAT: usize = 5;
        let typical = |chat: usize, index: usize| ChatSideQuestion {
            id: format!("00000000-0000-4000-9000-{:06}{index:06}", chat),
            chat_id: chat_id(chat),
            text: "Why does the migration have to run before the new handler?".into(),
            quote: "Run the migration first, then deploy the handler.".repeat(4),
            item_id: format!("item-{index}"),
            reply_event_id: String::new(),
            provider: Some(serde_json::from_value(json!("claude")).unwrap()),
            status: SideQuestionStatus::Answered,
            answer: Some("Because the handler reads the new column. ".repeat(24)),
            error: None,
            created_at: (chat * PER_CHAT + index) as i64,
            settled_at: Some((chat * PER_CHAT + index) as i64 + 1),
        };
        let mut largest = typical(0, 0);
        largest.answer = Some("x".repeat(MAX_ANSWER));
        let encoded = |question: &ChatSideQuestion| serde_json::to_string(question).unwrap().len();

        let without = measure_list("200 conversations, no side questions", |_| async {}).await;
        let with = measure_list(
            "200 conversations, 5 answered side questions each",
            |store| async move {
                store
                    .transaction(move |db| {
                        for chat in 0..CHATS {
                            for index in 0..PER_CHAT {
                                save(db, &typical(chat, index))?;
                            }
                        }
                        Ok(())
                    })
                    .await
                    .unwrap();
            },
        )
        .await;

        // Writes as the service performs them: one transaction to ask (save, prune),
        // one to settle with the answer.
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        crate::chats::list_measurements::seed_chats(&store).await;
        let mut asks = Vec::new();
        let mut settles = Vec::new();
        let cpu = cpu_ms();
        for chat in 0..CHATS {
            let mut question = typical(chat, 0);
            question.status = SideQuestionStatus::Pending;
            question.answer = None;
            question.settled_at = None;
            let pending = question.clone();
            let started = Instant::now();
            store
                .transaction(move |db| {
                    open_question(db, &pending, "", "")?;
                    prune(db, &pending.chat_id)
                })
                .await
                .unwrap();
            asks.push(started.elapsed().as_secs_f64() * 1000.0);
            let answered = typical(chat, 0);
            let started = Instant::now();
            store
                .transaction(move |db| {
                    let mut question = find(db, &answered.chat_id, &answered.id)?.unwrap();
                    question.status = SideQuestionStatus::Answered;
                    question.answer = answered.answer;
                    question.settled_at = answered.settled_at;
                    save(db, &question)
                })
                .await
                .unwrap();
            settles.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        let write_cpu = (cpu_ms() - cpu) / (CHATS * 2) as f64;

        // Reads the chat tick and conversation views add.
        let mut chat_reads = Vec::new();
        let mut tick_scans = Vec::new();
        let cpu = cpu_ms();
        for round in 0..200 {
            let chat = chat_id(round % CHATS);
            let started = Instant::now();
            store
                .read(move |db| side_questions(db, &chat))
                .await
                .unwrap();
            chat_reads.push(started.elapsed().as_secs_f64() * 1000.0);
            let started = Instant::now();
            store.read(|db| open_chats(db)).await.unwrap();
            tick_scans.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        let read_cpu = (cpu_ms() - cpu) / 400.0;

        // The largest view: every kept question, each with the longest two-byte answer.
        let heaviest = chat_id(CHATS - 1);
        let filled = heaviest.clone();
        store
            .transaction(move |db| {
                for index in 0..MAX_KEPT {
                    let mut question = typical(CHATS - 1, index + 1);
                    question.chat_id = filled.clone();
                    question.answer = Some("é".repeat(MAX_ANSWER));
                    save(db, &question)?;
                }
                prune(db, &filled)
            })
            .await
            .unwrap();
        let kept_chat = heaviest.clone();
        let kept_questions = store
            .read(move |db| Ok(side_questions(db, &kept_chat)?.len()))
            .await
            .unwrap();
        assert_eq!(kept_questions, MAX_KEPT);
        let mut views = Vec::new();
        let mut view_bytes = 0;
        for _ in 0..50 {
            let chat = heaviest.clone();
            let started = Instant::now();
            view_bytes = store
                .read(move |db| Ok(serde_json::to_vec(&side_questions(db, &chat)?)?.len()))
                .await
                .unwrap();
            views.push(started.elapsed().as_secs_f64() * 1000.0);
        }

        let result = json!({
            "encodedBytes": {
                "typicalRecord": encoded(&typical(0, 0)),
                "largestAnswerRecord": encoded(&largest),
            },
            "listWithout": without,
            "listWith": with,
            "writes": {
                "ask": distribution(asks),
                "settle": distribution(settles),
                "cpuMsPerWrite": write_cpu,
            },
            "reads": {
                "chatSideQuestions": distribution(chat_reads),
                "tickOpenScan": distribution(tick_scans),
                "cpuMsPerRead": read_cpu,
                "records": CHATS,
            },
            "largestView": {
                "questions": kept_questions,
                "encodedBytes": view_bytes,
                "readAndEncode": distribution(views),
            },
        });
        println!("{}", serde_json::to_string_pretty(&result).unwrap());
    }
}
