//! An agent can ask Cairn to keep its live environment after its turns
//! (ADR-0089). Running containers alone no longer hold an environment: only a
//! managed job, or running containers while a wait is pending, still do. A keep
//! holds it, containers or not, until the keep ends. A keep belongs to one
//! environment, never outlives it, and never moves its fixed deadline.
use super::checkpoint::RunCheckpoint;
use crate::{
    authorization::Authorization,
    config::now,
    error::{Error, Result, required},
    service::Service,
    store::Db,
    validation::text,
};
use cairn_contracts::{ChatEnvironmentKeep, EnvironmentKeepEnd, EventKind};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A keep cannot last longer than an environment can live.
pub(crate) const MAX_SECONDS: i64 = crate::microvm::plan::MAX_ENVIRONMENT_MS / 1_000;
const MAX_REASON_CHARS: usize = 200;
/// Like managed jobs, an environment takes a bounded number of keeps.
const MAX_CALLS: usize = 64;
/// An applied call stays answerable a while after its environment's deadline.
const CALL_RETENTION_MS: i64 = 60 * 60 * 1_000;

pub(crate) fn key(chat: &str) -> String {
    format!("environment-keep:{chat}")
}

fn calls_prefix(chat: &str) -> String {
    format!("environment-keep-call:{chat}:")
}

/// Every applied call of an environment, so a retry answers as it did, without
/// changing the current keep.
fn call_key(chat: &str, attempt: &str, call: &str) -> String {
    format!("{}{attempt}:{call}", calls_prefix(chat))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    /// The environment this keep belongs to.
    attempt: String,
    until: i64,
    reason: String,
    kept_at: i64,
    /// Set once the keep ended before its environment did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended: Option<EnvironmentKeepEnd>,
    /// A later turn started after a person ended the keep: that end no longer
    /// shortens the environment's idle window.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    superseded: bool,
}

/// A call already applied to an environment, with its arguments and answer.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Call {
    arguments: String,
    answer: Value,
}

impl Record {
    fn active(&self, at: i64) -> bool {
        self.ended.is_none() && self.until > at
    }
}

/// The keep of `chat` as stored, when it belongs to its current environment.
fn current(db: &Db<'_>, chat: &str) -> Result<Option<Record>> {
    let Some(record) = db.kv_as::<Record>(&key(chat))? else {
        return Ok(None);
    };
    let Some(saved) = RunCheckpoint::load_in(db, chat)? else {
        return Ok(None);
    };
    if saved.runner_id() != Some(record.attempt.as_str())
        || db
            .attempt(&record.attempt)?
            .is_some_and(|attempt| attempt.released)
    {
        return Ok(None);
    }
    Ok(Some(record))
}

/// What the keep of `chat` means for its environment `attempt` at `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hold {
    /// No keep holds or ends this environment.
    None,
    /// The keep holds the environment.
    Kept,
    /// The keep ran out without anyone recording its end yet.
    Lapsed,
    /// A person ended the keep: the environment closes without an idle period.
    EndedByPerson,
}

pub(crate) fn hold(db: &Db<'_>, chat: &str, attempt: &str, at: i64) -> Result<Hold> {
    let Some(record) = current(db, chat)?.filter(|record| record.attempt == attempt) else {
        return Ok(Hold::None);
    };
    Ok(match record.ended {
        Some(EnvironmentKeepEnd::Person) if !record.superseded => Hold::EndedByPerson,
        Some(_) => Hold::None,
        None if record.active(at) => Hold::Kept,
        None => Hold::Lapsed,
    })
}

/// A new turn starts in the environment `attempt` at `at`. A keep that ran out
/// before it is recorded now. A person's earlier end applied to the turns before
/// it, and this one ends with the usual idle window.
pub(crate) fn turn_started(db: &Db<'_>, chat: &str, attempt: &str, at: i64) -> Result<()> {
    expire(db, chat, attempt, at)?;
    let Some(mut record) = current(db, chat)?.filter(|record| {
        record.attempt == attempt && record.ended == Some(EnvironmentKeepEnd::Person)
    }) else {
        return Ok(());
    };
    record.superseded = true;
    db.set_as(&key(chat), &record, None)
}

