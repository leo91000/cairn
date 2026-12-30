//! Automatic continuation of a turn on its agent's fallback model (ADR-0111).
//!
//! The switch itself is the one a person can ask for when a quota blocks a turn: it is
//! accepted durably, fences the previous execution and relaunches the same turn.
use super::{
    Message, coding_agent::RECEIPT_TTL_MS, engine_switch::EngineSwitch, is_compaction, planning,
    turns::set_speed,
};
use crate::{
    accounts::Unavailable,
    config::now,
    error::{Error, Result},
    provider::Provider,
    service::Service,
    store::Db,
    validation::text,
    worker::checkpoint::RunCheckpoint,
};
use cairn_contracts::{AgentFallback, ChatFallback, ChatFallbackReason, EventKind, MessageStatus};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Where the run keeps its last automatic switch.
pub(super) const BOUNDARY: &str = "codingAgentFallback";

const REQUEST: &str = "fallback:";

/// How the reason of [`Outcome::Unavailable`] starts, after the wait it is added to.
pub(crate) const SECOND_REASON: &str = "The fallback, ";

/// What moved a conversation, from acceptance until it leaves the fallback.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Applied {
    pub(super) from: ChatFallback,
    pub(super) to: AgentFallback,
    /// Whether the turn was relaunched on the fallback.
    pub(super) active: bool,
    /// The earlier switch the conversation still runs on, until this one relaunches the turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous: Option<Box<Applied>>,
}

impl Applied {
    /// The turn runs on the fallback from now on, with `model` once its defaults are resolved.
    pub(super) fn relaunched(&mut self, model: &str) {
        self.active = true;
        self.to.model = model.to_owned();
        self.previous = None;
    }
}

/// Why a turn may continue elsewhere.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cause {
    /// No account can take the turn, which waits.
    Waiting,
    /// The provider ended the turn because its account reached its limit.
    Ended,
}

pub(crate) enum Outcome {
    /// The turn has no fallback to continue on, or its own accounts can still run it.
    Unchanged,
    /// The switch is accepted. The current execution stops and the turn starts again.
    Started,
    /// The fallback cannot run now either, for the reason to show.
    Unavailable(String),
}

#[derive(PartialEq)]
struct Candidate {
    turn_id: String,
    from: AgentFallback,
    to: AgentFallback,
}

pub(super) fn automatic(switch: &EngineSwitch) -> bool {
    switch.request_id.starts_with(REQUEST)
}

/// Whether an automatic switch may have changed the choices of this conversation's messages.
pub(super) fn moved(db: &Db<'_>, chat: &str) -> Result<bool> {
    db.engine_switched_by(chat, REQUEST)
}

/// The agent as it runs on `choice`, with the same access.
pub(crate) fn selection(agent: &Value, choice: &AgentFallback) -> Result<Value> {
    let mut agent = agent.clone();
    agent["provider"] = serde_json::to_value(choice.provider)?;
    agent["model"] = choice.model.as_str().into();
    agent["reasoning"] = choice.reasoning.as_str().into();
    set_speed(&mut agent, &choice.speed);
    Ok(agent)
}

/// The fallback saved on this conversation's agent, with the choices it leaves to its
/// defaults.
pub(super) fn configured_in(db: &Db<'_>, chat_id: &str) -> Result<Option<AgentFallback>> {
    let Some(chat) = db.conversation(chat_id)? else {
        return Ok(None);
    };
    if chat.lifecycle != cairn_contracts::ConversationLifecycle::Active
        || chat.cancelled_by_deletion
    {
        return Ok(None);
    }
    let Some(saved) = db
        .kv_as::<AgentFallback>(&format!("agent-fallback:{}", chat.agent_id))?
        .filter(|fallback| fallback.provider.is_some())
    else {
        return Ok(None);
    };
    // The live profile can change providers while the conversation keeps its
    // original ACP instance. Never move a pinned turn onto the new fallback.
    if saved.provider == Some(cairn_contracts::AgentProvider::Acp)
        || db
            .run(chat_id)?
            .is_some_and(|run| run["snapshot"]["agent"]["provider"] == "acp")
    {
        return Ok(None);
    }
    crate::coding_agent_configuration::resolve_fallback(db, &chat.agent_id, &saved).map(Some)
}

