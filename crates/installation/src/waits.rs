//! Durable conversation waits, independent of execution resources.
//! Cairn provides time waits and run dependencies; plugins granted to the agent add
//! theirs (see `plugins::conditions`).
use crate::chats::continuation;
use crate::{
    config::{id, now},
    error::{Error, Result, required},
    plugins::conditions,
    service::{Service, covers},
    store::Db,
    validation::{text, uuid},
};
use cairn_contracts::{ChatEvent, EventKind};
use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::{StreamExt, stream};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashSet;

pub const INSTRUCTIONS: &str = "Use cairn_workspace.start_job({name, command}) for work that must continue after \
    this agent turn ends, then cairn_workspace.wait_for with job_finished and its jobId. Use \
    managed jobs instead of shell backgrounding or nohup. A job finishes only after its process \
    tree stops; the result includes exit status, duration and a bounded log tail. \
    wait_for accepts delay, at, job_finished, authorized task completion and granted plugin \
    conditions. A single time condition takes no timeoutSeconds. Other waits require a timeout; \
    combine a time condition with job_finished in mode any to resume at the first result. \
    If deferred=false, inspect the observation and continue this turn. If deferred=true, end \
    this turn; Cairn owns the wakeup. Useful managed jobs and containers keep their environment \
    alive within its original duration budget. Without active work it can stop. Expiration, \
    cancellation or lost supervision stops the environment and is reported; jobs are never \
    restarted implicitly. This wait continues the original task, not a request for more \
    authorization. New user input replaces the wait; pause holds it, stop or deletion cancels it. \
    At wakeup verify observations and external effects before repeating actions. \
    When a later one-time check would be useful, use cairn_workspace.schedule_followup if available. \
    The agent setting determines whether it is scheduled automatically or needs confirmation. \
    If the result has suggestion=true, it still needs approval. Otherwise it is scheduled. \
    Scheduled messages survive intervening replies and do not defer this turn. Never schedule \
    a check the user declined or turn a follow-up into a recurring loop.";

/// Probe one observer-sized batch on registration; the durable observer checks the rest.
const INITIAL_PLUGIN_CHECKS: usize = 4;

fn job_finished() -> Value {
    json!({ "type": "object", "properties": {
        "type": { "const": "job_finished" },
        "jobId": { "type": "string", "format": "uuid" }
    }, "required": ["type", "jobId"], "additionalProperties": false })
}

fn task_finished() -> Value {
    json!({
        "type": "object",
        "description": "Resume when a task this conversation delegated with delegate_task finishes.",
        "properties": {
            "type": { "const": "task_finished" },
            "chatId": { "type": "string", "format": "uuid" },
        },
        "required": ["type", "chatId"],
        "additionalProperties": false,
    })
}

fn delay() -> Value {
    json!({
        "type": "object",
        "description": "Resume after 1 to 86400 seconds. Do not provide timeoutSeconds.",
        "properties": {
            "type": { "const": "delay" },
            "seconds": { "type": "integer", "minimum": 1, "maximum": 86400 },
        },
        "required": ["type", "seconds"],
        "additionalProperties": false,
    })
}

fn at() -> Value {
    json!({
        "type": "object",
        "description": "Resume at an RFC 3339 date with an explicit timezone, at most 24 hours ahead. A past date completes immediately. Do not provide timeoutSeconds.",
        "properties": {
            "type": { "const": "at" },
            "date": { "type": "string", "format": "date-time" },
        },
        "required": ["type", "date"],
        "additionalProperties": false,
    })
}

fn temporal(condition: &Value) -> bool {
    matches!(text(condition, "type"), "delay" | "at")
}

fn date_millis(condition: &Value) -> Result<i64> {
    let date = DateTime::parse_from_rfc3339(text(condition, "date"))
        .map_err(|_| Error::bad("Provide an RFC 3339 date with an explicit timezone."))?;
    // Round up to the scheduler's millisecond precision: never resume before the requested date.
    let extra_millisecond = i64::from(!date.timestamp_subsec_nanos().is_multiple_of(1_000_000));
    Ok(date.timestamp_millis() + extra_millisecond)
}

/// The single wait tool: native time/job/task conditions and conditions of granted plugins. Only a
/// conversation that may delegate is offered the delegated-task condition.
pub fn tool(plugin_conditions: &[Value], delegates: bool) -> Value {
    let mut conditions = vec![delay(), at(), job_finished()];
    if delegates {
        conditions.push(task_finished());
    }
    conditions.extend(plugin_conditions.iter().cloned());
    json!({
        "name": "wait_for",
        "outputSchema": cairn_contracts::schema_for::<cairn_contracts::WaitForOutput>(cairn_contracts::Contract::Serialize),
        "description": "Wait durably for a duration (delay), a date (at), \
            a managed job to finish (job_finished), a task this conversation delegated to finish (task_finished), or a condition \
            provided by a plugin granted to this agent. List one condition, \
            or several conditions with mode all (every result) or any (the first result). \
            A time condition alone takes no timeoutSeconds. Groups may combine time and job conditions; external conditions and groups require \
            it (1 to 86400 seconds), as the deadline of the whole group. \
            If already complete, returns deferred=false and the observation: continue this turn. \
            Otherwise saves a wakeup and returns deferred=true: end this agent turn. Managed jobs and useful containers keep the environment alive within its original deadline. Cairn checks the conditions without waking the LLM and resumes this \
            conversation when the time or result arrives or the timeout expires, subject to capacity. \
            A time reached is completed, not timed_out. External completion includes failure and \
            cancellation; a group result lists each condition with its result, or null when it has none yet. Plugin-owned result fields are preserved in pluginResult. \
            Inspect the results before acting. Start local background work with start_job, then wait for its jobId; shell backgrounding is not supervised. Delegated \
            tasks require delegation; plugin \
            conditions use the agent's plugin grants. One wait is stored per conversation. Identical \
            repeated requests preserve the deadline; a different request replaces the previous wait. \
            Queued follow-ups start after the continuation, unless a person queued one: it then \
            replaces the wait when the turn ends. A new user message, stop, deletion, \
            terminal turn failure or manual conversation resume cancels the wait; queue pause holds it.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "conditions": {
                    "type": "array",
                    "description": "One condition, or several different conditions, including job_finished and time conditions. No condition-count limit.",
                    "items": { "oneOf": conditions },
                    "minItems": 1,
                },
                "mode": {
                    "enum": ["all", "any"],
                    "description": "Required with several conditions: all resumes once every condition has a result, any at the first result.",
                },
                "timeoutSeconds": { "type": "integer", "minimum": 1, "maximum": 86400 },
                "reason": { "type": "string", "minLength": 1, "maxLength": 1000 },
            },
            "required": ["conditions", "reason"],
            "allOf": [
                {
                    "if": { "properties": { "conditions": { "minItems": 2 } } },
                    "then": { "required": ["mode"] },
                },
                {
                    "if": {
                        "properties": {
                            "conditions": {
                                "contains": { "properties": { "type": { "enum": ["delay", "at"] } } },
                            },
                        },
                    },
                    "then": {
                        "oneOf": [
                            { "properties": { "conditions": { "maxItems": 1 } }, "not": { "required": ["timeoutSeconds"] } },
                            { "properties": { "conditions": { "minItems": 2 }, "mode": { "const": "any" } }, "required": ["mode", "timeoutSeconds"] }
                        ],
                    },
                    "else": { "required": ["timeoutSeconds"] },
                },
            ],
            "additionalProperties": false,
        },
    })
}

fn invalid_input() -> Error {
    Error::bad(
        "Provide supported conditions and a concrete reason. Time conditions take no timeoutSeconds; external conditions require 1 to 86400 seconds.",
    )
}

/// Check native inputs or validate against the granted plugin's condition schema.
/// Returns the stored request: one `condition`, a group of external ones in one
/// `{ type: "group", mode, conditions }` condition, the timeout and the reason.
async fn normalize_input(s: &Service, bearer: &str, input: &Value) -> Result<Value> {
    let base = json!({
        "type": "object",
        "properties": {
            "conditions": {
                "type": "array",
                "items": { "type": "object" },
                "minItems": 1,
            },
            "mode": { "enum": ["all", "any"] },
            "timeoutSeconds": { "type": "integer", "minimum": 1, "maximum": 86400 },
            "reason": { "type": "string", "minLength": 1, "maxLength": 1000 },
        },
        "required": ["conditions", "reason"],
        "additionalProperties": false,
    });
    if !jsonschema::is_valid(&base, input) || text(input, "reason").trim().is_empty() {
        return Err(invalid_input());
    }
    let input = crate::run_output::payload(input, &[]);
    let run = crate::project_workspaces::authorize(s, bearer).await?;
    let agent_id = text(&run["snapshot"]["agent"], "id");
    let conditions = input["conditions"].as_array().cloned().unwrap_or_default();
    let mut request = json!({ "reason": input["reason"] });

    if let [condition] = conditions.as_slice() {
        if temporal(condition) {
            if input.get("timeoutSeconds").is_some() {
                return Err(invalid_input());
            }
            request["condition"] = time_condition(condition).ok_or_else(invalid_input)??;
            return Ok(request);
        }
        let Some(timeout) = input["timeoutSeconds"].as_f64() else {
            return Err(invalid_input());
        };
        request["condition"] = external(s, agent_id, condition).await?;
        request["timeoutSeconds"] = (timeout as i64).into();
        return Ok(request);
    }

    let Some(mode) = input["mode"].as_str() else {
        return Err(Error::bad(
            "Choose mode all or any to wait for several conditions.",
        ));
    };
    let Some(timeout) = input["timeoutSeconds"].as_f64() else {
        return Err(invalid_input());
    };
    let mut members: Vec<Value> = Vec::with_capacity(conditions.len());
    let mut seen = HashSet::with_capacity(conditions.len());
    for condition in &conditions {
        let condition = if temporal(condition) {
            if mode != "any" {
                return Err(Error::bad("Time conditions in a group require mode any."));
            }
            time_condition(condition).ok_or_else(invalid_input)??
        } else {
            external(s, agent_id, condition).await?
        };
        if !seen.insert(condition.clone()) {
            return Err(Error::bad("Each grouped condition must be different."));
        }
        members.push(condition);
    }
    request["condition"] = json!({ "type": "group", "mode": mode, "conditions": members });
    request["timeoutSeconds"] = (timeout as i64).into();
    Ok(request)
}