/// What a conversation shows of its keep while it lasts.
pub(crate) fn view(db: &Db<'_>, chat: &str, at: i64) -> Result<Option<ChatEnvironmentKeep>> {
    Ok(current(db, chat)?
        .filter(|record| record.active(at))
        .map(|record| ChatEnvironmentKeep {
            until: record.until,
            reason: record.reason,
            kept_at: record.kept_at,
        }))
}

/// The environment closed: nothing of its keep remains.
pub(crate) fn forget(db: &Db<'_>, chat: &str) -> Result<()> {
    let calls = calls_prefix(chat);
    db.0.execute(
        "DELETE FROM kv WHERE key >= ?1 AND key < ?2",
        rusqlite::params![calls, format!("{calls}\u{10ffff}")],
    )?;
    db.delete(&key(chat))
}

fn announce_end(db: &Db<'_>, chat: &str, ended: EnvironmentKeepEnd) -> Result<()> {
    let message = match ended {
        EnvironmentKeepEnd::Agent => "The agent ended its environment keep.",
        EnvironmentKeepEnd::Person => "Environment keep ended.",
        EnvironmentKeepEnd::Expired => "Environment keep expired.",
    };
    db.event(
        chat,
        &EventKind::Status,
        message,
        Some(&json!({ "environmentKeep": { "ended": ended } })),
    )
}

fn record_end(
    db: &Db<'_>,
    chat: &str,
    mut record: Record,
    ended: EnvironmentKeepEnd,
) -> Result<()> {
    record.ended = Some(ended);
    db.set_as(&key(chat), &record, None)?;
    announce_end(db, chat, ended)
}

/// Record, once, that the keep of `attempt` ran out.
pub(crate) fn expire(db: &Db<'_>, chat: &str, attempt: &str, at: i64) -> Result<()> {
    if let Some(record) = current(db, chat)?
        && record.attempt == attempt
        && record.ended.is_none()
        && !record.active(at)
    {
        record_end(db, chat, record, EnvironmentKeepEnd::Expired)?;
    }
    Ok(())
}

/// End the active keep of `chat` for a person. Returns whether one was active.
pub(crate) fn end_in(db: &Db<'_>, chat: &str, at: i64) -> Result<bool> {
    let Some(record) = current(db, chat)?.filter(|record| record.active(at)) else {
        return Ok(false);
    };
    record_end(db, chat, record, EnvironmentKeepEnd::Person)?;
    Ok(true)
}

/// A person ends the keep. The conversation stays as it is; its environment then
/// closes unless a managed job, or running containers with a pending wait, hold it.
pub(crate) async fn end_live(s: &Service, chat: &str, authorize: Authorization) -> Result<Value> {
    authorize.recheck().await?;
    let id = chat.to_owned();
    let (chat_value, ended) = s
        .store
        .transaction(move |db| {
            authorize.authorize(db)?;
            crate::chats::require_live_in(db, &id)?;
            let chat = required(db.conversation_boundary(&id)?, "Chat not found")?;
            Ok((chat, end_in(db, &id, now())?))
        })
        .await?;
    if ended {
        s.worker.wake_held(chat).await;
    }
    Ok(chat_value)
}

pub(crate) struct Request {
    pub(crate) seconds: i64,
    pub(crate) reason: String,
}

impl Request {
    /// Also mask the credentials the run has seen, as for the names of its jobs.
    fn masked(mut self, secrets: &[String]) -> Self {
        self.reason = crate::run_output::redact(&self.reason, secrets);
        self
    }
}