pub(crate) async fn configured(s: &Service, chat: &str) -> Result<bool> {
    let chat = chat.to_owned();
    s.store
        .read(move |db| Ok(configured_in(db, &chat)?.is_some()))
        .await
}

/// The turn and the models it would leave and join, when nothing forbids running its
/// message again on another one.
fn candidate(db: &Db<'_>, id: &str, cause: Cause, configured: bool) -> Result<Option<Candidate>> {
    let Some(to) = configured_in(db, id)? else {
        return Ok(None);
    };
    let Some(target) = to.provider.map(Provider::from) else {
        return Ok(None);
    };
    let Some(run) = db.run(id)? else {
        return Ok(None);
    };
    let Some(turn_id) = run["chatExecution"]["messageId"]
        .as_str()
        .filter(|turn| !turn.is_empty())
        .map(str::to_owned)
    else {
        return Ok(None);
    };
    if !matches!(text(&run, "status"), "queued" | "running")
        || !run["cancelRequestedAt"].is_null()
        || is_compaction(&run)
        || super::turn_returned(db, id)?
        || crate::environment_expiration::pending(db, id)?
        || super::coding_agent::pending_for_run(db, id)?
        // One automatic switch per turn: a person who left the fallback meanwhile decided.
        || db.engine_switch_receipt(id, &format!("{REQUEST}{turn_id}"))?.is_some()
    {
        return Ok(None);
    }
    if let Some(saved) = RunCheckpoint::load_in(db, id)? {
        let ended = cause == Cause::Ended && saved.ended_by_provider();
        if saved.antigravity_replay_refused(Some(&turn_id))
            || saved.stop_refuses_antigravity_replay(&turn_id)
            || saved.wait_launch_claimed(&run)
            || (saved.native_replay_refused() && !ended)
        {
            return Ok(None);
        }
    }
    let agent = &run["snapshot"]["agent"];
    let source = Provider::of_run(&run)?;
    let from = AgentFallback {
        provider: Some(source.into()),
        model: text(agent, "model").into(),
        reasoning: text(agent, "reasoning").into(),
        speed: text(agent, "speed").into(),
    };
    // With one coding agent, only two named models are certain to differ.
    if source == target && (from.model.is_empty() || to.model.is_empty() || from.model == to.model)
    {
        return Ok(None);
    }
    if planning(&run) && !target.adapter().plan_turns() {
        return Ok(None);
    }
    let replacement = selection(agent, &to)?;
    let live = db.agent_snapshot(text(agent, "id"))?;
    if target.adapter().validate_agent(&replacement).is_err()
        || !live.is_some_and(|live| crate::service::covers(&live, &replacement))
        || crate::nodes::placement::strands(db, &run, &replacement, configured)?
    {
        return Ok(None);
    }
    Ok(Some(Candidate { turn_id, from, to }))
}

