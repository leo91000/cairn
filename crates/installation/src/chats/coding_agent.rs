//! Explicit recovery of a provider-blocked turn on another coding agent.
use super::{ChatExecution, chat, continue_run, handoff_context, is_compaction, view};
use crate::{
    config::now,
    error::{Error, Result, required},
    native::policy,
    provider::Provider,
    service::Service,
    store::Db,
    validation::text,
    worker::checkpoint::RunCheckpoint,
};
use cairn_contracts::EventKind;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};

pub(super) const RECEIPT_TTL_MS: i64 = 7 * 86_400_000;

pub(crate) fn progress(
    db: &Db<'_>,
    chat: &str,
) -> Result<Option<cairn_contracts::CodingAgentSwitch>> {
    db.engine_switch(chat)?
        .filter(|state| state.pending)
        .map(|state| {
            Ok(cairn_contracts::CodingAgentSwitch {
                automatic: super::fallback::automatic(&state).then_some(true),
                provider: serde_json::from_value(Value::from(state.provider))?,
                error: state.error,
            })
        })
        .transpose()
}

pub(crate) fn waiting_for_quota(reason: &str) -> bool {
    reason.starts_with("Usage exhausted.")
        || reason.starts_with("Waiting for a ") && reason.contains(" account with available usage.")
}

pub(crate) fn provider_blocked(db: &Db<'_>, run: &Value) -> Result<bool> {
    // A turn whose message went back to its author is over: the next message picks the agent.
    if run["environmentExpired"] == true || super::turn_returned(db, text(run, "chatId"))? {
        return Ok(false);
    }
    if is_compaction(run)
        || !run["cancelRequestedAt"].is_null()
        || RunCheckpoint::antigravity_replay_refused_in(db, run)?
        || RunCheckpoint::wait_launch_claimed_in(db, run)?
        || RunCheckpoint::native_replay_refused_in(db, text(run, "chatId"))?
    {
        return Ok(false);
    }
    let reason = text(run, "accountWaitReason");
    if matches!(text(run, "status"), "queued" | "running") {
        return Ok(waiting_for_quota(reason));
    }
    if run["status"] != "failed" {
        return Ok(false);
    }
    let message = text(run, "error");
    let retry = &run["retry"];
    let expired_retry = message == crate::run_retry::CHAT_RECOVERY_EXPIRED
        && retry["nextAttemptAt"].is_null()
        && crate::antigravity::recoverable_refusal(text(&retry["cause"], "message"));
    if Provider::of_run(run).ok() == Some(Provider::Antigravity)
        && (crate::antigravity::recoverable_refusal(message) || expired_retry)
    {
        return Ok(true);
    }
    if crate::run_output::exhausted_message(message) {
        return Ok(true);
    }
    // Inspect the same bounded recent history as the conversation card. A new
    // turn or recovery boundary prevents an old structured quota from resurfacing.
    let (events, _) = db.events_before(text(run, "chatId"), i64::MAX)?;
    for event in events.into_iter().rev() {
        let kind = event.kind.as_str();
        let turn_boundary = matches!(kind, "chat.user" | "turn.started" | "turn.completed");
        let execution_boundary = kind == "status"
            && matches!(
                event.text.as_str(),
                "queued" | "succeeded" | "cancelled" | "interrupted"
            );
        if turn_boundary || execution_boundary {
            return Ok(false);
        }
        if !matches!(kind, "turn.failed" | "error") {
            continue;
        }
        let payload: Value = event
            .payload
            .as_ref()
            .map(|raw| serde_json::from_str(raw.get()))
            .transpose()?
            .unwrap_or_else(|| json!({}));
        if !payload.is_object() {
            continue;
        }
        if let Some(reason) = crate::run_output::quota_message(kind, &payload, &event.text) {
            return Ok(reason == message);
        }
    }
    Ok(false)
}

struct Choice {
    provider: Provider,
    model: String,
}

fn available(account: &cairn_contracts::CodingAgentAccount) -> bool {
    matches!(
        account.status,
        cairn_contracts::AccountStatus::Next
            | cairn_contracts::AccountStatus::Ready
            | cairn_contracts::AccountStatus::Low
            | cairn_contracts::AccountStatus::Full
    )
}