/// A valid time condition in its canonical form: whole seconds, or a UTC date rounded up
/// to the scheduler's precision.
fn time_condition(condition: &Value) -> Option<Result<Value>> {
    let schema = if condition["type"] == "delay" {
        delay()
    } else {
        at()
    };
    if !jsonschema::is_valid(&schema, condition) {
        return None;
    }
    let mut condition = condition.clone();
    if condition["type"] == "delay" {
        condition["seconds"] = (condition["seconds"].as_f64().unwrap() as i64).into();
        return Some(Ok(condition));
    }
    let deadline = match date_millis(&condition) {
        Ok(deadline) => deadline,
        Err(error) => return Some(Err(error)),
    };
    if deadline > now() + 86_400_000 {
        return Some(Err(Error::bad("The date must be at most 24 hours ahead.")));
    }
    condition["date"] = DateTime::<Utc>::from_timestamp_millis(deadline)?
        .to_rfc3339_opts(SecondsFormat::Millis, true)
        .into();
    Some(Ok(condition))
}

/// A run dependency, or a condition of a plugin granted to the agent.
async fn external(s: &Service, agent_id: &str, condition: &Value) -> Result<Value> {
    if condition["type"] != "job_finished"
        && let Some(condition) = conditions::normalize(s, agent_id, condition).await?
    {
        return Ok(serde_json::to_value(condition)?);
    }
    let (schema, key) = if condition["type"] == "job_finished" {
        (job_finished(), "jobId")
    } else if condition["type"] == "task_finished" {
        (task_finished(), "chatId")
    } else {
        return Err(invalid_input());
    };
    if !jsonschema::is_valid(&schema, condition) {
        return Err(invalid_input());
    }
    uuid(text(condition, key))?;
    Ok(condition.clone())
}

pub(crate) mod sql;

use cairn_contracts::{
    ChatWakeup, PluginWaitData, TimeCondition, WaitCondition, WaitDisplay, WaitMemberProgress,
    WaitObservation, WaitObservationMember,
};

/// The only dynamic input boundary is the extensible plugin protocol. Native
/// conditions and durable state become named values before any decision is made.
pub(crate) fn condition_from_wire(value: &Value) -> Result<WaitCondition> {
    if value["pluginId"].is_string() {
        let mut input = value
            .as_object()
            .cloned()
            .ok_or_else(|| Error::bad("Invalid plugin condition."))?;
        let plugin_id = input
            .remove("pluginId")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap();
        let condition_type = input
            .remove("type")
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or_else(|| Error::bad("Invalid plugin condition."))?;
        let project_id = input
            .remove("projectId")
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| Error::bad("Invalid project identity."))
            })
            .transpose()?;
        return Ok(WaitCondition::Plugin {
            plugin_id,
            condition_type,
            project_id,
            input: PluginWaitData(input.into_iter().collect()),
        });
    }
    if value["type"] == "group" {
        return Ok(WaitCondition::Group {
            mode: text(value, "mode").to_owned(),
            conditions: value["conditions"]
                .as_array()
                .ok_or_else(|| Error::bad("Invalid group."))?
                .iter()
                .map(condition_from_wire)
                .collect::<Result<_>>()?,
        });
    }
    serde_json::from_value(value.clone()).map_err(|_| Error::bad("Invalid wait condition."))
}

pub(crate) fn condition_wire(condition: &WaitCondition) -> Value {
    match condition {
        WaitCondition::Plugin {
            plugin_id,
            condition_type,
            project_id,
            input,
        } => {
            let mut value = serde_json::to_value(input).expect("plugin input");
            value["type"] = condition_type.clone().into();
            value["pluginId"] = plugin_id.clone().into();
            if let Some(project_id) = project_id {
                value["projectId"] = project_id.clone().into();
            }
            value
        }
        _ => serde_json::to_value(condition).expect("condition"),
    }
}

pub(crate) fn sources(condition: &WaitCondition) -> Vec<&WaitCondition> {
    match condition {
        WaitCondition::Group { conditions, .. } => conditions.iter().collect(),
        _ => vec![condition],
    }
}

#[derive(Clone)]
struct Request {
    reason: String,
    seconds: Option<i64>,
    time: Option<TimeCondition>,
    condition: Option<WaitCondition>,
}

async fn input(s: &Service, bearer: &str, raw: &Value) -> Result<Request> {
    let value = normalize_input(s, bearer, raw).await?;
    let (time, condition) = if temporal(&value["condition"]) {
        (
            Some(serde_json::from_value(value["condition"].clone())?),
            None,
        )
    } else {
        (
            None,
            Some(serde_json::from_value(value["condition"].clone())?),
        )
    };
    Ok(Request {
        reason: text(&value, "reason").to_owned(),
        seconds: value["timeoutSeconds"].as_i64(),
        time,
        condition,
    })
}

fn same_request(previous: Option<&ChatWakeup>, run: &Value, request: &Request) -> bool {
    let Some(previous) = previous else {
        return false;
    };
    let same = if let Some(time) = &request.time {
        previous.time_condition.as_ref() == Some(time)
    } else {
        previous.condition == request.condition && Some(previous.seconds) == request.seconds
    };
    previous.message_id.as_deref() == execution_id(run).as_str()
        && same
        && previous.reason == request.reason
}

fn unavailable(error: Error) -> WaitObservation {
    WaitObservation {
        state: "unavailable".into(),
        message: Some(error.message),
        ..Default::default()
    }
}

fn time_result(wake_at: i64) -> WaitObservation {
    WaitObservation {
        state: "completed".into(),
        kind: Some("time".into()),
        wake_at: Some(wake_at),
        ..Default::default()
    }
}

pub(crate) fn observed_from_wire(value: &Value) -> Result<WaitObservation> {
    // Plugin fields can share names with native fields (GitHub runId is numeric).
    // Decode only Cairn's envelope; preserve the plugin's complete remaining result.
    if value["pluginId"].is_string() {
        let mut extra = value
            .as_object()
            .cloned()
            .ok_or_else(|| Error::bad_gateway("Invalid plugin observation."))?;
        for key in ["state", "type", "display"] {
            extra.remove(key);
        }
        // Only a string is Cairn's optional human-readable message. Other
        // values are opaque plugin data and must survive persistence/resume.
        let message = value["message"].as_str().map(str::to_owned);
        if message.is_some() {
            extra.remove("message");
        }
        return Ok(WaitObservation {
            state: text(value, "state").to_owned(),
            kind: value["type"].as_str().map(str::to_owned),
            message,
            display: if value["display"].is_object() {
                Some(serde_json::from_value(value["display"].clone())?)
            } else {
                None
            },
            plugin_result: Some(PluginWaitData(extra.into_iter().collect())),
            ..Default::default()
        });
    }
    Ok(serde_json::from_value(value.clone())?)
}