/// Moves the current turn of `id` to its agent's fallback when no account can run its model.
/// Full slots, unknown usage and momentary refusals never move it.
pub(crate) async fn start(s: &Service, id: &str, cause: Cause) -> Result<Outcome> {
    let key = id.to_owned();
    let configured = !s.config.runner_url.is_empty();
    let Some(selected) = s
        .store
        .read(move |db| candidate(db, &key, cause, configured))
        .await?
    else {
        return Ok(Outcome::Unchanged);
    };
    let Some(unavailable) = unavailable(s, &selected.from).await? else {
        return Ok(Outcome::Unchanged);
    };
    let provider = target(&selected.to)?;
    // A move happens once: only to a model that can take the turn as soon as a slot frees.
    if let Some(second) = s
        .accounts
        .not_ready(s, provider, &selected.to.model)
        .await?
    {
        return Ok(Outcome::Unavailable(format!(
            "{SECOND_REASON}{}, is not available either: {second}.",
            provider.label(),
        )));
    }
    let source = target(&selected.from)?;
    let mut applied = Applied {
        from: ChatFallback {
            provider: source.into(),
            model: selected.from.model.clone(),
            reasoning: selected.from.reasoning.clone(),
            speed: selected.from.speed.clone(),
            reason: match unavailable {
                Unavailable::Usage => ChatFallbackReason::Usage,
                Unavailable::Account => ChatFallbackReason::Account,
                Unavailable::Model => ChatFallbackReason::Model,
            },
            at: now(),
        },
        to: selected.to.clone(),
        active: false,
        previous: None,
    };
    let message = format!(
        "{}: {}. Switching to the agent's fallback, {}.",
        source.label(),
        unavailable.explanation(),
        provider.label(),
    );
    let chat_id = id.to_owned();
    // As for a person's switch: hold the execution's token until the choice is durable.
    let active = s.worker.active.lock().await;
    let started = s
        .store
        .transaction(move |db| {
            if candidate(db, &chat_id, cause, configured)?.as_ref() != Some(&selected) {
                return Ok(false);
            }
            db.save_engine_switch(&EngineSwitch {
                chat_id: chat_id.clone(),
                request_id: format!("{REQUEST}{}", selected.turn_id),
                turn_id: selected.turn_id.clone(),
                provider: provider.as_str().to_owned(),
                model: selected.to.model.clone(),
                pending: true,
                error: None,
                retry_at: None,
                receipt_expires_at: now() + RECEIPT_TTL_MS,
                current_expires_at: None,
            })?;
            applied.previous = db
                .run(&chat_id)?
                .as_ref()
                .and_then(applied_before)
                .map(Box::new);
            db.change_run(
                &chat_id,
                crate::runs::RunChanges {
                    cancel_requested_at: Some(Some(now())),
                    boundary: Some(json!({ BOUNDARY: applied })),
                    ..Default::default()
                },
            )?;
            // A failure that ended the attempt did not end the turn.
            let moving = json!({ super::continuation::SWITCHED_TURN: selected.turn_id });
            db.event(&chat_id, &EventKind::Status, &message, Some(&moving))?;
            Ok(true)
        })
        .await?;
    if !started {
        return Ok(Outcome::Unchanged);
    }
    if let Some(cancel) = active.get(id) {
        cancel.cancel();
    }
    drop(active);
    s.worker.notify();
    Ok(Outcome::Started)
}

fn target(choice: &AgentFallback) -> Result<Provider> {
    choice
        .provider
        .map(Provider::from)
        .ok_or_else(|| Error::bad("Choose a coding agent for the fallback."))
}

async fn unavailable(s: &Service, choice: &AgentFallback) -> Result<Option<Unavailable>> {
    s.accounts
        .unavailable(s, target(choice)?, &choice.model)
        .await
}

pub(super) fn applied(run: &Value) -> Option<Applied> {
    serde_json::from_value(run[BOUNDARY].clone()).ok()
}

/// Forgets a switch that ended before it relaunched its turn: the conversation runs where it
/// did, and still says so when an earlier switch brought it there.
pub(super) fn undo(db: &Db<'_>, chat: &str) -> Result<()> {
    let Some(applied) = db
        .run(chat)?
        .as_ref()
        .and_then(applied)
        .filter(|applied| !applied.active)
    else {
        return Ok(());
    };
    db.change_run(
        chat,
        crate::runs::RunChanges {
            boundary: Some(json!({ BOUNDARY: applied.previous })),
            ..Default::default()
        },
    )?;
    Ok(())
}