fn selection(agent: &Value, provider: Provider, model: &str) -> Value {
    let mut agent = agent.clone();
    agent["provider"] = provider.as_str().into();
    agent["model"] = model.into();
    agent["reasoning"] = "".into();
    agent["speed"] = "".into();
    agent
}

async fn choices(s: &Service, agent: &Value) -> Result<Vec<Choice>> {
    if Provider::of_agent(agent)? == Provider::Acp {
        return Ok(Vec::new());
    }
    let accounts = s.accounts.list(s).await?;
    let mut choices = Vec::new();
    for provider in Provider::ALL {
        if provider == Provider::Acp
            || provider.as_str() == text(agent, "provider")
            || !accounts
                .iter()
                .any(|account| account.provider == provider.into() && available(account))
        {
            continue;
        }
        let model = if provider == Provider::Opencode {
            // OpenCode cannot implement another engine's sandbox. Never broaden access.
            if crate::service::policy(agent)["sandbox"] != "yolo" {
                continue;
            }
            let Ok(Ok(catalog)) =
                tokio::time::timeout(std::time::Duration::from_secs(3), s.opencode.models(s)).await
            else {
                continue;
            };
            let agent_id = text(agent, "id").to_owned();
            let preferred = s
                .store
                .read(move |db| {
                    let configuration =
                        crate::coding_agent_configuration::snapshot(db, provider, &agent_id)?;
                    let value = crate::coding_agent_configuration::parse(
                        provider,
                        &configuration.document,
                    )?;
                    Ok(text(&value, "model").to_owned())
                })
                .await?;
            let route_available = |route: &Value| {
                route["hidden"] != true
                    && accounts.iter().any(|account| {
                        account.provider == cairn_contracts::AgentProvider::Opencode
                            && available(account)
                            && account.model_provider.as_deref() == route["provider"].as_str()
                    })
            };
            let models = catalog["models"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|model| {
                    model["routes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(&route_available)
                })
                .collect::<Vec<_>>();
            if !preferred.is_empty() {
                let offered = models.iter().any(|model| {
                    model["model"] == preferred
                        || model["routes"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|route| route["model"] == preferred && route_available(route))
                });
                if !offered {
                    continue;
                }
                preferred
            } else {
                let Some(model) = models
                    .iter()
                    .find(|model| model["isDefault"] == true)
                    .or_else(|| models.first())
                else {
                    continue;
                };
                text(model, "model").to_owned()
            }
        } else {
            String::new()
        };
        if provider
            .adapter()
            .validate_agent(&selection(agent, provider, &model))
            .is_ok()
        {
            choices.push(Choice { provider, model });
        }
    }
    Ok(choices)
}

pub(crate) async fn options_live(
    s: &Service,
    id: &str,
    authorize: crate::authorization::Authorization,
) -> Result<Value> {
    authorize.recheck().await?;
    let id = id.to_owned();
    let proof = authorize.clone();
    let (run, pending, eligible) = s
        .store
        .read(move |db| {
            authorize.authorize(db)?;
            let chat = chat(db, &id)?;
            super::require_active(&chat)?;
            let run = db.run(&id)?.unwrap_or(Value::Null);
            let eligible = provider_blocked(db, &run)?;
            Ok((run, progress(db, &id)?, eligible))
        })
        .await?;
    let available = if eligible {
        choices(s, &run["snapshot"]["agent"]).await?
    } else {
        Vec::new()
    };
    // A plan turn only moves to a coding agent that can keep its boundary.
    let planning = super::planning(&run);
    let available = available
        .into_iter()
        .filter(|choice| !planning || choice.provider.adapter().plan_turns())
        .map(|choice| {
            json!({
                "provider": choice.provider.as_str(),
                "label": choice.provider.label(),
            })
        })
        .collect::<Vec<_>>();
    proof.recheck().await?;
    Ok(json!({
        "turnId": run["chatExecution"]["messageId"],
        "provider": run["snapshot"]["agent"]["provider"],
        "choices": available,
        "switching": pending,
    }))
}

impl Service {
    pub(crate) async fn switch_chat_coding_agent_live(
        &self,
        input: Value,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        authorize.recheck().await?;
        let input: cairn_contracts::SwitchChatCodingAgentInput =
            serde_json::from_value(input).map_err(|e| Error::bad(e.to_string()))?;
        if input.turn_id.is_empty() || input.turn_id.chars().count() > 200 {
            return Err(Error::bad("Invalid turn identifier."));
        }
        let input = serde_json::to_value(input)?;
        let target = Provider::parse(text(&input, "provider"))?;
        let origin = policy::origin();
        let writer = crate::conversation_writers::EntryWriter::of(&origin);
        if origin.known() {
            policy::refresh_chat(self, text(&input, "chatId")).await?;
        }
        let check = authorize.clone();
        let chat_id = text(&input, "chatId").to_owned();
        let agent = self
            .store
            .read(move |db| {
                check.authorize(db)?;
                let _chat = chat(db, &chat_id)?;
                let run = required(db.run(&chat_id)?, "Execution not found")?;
                Ok(run["snapshot"]["agent"].clone())
            })
            .await?;
        let available = choices(self, &agent).await?;
        let active = self.worker.active.lock().await;
        authorize.recheck().await?;
        let saved = input.clone();
        let result = self
            .store
            .transaction(move |db| {
                authorize.authorize(db)?;
                let id = text(&saved, "chatId");
                let chat = chat(db, id)?;
                super::require_active(&chat)?;
                let current = db.engine_switch(id)?;
                let receipt = db.engine_switch_receipt(id, text(&saved, "requestId"))?;
                if let Some(previous) = receipt {
                    if previous.provider != text(&saved, "provider")
                        || previous.turn_id != text(&saved, "turnId")
                    {
                        return Err(Error::conflict("This switch identity was already used."));
                    }
                    let stopping_previous = current.as_ref().is_some_and(|value| {
                        value.request_id == text(&saved, "requestId") && value.pending
                    });
                    return Ok((view(db, chat)?, stopping_previous));
                }
                if current.is_some_and(|value| value.pending) {
                    return Err(Error::conflict("A coding agent switch is already in progress."));
                }
                let Some(choice) = available.iter().find(|choice| choice.provider == target) else {
                    return Err(Error::conflict(
                        "This coding agent is unavailable for this conversation. Choose another or manage accounts.",
                    ));
                };
                let run = required(db.run(id)?, "Execution not found")?;
                if run["chatExecution"]["messageId"] != saved["turnId"]
                    || !provider_blocked(db, &run)?
                {
                    return Err(Error::conflict(
                        "This turn is no longer blocked by the coding agent. Refresh the conversation.",
                    ));
                }
                if Provider::of_run(&run)? == target {
                    return Err(Error::bad("Choose a different coding agent."));
                }
                if super::planning(&run) {
                    super::require_plan_turns(target)?;
                }
                let replacement = selection(&run["snapshot"]["agent"], target, &choice.model);
                target.adapter().validate_agent(&replacement)?;
                policy::authorize_chat_in(db, id, &origin)?;
                let pending = super::engine_switch::EngineSwitch {
                    chat_id: id.to_owned(),
                    request_id: text(&saved, "requestId").to_owned(),
                    turn_id: text(&saved, "turnId").to_owned(),
                    provider: target.as_str().to_owned(),
                    model: choice.model.clone(),
                    pending: true,
                    error: None,
                    retry_at: None,
                    receipt_expires_at: now() + RECEIPT_TTL_MS,
                    current_expires_at: None,
                };
                db.save_engine_switch(&pending)?;
                crate::delegation::comparison::record_selection(db, id)?;
                // The requester chose the instructions this conversation will follow.
                // Retain that entry with acceptance, before recovery can retry or crash.
                crate::conversation_writers::record_entry(db, id, &writer)?;
                db.change_run(
                    id,
                    crate::runs::RunChanges::cancel_requested_at(Some(now())),
                )?;
                db.event(
                    id,
                    &EventKind::Status,
                    &format!("Switching coding agent to {}", target.label()),
                    None,
                )?;
                Ok((view(db, super::chat(db, id)?)?, true))
            })
            .await?;
        if result.1
            && let Some(cancel) = active.get(text(&input, "chatId"))
        {
            cancel.cancel();
        }
        self.worker.notify();
        Ok(result.0)
    }
}

/// Recover accepted switches after restart. The per-run preparation lock excludes both
/// competing switch tasks and ordinary admission while the old execution is fenced.
pub(crate) async fn tick(s: &Arc<Service>, active: &HashSet<String>) -> Result<()> {
    let switches = s.store.read(|db| db.due_engine_switches(now())).await?;
    for pending in switches {
        let id = &pending.chat_id;
        if active.contains(id) {
            continue;
        }

        let lock = s.worker.run_preparation_lock(id).await;
        let Ok(guard) = lock.try_lock_owned() else {
            continue;
        };
        let (s, id) = (s.clone(), id.to_owned());
        s.worker.clone().spawn_recovery(async move {
            let _guard = guard;
            if s.shutdown.is_cancelled() || s.worker.active.lock().await.contains_key(&id) {
                return;
            }
            let result = advance(&s, &id, &pending).await;
            if let Err(error) = result {
                let message = if error.status < 500 {
                    error.message
                } else {
                    "Waiting for the previous execution to stop. Your work is preserved.".into()
                };
                let _ = s
                    .store
                    .transaction(move |db| {
                        let Some(mut current) = db
                            .engine_switch(&id)?
                            .filter(|value| same_pending_request(value, &pending))
                        else {
                            return Ok(());
                        };
                        current.error = Some(message);
                        current.retry_at = Some(now() + 2_000);
                        db.save_engine_switch(&current)
                    })
                    .await;
            } else {
                s.worker.notify();
            }
        });
    }
    Ok(())
}

async fn advance(
    s: &Service,
    id: &str,
    pending: &super::engine_switch::EngineSwitch,
) -> Result<()> {
    let Some(run) = pending_run(s, id, pending).await? else {
        return Ok(());
    };
    crate::recovery::fence(s, &run).await?;
    if pending_run(s, id, pending).await?.is_none() {
        return Ok(());
    }
    s.accounts.recover_run(s, &run).await?;
    if pending_run(s, id, pending).await?.is_none() {
        return Ok(());
    }
    let (id, pending) = (id.to_owned(), pending.clone());
    s.store
        .transaction(move |db| {
            let Some(mut current) = db
                .engine_switch(&id)?
                .filter(|p| same_pending_request(p, &pending))
            else {
                return Ok(());
            };
            let (chat, run) = pending_turn(db, &id, &current.turn_id)?;
            let mut fallback = super::fallback::automatic(&pending)
                .then(|| super::fallback::applied(&run))
                .flatten();
            // The provider ended this turn before the switch was accepted, and its
            // environment is fenced: its input is no longer uncertain.
            if fallback.is_some()
                && let Some(mut saved) = RunCheckpoint::load_in(db, &id)?
                && saved.retire_ended_turn()
            {
                saved.store_in(db, &id)?;
            }
            if RunCheckpoint::antigravity_replay_refused_in(db, &run)?
                || RunCheckpoint::wait_launch_claimed_in(db, &run)?
                || RunCheckpoint::native_replay_refused_in(db, &id)?
            {
                if fallback.is_some() {
                    super::fallback::undo(db, &id)?;
                }
                return settle_in(db, current);
            }
            let target = Provider::parse(&pending.provider)?;
            let mut snapshot = run.clone();
            let agent = &run["snapshot"]["agent"];
            let (agent, message) = match &fallback {
                Some(applied) => (
                    super::fallback::selection(agent, &applied.to)?,
                    serde_json::to_value(&applied.to)?,
                ),
                None => (
                    selection(agent, target, &pending.model),
                    json!({ "model": pending.model }),
                ),
            };
            snapshot["snapshot"]["agent"] = agent;
            crate::coding_agent_configuration::freeze_message(
                db,
                &mut snapshot,
                Some(&run),
                &message,
            )?;
            target
                .adapter()
                .validate_agent(&snapshot["snapshot"]["agent"])?;
            let live = required(
                db.agent_snapshot(text(&chat, "agentId"))?,
                "Agent not found",
            )?;
            if !crate::service::covers(&live, &snapshot["snapshot"]["agent"]) {
                return Err(Error::conflict(
                    "Agent access changed. Review its permissions before resuming.",
                ));
            }
            let run_id = text(&run, "chatId");
            let same_provider = Provider::of_run(&run).is_ok_and(|provider| provider == target);
            // Another model of the same coding agent resumes its session, which already
            // holds the history.
            let resumes = fallback.is_some() && same_provider && run["sessionId"].is_string();
            // A turn still waiting for its first account has no checkpoint. It must say that it
            // never launched: with the same coding agent, nothing else would.
            let mut checkpoint = RunCheckpoint::load_in(db, run_id)?.unwrap_or_else(|| {
                RunCheckpoint::fresh(crate::run_limits::budget_ms(&snapshot["snapshot"]["agent"]))
            });
            checkpoint.retry_cause = Some(None);
            checkpoint.last_error = Some(None);
            checkpoint.store_in(db, run_id)?;
            let execution = ChatExecution {
                message_id: text(&run["chatExecution"], "messageId").to_owned(),
                text: text(&run["chatExecution"], "text").to_owned(),
                attachments: serde_json::from_value(run["chatExecution"]["attachments"].clone())?,
                recovery: true,
                // continue_run builds the handoff for a provider change. A persisted
                // same-provider request can keep its session and still needs history.
                context: if !same_provider || resumes {
                    None
                } else {
                    Some(handoff_context(db, run_id)?)
                },
                // The switched turn keeps its plan boundary, or the restore after one.
                plan: super::planning(&run),
                after_plan: run["chatExecution"]["afterPlan"] == true,
                operation: None,
                previous: None,
            };
            continue_run(
                db,
                &serde_json::from_value(chat.clone())?,
                &run,
                &snapshot,
                execution,
                None,
            )?;
            crate::conversation_writers::record_relaunch(db, run_id, text(&chat, "id"))?;
            if let Some(applied) = &mut fallback {
                applied.relaunched(text(&snapshot["snapshot"]["agent"], "model"));
                super::fallback::carry_queue(db, &id, &current.turn_id, applied)?;
            }
            db.change_run(
                run_id,
                crate::runs::RunChanges {
                    account_wait_reason: Some(None),
                    account_required: Some(None),
                    account_id: Some(None),
                    account_name: Some(None),
                    retry: Some(None),
                    boundary: fallback.map(|applied| json!({ super::fallback::BOUNDARY: applied })),
                    ..Default::default()
                },
            )?;
            current.pending = false;
            current.error = None;
            current.current_expires_at = Some(now() + RECEIPT_TTL_MS);
            db.save_engine_switch(&current)?;
            db.event(run_id, &EventKind::Status, "queued", None)?;
            Ok(())
        })
        .await
}

pub(crate) fn pending_for_run(db: &Db<'_>, chat_id: &str) -> Result<bool> {
    Ok(db
        .engine_switch(chat_id)?
        .is_some_and(|state| state.pending))
}

/// Drops the switch someone stopped before it ended.
pub(crate) fn cancel_in(db: &Db<'_>, chat_id: &str) -> Result<()> {
    match db.engine_switch(chat_id)? {
        // Its turn did not move: once resumed, it can still continue on the fallback.
        Some(state) if state.pending && super::fallback::automatic(&state) => {
            db.forget_engine_switch(&state)?;
            super::fallback::undo(db, chat_id)
        }
        Some(state) => settle_in(db, state),
        None => Ok(()),
    }
}

fn settle_in(db: &Db<'_>, mut state: super::engine_switch::EngineSwitch) -> Result<()> {
    state.pending = false;
    state.error = None;
    state.current_expires_at = Some(now() + RECEIPT_TTL_MS);
    db.save_engine_switch(&state)
}

async fn pending_run(
    s: &Service,
    id: &str,
    pending: &super::engine_switch::EngineSwitch,
) -> Result<Option<Value>> {
    let (id, pending) = (id.to_owned(), pending.clone());
    s.store
        .read(move |db| {
            let Some(current) = db
                .engine_switch(&id)?
                .filter(|current| same_pending_request(current, &pending))
            else {
                return Ok(None);
            };
            // A previous recovery may have scheduled a retry between the
            // candidate read and acquisition of the preparation lock.
            if current.retry_at.is_some_and(|at| at > now()) {
                return Ok(None);
            }

            let (_, run) = pending_turn(db, &id, &current.turn_id)?;
            Ok(Some(run))
        })
        .await
}

fn pending_turn(db: &Db<'_>, id: &str, turn_id: &str) -> Result<(Value, Value)> {
    let chat = chat(db, id)?;
    super::require_active(&chat)?;
    if chat["cancelledByDeletion"] == true {
        return Err(Error::conflict("The conversation changed while switching."));
    }

    let run = required(db.run(id)?, "Execution not found")?;
    if run["chatExecution"]["messageId"].as_str() != Some(turn_id) {
        return Err(Error::conflict("The pending turn changed."));
    }
    Ok((chat, run))
}

fn same_pending_request(
    current: &super::engine_switch::EngineSwitch,
    expected: &super::engine_switch::EngineSwitch,
) -> bool {
    current.pending
        && current.request_id == expected.request_id
        && current.turn_id == expected.turn_id
        && current.provider == expected.provider
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chats::engine_switch::EngineSwitch;

    fn pending(chat: &str) -> EngineSwitch {
        EngineSwitch {
            chat_id: chat.into(),
            request_id: "request".into(),
            turn_id: "turn".into(),
            provider: "codex".into(),
            model: "model".into(),
            pending: true,
            error: None,
            retry_at: None,
            receipt_expires_at: now() + RECEIPT_TTL_MS,
            current_expires_at: None,
        }
    }

    #[tokio::test]
    async fn recovery_selects_only_due_current_switches_in_conversation_order() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let at = now() + 60_000;
                for id in [
                    "a", "b", "z", "later", "expired", "done", "deleted", "purging", "none",
                ] {
                    let lifecycle = match id {
                        "deleted" | "purging" => id,
                        _ => "active",
                    };
                    db.save_conversation_boundary(&json!({
                        "id": id,
                        "lifecycle": lifecycle,
                        "paused": id == "b",
                    }))?;

                    let mut switch = pending(id);
                    match id {
                        "none" => continue,
                        "a" => switch.retry_at = Some(at),
                        "b" => switch.current_expires_at = Some(at + 1),
                        "z" => switch.receipt_expires_at = at - 1,
                        "later" => switch.retry_at = Some(at + 1),
                        "expired" => switch.current_expires_at = Some(at),
                        "done" => {
                            db.save_engine_switch(&switch)?;
                            switch.request_id = "replacement".into();
                            switch.pending = false;
                        }
                        _ => {}
                    }
                    db.save_engine_switch(&switch)?;
                }
                db.0.execute(
                    "UPDATE conversations SET persisted_at = CASE WHEN id='z' THEN 2 ELSE 1 END",
                    [],
                )?;

                let switches = db.due_engine_switches(at)?;
                let ids: Vec<_> = switches.iter().map(|s| s.chat_id.as_str()).collect();
                assert_eq!(ids, ["z", "a", "b"]);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn recovery_respects_backoff_scheduled_after_selection() {
        let root = tempfile::tempdir().unwrap();
        let s = Service::new(crate::config::Config::for_test(root.path()))
            .await
            .unwrap();
        let selected = s
            .store
            .transaction(|db| {
                db.save_conversation_boundary(&json!({ "id": "chat" }))?;
                let mut switch = pending("chat");
                db.save_engine_switch(&switch)?;
                let selected = db.due_engine_switches(now())?.pop().unwrap();

                switch.retry_at = Some(now() + 60_000);
                db.save_engine_switch(&switch)?;
                Ok(selected)
            })
            .await
            .unwrap();

        assert!(pending_run(&s, "chat", &selected).await.unwrap().is_none());
    }
}