pub(crate) fn parse(args: &Value) -> Result<Request> {
    let invalid = || {
        Error::bad(format!(
            "Provide durationSeconds from 0 to {MAX_SECONDS} and a reason of 1 to {MAX_REASON_CHARS} characters."
        ))
    };
    let object = args.as_object().ok_or_else(invalid)?;
    if object.len() > 2 {
        return Err(Error::bad("Provide only durationSeconds and reason."));
    }
    let seconds = object
        .get("durationSeconds")
        .and_then(Value::as_i64)
        .filter(|seconds| (0..=MAX_SECONDS).contains(seconds))
        .ok_or_else(invalid)?;
    let reason = object
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|reason| {
            !reason.is_empty()
                && reason.chars().count() <= MAX_REASON_CHARS
                && !reason
                    .chars()
                    .any(|c| c.is_control() || invisible_format(c))
        })
        .ok_or_else(invalid)?;
    // The reason is shown to everyone who reads the conversation.
    Ok(Request {
        seconds,
        reason: crate::run_output::redact(reason, &[]),
    })
}

fn timestamp(at: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(at)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// The fixed deadline of the environment `attempt`, set when it was admitted.
async fn deadline(s: &Service, saved: &RunCheckpoint, attempt: &str) -> Result<i64> {
    if let Some(held) = saved
        .held_environment
        .as_ref()
        .filter(|held| held.attempt == attempt)
    {
        return Ok(held.expires_at);
    }
    let path = crate::nodes::workspace::runner_plan_path(s, attempt);
    let plan = crate::nodes::workspace::read_runner_plan(&path)
        .await
        .map_err(|_| {
            Error::conflict("This environment has no deadline Cairn can keep it within.")
        })?;
    plan["expires"].as_i64().ok_or_else(|| {
        Error::conflict("This environment has no deadline Cairn can keep it within.")
    })
}

/// The `keep_environment` workspace tool.
pub(crate) async fn keep(s: &Service, bearer: &str, args: &Value) -> Result<Value> {
    let run = crate::project_workspaces::authorize(s, bearer).await?;
    if crate::chats::planning(&run)
        || crate::execution::Sandbox::is_read_only(
            &crate::service::policy(&run["snapshot"]["agent"])["sandbox"],
        )
    {
        return Err(Error::forbidden(
            "Keeping the environment requires a writable execution turn.",
        ));
    }
    let call = super::held::CALL_ID
        .try_with(Clone::clone)
        .map_err(|_| Error::bad("A JSON-RPC request identity is required."))?;
    if !(call.is_string() || call.is_number()) {
        return Err(Error::bad("A JSON-RPC request identity is required."));
    }
    let chat = text(&run, "chatId").to_owned();
    let secrets = s
        .worker
        .job_contexts
        .lock()
        .await
        .get(&chat)
        .map(super::jobs::JobContext::secrets);
    let request = parse(args)?.masked(secrets.as_deref().map_or(&[], Vec::as_slice));
    let saved = RunCheckpoint::load(&s.store, &chat)
        .await?
        .ok_or_else(|| Error::conflict("No active environment."))?;
    let attempt = saved
        .runner_id()
        .ok_or_else(|| Error::conflict("No active environment."))?
        .to_owned();
    let deadline = deadline(s, &saved, &attempt).await?;
    let application = Application {
        chat,
        attempt,
        deadline,
        call: super::held::job_request_id(bearer, &run, &call),
        arguments: crate::auth::digest(&args.to_string()),
        request,
    };
    let token = bearer.to_owned();
    s.store
        .transaction(move |db| {
            crate::project_workspaces::authorize_in(db, &token)?;
            apply(db, application, now())
        })
        .await
}

/// One keep call, checked against the environment it was made in.
pub(crate) struct Application {
    pub(crate) chat: String,
    pub(crate) attempt: String,
    /// The environment's fixed deadline.
    pub(crate) deadline: i64,
    /// The identity of the authenticated tool call.
    pub(crate) call: String,
    pub(crate) arguments: String,
    pub(crate) request: Request,
}

/// Apply a keep call at `at`, once per call identity.
pub(crate) fn apply(db: &Db<'_>, application: Application, at: i64) -> Result<Value> {
    let Application {
        chat,
        attempt,
        deadline,
        call,
        arguments,
        request,
    } = application;
    let saved = required(RunCheckpoint::load_in(db, &chat)?, "No active environment.")?;
    if saved.runner_id() != Some(attempt.as_str()) {
        return Err(Error::conflict("The environment was replaced."));
    }
    let previous = current(db, &chat)?.filter(|record| record.attempt == attempt);
    let call_key = call_key(&chat, &attempt, &call);
    if let Some(applied) = db.kv_as::<Call>(&call_key)? {
        if applied.arguments != arguments {
            return Err(Error::conflict(
                "This tool call was already applied with other arguments.",
            ));
        }
        return Ok(applied.answer.clone());
    }
    if deadline <= at {
        return Err(Error::conflict("The environment reached its deadline."));
    }
    if request.seconds > 0
        && previous.as_ref().is_some_and(|record| {
            record.ended == Some(EnvironmentKeepEnd::Person) && !record.superseded
        })
    {
        // A person's end holds until the next turn in this environment.
        return Err(Error::conflict(
            "The person ended this environment's keep. It can be kept again in a later turn.",
        ));
    }
    if request.seconds > 0 {
        // A release stays possible past the limit.
        if db
            .keys(&format!("{}{attempt}:", calls_prefix(&chat)))?
            .len()
            >= MAX_CALLS
        {
            return Err(Error::too_many_requests(
                "Environment keep limit reached; release the keep or let it run.",
            ));
        }
        // A keep that ran out during this turn is recorded before it is replaced.
        expire(db, &chat, &attempt, at)?;
    }

    let (answer, next) = if request.seconds == 0 {
        let answer = json!({ "kept": false, "deadline": timestamp(deadline) });
        let next = match previous {
            // A release also records a keep that ran out unnoticed during this turn.
            Some(mut active) if active.ended.is_none() => {
                let end = if active.active(at) {
                    EnvironmentKeepEnd::Agent
                } else {
                    EnvironmentKeepEnd::Expired
                };
                active.ended = Some(end);
                announce_end(db, &chat, end)?;
                active
            }
            Some(inactive) => inactive,
            None => Record {
                attempt,
                until: at,
                reason: String::new(),
                kept_at: at,
                ended: Some(EnvironmentKeepEnd::Agent),
                superseded: false,
            },
        };
        (answer, next)
    } else {
        let requested = at.saturating_add(request.seconds * 1_000);
        let until = requested.min(deadline);
        let answer = json!({
            "kept": true,
            "until": timestamp(until),
            "deadline": timestamp(deadline),
            "limitedByDeadline": requested > deadline,
        });
        db.event(
            &chat,
            &EventKind::Status,
            &format!("Environment kept until {}.", timestamp(until)),
            Some(&json!({ "environmentKeep": { "until": until, "reason": request.reason } })),
        )?;
        let next = Record {
            attempt,
            until,
            reason: request.reason,
            kept_at: at,
            ended: None,
            superseded: false,
        };
        (answer, next)
    };
    db.set_as(
        &call_key,
        &Call {
            arguments,
            answer: answer.clone(),
        },
        Some(deadline.saturating_add(CALL_RETENTION_MS)),
    )?;
    db.set_as(&key(&chat), &next, None)?;
    Ok(answer)
}

/// Direction overrides, isolates, line separators, tags and zero-width or
/// blank fillers could make the reason, shown to people and other agents, read
/// other than it is.
fn invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

pub(crate) fn tool() -> Value {
    json!({
        "name": "keep_environment",
        "description": format!("Keep this conversation's live environment for durationSeconds (0 to {MAX_SECONDS}; 0 ends the keep), \
            with a short reason shown to the person, such as \"Postgres and the app containers for the next step\". \
            Without a keep, Cairn stops running containers and processes shortly after the turn ends (after the idle window, 120 seconds by default, or at once \
            when the environment cannot wait for the next message), unless a managed job (start_job) runs, or containers run while a wait_for is pending. \
            While kept, the environment and its running containers stay up even with nothing else running, \
            across later turns in this environment, until the keep ends: release it with durationSeconds 0 once the services are no longer needed. \
            The keep never passes the environment's fixed deadline (at most 13 hours from its start) and never extends it; \
            a longer request is shortened to it. An agent time limit, a failed or stopped turn, or a message that needs a new environment (for example after a provider switch) still closes the environment earlier. A new call replaces the previous keep, so it can shorten or extend it within that deadline; \
            durationSeconds 0 ends it, except in plan and read-only turns, where this tool is unavailable and the keep runs on. A person can end it at any time; it then cannot be kept again before the next turn. Retrying the same call returns its original result; an environment takes at most 64 keep_environment calls, releases included, and that limit never blocks a release. \
            Closing the environment keeps workspace files, the managed home and Docker images, named volumes and stopped containers, \
            but running containers and processes stop (in Native administrator mode, services started with host sudo outside the managed docker command, such as the host's own systemd units or Docker daemon, are outside the environment and keep running); Cairn does not restart them (in a VM, Docker may start a container with a restart policy again): start them again in a later turn. \
            Containers started with --rm, and their anonymous volumes, are deleted when they stop. \
            A keep preserves containers, not commands launched from the turn's shell: those stop with the turn even with &, setsid or sudo. \
            Run a service the next message needs as a container (for example docker run -d or docker compose up -d). \
            Use start_job, not this tool, for work that must run to completion in the background."),
        "inputSchema": { "type": "object", "properties": {
            "durationSeconds": { "type": "integer", "minimum": 0, "maximum": MAX_SECONDS },
            "reason": { "type": "string", "minLength": 1, "maxLength": MAX_REASON_CHARS }
        }, "required": ["durationSeconds", "reason"], "additionalProperties": false }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{attempt_fixture::DbAttemptFixture, run_fixture::DbRunFixture};

    const CHAT: &str = "chat";
    const ATTEMPT: &str = "attempt";

    fn fixture(db: &Db<'_>) -> Result<()> {
        db.add_run_fixture(&json!({ "chatId": CHAT, "status": "running" }))?;
        let mut saved = RunCheckpoint::fresh(None);
        saved.runner_id = Some(Some(ATTEMPT.into()));
        saved.store_in(db, CHAT)
    }

    fn call(name: &str, seconds: i64, reason: &str, deadline: i64) -> Application {
        Application {
            chat: CHAT.into(),
            attempt: ATTEMPT.into(),
            deadline,
            call: name.into(),
            arguments: format!("{seconds}:{reason}"),
            request: Request {
                seconds,
                reason: reason.into(),
            },
        }
    }

    fn keep_events(db: &Db<'_>) -> Result<Vec<Value>> {
        let mut statement = db.0.prepare(
            "SELECT payload FROM events WHERE chat_id=? AND type='status'
             AND json_type(payload,'$.environmentKeep')='object' ORDER BY id",
        )?;
        let rows = statement
            .query_map([CHAT], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .iter()
            .map(|payload| {
                serde_json::from_str::<Value>(payload).unwrap()["environmentKeep"].clone()
            })
            .collect())
    }

    async fn with_store(test: impl FnOnce(&Db<'_>) -> Result<()> + Send + 'static) {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(move |db| {
                fixture(db)?;
                test(db)
            })
            .await
            .unwrap();
    }

    #[test]
    fn a_keep_needs_a_bounded_duration_and_a_short_reason() {
        let accepted = parse(&json!({ "durationSeconds": 600, "reason": "  Postgres  " })).unwrap();
        assert_eq!(
            (accepted.seconds, accepted.reason.as_str()),
            (600, "Postgres")
        );
        let token = "sk-abcdefghijklmnop";
        let masked =
            parse(&json!({ "durationSeconds": 60, "reason": format!("Postgres {token}") }))
                .unwrap();
        assert_eq!(masked.reason, "Postgres [redacted]");
        let account = "opaque-account-value".to_owned();
        let known = parse(&json!({ "durationSeconds": 60, "reason": format!("For {account}") }))
            .unwrap()
            .masked(&[account]);
        assert_eq!(known.reason, "For [redacted]");
        assert_eq!(
            parse(&json!({ "durationSeconds": 0, "reason": "Done" }))
                .unwrap()
                .seconds,
            0
        );
        assert_eq!(
            parse(&json!({ "durationSeconds": MAX_SECONDS, "reason": "Long" }))
                .unwrap()
                .seconds,
            46_800
        );
        for invalid in [
            json!({ "reason": "No duration" }),
            json!({ "durationSeconds": 60 }),
            json!({ "durationSeconds": -1, "reason": "Negative" }),
            json!({ "durationSeconds": MAX_SECONDS + 1, "reason": "Too long" }),
            json!({ "durationSeconds": 1.5, "reason": "Fraction" }),
            json!({ "durationSeconds": "60", "reason": "Text" }),
            json!({ "durationSeconds": 60, "reason": "   " }),
            json!({ "durationSeconds": 60, "reason": "x".repeat(MAX_REASON_CHARS + 1) }),
            json!({ "durationSeconds": 60, "reason": "line\nbreak" }),
            json!({ "durationSeconds": 60, "reason": "safe\u{202E}txt.exe" }),
            json!({ "durationSeconds": 60, "reason": "zero\u{200B}width" }),
            json!({ "durationSeconds": 60, "reason": "line\u{2028}separator" }),
            json!({ "durationSeconds": 60, "reason": "Postgres\u{E0041}\u{E0042}" }),
            json!({ "durationSeconds": 60, "reason": "filler\u{3164}" }),
            json!({ "durationSeconds": 60, "reason": "Extra", "deadline": 1 }),
            json!([60, "Array"]),
        ] {
            assert!(parse(&invalid).is_err(), "{invalid}");
        }
    }

    #[tokio::test]
    async fn a_keep_never_passes_the_environment_deadline() {
        with_store(|db| {
            let at = now();
            let deadline = at + 60_000;
            let answer = apply(db, call("long", MAX_SECONDS, "Dev server", deadline), at)?;
            assert_eq!(answer["kept"], true);
            assert_eq!(answer["limitedByDeadline"], true);
            assert_eq!(answer["until"], timestamp(deadline));
            let shown = view(db, CHAT, at)?.unwrap();
            assert_eq!(
                (shown.until, shown.reason.as_str()),
                (deadline, "Dev server")
            );
            assert!(view(db, CHAT, deadline)?.is_none());

            let short = apply(db, call("short", 30, "Dev server", deadline), at)?;
            assert_eq!(short["limitedByDeadline"], false);
            assert_eq!(view(db, CHAT, at)?.unwrap().until, at + 30_000);

            let expired = apply(db, call("late", 60, "Too late", deadline), deadline);
            assert_eq!(expired.unwrap_err().status, 409);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn a_retried_call_returns_its_answer_without_changing_the_keep() {
        with_store(|db| {
            let at = now();
            let deadline = at + 3_600_000;
            let first = apply(db, call("first", 600, "Postgres", deadline), at)?;
            apply(db, call("second", 60, "Shorter", deadline), at + 1_000)?;
            let retried = apply(db, call("first", 600, "Postgres", deadline), at + 2_000)?;
            assert_eq!(retried, first);
            let shown = view(db, CHAT, at + 2_000)?.unwrap();
            assert_eq!(
                (shown.until, shown.reason.as_str()),
                (at + 61_000, "Shorter")
            );

            let changed = apply(db, call("first", 900, "Postgres", deadline), at + 3_000);
            assert_eq!(changed.unwrap_err().status, 409);
            assert_eq!(keep_events(db)?.len(), 2, "a retry announces nothing");

            for index in 0..20 {
                apply(
                    db,
                    call(&format!("later-{index}"), 120, "Later", deadline),
                    at + 4_000,
                )?;
            }
            let late = apply(db, call("first", 600, "Postgres", deadline), at + 5_000)?;
            assert_eq!(late, first, "every call of the environment stays answered");
            assert_eq!(view(db, CHAT, at + 5_000)?.unwrap().until, at + 124_000);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn an_environment_takes_a_bounded_number_of_keeps() {
        with_store(|db| {
            let at = now();
            let deadline = at + 3_600_000;
            for index in 0..MAX_CALLS {
                apply(
                    db,
                    call(&format!("keep-{index}"), 60, "Postgres", deadline),
                    at,
                )?;
            }
            let refused = apply(db, call("one-more", 60, "Postgres", deadline), at);
            assert_eq!(refused.unwrap_err().status, 429);
            let released = apply(db, call("release", 0, "Done", deadline), at)?;
            assert_eq!(released["kept"], false);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn the_agent_or_a_person_can_end_a_keep_once() {
        with_store(|db| {
            let at = now();
            let deadline = at + 3_600_000;
            apply(db, call("keep", 600, "Postgres", deadline), at)?;
            let released = apply(db, call("release", 0, "Done", deadline), at)?;
            assert_eq!(released["kept"], false);
            assert!(view(db, CHAT, at)?.is_none());
            assert_ne!(hold(db, CHAT, ATTEMPT, at)?, Hold::Kept);

            apply(db, call("again", 600, "Postgres", deadline), at)?;
            assert_eq!(hold(db, CHAT, ATTEMPT, at)?, Hold::Kept);
            assert!(end_in(db, CHAT, at)?);
            assert!(!end_in(db, CHAT, at)?, "nothing is left to end");
            assert_ne!(hold(db, CHAT, ATTEMPT, at)?, Hold::Kept);
            assert_eq!(
                hold(db, CHAT, ATTEMPT, at + 600_000)?,
                Hold::EndedByPerson,
                "an ended keep cannot expire"
            );
            // The end applies to the turns before the next one: that turn rests as usual.
            turn_started(db, CHAT, ATTEMPT, at)?;
            assert_eq!(hold(db, CHAT, ATTEMPT, at)?, Hold::None);

            let ends: Vec<_> = keep_events(db)?
                .into_iter()
                .filter_map(|event| event["ended"].as_str().map(str::to_owned))
                .collect();
            assert_eq!(ends, ["agent", "person"]);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn a_release_records_a_keep_that_ran_out_during_the_turn() {
        with_store(|db| {
            let at = now();
            apply(db, call("keep", 10, "Postgres", at + 3_600_000), at)?;
            apply(db, call("release", 0, "Done", at + 3_600_000), at + 20_000)?;
            assert_eq!(hold(db, CHAT, ATTEMPT, at + 20_000)?, Hold::None);
            let ends: Vec<_> = keep_events(db)?
                .into_iter()
                .filter_map(|event| event["ended"].as_str().map(str::to_owned))
                .collect();
            assert_eq!(ends, ["expired"]);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn a_message_that_reuses_the_environment_records_a_keep_that_ran_out() {
        with_store(|db| {
            let at = now();
            apply(db, call("keep", 10, "Postgres", at + 3_600_000), at)?;
            turn_started(db, CHAT, ATTEMPT, at + 20_000)?;
            // A later keep in that turn does not hide the earlier expiry.
            apply(
                db,
                call("again", 60, "Postgres", at + 3_600_000),
                at + 21_000,
            )?;
            let ends: Vec<_> = keep_events(db)?
                .into_iter()
                .filter_map(|event| event["ended"].as_str().map(str::to_owned))
                .collect();
            assert_eq!(ends, ["expired"]);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn a_person_end_holds_for_the_rest_of_the_turn_and_a_lapse_is_recorded() {
        with_store(|db| {
            let at = now();
            let deadline = at + 3_600_000;
            apply(db, call("first", 10, "Postgres", deadline), at)?;
            // Renewed in the same turn after it ran out: the expiry is still recorded.
            apply(db, call("second", 600, "Postgres", deadline), at + 20_000)?;
            assert!(end_in(db, CHAT, at + 21_000)?);
            let refused = apply(db, call("third", 600, "Postgres", deadline), at + 22_000);
            assert!(refused.is_err(), "the person's end holds for this turn");
            turn_started(db, CHAT, ATTEMPT, at + 30_000)?;
            apply(db, call("fourth", 600, "Postgres", deadline), at + 31_000)?;
            assert_eq!(hold(db, CHAT, ATTEMPT, at + 31_000)?, Hold::Kept);
            let ends: Vec<_> = keep_events(db)?
                .into_iter()
                .filter_map(|event| event["ended"].as_str().map(str::to_owned))
                .collect();
            assert_eq!(ends, ["expired", "person"]);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn a_keep_that_reaches_the_fixed_deadline_ran_out() {
        for reached in [true, false] {
            with_store(move |db| {
                // An agent time limit retires the environment before the keep's end.
                let at = if reached { now() - 700_000 } else { now() };
                let deadline = at + 600_000;
                apply(db, call("keep", MAX_SECONDS, "Postgres", deadline), at)?;
                let mut saved = RunCheckpoint::load_in(db, CHAT)?.unwrap();
                super::super::held::settle_retirement(
                    db,
                    CHAT,
                    &mut saved,
                    super::super::held::Retirement::Deadline,
                    deadline,
                    Some(deadline),
                )?;
                let ends = keep_events(db)?
                    .iter()
                    .filter_map(|keep| keep["ended"].as_str().map(str::to_owned))
                    .collect::<Vec<_>>();
                assert_eq!(ends, if reached { vec!["expired"] } else { vec![] });
                assert!(db.kv(&key(CHAT))?.is_none());
                Ok(())
            })
            .await;
        }
    }

    #[tokio::test]
    async fn an_expired_keep_is_announced_once() {
        with_store(|db| {
            let at = now();
            apply(db, call("keep", 10, "Postgres", at + 3_600_000), at)?;
            assert_eq!(hold(db, CHAT, ATTEMPT, at + 9_000)?, Hold::Kept);
            assert_eq!(hold(db, CHAT, ATTEMPT, at + 10_000)?, Hold::Lapsed);
            expire(db, CHAT, ATTEMPT, at + 10_000)?;
            expire(db, CHAT, ATTEMPT, at + 11_000)?;
            assert_eq!(hold(db, CHAT, ATTEMPT, at + 11_000)?, Hold::None);
            let events = keep_events(db)?;
            assert_eq!(events.len(), 2);
            assert_eq!(events[1]["ended"], "expired");
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn a_keep_belongs_only_to_its_environment() {
        with_store(|db| {
            let at = now();
            apply(db, call("keep", 600, "Postgres", at + 3_600_000), at)?;
            assert_eq!(hold(db, CHAT, "other", at)?, Hold::None);

            db.put_attempt_fixture(&json!({ "id": ATTEMPT, "runId": CHAT, "released": true }))?;
            assert!(
                view(db, CHAT, at)?.is_none(),
                "a released environment keeps nothing"
            );
            db.put_attempt_fixture(&json!({ "id": ATTEMPT, "runId": CHAT, "released": false }))?;
            assert!(view(db, CHAT, at)?.is_some());

            let mut saved = RunCheckpoint::load_in(db, CHAT)?.unwrap();
            saved.runner_id = Some(Some("replacement".into()));
            saved.store_in(db, CHAT)?;
            assert!(
                view(db, CHAT, at)?.is_none(),
                "a new environment starts without a keep"
            );
            let stale = apply(db, call("stale", 600, "Postgres", at + 3_600_000), at);
            assert_eq!(stale.unwrap_err().status, 409);

            forget(db, CHAT)?;
            assert!(db.kv(&key(CHAT))?.is_none());
            assert!(
                db.keys(&calls_prefix(CHAT))?.is_empty(),
                "its calls go with it"
            );
            Ok(())
        })
        .await;
    }
}