/// Messages waiting at the switch name the model they were written for. One written for the
/// model that stopped follows the conversation, as does the turn's own, which can still come
/// back to its author. Any other choice stays, as does a plan the fallback cannot keep.
pub(super) fn carry_queue(db: &Db<'_>, chat: &str, turn: &str, applied: &Applied) -> Result<()> {
    crate::delegation::comparison::record_selection(db, chat)?;
    let from = &applied.from;
    let source = Provider::from(from.provider);
    let fallback = target(&applied.to)?;
    // A message without a coding agent runs on the one named ahead of it.
    let mut ahead = source.as_str().to_owned();
    for mut message in db.conversation_messages(chat)? {
        if !matches!(
            message.status,
            MessageStatus::Queued | MessageStatus::Sending
        ) {
            continue;
        }
        if !message.provider.is_empty() {
            ahead.clone_from(&message.provider);
        }
        if ahead != source.as_str() {
            continue;
        }
        let before = message.clone();
        let named = !message.provider.is_empty();
        let first = message.model.is_empty() || message.model == from.model;
        if !first {
            // Its model belongs to the coding agent the conversation leaves.
            message.provider = source.as_str().into();
        } else if message.plan && !fallback.adapter().plan_turns() {
            message.provider = source.as_str().into();
            if message.model.is_empty() {
                message.model.clone_from(&from.model);
                if message.reasoning.is_empty() {
                    message.reasoning.clone_from(&from.reasoning);
                }
                if message.speed.is_empty() {
                    message.speed.clone_from(&from.speed);
                }
            }
        } else if named || !message.model.is_empty() {
            // Named, or a message ahead of it that keeps its own choice would lend it.
            message.provider = fallback.as_str().into();
            message.model.clone_from(&applied.to.model);
            message.reasoning.clone_from(&applied.to.reasoning);
            message.speed.clone_from(&applied.to.speed);
        } else {
            message.reasoning.clear();
            message.speed.clear();
        }
        db.save_message(&message)?;
        crate::conversation_writers::keep_attestation(db, &before, &message)?;
        if message.id == turn {
            keep_frozen(db, chat, &before, &message)?;
        }
    }
    Ok(())
}

/// The turn still runs the message it froze: resuming it must not find another one.
fn keep_frozen(db: &Db<'_>, chat: &str, before: &Message, after: &Message) -> Result<()> {
    let frozen = crate::conversation_writers::entry_digest(before)?;
    if db
        .run(chat)?
        .is_some_and(|run| run["chatMessageDigest"] == frozen.as_str())
    {
        let digest = crate::conversation_writers::entry_digest(after)?;
        db.change_run(
            chat,
            crate::runs::RunChanges {
                boundary: Some(json!({ "chatMessageDigest": digest })),
                ..Default::default()
            },
        )?;
    }
    Ok(())
}

/// Whether this choice is the fallback `applied` moved the conversation to.
fn joins(applied: &Applied, provider: Option<Provider>, model: &str) -> bool {
    let provider = provider.map(Into::into);
    provider == applied.to.provider
        && (provider != Some(applied.from.provider) || model == applied.to.model)
}

/// Whether `agent` still runs on the fallback `applied` moved the conversation to.
fn stays(applied: &Applied, agent: &Value) -> bool {
    joins(
        applied,
        Provider::of_agent(agent).ok(),
        text(agent, "model"),
    )
}

/// The boundary of the next turn. The conversation forgets the fallback once it leaves it,
/// unless a waiting message brings it back there.
pub(super) fn carried(db: &Db<'_>, chat: &str, run: &Value, next: &Value) -> Result<Value> {
    let Some(applied) = applied_before(run) else {
        return Ok(Value::Null);
    };
    let kept = stays(&applied, next)
        || db.conversation_messages(chat)?.iter().any(|message| {
            message.status == MessageStatus::Queued
                && joins(
                    &applied,
                    Provider::parse(&message.provider).ok(),
                    &message.model,
                )
        });
    Ok(if kept {
        serde_json::to_value(applied)?
    } else {
        Value::Null
    })
}

/// The last switch that relaunched its turn on the fallback.
fn applied_before(run: &Value) -> Option<Applied> {
    applied(run).filter(|applied| applied.active)
}

/// The switch that brought the conversation where it runs.
fn current(run: &Value) -> Option<Applied> {
    applied_before(run).filter(|applied| stays(applied, &run["snapshot"]["agent"]))
}

/// The model to go back to, while the conversation runs on its agent's fallback.
pub(super) fn view(run: &Value) -> Option<ChatFallback> {
    current(run).map(|applied| applied.from)
}