fn input_revision(
    db: &Db<'_>,
    run: &Value,
    chat: &crate::chats::Conversation,
) -> Result<(i64, Vec<String>)> {
    let acknowledged = db.0.query_row(
        "SELECT COALESCE(MAX(id),0) FROM events WHERE chat_id=? AND type='chat.user'",
        [text(run, "chatId")],
        |r| r.get(0),
    )?;
    let submitted =
        db.0.prepare("SELECT id FROM chat_messages WHERE chat_id=? ORDER BY id")?
            .query_map([&chat.id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok((acknowledged, submitted))
}

fn registering(db: &Db<'_>, bearer: &str, request: &Request) -> Result<(Value, Owner)> {
    let run = crate::project_workspaces::authorize_in(db, bearer)?;
    let owner = Owner::for_run(db, &run)?;
    let chat = &owner.conversation;
    if chat.lifecycle != cairn_contracts::ConversationLifecycle::Active {
        return Err(Error::conflict("This conversation is no longer active."));
    }
    if chat.paused || continuation::has_unhandled_input(db, chat, &run)? {
        return Err(Error::conflict(
            "Handle pending user input before registering a wait.",
        ));
    }
    let mut dependencies = Vec::new();
    if let Some(condition) = &request.condition {
        access_typed(db, &run, condition)?;
        for member in sources(condition) {
            if is_native(member)
                && native_result(db, &run, member, now())?.is_none()
                && let Some(target) = dependency(member)
            {
                dependencies.push(target);
            }
        }
    }
    check_dependencies(db, text(&run, "chatId"), dependencies)?;
    Ok((run, owner))
}

fn dependency(condition: &WaitCondition) -> Option<String> {
    match condition {
        WaitCondition::TaskFinished { chat_id } => Some(chat_id.clone()),
        _ => None,
    }
}

fn check_dependencies(db: &Db<'_>, caller: &str, targets: Vec<String>) -> Result<()> {
    let mut next = targets;
    let mut visited = HashSet::new();
    while let Some(target) = next.pop() {
        if target == caller {
            return Err(Error::conflict(
                "This wait would create a dependency cycle.",
            ));
        }
        if !visited.insert(target.clone()) {
            continue;
        }
        let Some(run) = db.run(&target)? else {
            continue;
        };
        let owner = Owner::for_run(db, &run)?;
        if let Some(wakeup) = &owner.wakeup
            && let Some(condition) = &wakeup.condition
        {
            for member in sources(condition) {
                if let Some(target) = dependency(member) {
                    next.push(target);
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn access(db: &Db<'_>, run: &Value, condition: &Value) -> Result<()> {
    crate::delegation::authorize_run(db, run)?;
    access_typed(db, run, &condition_from_wire(condition)?)
}

fn access_typed(db: &Db<'_>, run: &Value, condition: &WaitCondition) -> Result<()> {
    let agent = &run["snapshot"]["agent"];
    let current = db
        .agent_snapshot(text(agent, "id"))?
        .ok_or_else(|| Error::forbidden("The waiting agent no longer exists."))?;
    if !covers(&current, agent) {
        return Err(Error::forbidden("Agent permissions were reduced."));
    }
    match condition {
        WaitCondition::Group { conditions, .. } => {
            if conditions.is_empty()
                || conditions
                    .iter()
                    .any(|c| matches!(c, WaitCondition::Group { .. }))
            {
                return Err(Error::bad("Unsupported wait condition."));
            }
            for member in conditions {
                access_typed(db, run, member)?;
            }
        }
        WaitCondition::TaskFinished { chat_id } => {
            crate::delegation::wait_access(db, run, chat_id)?;
        }
        WaitCondition::JobFinished { job_id } => crate::worker::jobs::access(db, run, job_id)?,
        WaitCondition::Delay { seconds } => {
            if !(1..=86400).contains(seconds) {
                return Err(Error::bad("Invalid delay."));
            }
        }
        WaitCondition::At { date } => {
            date_millis(&json!({"date":date}))?;
        }
        WaitCondition::Plugin { .. } => conditions::access(db, run, &condition_wire(condition))?,
    }
    Ok(())
}

fn is_native(condition: &WaitCondition) -> bool {
    matches!(
        condition,
        WaitCondition::TaskFinished { .. }
            | WaitCondition::JobFinished { .. }
            | WaitCondition::Delay { .. }
            | WaitCondition::At { .. }
    )
}

fn condition_includes_job(condition: &WaitCondition) -> bool {
    sources(condition)
        .into_iter()
        .any(|member| matches!(member, WaitCondition::JobFinished { .. }))
}

pub(crate) fn waits_for_job(wakeup: &ChatWakeup) -> bool {
    wakeup
        .condition
        .as_ref()
        .is_some_and(condition_includes_job)
}

/// Defer observation until the writer has finished changing the target. For
/// example, sending new input can remove a wakeup and then queue a message.
pub(crate) fn mark_dependency_changed(db: &Db<'_>, chat_id: &str) -> Result<()> {
    db.0.prepare_cached(
        "INSERT OR IGNORE INTO wait_dependency_changes(chat_id)
         SELECT id FROM conversations c WHERE c.id=?1
           AND EXISTS(SELECT 1 FROM wait_conditions WHERE target_chat_id=c.id AND observation IS NULL)",
    )?.execute([chat_id])?;
    Ok(())
}

pub(crate) fn record_changed_dependencies(db: &Db<'_>) -> Result<()> {
    let changed =
        db.0.prepare_cached("DELETE FROM wait_dependency_changes RETURNING chat_id")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
    let time = now();
    for chat_id in changed {
        let Some(chat) = db.conversation(&chat_id)? else {
            continue;
        };
        if chat.requested_by.is_some()
            && let Some(result) = crate::delegation::wait_result(db, &chat.id)?
        {
            record_dependency_result(db, chat.id, &result, time)?;
        }
    }
    Ok(())
}

fn record_dependency_result(
    db: &Db<'_>,
    target_id: String,
    result: &WaitObservation,
    time: i64,
) -> Result<()> {
    let sql = "SELECT w.key,c.position,w.group_mode IS NOT NULL,w.message_id,owner.id
         FROM wait_conditions c JOIN durable_wakeups w ON w.key=c.wakeup_key
         JOIN conversations owner ON owner.id=w.chat_id
         WHERE c.target_chat_id=?1 AND c.observation IS NULL AND w.observation IS NULL
           AND w.created_at<=?2 AND w.wake_at>=?2 AND owner.lifecycle='active'
         ORDER BY w.key,c.position";
    let waiting =
        db.0.prepare_cached(sql)?
            .query_map(params![target_id, time], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
    let condition = WaitCondition::TaskFinished { chat_id: target_id };
    let encoded = serde_json::to_string(result)?;
    for (key, position, grouped, message_id, chat_id) in waiting {
        let Some(run) = db.run(&chat_id)? else {
            continue;
        };
        if execution_id(&run).as_str() != message_id.as_deref()
            || crate::delegation::authorize_run(db, &run).is_err()
            || access_typed(db, &run, &condition).is_err()
        {
            continue;
        }
        if grouped {
            let changed =
                db.0.prepare_cached(
                    "UPDATE wait_conditions SET observation=?,last_error=NULL
                 WHERE wakeup_key=? AND position=? AND observation IS NULL",
                )?
                .execute(params![encoded, key, position])?;
            if changed == 0 {
                continue;
            }
            if let Some(mut wakeup) = db.wakeup(&chat_id)?
                && let Some(observation) = current_observation(db, &run, &wakeup, time)?
                && record_group_completion(db, &run, &mut wakeup, &observation)?
            {
                db.save_wakeup(&chat_id, Some(&wakeup))?;
            }
        } else {
            db.0.prepare_cached(
                "UPDATE durable_wakeups SET observation=?,last_error=NULL WHERE key=?",
            )?
            .execute(params![encoded, key])?;
        }
        db.0.prepare_cached("UPDATE conversations SET revision=? WHERE id=?")?
            .execute(params![id(), chat_id])?;
    }
    Ok(())
}

fn native_result(
    db: &Db<'_>,
    run: &Value,
    condition: &WaitCondition,
    created_at: i64,
) -> Result<Option<WaitObservation>> {
    match condition {
        WaitCondition::JobFinished { job_id } => {
            crate::worker::jobs::result(db, run, job_id, false)
        }
        WaitCondition::Delay { seconds } => {
            let deadline = created_at.saturating_add(seconds.saturating_mul(1000));
            Ok((now() >= deadline).then(|| time_result(deadline)))
        }
        WaitCondition::At { date } => {
            let deadline = date_millis(&json!({"date":date}))?;
            Ok((now() >= deadline).then(|| time_result(deadline)))
        }
        WaitCondition::TaskFinished { chat_id } => crate::delegation::wait_result(db, chat_id),
        _ => Ok(None),
    }
}

fn persisted_native_result(
    db: &Db<'_>,
    run: &Value,
    wakeup: &ChatWakeup,
    condition: &WaitCondition,
    deadline_elapsed: bool,
) -> Result<Option<WaitObservation>> {
    if let WaitCondition::JobFinished { job_id } = condition {
        return crate::worker::jobs::result_before(db, run, job_id, false, Some(wakeup.wake_at));
    }
    if deadline_elapsed && matches!(condition, WaitCondition::TaskFinished { .. }) {
        // Mutable conversation completions are recorded on the outstanding
        // wait. A last turn's old finish time does not prove timely readiness.
        return Ok(None);
    }
    let Some(result) = native_result(db, run, condition, wakeup.created_at)? else {
        return Ok(None);
    };
    let timely = match result.wake_at.or(result.finished_at) {
        Some(at) => at <= wakeup.wake_at,
        None => true,
    };
    Ok(timely.then_some(result))
}

pub async fn schedule(s: &Service, bearer: &str, raw: &Value) -> Result<Value> {
    let mut request = input(s, bearer, raw).await?;
    let live_run = crate::project_workspaces::authorize(s, bearer).await?;
    crate::worker::jobs::refresh(s, &live_run).await?;

    // The initial observer needs the original input. Use the same public
    // condition for retries, source hashes and every persisted copy.
    let members = request.condition.as_ref().map(sources).unwrap_or_default();
    let checks = members
        .into_iter()
        .enumerate()
        .filter(|(_, c)| matches!(c, WaitCondition::Plugin { .. }))
        .take(INITIAL_PLUGIN_CHECKS)
        .map(|(index, condition)| (index, condition.clone()))
        .collect::<Vec<_>>();

    let wakeup_id = id();
    let cursors = match &mut request.condition {
        Some(condition) => {
            crate::chats::github::take_cursors(text(&live_run, "chatId"), &wakeup_id, condition)?
        }
        None => Vec::new(),
    };

    let token = bearer.to_owned();
    let prepared = request.clone();
    let (run, existing, revision) = s
        .store
        .transaction(move |db| {
            let (run, owner) = registering(db, &token, &prepared)?;
            if let Some(WaitCondition::Group { conditions, .. }) = &prepared.condition {
                crate::chats::github::distinct_targets(db, &run, conditions)?;
            }
            let revision = input_revision(db, &run, &owner.conversation)?;
            let existing = if same_request(owner.wakeup.as_ref(), &run, &prepared) {
                let mut wakeup = owner.wakeup.unwrap();
                revalidate_wait_observations(db, &run, &mut wakeup);
                Some(wakeup)
            } else {
                None
            };
            Ok((run, existing, revision))
        })
        .await?;
    if let Some(wakeup) = existing {
        return Ok(serde_json::to_value(
            cairn_contracts::WaitForOutput::waiting(wakeup),
        )?);
    }
    let grouped = matches!(request.condition, Some(WaitCondition::Group { .. }));
    let members = request.condition.as_ref().map(sources).unwrap_or_default();
    let count = members.len();
    let includes_job = members
        .iter()
        .any(|c| matches!(c, WaitCondition::JobFinished { .. }));

    let mut job_displays = std::collections::HashMap::new();
    if includes_job {
        let contexts = s.worker.job_contexts.lock().await;
        if let Some(context) = contexts.get(text(&run, "chatId")) {
            for member in &members {
                if let WaitCondition::JobFinished { job_id } = member
                    && let Some(display) = context.display(job_id)
                {
                    job_displays.insert(job_id.clone(), display);
                }
            }
        }
    }

    let checks = stream::iter(checks)
        .map(|(index, condition)| {
            let run = &run;
            async move {
                let observed = conditions::observe(s, run, &condition).await?;
                Ok((index, observed))
            }
        })
        .buffer_unordered(INITIAL_PLUGIN_CHECKS)
        .collect::<Vec<Result<_>>>()
        .await;
    let mut checked = std::iter::repeat_with(|| None)
        .take(count)
        .collect::<Vec<_>>();
    let mut failure = None;
    for result in checks {
        match result {
            Ok((index, observed)) => {
                if let Some(error) = observed.transient_error() {
                    failure.get_or_insert(error);
                } else if !grouped
                    && let Some(value) = &observed.result
                    && value["state"] == "unavailable"
                {
                    failure = Some(Error::conflict(text(value, "message").to_owned()));
                }
                checked[index] = Some(observed);
            }
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    let heads = members
        .into_iter()
        .zip(&checked)
        .filter_map(|(member, checked)| {
            crate::chats::github::ReadHead::capture(member, checked.as_ref()?)
        })
        .collect::<Vec<_>>();
    let token = bearer.to_owned();
    let _receipt = if includes_job || !heads.is_empty() {
        Some(s.worker.lock_job_receipts(text(&run, "chatId")).await.0)
    } else {
        None
    };
    let result = s.store.transaction(move |db| {
        if let Some(error) = failure {
            return Err(error);
        }
        let (run, mut owner) = registering(db, &token, &request)?;
        let current_revision = input_revision(db, &run, &owner.conversation)?;
        if current_revision != revision {
            return Err(Error::conflict("User input changed while the condition was checked. Handle it before registering a wait."));
        }
        if same_request(owner.wakeup.as_ref(), &run, &request) {
            let mut wakeup = owner.wakeup.unwrap();
            revalidate_wait_observations(db, &run, &mut wakeup);
            return Ok(serde_json::to_value(cairn_contracts::WaitForOutput::waiting(wakeup))?);
        }

        let created = now();
        let deadline = match &request.time {
            Some(TimeCondition::At { date }) => date_millis(&json!({ "date": date }))?,
            Some(TimeCondition::Delay { seconds }) => created + seconds * 1000,
            None => created + request.seconds.unwrap() * 1000,
        };

        // Seed even members beyond the initial batch. A waiting observation
        // below may immediately replace its seed with a newer cursor.
        for (key, baseline) in &cursors {
            db.set(key, baseline, Some(deadline))?;
        }

        let mut results = Vec::new();
        let mut slots = Vec::new();
        let condition_sources = request.condition.as_ref().map(sources).unwrap_or_default();
        // Check the whole batch before any member can advance a shared link.
        for (member, checked) in condition_sources.iter().zip(&checked) {
            if let Some(checked) = checked
                && crate::chats::github::newer_read(db, &run, member, checked.started_at)?
            {
                return Err(Error::conflict("A newer GitHub read was published. Check the current head and register again."));
            }
        }
        for (member, checked) in condition_sources.into_iter().zip(&checked) {
            crate::chats::github::infer(db, &run, member)?;
            if let Some(checked) = checked.as_ref() {
                record_observation_source(db, &run, &wakeup_id, member, checked)?;
                crate::chats::github::observe_wait(db, &run, &wakeup_id, deadline, member, Some(checked))?;
            }
            let result = if is_native(member) {
                native_result(db, &run, member, now())?
            } else {
                checked.as_ref().and_then(|check| check.result.as_ref()).map(observed_from_wire).transpose()?
            };
            let mut slot = WaitMemberProgress { observation: result.clone(), ..Default::default() };
            if let WaitCondition::JobFinished { job_id } = member {
                slot.display = job_displays.remove(job_id);
            }
            if result.is_none() && matches!(member, WaitCondition::Plugin { .. }) {
                slot.next_check_at = Some(created);
                slot.display = checked.as_ref().and_then(|check| check.display.as_ref())
                    .map(|display| serde_json::from_value(display.clone())).transpose()?;
            }
            results.push(result);
            slots.push(slot);
        }

        let time_ready = matches!(request.time, Some(TimeCondition::At { .. })) && deadline <= created;
        let observed = if time_ready {
            Some(time_result(deadline))
        } else if let Some(condition) = request.condition.as_ref().filter(|_| grouped) {
            settled(condition, &results).then(|| {
                include_recovering_jobs(db, &run, condition, created, &mut results);
                group_result("completed", condition, &results)
            })
        } else {
            results.pop().flatten()
        };
        if let Some(mut observed) = observed {
            // Immediate results never poll these seeds again.
            for (key, _) in cursors {
                db.delete(&key)?;
            }
            label_immediate_jobs(&mut observed, &slots);
            owner.wakeup = None;
            owner.save(db)?;
            let mut announced = serde_json::to_value(&observed)?;
            announced["reason"] = request.reason.into();
            announced["immediate"] = true.into();
            record_ready_event(
                db,
                text(&run, "chatId"),
                &wakeup_id,
                "Wait condition already completed",
                announced,
                request.condition.as_ref().filter(|_| !time_ready),
            )?;
            return Ok(serde_json::to_value(cairn_contracts::WaitForOutput::ready(observed))?);
        }

        let (members, progress) = if grouped {
            (Some(slots), WaitMemberProgress::default())
        } else {
            (None, slots.pop().unwrap_or_default())
        };
        let wakeup = ChatWakeup {
            id: wakeup_id,
            message_id: execution_id(&run).as_str().map(str::to_owned),
            reason: request.reason,
            seconds: (deadline - created + 999) / 1000,
            created_at: created,
            wake_at: deadline,
            condition: request.condition,
            time_condition: request.time,
            members,
            progress,
        };
        crate::chats::github::bind_wait(db, &run, &wakeup)?;
        owner.wakeup = Some(wakeup.clone());
        crate::nodes::exclusive::release_before_wait(db, text(&run, "chatId"))?;
        owner.touch(created);
        owner.save(db)?;
        db.event(
            text(&run, "chatId"),
            &EventKind::ChatWait,
            &wakeup.reason,
            Some(&serde_json::to_value(&wakeup)?),
        )?;
        Ok(serde_json::to_value(cairn_contracts::WaitForOutput::waiting(wakeup))?)
    }).await;
    if result.is_err() && !heads.is_empty() {
        // A failed sibling or registration conflict must not roll back a
        // confirmed head change. Reauthorize after rollback and retain the
        // receipt lock until any previous observation has been withdrawn.
        let token = bearer.to_owned();
        s.store
            .transaction(move |db| {
                let run = crate::project_workspaces::authorize_in(db, &token)?;
                for head in heads {
                    head.withdraw(db, &run)?;
                }
                Ok(())
            })
            .await?;
    }
    let result = result?;
    s.worker.notify();
    Ok(result)
}

fn settled(group: &WaitCondition, results: &[Option<WaitObservation>]) -> bool {
    match group {
        WaitCondition::Group { mode, .. } if mode == "any" => results.iter().any(Option::is_some),
        _ => !results.is_empty() && results.iter().all(Option::is_some),
    }
}

// An immediate result has no wakeup to carry its already redacted job labels.
fn label_immediate_jobs(observation: &mut WaitObservation, slots: &[WaitMemberProgress]) {
    fn label(result: &mut WaitObservation, slot: &WaitMemberProgress) {
        if let (Some(job), Some(display)) = (&mut result.job_result, &slot.display) {
            job.0.insert("name".into(), display.short.clone().into());
        }
    }

    if let Some(members) = observation.members.as_mut() {
        for (member, slot) in members.iter_mut().zip(slots) {
            if let Some(result) = member.result.as_deref_mut() {
                label(result, slot);
            }
        }
    } else if let Some(slot) = slots.first() {
        label(observation, slot);
    }
}

fn group_result(
    state: &str,
    group: &WaitCondition,
    results: &[Option<WaitObservation>],
) -> WaitObservation {
    let WaitCondition::Group { mode, conditions } = group else {
        unreachable!("group result")
    };
    WaitObservation {
        state: state.into(),
        kind: Some("group".into()),
        mode: Some(mode.clone()),
        members: Some(
            conditions
                .iter()
                .zip(results)
                .map(|(c, r)| WaitObservationMember {
                    condition: c.clone(),
                    result: r.clone().map(Box::new),
                })
                .collect(),
        ),
        ..Default::default()
    }
}

fn recorded_result(wakeup: &ChatWakeup, index: usize) -> Option<&WaitObservation> {
    if !matches!(wakeup.condition, Some(WaitCondition::Group { .. })) {
        return wakeup.progress.observation.as_ref();
    }
    if let Some(observation) = &wakeup.progress.observation {
        return observation.members.as_ref()?.get(index)?.result.as_deref();
    }
    wakeup.members.as_ref()?.get(index)?.observation.as_ref()
}

/// A shared GitHub observation can depend on a second project. Check its
/// recorded source before redaction replaces a denial with "unavailable".
/// A frozen any-group has no result for a losing condition.
pub(crate) fn github_results_authorized(db: &Db<'_>, run: &Value, wakeup: &ChatWakeup) -> bool {
    let Some(condition) = &wakeup.condition else {
        return true;
    };
    for (index, member) in sources(condition).into_iter().enumerate() {
        if crate::chats::github::followed(member)
            && let Some(result) = recorded_result(wakeup, index)
            && result.plugin_result.is_some()
            && authorize_observation_source(
                db,
                run,
                &wakeup.id,
                member,
                result,
                DisplaySource::Registration,
            )
            .is_err()
        {
            return false;
        }
    }
    true
}

fn results(db: &Db<'_>, run: &Value, wakeup: &ChatWakeup) -> Vec<Option<WaitObservation>> {
    let Some(condition) = &wakeup.condition else {
        return Vec::new();
    };
    let deadline_elapsed = now() > wakeup.wake_at;
    sources(condition)
        .into_iter()
        .enumerate()
        .map(|(index, condition)| {
            let recorded = recorded_result(wakeup, index);
            if wakeup.progress.observation.is_some() && recorded.is_none() {
                return None;
            }
            if let Some(recorded) = recorded {
                let mut observation = recorded.clone();
                recheck_observation(db, run, &wakeup.id, condition, &mut observation, None);
                return Some(observation);
            }
            if let Err(error) = access_typed(db, run, condition) {
                return (!deadline_elapsed).then(|| unavailable(error));
            }
            if is_native(condition) {
                persisted_native_result(db, run, wakeup, condition, deadline_elapsed)
                    .unwrap_or_else(|error| (!deadline_elapsed).then(|| unavailable(error)))
            } else {
                None
            }
        })
        .collect()
}

fn include_recovering_jobs(
    db: &Db<'_>,
    run: &Value,
    condition: &WaitCondition,
    deadline: i64,
    results: &mut [Option<WaitObservation>],
) {
    // Include reaped receipts at this decision boundary. A result recorded
    // after the group settles must not change its frozen observation.
    for (result, member) in results.iter_mut().zip(sources(condition)) {
        if result.is_none()
            && let WaitCondition::JobFinished { job_id } = member
        {
            *result = crate::worker::jobs::result_before(db, run, job_id, true, Some(deadline))
                .unwrap_or_else(|error| Some(unavailable(error)));
        }
    }
}

pub(crate) fn record_members(db: &Db<'_>, owner: &mut Owner, run: &Value) -> Result<bool> {
    let Some(wakeup) = &mut owner.wakeup else {
        return Ok(false);
    };
    record_group_members(db, run, wakeup)
}

/// Commit a ready any-group snapshot with its first observable job receipt.
/// The caller still owns the receipt writer and its database transaction.
pub(crate) fn record_any_job_observation(db: &Db<'_>, chat_id: &str, job: &str) -> Result<()> {
    let owner_id =
        db.0.prepare_cached(
            "SELECT c.id FROM conversations c JOIN durable_wakeups w ON w.chat_id=c.id
         JOIN wait_conditions m ON m.wakeup_key=w.key
         WHERE c.id=?1 AND c.lifecycle='active' AND w.group_mode='any' AND w.observation IS NULL
           AND m.kind='job_finished' AND m.condition_type=?2 LIMIT 1",
        )?
        .query_row(params![chat_id, job], |row| row.get::<_, String>(0))
        .optional()?;
    let Some(owner_id) = owner_id else {
        return Ok(());
    };
    let (Some(chat), Some(run)) = (db.conversation(&owner_id)?, db.run(&owner_id)?) else {
        return Ok(());
    };
    let mut owner = Owner::conversation(chat);
    if owner
        .wakeup
        .as_ref()
        .and_then(|wait| wait.message_id.as_deref())
        != execution_id(&run).as_str()
        || crate::delegation::authorize_run(db, &run).is_err()
    {
        return Ok(());
    }
    if record_members(db, &mut owner, &run)? {
        owner.touch(now());
        owner.save(db)?;
    }
    Ok(())
}

fn record_group_members(db: &Db<'_>, run: &Value, wakeup: &mut ChatWakeup) -> Result<bool> {
    let Some(condition) = wakeup
        .condition
        .as_ref()
        .filter(|c| matches!(c, WaitCondition::Group { .. }))
    else {
        return Ok(false);
    };
    if wakeup.progress.observation.is_some() {
        return Ok(false);
    }
    let mut results = results(db, run, wakeup);
    let condition = condition.clone();
    let mut changed = false;
    for (slot, result) in wakeup.members.as_mut().unwrap().iter_mut().zip(&results) {
        if result.is_some() && slot.observation.is_none() {
            slot.observation = result.clone();
            slot.last_error = None;
            changed = true;
        }
    }
    if settled(&condition, &results) {
        include_recovering_jobs(db, run, &condition, wakeup.wake_at, &mut results);
        let observed = group_result("completed", &condition, &results);
        changed |= record_group_completion(db, run, wakeup, &observed)?;
    }
    Ok(changed)
}

pub(crate) fn record_group_completion(
    db: &Db<'_>,
    run: &Value,
    wakeup: &mut ChatWakeup,
    observed: &WaitObservation,
) -> Result<bool> {
    if wakeup.progress.observation.is_some()
        || !matches!(wakeup.condition, Some(WaitCondition::Group { .. }))
        || observed.state != "completed"
        || !github_results_authorized(db, run, wakeup)
    {
        return Ok(false);
    }
    if let (Some(members), Some(results)) = (&mut wakeup.members, &observed.members) {
        for (member, result) in members.iter_mut().zip(results) {
            member.observation = result.result.as_deref().cloned();
        }
    }
    wakeup.progress.observation = Some(observed.clone());
    record_ready_event(
        db,
        text(run, "chatId"),
        &wakeup.id,
        "Wait condition resolved",
        serde_json::to_value(observed)?,
        wakeup.condition.as_ref(),
    )?;
    Ok(true)
}

pub(crate) fn current_observation(
    db: &Db<'_>,
    run: &Value,
    wakeup: &ChatWakeup,
    time: i64,
) -> Result<Option<WaitObservation>> {
    let Some(condition) = &wakeup.condition else {
        return Ok((wakeup.wake_at <= time).then(|| time_result(wakeup.wake_at)));
    };
    if matches!(condition, WaitCondition::Group { .. }) {
        let mut results = results(db, run, wakeup);
        if let Some(observed) = &wakeup.progress.observation {
            return Ok(Some(group_result(&observed.state, condition, &results)));
        }
        if !settled(condition, &results) && wakeup.wake_at > time {
            return Ok(None);
        }
        // A time member or overall deadline may wake the agent while quota
        // verification is underway. Preserve the job's already settled exit.
        include_recovering_jobs(db, run, condition, wakeup.wake_at, &mut results);
        let state = if settled(condition, &results) {
            "completed"
        } else {
            "timed_out"
        };
        return Ok(Some(group_result(state, condition, &results)));
    }
    if let Err(error) = access_typed(db, run, condition) {
        return Ok(Some(unavailable(error)));
    }
    if let Some(observed) = &wakeup.progress.observation
        && !matches!(condition, WaitCondition::JobFinished { .. })
    {
        let mut observed = observed.clone();
        recheck_observation(db, run, &wakeup.id, condition, &mut observed, None);
        return Ok(Some(observed));
    }
    if is_native(condition) {
        let result = if wakeup.wake_at <= time
            && let WaitCondition::JobFinished { job_id } = condition
        {
            crate::worker::jobs::result_before(db, run, job_id, true, Some(wakeup.wake_at))
        } else {
            persisted_native_result(db, run, wakeup, condition, time > wakeup.wake_at)
        };
        match result {
            Ok(Some(value)) => return Ok(Some(value)),
            Err(error) => return Ok(Some(unavailable(error))),
            _ => {}
        }
    }
    Ok((wakeup.wake_at <= time).then(|| WaitObservation {
        state: "timed_out".into(),
        condition: Some(condition.clone()),
        ..Default::default()
    }))
}

pub(crate) fn needs_dependency_observation(wakeup: &ChatWakeup, time: i64) -> bool {
    wakeup.progress.observation.is_none()
        && (wakeup.members.is_some()
            || (time <= wakeup.wake_at
                && matches!(wakeup.condition, Some(WaitCondition::TaskFinished { .. }))))
}

pub(crate) fn group_has_progress(db: &Db<'_>, run: &Value, wakeup: &ChatWakeup) -> bool {
    let (Some(members), Some(condition)) = (&wakeup.members, &wakeup.condition) else {
        return false;
    };
    let values = results(db, run, wakeup);
    settled(condition, &values)
        || values
            .iter()
            .zip(members)
            .any(|(result, member)| result.is_some() && member.observation.is_none())
}

/// Record dependency results while the previous turn still owns its execution.
pub(crate) fn retain_dependency_observation(
    db: &Db<'_>,
    run: &Value,
    wakeup: &mut ChatWakeup,
    time: i64,
) -> Result<bool> {
    if !needs_dependency_observation(wakeup, time) {
        return Ok(false);
    }
    if matches!(wakeup.condition, Some(WaitCondition::Group { .. })) {
        return record_group_members(db, run, wakeup);
    }
    let Some(observed) =
        current_observation(db, run, wakeup, time)?.filter(|result| result.state != "timed_out")
    else {
        return Ok(false);
    };
    wakeup.progress.observation = Some(observed);
    Ok(true)
}

pub(crate) fn observation(
    db: &Db<'_>,
    owner_id: &str,
    run: &Value,
    time: i64,
) -> Result<Option<Value>> {
    let Some(wakeup) = db.wakeup(owner_id)? else {
        return Ok(None);
    };
    current_observation(db, run, &wakeup, time)?
        .map(|v| Ok(serde_json::to_value(v)?))
        .transpose()
}

pub(crate) fn validate_frozen_observation(
    db: &Db<'_>,
    run: &Value,
    wakeup: &ChatWakeup,
    observed: Value,
) -> Result<Value> {
    let Some(condition) = &wakeup.condition else {
        return Ok(observed);
    };
    let mut observation = serde_json::from_value(observed)?;
    crate::chats::github::revise_frozen(wakeup, &mut observation);
    let requester_error = crate::delegation::authorize_run(db, run)
        .err()
        .map(unavailable);
    recheck_observation(
        db,
        run,
        &wakeup.id,
        condition,
        &mut observation,
        requester_error.as_ref(),
    );
    Ok(serde_json::to_value(observation)?)
}

pub(crate) fn authorized_job_outcome(
    db: &Db<'_>,
    run: &Value,
    job_id: &str,
) -> Result<Option<WaitObservation>> {
    crate::delegation::authorize_run(db, run)?;
    access_typed(
        db,
        run,
        &WaitCondition::JobFinished {
            job_id: job_id.to_owned(),
        },
    )?;
    crate::worker::jobs::result_before(db, run, job_id, true, None)
}

fn observation_digest(condition: &WaitCondition, value: &Value) -> Result<String> {
    Ok(crate::auth::hex_digest(&serde_json::to_string(&(
        condition, value,
    ))?))
}

pub(crate) fn record_observation_source(
    db: &Db<'_>,
    run: &Value,
    wakeup_id: &str,
    condition: &WaitCondition,
    observed: &conditions::Observed,
) -> Result<()> {
    let Some(source) = &observed.source else {
        return Ok(());
    };
    source.authorize(db, run, &condition_wire(condition))?;
    let result = observed
        .result
        .as_ref()
        .map(observed_from_wire)
        .transpose()?;
    let result = result.as_ref().map(serde_json::to_value).transpose()?;
    let display = observed
        .display
        .clone()
        .map(serde_json::from_value::<WaitDisplay>)
        .transpose()?;
    let display = display.as_ref().map(serde_json::to_value).transpose()?;
    for (value, waiting_display) in result
        .iter()
        .map(|value| (value, false))
        .chain(display.iter().map(|value| (value, true)))
    {
        // History keeps its first observation. The current waiting display can
        // be observed again through a different authorized instance.
        db.0.prepare_cached(
            "INSERT INTO wait_observation_sources(chat_id,wakeup_id,observation_digest,source,latest_display_source)
             VALUES(?1,?2,?3,?4,CASE WHEN ?5 THEN ?4 ELSE NULL END)
             ON CONFLICT(chat_id,wakeup_id,observation_digest)
             DO UPDATE SET latest_display_source=excluded.latest_display_source
             WHERE excluded.latest_display_source IS NOT NULL",
        )?.execute(params![
            text(run, "chatId"),
            wakeup_id,
            observation_digest(condition, value)?,
            serde_json::to_string(source)?,
            waiting_display,
        ])?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum DisplaySource {
    Registration,
    Live,
    Resumption,
}

fn authorize_observation_source(
    db: &Db<'_>,
    run: &Value,
    wakeup_id: &str,
    condition: &WaitCondition,
    value: &impl serde::Serialize,
    display_source: DisplaySource,
) -> Result<()> {
    let column = match display_source {
        DisplaySource::Registration => 0,
        DisplaySource::Live => 1,
        DisplaySource::Resumption => 2,
    };
    let source: Option<String> =
        db.0.prepare_cached(
            "SELECT source, coalesce(latest_display_source,source), resumed_display_source
             FROM wait_observation_sources WHERE chat_id=?1 AND wakeup_id=?2 AND observation_digest=?3",
        )?
        .query_row(
            params![
                text(run, "chatId"),
                wakeup_id,
                observation_digest(condition, &serde_json::to_value(value)?)?,
            ],
            |row| row.get::<_, Option<String>>(column),
        )
        .optional()?
        .flatten();
    let source = source
        .ok_or_else(|| Error::forbidden("Wait result authorization could not be verified."))?;
    let source: conditions::ObservationSource = serde_json::from_str(&source)?;
    source.authorize(db, run, &condition_wire(condition))
}

/// Keep the display source current at wakeup independently of the earlier
/// registration and any later reads of historical events.
pub(crate) fn record_resumed_display_sources(
    db: &Db<'_>,
    run: &Value,
    wakeup: &ChatWakeup,
) -> Result<()> {
    let Some(condition) = &wakeup.condition else {
        return Ok(());
    };
    let record = |condition: &WaitCondition, progress: &WaitMemberProgress| -> Result<()> {
        if matches!(condition, WaitCondition::Plugin { .. })
            && let Some(display) = &progress.display
        {
            db.0.prepare_cached(
                "UPDATE wait_observation_sources SET resumed_display_source=coalesce(latest_display_source,source)
                 WHERE chat_id=?1 AND wakeup_id=?2 AND observation_digest=?3",
            )?.execute(params![
                text(run, "chatId"),
                wakeup.id,
                observation_digest(condition, &serde_json::to_value(display)?)?,
            ])?;
        }
        Ok(())
    };
    if let WaitCondition::Group { conditions, .. } = condition {
        if let Some(members) = &wakeup.members {
            for (condition, member) in conditions.iter().zip(members) {
                record(condition, member)?;
            }
        }
    } else {
        record(condition, &wakeup.progress)?;
    }
    Ok(())
}

/// Apply live wait permissions to an observation and its member previews before publishing it.
pub(crate) fn revalidate_wait_observations(db: &Db<'_>, run: &Value, wakeup: &mut ChatWakeup) {
    revalidate_observations(db, run, wakeup, DisplaySource::Live);
}

fn revalidate_observations(
    db: &Db<'_>,
    run: &Value,
    wakeup: &mut ChatWakeup,
    display_source: DisplaySource,
) {
    let Some(condition) = &wakeup.condition else {
        return;
    };
    let requester_error = crate::delegation::authorize_run(db, run)
        .err()
        .map(unavailable);
    recheck_progress(
        db,
        run,
        &wakeup.id,
        condition,
        &mut wakeup.progress,
        requester_error.as_ref(),
        display_source,
    );
    if let WaitCondition::Group { conditions, .. } = condition
        && let Some(members) = &mut wakeup.members
    {
        for (member, condition) in members.iter_mut().zip(conditions) {
            recheck_progress(
                db,
                run,
                &wakeup.id,
                condition,
                member,
                requester_error.as_ref(),
                display_source,
            );
        }
    }
}

/// Bind the journal snapshot to its condition so later history reads can
/// revalidate a resolved result even after the conversation consumes the wait.
pub(crate) fn record_ready_event(
    db: &Db<'_>,
    run_id: &str,
    wakeup_id: &str,
    text: &str,
    mut payload: Value,
    condition: Option<&WaitCondition>,
) -> Result<()> {
    payload["waitSourceId"] = wakeup_id.into();
    // Group results already include the admitted condition for each member.
    if let Some(condition) =
        condition.filter(|condition| !matches!(condition, WaitCondition::Group { .. }))
    {
        payload["waitCondition"] = serde_json::to_value(condition)?;
    }
    db.event(run_id, &EventKind::ChatWaitReady, text, Some(&payload))
}

/// History applies the same live access checks as the conversation's wait.
pub(crate) fn revalidate_wait_events(
    db: &Db<'_>,
    run_id: &str,
    events: &mut [ChatEvent],
) -> Result<()> {
    let mut waits = events
        .iter_mut()
        .filter(|event| {
            matches!(
                event.kind,
                EventKind::ChatWait | EventKind::ChatWaitReady | EventKind::ChatWakeup
            ) && event.payload.is_some()
        })
        .peekable();
    if waits.peek().is_none() {
        return Ok(());
    }

    let run = required(db.run(run_id)?, "Run not found")?;
    for event in waits {
        event.payload = event
            .payload
            .as_ref()
            .map(|payload| {
                if event.kind == EventKind::ChatWaitReady {
                    return revalidate_ready_event(db, &run, payload.get());
                }
                let mut wakeup: ChatWakeup = serde_json::from_str(payload.get())?;
                let display_source = if event.kind == EventKind::ChatWakeup {
                    DisplaySource::Resumption
                } else {
                    DisplaySource::Registration
                };
                revalidate_observations(db, &run, &mut wakeup, display_source);
                Ok(serde_json::value::to_raw_value(&wakeup)?)
            })
            .transpose()
            // An invalid journal payload cannot safely publish an observation.
            .unwrap_or_default();
    }
    Ok(())
}

fn revalidate_ready_event(
    db: &Db<'_>,
    run: &Value,
    raw: &str,
) -> Result<Box<serde_json::value::RawValue>> {
    let payload: Value = serde_json::from_str(raw)?;
    let wakeup_id = text(&payload, "waitSourceId");
    let mut observation: WaitObservation = serde_json::from_value(payload.clone())?;
    let requester_error = crate::delegation::authorize_run(db, run)
        .err()
        .map(unavailable);
    if let Some(condition) = payload.get("waitCondition") {
        let condition = serde_json::from_value(condition.clone())?;
        recheck_observation(
            db,
            run,
            wakeup_id,
            &condition,
            &mut observation,
            requester_error.as_ref(),
        );
    } else if let Some(members) = &mut observation.members {
        for member in members {
            if let Some(result) = &mut member.result {
                recheck_observation(
                    db,
                    run,
                    wakeup_id,
                    &member.condition,
                    result,
                    requester_error.as_ref(),
                );
            }
        }
    } else if observation.plugin_result.is_some() {
        observation = unavailable(Error::forbidden(
            "Wait result authorization could not be verified.",
        ));
    }
    let mut visible = serde_json::to_value(observation)?;
    for label in ["reason", "immediate"] {
        if let Some(value) = payload.get(label) {
            visible[label] = value.clone();
        }
    }
    if payload["immediate"] != true && !wakeup_id.is_empty() {
        visible["wakeupId"] = wakeup_id.into();
    }
    Ok(serde_json::value::to_raw_value(&visible)?)
}

fn recheck_progress(
    db: &Db<'_>,
    run: &Value,
    wakeup_id: &str,
    condition: &WaitCondition,
    progress: &mut WaitMemberProgress,
    requester_error: Option<&WaitObservation>,
    display_source: DisplaySource,
) {
    let has_result = progress.observation.is_some();
    if !has_result && progress.display.is_none() && progress.last_error.is_none() {
        return;
    }
    let observation = progress
        .observation
        .get_or_insert_with(WaitObservation::default);
    recheck_observation(db, run, wakeup_id, condition, observation, requester_error);
    if observation.state == "unavailable" {
        // Lost supervision leaves the owner's native result intact. An access
        // denial replaces that result, so it must also hide the job label.
        let owned_job = matches!(condition, WaitCondition::JobFinished { job_id }
            if observation.job_id.as_ref() == Some(job_id) && observation.job_result.is_some());
        if !owned_job {
            progress.display = None;
        }
        progress.last_error = None;
    }
    if !has_result {
        progress.observation = None;
    }
    if matches!(condition, WaitCondition::Plugin { .. })
        && progress.display.as_ref().is_some_and(|display| {
            authorize_observation_source(db, run, wakeup_id, condition, display, display_source)
                .is_err()
        })
    {
        progress.display = None;
    }
}

fn recheck_observation(
    db: &Db<'_>,
    run: &Value,
    wakeup_id: &str,
    condition: &WaitCondition,
    observation: &mut WaitObservation,
    requester_error: Option<&WaitObservation>,
) {
    if let Some(error) = requester_error {
        *observation = error.clone();
        return;
    }
    if let WaitCondition::Group { conditions, .. } = condition {
        if let Some(members) = &mut observation.members {
            for (member, condition) in members.iter_mut().zip(conditions) {
                if let Some(result) = member.result.as_deref_mut() {
                    recheck_observation(db, run, wakeup_id, condition, result, None);
                }
            }
        }
        return;
    }

    let access = access_typed(db, run, condition).and_then(|()| {
        if matches!(condition, WaitCondition::Plugin { .. }) && observation.plugin_result.is_some()
        {
            authorize_observation_source(
                db,
                run,
                wakeup_id,
                condition,
                observation,
                DisplaySource::Registration,
            )?;
        }
        Ok(())
    });
    if let Err(error) = access {
        *observation = unavailable(error);
    } else if let WaitCondition::TaskFinished { chat_id } = condition {
        match db.conversation(chat_id) {
            Ok(Some(chat)) if chat.lifecycle == cairn_contracts::ConversationLifecycle::Active => {}
            Ok(_) => match crate::delegation::wait_result(db, chat_id) {
                Ok(Some(value)) if value.status.as_deref() == Some("deleted") => {
                    *observation = value;
                }
                Err(error) => *observation = unavailable(error),
                _ => {}
            },
            Err(error) => *observation = unavailable(error),
        }
    }
}

pub(crate) fn execution_id(run: &Value) -> &Value {
    &run["chatExecution"]["messageId"]
}

#[derive(Clone)]
pub(crate) struct Owner {
    conversation: crate::chats::Conversation,
    pub(crate) wakeup: Option<ChatWakeup>,
}

impl Owner {
    pub(crate) fn conversation(record: crate::chats::Conversation) -> Self {
        Self {
            wakeup: record.wakeup.clone(),
            conversation: record,
        }
    }

    pub(crate) fn for_run(db: &Db<'_>, run: &Value) -> Result<Self> {
        Ok(Self::conversation(
            db.conversation(text(run, "chatId"))?
                .ok_or_else(|| Error::conflict("The conversation no longer exists."))?,
        ))
    }

    pub(crate) fn reload(&self, db: &Db<'_>) -> Result<Option<Self>> {
        Ok(db
            .conversation(&self.conversation.id)?
            .map(Self::conversation))
    }

    pub(crate) fn run_id(&self) -> &str {
        &self.conversation.id
    }

    pub(crate) fn touch(&mut self, time: i64) {
        self.conversation.updated_at = time;
    }

    pub(crate) fn github_authorized(&self, db: &Db<'_>, run: &Value) -> Result<bool> {
        crate::chats::github::authorized_wait(db, &self.conversation, run)
    }

    pub(crate) fn resumable(&self, run: &Value) -> bool {
        continuation::resumable(&self.conversation, Some(run))
    }

    pub(crate) fn save(&self, db: &Db<'_>) -> Result<()> {
        let mut chat = self.conversation.clone();
        chat.wakeup = self.wakeup.clone();
        db.save_conversation(&chat)?;
        Ok(())
    }
}

pub async fn tick_groups(s: &Service, active: &HashSet<String>) -> Result<()> {
    let active = active.clone();
    let candidates = s
        .store
        .read(move |db| {
            let mut changed = Vec::new();
            for owner in db.group_wait_owners()? {
                let Some(w) = owner
                    .wakeup
                    .as_ref()
                    .filter(|w| w.progress.observation.is_none())
                else {
                    continue;
                };
                if active.contains(owner.run_id())
                    || crate::environment_expiration::pending(db, owner.run_id())?
                {
                    continue;
                }
                let Some(run) = db.run(owner.run_id())? else {
                    continue;
                };
                if !owner.resumable(&run) {
                    continue;
                }
                if group_has_progress(db, &run, w) {
                    changed.push(owner);
                }
            }
            Ok(changed)
        })
        .await?;
    for expected in candidates {
        let _receipt = if expected.wakeup.as_ref().is_some_and(waits_for_job) {
            Some(s.worker.lock_job_receipts(expected.run_id()).await.0)
        } else {
            None
        };
        s.store
            .transaction(move |db| {
                let Some(mut owner) = expected.reload(db)? else {
                    return Ok(());
                };
                if owner.wakeup != expected.wakeup
                    || crate::environment_expiration::pending(db, owner.run_id())?
                {
                    return Ok(());
                }
                let Some(run) = db.run(owner.run_id())? else {
                    return Ok(());
                };
                if !owner.resumable(&run) || !record_members(db, &mut owner, &run)? {
                    return Ok(());
                }
                owner.touch(now());
                owner.save(db)
            })
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immediate_jobs_keep_their_own_wait_labels() {
        let slots: Vec<WaitMemberProgress> = serde_json::from_value(json!([
            { "display": { "title": "Android", "short": "Android" } },
            { "display": { "title": "Web", "short": "Web" } },
        ]))
        .unwrap();
        let mut job: WaitObservation = serde_json::from_value(json!({
            "state": "completed",
            "type": "job_finished",
            "jobResult": { "state": "finished" },
        }))
        .unwrap();
        let mut group: WaitObservation = serde_json::from_value(json!({
            "state": "completed",
            "type": "group",
            "members": [
                { "condition": { "type": "job_finished", "jobId": "a" }, "result": null },
                { "condition": { "type": "job_finished", "jobId": "b" }, "result": job },
            ],
        }))
        .unwrap();
        label_immediate_jobs(&mut job, &slots[..1]);
        label_immediate_jobs(&mut group, &slots);
        assert_eq!(json!(job)["jobResult"]["name"], "Android");
        assert_eq!(
            json!(group)["members"][1]["result"]["jobResult"]["name"],
            "Web"
        );
    }

    #[test]
    fn plugin_observations_preserve_opaque_messages_through_the_typed_wire() {
        for message in [
            json!("Ready"),
            json!({"code":200,"text":"ready"}),
            json!(null),
        ] {
            let result = json!({
                "state":"completed", "type":"custom", "pluginId":"example",
                "message":message, "reason":"Plugin-owned reason", "immediate":false,
            });
            let observation = observed_from_wire(&result).unwrap();
            let encoded = serde_json::to_value(&observation).unwrap();
            let decoded: WaitObservation = serde_json::from_value(encoded).unwrap();
            let extra = decoded.plugin_result.unwrap();
            if let Some(message) = message.as_str() {
                assert_eq!(decoded.message.as_deref(), Some(message));
                assert!(!extra.0.contains_key("message"));
            } else {
                assert_eq!(decoded.message, None);
                assert_eq!(extra.0["message"], message);
            }
            assert_eq!(extra.0["reason"], "Plugin-owned reason");
            assert_eq!(extra.0["immediate"], false);
        }
    }
}

#[cfg(test)]
mod background_wait_tests {
    use super::*;

    #[tokio::test]
    async fn lost_supervision_keeps_the_label_only_for_the_authorized_job() {
        use crate::common::run_fixture::DbRunFixture;

        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        service
            .store
            .transaction(|db| {
                let chat = id();
                let job = id();
                let agent = db.agent_snapshot(crate::config::MAIN_AGENT_ID)?.unwrap();
                let run = db.add_run_fixture(&json!({
                    "chatId": chat,
                    "status": "running",
                    "snapshot": { "agent": agent },
                }))?;
                let unknown = json!({"state": "unknown", "message": "Lost supervision"});
                db.0.execute(
                    "INSERT INTO background_jobs VALUES('request',?,'attempt',?,'hash',?)",
                    rusqlite::params![chat, job, unknown.to_string()],
                )?;
                let observation = crate::worker::jobs::result(db, &run, &job, false)?.unwrap();
                let mut wakeup: ChatWakeup = serde_json::from_value(json!({
                    "id": "wake",
                    "messageId": null,
                    "reason": "Build",
                    "seconds": 1,
                    "createdAt": 0,
                    "wakeAt": 1000,
                    "condition": { "type": "job_finished", "jobId": job },
                    "display": { "title": "Android", "short": "Android" },
                    "observation": observation,
                }))?;
                revalidate_wait_observations(db, &run, &mut wakeup);
                assert_eq!(
                    wakeup.progress.observation.as_ref().unwrap().state,
                    "unavailable"
                );
                assert_eq!(wakeup.progress.display.as_ref().unwrap().short, "Android");

                db.0.execute("DELETE FROM background_jobs WHERE job_id = ?", [job])?;
                revalidate_wait_observations(db, &run, &mut wakeup);
                assert!(wakeup.progress.observation.unwrap().job_result.is_none());
                assert!(wakeup.progress.display.is_none());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn job_recovery_retains_the_exit_when_the_wait_deadline_arrives() {
        use crate::common::run_fixture::DbRunFixture;

        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        service.store.transaction(|db| {
            let id = id();
            let agent = db.agent_snapshot(crate::config::MAIN_AGENT_ID)?.unwrap();
            let run = db.add_run_fixture(&json!({
                "id": id, "taskId": id, "status": "succeeded", "snapshot": {"agent": agent},
            }))?;
            let job = crate::config::id();
            let outcome = json!({
                "state": "finished", "diskRecovery": {"state": "pending"},
                "receipt": {"exitCode": 101, "elapsedMs": 1, "stopped": false, "timedOut": false,
                    "logTail": "no space left on device", "logTruncated": false},
            });
            db.0.execute("INSERT INTO background_jobs VALUES('request',?,'attempt',?,'hash',?)",
                rusqlite::params![id, job, outcome.to_string()])?;
            let mut wakeup: ChatWakeup = serde_json::from_value(json!({
                "id":"wait","messageId":null,"reason":"Build","seconds":1,"createdAt":0,"wakeAt":1000,
                "condition":{"type":"job_finished","jobId":job},
            }))?;
            assert!(current_observation(db, &run, &wakeup, 999)?.is_none());
            let result = current_observation(db, &run, &wakeup, 1000)?.unwrap();
            assert_eq!(result.state, "completed");
            assert!(result.display.unwrap().detail.contains("Exit 101"));
            let second_job = crate::config::id();
            db.0.execute("INSERT INTO background_jobs VALUES('second',?,'attempt',?,'hash',NULL)",
                rusqlite::params![id, second_job])?;
            wakeup.condition = Some(WaitCondition::Group {
                mode: "all".into(),
                conditions: vec![WaitCondition::JobFinished { job_id: job.to_owned() },
                    WaitCondition::JobFinished { job_id: second_job.clone() }],
            });
            let result = current_observation(db, &run, &wakeup, 1000)?.unwrap();
            assert_eq!(result.state, "timed_out");
            let members = result.members.unwrap();
            assert!(members[0].result.as_ref().unwrap().message.as_ref().unwrap().contains("checking the workspace quota"));
            assert!(members[1].result.is_none());

            let mut settled = outcome;
            settled.as_object_mut().unwrap().remove("diskRecovery");
            settled["receiptObservedAt"] = 1000.into();
            db.0.execute("UPDATE background_jobs SET outcome=? WHERE job_id=?",
                rusqlite::params![settled.to_string(), second_job])?;
            let result = current_observation(db, &run, &wakeup, 1000)?.unwrap();
            assert_eq!(result.state, "completed");
            let members = result.members.unwrap();
            assert!(members[0].result.is_some());
            assert_eq!(members[1].result.as_ref().unwrap().job_id.as_deref(), Some(second_job.as_str()));

            let condition = WaitCondition::Group {
                mode: "any".into(),
                conditions: vec![WaitCondition::JobFinished { job_id: job.to_owned() },
                    WaitCondition::Delay { seconds: 1 }],
            };
            // The job was still running when the delay won this wait. A
            // later completion must not change the durable group snapshot.
            wakeup.progress.observation = Some(group_result("completed", &condition, &[None, Some(time_result(1000))]));
            wakeup.condition = Some(condition);
            db.0.execute("UPDATE background_jobs SET outcome=json_remove(outcome,'$.diskRecovery') WHERE job_id=?", [&job])?;
            let result = current_observation(db, &run, &wakeup, 1001)?.unwrap();
            assert!(result.members.unwrap()[0].result.is_none());
            Ok(())
        }).await.unwrap();
    }

    #[test]
    fn tool_accepts_job_or_delay_and_rejects_grouped_time_all() {
        let schema = tool(&[], false)["inputSchema"].clone();
        let job = json!({"type":"job_finished","jobId":"77d595dc-97b7-4c13-923d-e163baf49ea8"});
        let mut request = json!({"conditions":[job,{"type":"delay","seconds":10}],"mode":"any","timeoutSeconds":60,"reason":"Measurement completion"});
        assert!(jsonschema::is_valid(&schema, &request));
        request["mode"] = "all".into();
        assert!(!jsonschema::is_valid(&schema, &request));
    }

    #[test]
    fn elapsed_group_member_uses_persisted_registration_time() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        let db = Db(&connection);
        let condition = WaitCondition::Delay { seconds: 10 };
        let created = now() - 20_000;
        let result = native_result(&db, &json!({}), &condition, created)
            .unwrap()
            .unwrap();
        assert_eq!(result.wake_at, Some(created + 10_000));
        assert!(
            native_result(&db, &json!({}), &condition, now())
                .unwrap()
                .is_none()
        );
    }
}
