use super::{ResumeSelectionContext, Worker, checkpoint::RunCheckpoint};
use crate::{
    config::now,
    error::{Error, Result, required},
    run_status::RunStatus,
    service::Service,
    store::Db,
    validation::text,
};
use cairn_contracts::{
    ChatExecution, ConversationSnapshot, EventKind, ExecutionState, MessageStatus,
    ResumeExecutionSelection,
};
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) enum ChatStop {
    Pause,
    Delete { confirmed: bool },
}

impl Worker {
    pub async fn cancel(&self, s: &Service, id: &str) -> Result<()> {
        self.cancel_live(s, id, crate::authorization::Authorization::default())
            .await
    }

    pub(crate) async fn cancel_live(
        &self,
        s: &Service,
        id: &str,
        authorize: crate::authorization::Authorization,
    ) -> Result<()> {
        authorize.recheck().await?;
        let active = self.active.lock().await;
        authorize.recheck().await?;
        let is_active = active.contains_key(id);
        let run_id = id.to_owned();
        s.store
            .transaction(move |db| {
                authorize.authorize(db)?;
                request_cancel(db, &run_id, is_active)
            })
            .await?;
        s.accepted_jobs.revoke_run(id);
        if let Some(cancel) = active.get(id) {
            cancel.cancel();
        }
        self.notify();
        Ok(())
    }

    /// Pauses queued follow-ups and stops the chat's current turn together.
    pub(crate) async fn stop_chat_authorized<F>(
        self: &Arc<Self>,
        s: &Service,
        id: &str,
        authorize: F,
    ) -> Result<Value>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        self.stop_chat_live(s, id, crate::authorization::Authorization::once(authorize))
            .await
    }

    pub(crate) async fn stop_chat_live(
        self: &Arc<Self>,
        s: &Service,
        id: &str,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        self.commit_chat_stop(s, id, authorize, ChatStop::Pause)
            .await
    }

    pub(crate) async fn commit_chat_stop(
        self: &Arc<Self>,
        s: &Service,
        id: &str,
        authorize: crate::authorization::Authorization,
        action: ChatStop,
    ) -> Result<Value> {
        // Live delegation checks may contact a plugin. Never hold the global
        // worker lock during that lookup. Refresh again if we had to wait.
        let active = loop {
            authorize.recheck().await?;
            if let Ok(active) = self.active.clone().try_lock_owned() {
                break active;
            }
            // Keep our FIFO position when all checks run in the transaction.
            // Two local waiters dropping the lock would pass it back and forth.
            let active = self.active.clone().lock_owned().await;
            if !authorize.requires_async_recheck() {
                break active;
            }
        };
        let worker = self.clone();
        let jobs = s.accepted_jobs.clone();
        let store = s.store.clone();
        let publication = crate::plugins::operations::publication_cancellation();
        let id = id.to_owned();
        let deleting = matches!(action, ChatStop::Delete { .. });

        // The database writer can commit after the caller disconnects. Keep the
        // same workers fenced until their committed stops have been delivered.
        tokio::spawn(async move {
            let executing: std::collections::HashSet<_> = active.keys().cloned().collect();
            let (chat, stopped) = store
                .transaction(move |db| {
                    if publication.is_some_and(|token| token.is_cancelled()) {
                        return Err(Error::conflict("Preparation was cancelled."));
                    }
                    authorize.authorize(db)?;
                    let (chat, mut stopped) = match action {
                        ChatStop::Pause => {
                            let chat = stop_chat_in(db, &id, &executing)?;
                            let stopped = stop_descendants_in(db, &id, &executing, |_| Ok(()))?;
                            (chat, stopped)
                        }
                        ChatStop::Delete { confirmed } => {
                            let (chat, stopped) =
                                crate::conversation_lifecycle::delete(db, &id, confirmed)?;
                            for run in stopped.iter().chain(std::iter::once(&id)) {
                                stop_turn_in(db, run, executing.contains(run))?;
                            }
                            (chat, stopped)
                        }
                    };
                    stopped.push(id);
                    Ok((chat, stopped))
                })
                .await?;
            for chat_id in stopped {
                jobs.revoke_chat(&chat_id);
                if let Some(cancel) = active.get(&chat_id) {
                    cancel.cancel();
                }
            }
            if deleting {
                worker.notify_conversation_cleanup();
            }
            worker.notify();
            Ok(chat)
        })
        .await
        .map_err(|_| Error::internal("Could not stop the conversation."))?
    }

    /// Resumes a ready scheduled wait whose previous turn blocks it: stops that turn
    /// through the ordinary stop fencing, then the conversation tick continues.
    pub(crate) async fn resume_chat_wait_live(
        self: &Arc<Self>,
        s: &Service,
        id: &str,
        wakeup_id: &str,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        authorize.recheck().await?;
        let worker = self.clone();
        let jobs = s.accepted_jobs.clone();
        let store = s.store.clone();
        let publication = crate::plugins::operations::publication_cancellation();
        let (id, wakeup_id) = (id.to_owned(), wakeup_id.to_owned());
        // The store can commit even if the request disconnects. Keep the active
        // turn fenced until its committed stop request has reached its worker.
        tokio::spawn(async move {
            let active = worker.active.lock().await;
            authorize.recheck().await?;
            let executing = active.keys().cloned().collect();
            let (chat, stopping) = store
                .transaction(move |db| {
                    if publication.is_some_and(|token| token.is_cancelled()) {
                        return Err(Error::conflict("Preparation was cancelled."));
                    }
                    authorize.authorize(db)?;
                    resume_chat_wait_in(db, &id, &wakeup_id, &executing)
                })
                .await?;
            if let Some(run) = stopping {
                jobs.revoke_run(&run);
                if let Some(cancel) = active.get(&run) {
                    cancel.cancel();
                }
            }
            worker.notify();
            Ok(chat)
        })
        .await
        .map_err(|_| Error::internal("Could not stop the turn to resume its wait."))?
    }

    pub async fn resume(&self, s: &Service, id: &str) -> Result<Value> {
        self.resume_authorized(s, id, |_| Ok(())).await
    }

    /// Rechecks delegated authority in the same transaction as the resume effect.
    pub(crate) async fn resume_authorized<F>(
        &self,
        s: &Service,
        id: &str,
        authorize: F,
    ) -> Result<Value>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        self.resume_selected_authorized(s, id, ResumeSelectionContext::default(), authorize)
            .await
    }

    pub(crate) async fn resume_live(
        &self,
        s: &Service,
        id: &str,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        self.resume_selected_live(s, id, ResumeSelectionContext::default(), authorize)
            .await
    }

    pub(crate) async fn resume_selected_authorized<F>(
        &self,
        s: &Service,
        id: &str,
        resume: ResumeSelectionContext,
        authorize: F,
    ) -> Result<Value>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        self.resume_selected_live(
            s,
            id,
            resume,
            crate::authorization::Authorization::once(authorize),
        )
        .await
    }

    /// Resume a stopped run after checking authority, the exact turn, and selected agent.
    pub(crate) async fn resume_selected_live(
        &self,
        s: &Service,
        id: &str,
        resume: ResumeSelectionContext,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        if resume.selection.is_some()
            && resume
                .expected_turn_id
                .as_deref()
                .is_none_or(|turn| turn.is_empty() || turn.chars().count() > 200)
        {
            return Err(Error::bad(
                "A valid turn identifier is required when selecting a model for resume.",
            ));
        }
        let preparation = self.run_preparation_lock(id).await;
        let _preparation = preparation.lock_owned().await;
        authorize.recheck().await?;
        let active = self.active.lock().await;
        authorize.recheck().await?;
        if active.contains_key(id) {
            return Err(Error::conflict(
                "Wait for this run to finish stopping before resuming.",
            ));
        }
        let id = id.to_owned();
        let result = s
            .store
            .transaction(move |db| {
                authorize.authorize(db)?;
                requeue(
                    db,
                    &id,
                    resume.expected_turn_id.as_deref(),
                    resume.selection.as_ref(),
                    resume.selected_provider,
                    resume.saved_auto_catalog.as_ref(),
                )
            })
            .await?;
        self.notify();
        Ok(result)
    }
}

pub(crate) fn pending_continuation(db: &Db<'_>, id: &str) -> Result<bool> {
    Ok(crate::chats::coding_agent::pending_for_run(db, id)?
        || crate::environment_expiration::continuation_pending(db, id)?)
}

pub(crate) fn cancel_automatic_continuation(db: &Db<'_>, id: &str) -> Result<()> {
    crate::chats::coding_agent::cancel_in(db, id)?;
    crate::environment_expiration::cancel_continuation_in(db, id)
}

/// Pausing follow-ups alone does not stop queued or running turns.
pub(crate) fn stop_descendants_in(
    db: &Db<'_>,
    id: &str,
    executing: &std::collections::HashSet<String>,
    mut before_stop: impl FnMut(&str) -> Result<()>,
) -> Result<Vec<String>> {
    let mut stopped = Vec::new();
    for child in crate::delegation::tree::descendants(db, id)? {
        let Some(task) = db.conversation(&child)? else {
            continue;
        };
        if task.lifecycle != cairn_contracts::ConversationLifecycle::Active {
            continue;
        }
        let run = db.run_state(&child)?;
        if executing.contains(&child)
            || task.wakeup.is_some()
            || run
                .as_ref()
                .is_some_and(|r| r.status.is_active() || r.recovery_pending)
            || db.has_pending_messages(&child)?
            || crate::chats::followups::has_scheduled(db, &child)?
            || pending_continuation(db, &child)?
            // Held by a question, a goal would start turns again once it closes.
            || crate::chats::goals::is_active(db, &child)?
        {
            if run.is_some() {
                before_stop(&child)?;
            }
            stop_chat_in(db, &child, executing)?;
            stopped.push(child);
        }
    }
    Ok(stopped)
}

/// Pauses queued follow-ups and requests the chat's current turn to stop, in the
/// caller's transaction. `executing` holds the runs this process is executing.
pub(crate) fn stop_chat_in(
    db: &Db<'_>,
    id: &str,
    executing: &std::collections::HashSet<String>,
) -> Result<Value> {
    crate::chats::hold_queued_answers(db, id)?;
    crate::chats::goals::pause(db, id)?;
    let chat = crate::chats::pause_in(db, id, true)?;
    let chat_id = text(&chat, "id");
    stop_turn_in(db, chat_id, executing.contains(chat_id))?;
    required(db.conversation_boundary(id)?, "Chat not found")
}

fn stop_turn_in(db: &Db<'_>, chat_id: &str, executing: bool) -> Result<()> {
    let Some(run) = db.run_state(chat_id)? else {
        return Ok(());
    };
    cancel_automatic_continuation(db, chat_id)?;
    crate::chats::continuation::cancel_for_run(db, chat_id)?;
    if can_cancel(db, &run, executing)? {
        request_cancel(db, chat_id, executing)?;
    }
    Ok(())
}

/// Stops the turn that blocks a ready scheduled wait, keeping the wait, its result, the
/// session and workspace to continue once the stop is confirmed. Returns the conversation
/// and the run to stop, unless nothing needs stopping.
pub(crate) fn resume_chat_wait_in(
    db: &Db<'_>,
    id: &str,
    wakeup_id: &str,
    executing: &std::collections::HashSet<String>,
) -> Result<(Value, Option<String>)> {
    use cairn_contracts::ChatWaitResumeState;
    let chat = crate::chats::conversation(db, id)?;
    if chat.lifecycle != cairn_contracts::ConversationLifecycle::Active {
        return Err(Error::conflict("This conversation has been deleted."));
    }
    if chat
        .wakeup
        .as_ref()
        .is_none_or(|wakeup| wakeup.id != wakeup_id)
    {
        return Err(Error::conflict(
            "This scheduled wait changed or already resumed. Refresh the conversation.",
        ));
    }
    let run_id = chat.id.clone();
    let run = required(db.run(&run_id)?, "Run not found")?;
    let time = now();
    let state = crate::chats::continuation::resume_state(db, &chat, Some(&run), time)?;
    // Project the acceptance against the same run and wakeup that the stop
    // transaction sees. The scheduler may consume the wakeup after commit.
    let view = || {
        crate::chats::view(
            db,
            required(db.conversation_boundary(id)?, "Chat not found")?,
        )
    };
    match state.as_ref().map(|state| state.state) {
        Some(ChatWaitResumeState::Blocked) => {}
        // A repeat may re-signal the same live turn without writing a new stop.
        Some(ChatWaitResumeState::Stopping) => return Ok((view()?, Some(run_id))),
        Some(ChatWaitResumeState::EnvironmentLost) => {
            return Err(Error::conflict(
                "The saved environment is unavailable. The scheduled wait's result is retained.",
            ));
        }
        _ if crate::chats::continuation::ready(db, &chat, Some(&run), time)? => {
            return Ok((view()?, None));
        }
        _ if chat.paused => {
            return Err(Error::conflict(
                "Resume the paused conversation before resuming its scheduled wait.",
            ));
        }
        Some(ChatWaitResumeState::WaitingForTurn) => {
            return Err(Error::conflict(
                "The current turn is still active, runs a managed job or holds input it took. Wait for it to end, or stop it.",
            ));
        }
        None => {
            return Err(Error::conflict(
                "This scheduled wait has no result yet, or its turn is not blocking it.",
            ));
        }
    }
    let agent = required(db.agent_snapshot(&chat.agent_id)?, "Agent not found")?;
    crate::chats::require_workspace_access(&run, &agent)?;
    let idle_ms = time.saturating_sub(state.as_ref().map_or(time, |state| state.idle_since));
    crate::chats::continuation::request_takeover(db, &chat, &run, time)?;
    request_turn_stop(db, &run_id, executing.contains(&run_id), Stop::Takeover)?;
    db.event(
        &run_id,
        &EventKind::Status,
        "Stopping the unresponsive turn to resume the scheduled wait",
        None,
    )?;
    db.audit(
        "chat.wait.takeover",
        &json!({ "chatId": id, "runId": run_id, "wakeupId": wakeup_id, "idleMs": idle_ms }),
    )?;
    tracing::warn!(
        chat_id = id,
        run_id = %run_id,
        wakeup_id,
        idle_ms,
        "Stopping a turn that blocks its ready scheduled wait"
    );
    Ok((view()?, Some(run_id)))
}

fn can_cancel(db: &Db<'_>, run: &ExecutionState, executing: bool) -> Result<bool> {
    if run.status.is_active() || stoppable_native_cleanup_in(db, run)? {
        return Ok(true);
    }
    executing_background_work(db, &run.chat_id, executing)
}

/// An environment that only waits for a possible next message runs nothing to stop.
pub(crate) fn executing_background_work(
    db: &Db<'_>,
    chat_id: &str,
    executing: bool,
) -> Result<bool> {
    if !executing {
        return Ok(false);
    }
    let Some(saved) = RunCheckpoint::load_in(db, chat_id)? else {
        return Ok(false);
    };
    Ok(saved.held_environment.is_some() && !super::idle::resting(db, chat_id, &saved)?)
}

/// Whether a person can still stop the retirement of a completed native turn.
pub(crate) fn stoppable_native_cleanup_in(db: &Db<'_>, run: &ExecutionState) -> Result<bool> {
    if !native_cleanup_pending_in(db, run)? {
        return Ok(false);
    }
    match RunCheckpoint::load_in(db, &run.chat_id)? {
        Some(saved) => Ok(!super::idle::resting(db, &run.chat_id, &saved)?),
        None => Ok(true),
    }
}

/// The retiring attempt can still accept Stop while placement shows a new destination.
pub(crate) fn native_cleanup_pending_in(db: &Db<'_>, run: &ExecutionState) -> Result<bool> {
    if run.status != RunStatus::Succeeded || !run.recovery_pending {
        return Ok(false);
    }
    RunCheckpoint::finishing_native_turn_in(db, &run.chat_id, true)
}

/// Cancelling a conversation's run or its wakeup pauses it as Stop does, in the same
/// transaction: no rule or later writer slips in before a person continues it (ADR-0091).
fn pause_conversation(db: &Db<'_>, run: &str) -> Result<()> {
    if let Some(chat) = db.conversation(run)?
        && !chat.paused
        && chat.lifecycle == cairn_contracts::ConversationLifecycle::Active
    {
        crate::chats::pause_in(db, &chat.id, true)?;
    }
    Ok(())
}

fn request_cancel(db: &Db<'_>, id: &str, is_active: bool) -> Result<()> {
    request_turn_stop(db, id, is_active, Stop::Cancel)
}

/// What else a stop ends: an ordinary stop cancels the scheduled wait and pauses the
/// conversation; a takeover stops only the turn that blocks its explicitly resumed wait.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    Cancel,
    Takeover,
}

fn request_turn_stop(db: &Db<'_>, id: &str, is_active: bool, stop: Stop) -> Result<()> {
    crate::environment_expiration::cancel_continuation_in(db, id)?;
    crate::chats::coding_agent::cancel_in(db, id)?;
    let record = required(db.run_record(id)?, "Run not found")?;
    let run = &record.state;
    let waiting = stop == Stop::Cancel && crate::chats::continuation::cancel_for_run(db, id)?;
    if !can_cancel(db, run, is_active)? {
        if waiting || crate::environment_expiration::pending(db, id)? {
            pause_conversation(db, id)?;
            return db.audit("run.wakeup.cancelled", &json!({ "id": id }));
        }
        return Err(Error::conflict("This run has already finished."));
    }
    db.change_run(
        id,
        crate::runs::RunChanges {
            cancel_requested_at: Some(Some(now())),
            // A queued owner can already have finished its final settlement.
            // Keep Stop eligible for recovery after that owner releases its slot.
            recovery_pending: (is_active && run.status == RunStatus::Queued).then_some(true),
            ..Default::default()
        },
    )?;
    if stop == Stop::Cancel {
        pause_conversation(db, id)?;
    }
    let running_without_owner = !is_active && run.status == RunStatus::Running;
    let queued_without_owner = !is_active && run.status == RunStatus::Queued;
    let checkpoint = if running_without_owner
        || queued_without_owner
        || record.boundary["waitInputId"].is_string()
    {
        RunCheckpoint::load_in(db, id)?
    } else {
        None
    };
    let claimed_wait = checkpoint
        .as_ref()
        .is_some_and(|saved| saved.wait_launch_claimed(&record.boundary));
    let native_claim = checkpoint
        .as_ref()
        .is_some_and(RunCheckpoint::native_replay_refused);
    let recover_unowned_execution = running_without_owner
        && checkpoint.as_ref().is_some_and(|saved| {
            ((stop == Stop::Takeover || claimed_wait || native_claim)
                && (saved.runner_id().is_some() || saved.process().is_some()))
                || saved.initial_native_input().is_some()
                || (saved.managed() && saved.antigravity_controller_turn.is_some())
        });
    if recover_unowned_execution {
        // A relay can accept Stop before this manager has restored its worker
        // owners. Leave fencing and settlement to recovery.
        db.change_run(
            id,
            crate::runs::RunChanges {
                status: Some(RunStatus::Queued),
                recovery_pending: Some(true),
                ..Default::default()
            },
        )?;
    } else if (!is_active || run.status == RunStatus::Waiting) && !run.recovery_pending {
        // Waiting means the agent process already exited. Release may still
        // hold its in-memory slot; settle the wait even in that gap.
        let patch = crate::runs::RunChanges {
            status: Some(RunStatus::Cancelled),
            finished_at: Some(Some(now())),
            resume_available: (claimed_wait || native_claim).then_some(false),
            summary: Some(
                if stop == Stop::Takeover {
                    "Stopped to resume the scheduled wait."
                } else if claimed_wait {
                    super::checkpoint::WAIT_CONTINUATION_UNCERTAIN_MESSAGE
                } else if native_claim {
                    "Run stopped. Send a new message to continue."
                } else {
                    "Cancelled before execution."
                }
                .to_owned(),
            ),
            retry: Some(None),
            ..Default::default()
        };
        db.change_run(id, patch)?;
        // A run waiting for an automatic retry shows the stop in its conversation; a wait's
        // own card already shows its cancellation. A takeover ends the stopped turn as the
        // worker would, so every observer sees that turn end the same way.
        if stop == Stop::Takeover
            || crate::chats::continuation::launched_wakeup(db, id)?
            || run
                .retry
                .as_ref()
                .is_some_and(|r| r.next_attempt_at.is_some())
        {
            let payload = if stop == Stop::Takeover {
                crate::chats::continuation::stop_event_payload(
                    db,
                    &required(db.run(id)?, "Run not found")?,
                )?
            } else {
                None
            };
            db.event(
                id,
                &EventKind::Status,
                RunStatus::Cancelled.as_str(),
                payload.as_ref(),
            )?;
        }
    }
    db.audit("run.cancelled", &json!({ "id": id }))
}

struct ResumePaths {
    before_launch: bool,
    saved_session: bool,
    failed_probe_started_at: Option<i64>,
}

fn resume_paths(
    run: &Value,
    state: &ExecutionState,
    checkpoint: Option<&RunCheckpoint>,
) -> ResumePaths {
    let status = state.status;
    // The wrapper can start and record a launch before Antigravity's first CLI
    // probe fails. Require evidence from that same attempt before retrying it.
    let failed_probe_started_at = if status == RunStatus::Failed
        && state.session_id.is_none()
        && crate::provider::Provider::of_run(run).ok()
            == Some(crate::provider::Provider::Antigravity)
        && let Some(progress) = checkpoint.and_then(|saved| {
            saved.progress.as_ref().filter(|progress| {
                saved.launched()
                    && saved.provider_failed()
                    && (saved.antigravity_probe_failed == Some(true)
                        || saved.last_error() == crate::antigravity::CLI_UNAVAILABLE)
                    && state.error.as_deref() == Some(saved.last_error())
                    && saved.launched_turn_before.is_none()
                    && saved.prepared().is_some()
                    && saved.output_interrupted != Some(true)
                    && saved.finalization_error().is_none()
                    && progress.complete
                    && progress.advanced_at.is_none()
                    && progress.runner_id.is_some()
                    && progress.runner_id.as_deref() == saved.runner_id()
                    && progress.turn_id.is_some()
                    && progress.turn_id.as_deref() == saved.launched_turn.as_deref()
                    && progress.turn_id.as_deref() == run["chatExecution"]["messageId"].as_str()
            })
        }) {
        Some(progress.started_at)
    } else {
        None
    };
    // A chat that failed before its agent launched simply starts again.
    let before_launch = run["chatExecution"].is_object()
        && matches!(status, RunStatus::Failed | RunStatus::Cancelled)
        && (checkpoint.is_none_or(|c| !c.launched()) || failed_probe_started_at.is_some());
    let resumable = status.is_resumable()
        && state.resume_available
        && checkpoint.is_some_and(|c| {
            c.prepared().is_some() && (state.session_id.is_some() || !c.is_native_start())
        });
    ResumePaths {
        before_launch,
        saved_session: resumable,
        failed_probe_started_at,
    }
}

/// A stopped run still offers a retry or session resume from its own work.
pub(crate) fn has_saved_work_resume(
    db: &Db<'_>,
    run: &Value,
    state: &ExecutionState,
) -> Result<bool> {
    let checkpoint = RunCheckpoint::load_in(db, &state.chat_id)?;
    if checkpoint.as_ref().is_some_and(|saved| {
        saved.antigravity_replay_refused_for(run)
            || saved.native_replay_refused()
            || saved.wait_launch_claimed(run)
    }) {
        return Ok(false);
    }
    let paths = resume_paths(run, state, checkpoint.as_ref());
    Ok((paths.before_launch || paths.saved_session)
        && !crate::chats::turn_returned(db, &state.chat_id)?)
}

/// Queues a stopped run to continue its saved conversation.
pub(crate) fn requeue(
    db: &Db<'_>,
    id: &str,
    expected_turn_id: Option<&str>,
    selection: Option<&ResumeExecutionSelection>,
    selected_provider: Option<crate::provider::Provider>,
    saved_auto_catalog: Option<&Value>,
) -> Result<Value> {
    let record = required(db.run_record(id)?, "Run not found")?;
    let state = record.state.clone();
    let run = record.wire()?;
    let turn_mismatch = if selection.is_some() {
        expected_turn_id
            .is_none_or(|expected| run["chatExecution"]["messageId"].as_str() != Some(expected))
    } else {
        expected_turn_id
            .is_some_and(|expected| run["chatExecution"]["messageId"].as_str() != Some(expected))
    };
    if turn_mismatch {
        return Err(Error::conflict(
            "This turn changed before it could be resumed. Refresh the conversation.",
        ));
    }
    crate::conversation_lifecycle::require_active_run(db, id)?;
    let replay_refused = db
        .conversation(id)?
        .is_some_and(|chat| chat.cancelled_by_deletion || chat.environment_expired);
    if replay_refused {
        return Err(Error::conflict(
            "Send a new message to continue; cancelled work will not replay.",
        ));
    }
    let checkpoint = RunCheckpoint::load_in(db, id)?;
    if checkpoint
        .as_ref()
        .is_some_and(|saved| saved.wait_launch_claimed(&run))
    {
        return Err(Error::conflict(
            super::checkpoint::WAIT_CONTINUATION_UNCERTAIN_MESSAGE,
        ));
    }
    if checkpoint
        .as_ref()
        .is_some_and(RunCheckpoint::native_replay_refused)
    {
        return Err(Error::conflict(
            super::checkpoint::NativeResume::UNCERTAIN_MESSAGE,
        ));
    }
    if checkpoint
        .as_ref()
        .is_some_and(|saved| saved.antigravity_replay_refused_for(&run))
    {
        return Err(Error::conflict(crate::antigravity::FRESH_INPUT_MESSAGE));
    }
    let resume = resume_paths(&run, &state, checkpoint.as_ref());
    let antigravity_retry = resume
        .failed_probe_started_at
        .map(|at| unchanged_retry_input(db, &run, Some(at)))
        .transpose()?;
    let before_launch = resume.before_launch;
    let resumable = resume.saved_session;
    if !before_launch && !resumable {
        return Err(Error::conflict(
            "This run has no saved conversation available to resume.",
        ));
    }
    let pending_switch = crate::chats::coding_agent::pending_for_run(db, id)?;
    if pending_switch && selection.is_none() {
        return Err(Error::conflict(
            "Wait for the provider switch to finish before resuming without a model selection.",
        ));
    }
    crate::resume_selection::validate_saved_opencode_auto_catalog(&run, saved_auto_catalog)?;
    let selected_snapshot = if let Some(selection) = selection {
        if !resumable {
            return Err(Error::conflict(
                "A model can only be selected for a saved conversation resume.",
            ));
        }
        let provider = crate::provider::Provider::of_run(&run)?;
        if selected_provider != Some(provider) {
            return Err(Error::conflict(
                "The saved coding agent changed before it could be resumed. Refresh the conversation.",
            ));
        }
        crate::resume_selection::validate_preserved_model(&run, selection)?;
        let mut snapshot: ConversationSnapshot = serde_json::from_value(run["snapshot"].clone())?;
        if !selection.preserve_model {
            snapshot.agent.settings.model.clone_from(&selection.model);
        }
        snapshot
            .agent
            .settings
            .reasoning
            .clone_from(&selection.reasoning);
        snapshot.agent.settings.speed.clone_from(&selection.speed);
        Some(snapshot)
    } else {
        None
    };
    if db
        .active_run_states()?
        .iter()
        .any(|a| a.chat_id == state.chat_id)
    {
        return Err(Error::conflict("This task already has an active run."));
    }
    // A manual resume may arrive before chat_tick observes the terminal turn.
    // Its scheduled continuation must not survive into the resumed execution.
    crate::chats::continuation::cancel_for_run(db, id)?;
    if crate::chats::turn_returned(db, id)? {
        return Err(Error::conflict(
            "This turn's message went back to the person who wrote it. Sending it again continues the conversation.",
        ));
    }
    let native_retry = if before_launch
        && checkpoint.as_ref().map_or_else(
            || RunCheckpoint::frozen_before_native_placement(&run),
            |saved| saved.unlaunched_native_message(&run),
        ) {
        Some(unchanged_retry_input(db, &run, None)?)
    } else {
        None
    };
    if pending_switch && selection.is_some() {
        crate::chats::coding_agent::cancel_in(db, id)?;
    }
    if let Some(mut checkpoint) = checkpoint {
        // Manual Resume relinquishes reuse of the retained environment.
        // Recovery uses the previous runner identity to fence before launch
        // and preserve any terminal native job receipts in its controller cache.
        if let Some(held) = checkpoint.held_environment.take()
            && checkpoint.runner_id() == Some(held.attempt.as_str())
            && !checkpoint.native_execution(&run)
        {
            super::jobs::unknown(
                db,
                id,
                &held.attempt,
                "The previous environment will be stopped for manual resume; background completion is unknown.",
            )?;
        }
        checkpoint.remaining_ms = Some(crate::run_limits::budget_ms(&run["snapshot"]["agent"]));
        checkpoint.controller_recoveries = None;
        checkpoint.controller_recovery_reservation = None;
        checkpoint.provider_failure_attempt = None;
        checkpoint.acknowledge_finalization_observation();
        checkpoint.provider_retry_reservation = None;
        checkpoint.pending_paid_admission = None;
        checkpoint.controller_observation = None;
        // Older quota failures can predate durable exhaustion of the lease.
        // Prefer a different account on Resume without disabling a recovered one.
        checkpoint.codex_quota = (resumable
            && state.status == RunStatus::Failed
            && crate::provider::Provider::of_run(&run)? == crate::provider::Provider::Codex
            && crate::chats::coding_agent::provider_blocked(db, &run)?)
        .then_some(true);
        checkpoint.turn_pending = Some(true);
        checkpoint.recovery_deadline_ms = None;
        checkpoint.output_interrupted = None;
        checkpoint.provider_failed = None;
        checkpoint.native_resume = None;
        checkpoint.native_resume_quota_required = None;
        checkpoint.native_initial_turn = None;
        checkpoint.native_recovery_turn = None;
        checkpoint.antigravity_manual_resume = if resumable
            && state.session_id.is_some()
            && crate::provider::Provider::of_run(&run).ok()
                == Some(crate::provider::Provider::Antigravity)
        {
            run["chatExecution"]["messageId"].as_str().map(|message| {
                super::checkpoint::AntigravityManualResume {
                    message_id: message.to_owned(),
                    attempt_id: None,
                }
            })
        } else {
            None
        };
        if let Some((_, execution)) = &antigravity_retry {
            // Keep the wrapper launch recorded so a different failure before
            // the next launch cannot use the generic before-launch replay.
            checkpoint.antigravity_probe_retry = Some(super::checkpoint::AntigravityProbeRetry {
                message_id: execution.message_id.clone(),
                started: false,
            });
            checkpoint.workspace_initialized = Some(true);
        }
        if !before_launch {
            checkpoint.completed = Some(false);
            checkpoint.terminal_code = Some(None);
        }
        checkpoint.settled = None;
        checkpoint.retired_environment_deadline = None;
        checkpoint.retained_completion = None;
        // A confirmed pre-turn failure may have no session yet. Its safety
        // evidence survives a manual budget reset until the next supervised launch.
        let pending_startup = state.session_id.is_none()
            && checkpoint
                .retry_cause
                .as_ref()
                .and_then(Option::as_ref)
                .is_some_and(|cause| cause.startup);
        if !pending_startup {
            checkpoint.retry_cause = Some(None);
        }
        checkpoint.store_in(db, id)?;
    }
    let wait_reason = (!before_launch).then_some("Resuming saved conversation.");
    let mut patch = crate::runs::RunChanges {
        snapshot: selected_snapshot,
        status: Some(RunStatus::Queued),
        error: Some(None),
        recovery_pending: Some(true),
        cancel_requested_at: Some(None),
        finished_at: Some(None),
        account_wait_reason: Some(wait_reason.map(str::to_owned)),
        retry: Some(None),
        boundary: Some(json!({
            "outcome": null,
            // The resumed turn keeps the earlier questions its blocked report protected.
            "earlierQuestionsKept": run["outcome"]["status"] == "blocked"
                || run["earlierQuestionsKept"] == true,
            (crate::nodes::disk_capacity::MEASUREMENT_ADMISSION): {
                "generation": crate::config::id(),
            },
        })),
        ..Default::default()
    };
    if let Some((mut message, mut execution)) = antigravity_retry.or(native_retry) {
        // Fence edits and withdrawals while the scheduler stops the old attempt.
        if message.status == MessageStatus::Queued {
            message.status = MessageStatus::Sending;
            db.save_message(&message)?;
        }
        execution.recovery = false;
        patch.boundary.as_mut().unwrap()["chatExecution"] = serde_json::to_value(execution)?;
    }
    db.change_run(id, patch)?;
    let result = required(db.run(id)?, "Run not found")?;
    let previous_turn = json!({
        "status": state.status.as_str(),
        "error": run["error"],
    });
    let context = crate::rules::engine::conversations::resume_context(db, id, &previous_turn)?;
    db.event(id, &EventKind::Status, "Resume requested", context.as_ref())?;
    Ok(result)
}

fn unchanged_retry_input(
    db: &Db<'_>,
    run: &Value,
    launched_at: Option<i64>,
) -> Result<(crate::chats::Message, ChatExecution)> {
    let changed = || {
        Error::conflict(if launched_at.is_some() {
            "The failed Antigravity turn's message is no longer pending or has changed."
        } else {
            "The original message changed or was withdrawn. Resume the queue to use its current messages."
        })
    };
    if run["chatMessageChanged"] == true {
        return Err(changed());
    }
    let execution: ChatExecution = serde_json::from_value(run["chatExecution"].clone())?;
    let chat = db.conversation(text(run, "chatId"))?.ok_or_else(changed)?;
    let message = db
        .conversation_message(&chat.id, &execution.message_id)?
        .ok_or_else(changed)?;
    if !matches!(
        message.status,
        MessageStatus::Queued | MessageStatus::Sending
    ) || launched_at.is_some_and(|at| message.created_at > at)
    {
        return Err(changed());
    }
    let digest = run["chatMessageDigest"].as_str().ok_or_else(changed)?;
    if crate::conversation_writers::entry_digest(&message)? != digest {
        return Err(changed());
    }
    Ok((message, execution))
}

#[cfg(test)]
use crate::run_fixture::DbRunFixture;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_local_stop_and_delete_both_progress_after_lock_contention() {
        let root = tempfile::tempdir().unwrap();
        let s = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let first = s.chat_create(json!({})).await.unwrap();
        let other = s.chat_create(json!({})).await.unwrap();
        let active = s.worker.active.lock().await;
        let stop = s
            .worker
            .stop_chat_authorized(&s, text(&first, "id"), |_| Ok(()));
        let delete = s.chat_delete(text(&other, "id"), true);
        // Poll both callers before releasing the lock so both are in the FIFO.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let (stopped, deleted, ()) =
                tokio::join!(biased; stop, delete, async move { drop(active) });
            assert_eq!(stopped.unwrap()["paused"], true);
            assert_eq!(deleted.unwrap()["lifecycle"], "deleted");
        })
        .await
        .expect("Concurrent local requests must retain their place in the queue");
    }

    #[tokio::test]
    async fn stop_rechecks_remote_authority_outside_the_worker_lock() {
        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let chat = service.chat_create(json!({})).await.unwrap();
        let checks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = checks.clone();
        let authority = crate::capabilities::plugin_packages::Authority::default()
            .with_recheck_guard(move |s| {
                let checks = observed.clone();
                Box::pin(async move {
                    assert!(s.worker.active.try_lock().is_ok());
                    checks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    Ok(())
                })
            });
        let authorization = crate::authorization::Authorization::live(&service, authority);
        service
            .worker
            .stop_chat_live(&service, text(&chat, "id"), authorization)
            .await
            .unwrap();
        assert!(checks.load(std::sync::atomic::Ordering::Relaxed) > 0);
    }

    #[tokio::test]
    async fn a_resume_response_keeps_the_accepted_stop_snapshot_after_the_wait_is_consumed() {
        use crate::config::MAIN_AGENT_ID;

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        let accepted = store
            .transaction(|db| {
                let idle = now() - 11 * 60_000;
                db.save_conversation_boundary(&json!({
                    "id": "chat", "agentId": MAIN_AGENT_ID,
                    "wakeup": {
                        "id": "wake", "messageId": "turn", "reason": "Wait", "seconds": 60,
                        "createdAt": idle, "wakeAt": idle + 60_000,
                    },
                }))?;
                let run = db.add_run_fixture(&json!({
                    "chatId": "chat", "status": "running",
                    "chatExecution": { "messageId": "turn", "text": "Check the job", "attachments": [] },
                    "snapshot": { "agent": { "id": MAIN_AGENT_ID, "provider": "codex" } },
                }))?;
                db.save_agent(&serde_json::from_value(run["snapshot"]["agent"].clone())?)?;
                let (accepted, stopping) =
                    resume_chat_wait_in(db, "chat", "wake", &std::collections::HashSet::new())?;
                assert_eq!(stopping.as_deref(), Some("chat"));
                Ok(accepted)
            })
            .await
            .unwrap();
        let continued = store
            .transaction(|db| {
                db.save_wakeup("chat", None)?;
                db.change_run("chat", crate::runs::RunChanges {
                    status: Some(RunStatus::Queued),
                    cancel_requested_at: Some(None),
                    boundary: Some(json!({
                        "chatExecution": { "messageId": "wake", "text": "Continue", "attachments": [] },
                    })),
                    ..Default::default()
                })?;
                crate::chats::view(db, db.conversation_boundary("chat")?.unwrap())
            })
            .await
            .unwrap();

        assert_eq!(accepted["status"], "cancelled");
        assert_eq!(accepted["wakeup"]["id"], "wake");
        assert_eq!(accepted["waitResume"]["state"], "stopping");
        assert_eq!(continued["status"], "queued");
        assert!(continued["wakeup"].is_null());
        assert!(continued["waitResume"].is_null());
    }

    #[tokio::test]
    async fn a_disconnected_resume_request_still_signals_its_committed_stop() {
        use crate::config::MAIN_AGENT_ID;

        let root = tempfile::tempdir().unwrap();
        let s = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        s.store
            .transaction(|db| {
                let agent = db.agent_snapshot(MAIN_AGENT_ID)?.unwrap();
                let idle = now() - 11 * 60_000;
                db.save_conversation_boundary(&json!({
                    "id": "chat", "agentId": MAIN_AGENT_ID,
                    "wakeup": {
                        "id": "wake", "messageId": "turn", "reason": "Wait", "seconds": 60,
                        "createdAt": idle, "wakeAt": idle + 60_000,
                    },
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": "chat", "status": "running",
                    "chatExecution": { "messageId": "turn", "text": "Check the job", "attachments": [] },
                    "snapshot": { "agent": agent },
                }))?;
                Ok(())
            })
            .await
            .unwrap();
        let token = tokio_util::sync::CancellationToken::new();
        s.worker
            .active
            .lock()
            .await
            .insert("chat".into(), token.clone());

        disconnect_during_commit(|authorize| {
            let service = s.clone();
            async move {
                service
                    .worker
                    .resume_chat_wait_live(&service, "chat", "wake", authorize)
                    .await
            }
        })
        .await;

        tokio::time::timeout(std::time::Duration::from_secs(5), token.cancelled())
            .await
            .expect("A committed stop must signal the worker without its caller");
        let stopped = s.store.run("chat").await.unwrap();
        assert!(stopped["cancelRequestedAt"].is_number());
    }

    async fn disconnect_during_commit<F>(
        request: impl FnOnce(crate::authorization::Authorization) -> F,
    ) where
        F: std::future::Future<Output = Result<Value>> + Send + 'static,
    {
        let (entered, in_transaction) = tokio::sync::oneshot::channel();
        let (release, allow_commit) = std::sync::mpsc::channel();
        let authorize = crate::authorization::Authorization::once(move |_| {
            entered.send(()).unwrap();
            allow_commit
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            Ok(())
        });
        let request = tokio::spawn(request(authorize));
        tokio::time::timeout(std::time::Duration::from_secs(5), in_transaction)
            .await
            .unwrap()
            .unwrap();
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        release.send(()).unwrap();
    }

    #[tokio::test]
    async fn disconnected_stop_and_delete_still_signal_the_active_grandchild() {
        use crate::config::{MAIN_AGENT_ID, id};

        for deleting in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let s = Service::new(crate::common::config(root.path()))
                .await
                .unwrap();
            let (parent, leaf) = s
                .store
                .transaction(|db| {
                    let chats = [id(), id(), id()];
                    for chat in &chats {
                        db.save_conversation_boundary(
                            &json!({"id": chat, "agentId": MAIN_AGENT_ID}),
                        )?;
                    }
                    for pair in chats.windows(2) {
                        db.save_lineage(
                            &pair[1],
                            Some(&cairn_contracts::ConversationRequester {
                                chat_id: pair[0].clone(),
                                request_id: None,
                            }),
                        )?;
                    }
                    let [parent, _, leaf] = chats;
                    db.add_run_fixture(&json!({
                        "chatId": leaf, "status": "running",
                        "chatExecution": { "messageId": "turn", "text": "Finish", "attachments": [] },
                        "snapshot": { "agent": db.agent_snapshot(MAIN_AGENT_ID)?.unwrap() },
                    }))?;
                    Ok((parent, leaf))
                })
                .await
                .unwrap();
            let token = tokio_util::sync::CancellationToken::new();
            s.worker
                .active
                .lock()
                .await
                .insert(leaf.clone(), token.clone());

            disconnect_during_commit(|authorize| {
                let service = s.clone();
                async move {
                    if deleting {
                        return service.chat_delete_live(&parent, true, authorize).await;
                    }
                    service
                        .worker
                        .stop_chat_live(&service, &parent, authorize)
                        .await
                }
            })
            .await;

            let stopped = s
                .store
                .transaction(move |db| db.run(&leaf))
                .await
                .unwrap()
                .unwrap();
            assert!(stopped["cancelRequestedAt"].is_number());
            tokio::time::timeout(std::time::Duration::from_secs(5), token.cancelled())
                .await
                .expect("A disconnected request must still signal the grandchild");
        }
    }

    #[tokio::test]
    async fn manual_resume_cannot_resubmit_an_unconfirmed_antigravity_turn() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                for turn in ["initial", "wakeup"] {
                    let run = format!("run-{turn}");
                    let chat = format!("chat-{turn}");
                    db.add_run_fixture(
                        &json!({
                            "id": run, "taskId": chat, "status": "failed",
                            "sessionId": "saved-session", "resumeAvailable": true,
                            "chatExecution": { "messageId": turn, "text": "Review work", "attachments": [] },
                            "snapshot": { "agent": { "provider": "antigravity" } },
                        }),
                    )?;
                    db.save_conversation_boundary(&json!({ "id": chat, "runId": run }))?;
                    let saved = RunCheckpoint {
                        antigravity_paid_turn: Some(turn.into()),
                        ..Default::default()
                    };
                    saved.store_in(db, &run)?;
                    let error = requeue(db, &run, None, None, None, None).unwrap_err();
                    assert_eq!(error.message, crate::antigravity::FRESH_INPUT_MESSAGE);
                    assert_eq!(db.run(&run)?.unwrap()["status"], "failed");
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn manual_resume_authorizes_the_saved_antigravity_message() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.add_run_fixture(
                    &json!({
                        "id": "run", "taskId": "chat", "status": "failed",
                        "sessionId": "saved-session", "resumeAvailable": true,
                        "chatExecution": { "messageId": "turn", "text": "Review work", "attachments": [] },
                        "snapshot": { "agent": { "provider": "antigravity" } },
                    }),
                )?;
                db.save_conversation_boundary(&json!({ "id": "chat", "runId": "run" }))?;
                db.save_checkpoint_boundary(
                    "run",
                    &json!({ "launched": true, "prepared": { "cwd": "/workspace" } }),
                )?;

                let resumed = requeue(db, "run", Some("turn"), None, None, None)?;

                assert_eq!(resumed["status"], "queued");
                assert_eq!(resumed["chatExecution"]["messageId"], "turn");
                let checkpoint = RunCheckpoint::load_in(db, "run")?.unwrap();
                assert!(checkpoint.manual_antigravity_resume_pending("turn"));
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn resuming_a_blocked_turn_keeps_the_earlier_questions_it_protected() {
        for (outcome, kept) in [("blocked", true), ("completed", false)] {
            let root = tempfile::tempdir().unwrap();
            let store = crate::store::Store::open(root.path()).unwrap();
            store
                .transaction(move |db| {
                    db.add_run_fixture(&json!({
                        "id": "run", "taskId": "chat", "status": "failed",
                        "sessionId": "saved-session", "resumeAvailable": true,
                        "turnStartedAt": 10,
                        "outcome": { "status": outcome, "reason": "CI failed", "evidence": [], "messageId": "turn" },
                        "chatExecution": { "messageId": "turn", "text": "Review work", "attachments": [] },
                        "snapshot": { "agent": { "provider": "codex" } },
                    }))?;
                    db.save_conversation_boundary(&json!({ "id": "chat", "runId": "run" }))?;
                    db.save_checkpoint_boundary(
                        "run",
                        &json!({ "launched": true, "prepared": { "cwd": "/workspace" } }),
                    )?;

                    let resumed = requeue(db, "run", Some("turn"), None, None, None)?;

                    assert!(resumed["outcome"].is_null());
                    assert_eq!(resumed["turnStartedAt"], 10);
                    assert_eq!(resumed["earlierQuestionsKept"], kept);
                    Ok(())
                })
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn manual_resume_retries_only_a_confirmed_antigravity_cli_start_failure() {
        let unavailable = crate::antigravity::CLI_UNAVAILABLE;
        let redacted_probe = "The Antigravity CLI is not [redacted].";
        let original = "Use this workspace";
        let queued = Some(("queued", original, false, "queue"));
        for (error, final_error, provider_started, pending, should_retry) in [
            (unavailable, unavailable, false, queued, true),
            (redacted_probe, redacted_probe, false, queued, true),
            (
                unavailable,
                unavailable,
                false,
                Some(("queued", original, false, "steer")),
                true,
            ),
            (unavailable, unavailable, true, queued, false),
            (
                "Antigravity stopped unexpectedly.",
                "Antigravity stopped unexpectedly.",
                false,
                queued,
                false,
            ),
            (
                unavailable,
                "Run exceeded its time limit.",
                false,
                queued,
                false,
            ),
            (
                unavailable,
                unavailable,
                false,
                Some(("delivered", original, false, "queue")),
                false,
            ),
            (
                unavailable,
                unavailable,
                false,
                Some(("queued", "Edited", false, "queue")),
                false,
            ),
            (
                unavailable,
                unavailable,
                false,
                Some(("queued", original, true, "queue")),
                false,
            ),
            (unavailable, unavailable, false, None, false),
        ] {
            let root = tempfile::tempdir().unwrap();
            let store = crate::store::Store::open(root.path()).unwrap();
            store
                .transaction(move |db| {
                    db.save_conversation_boundary(&json!({ "id": "chat" }))?;
                    db.add_run_fixture(
                        &json!({
                            "chatId": "chat",
                            "status": "failed",
                            "error": final_error,
                            "createdAt": 0,
                            "workspace": "/workspace",
                            "chatExecution": {
                                "messageId": "queued-message",
                                "text": original,
                                "attachments": [],
                                "recovery": true,
                            },
                            "snapshot": {
                                "agent": {
                                    "id": crate::config::MAIN_AGENT_ID,
                                    "provider": "antigravity",
                                    "model": "gemini-4-neon",
                                    "reasoning": "high",
                                },
                            },
                        }),
                    )?;
                    if let Some((status, text, changed_after_launch, mode)) = pending {
                        db.put_message(&json!({
                            "id": "queued-message",
                            "chatId": "chat",
                            "text": original,
                            "mode": mode,
                            "status": status,
                            "createdAt": 0,
                        }))?;
                        let message = db.conversation_message("chat", "queued-message")?.unwrap();
                        let digest = crate::conversation_writers::entry_digest(&message)?;
                        db.update_run_boundary(
                            "chat",
                            &json!({ "chatMessageDigest": digest, "chatMessageChanged": changed_after_launch }),
                        )?;
                        if text != original {
                            db.put_message(&json!({ "id": "queued-message", "chatId": "chat", "text": text }))?;
                        }
                    }
                    let mut progress = super::super::progress::Progress::launched(
                        "execution".into(),
                        Some("runner".into()),
                        None,
                        Some("queued-message".into()),
                        0,
                    );
                    if provider_started {
                        progress.observe(&json!({ "type": "turn.started" }), 1);
                    }
                    progress.observe(&json!({ "type": "turn.failed" }), 2);
                    let checkpoint = RunCheckpoint {
                        launched: Some(true),
                        launched_turn: Some("queued-message".into()),
                        provider_failed: Some(true),
                        antigravity_probe_failed: (error == redacted_probe).then_some(true),
                        last_error: Some(Some(error.into())),
                        runner_id: Some(Some("runner".into())),
                        prepared: Some(Some(json!({ "cwd": "/workspace" }))),
                        progress: Some(progress),
                        ..Default::default()
                    };
                    checkpoint.store_in(db, "chat")?;

                    let result = requeue(db, "chat", Some("queued-message"), None, None, None);
                    if should_retry {
                        let run = result?;
                        assert_eq!(run["status"], "queued");
                        assert_eq!(run["workspace"], "/workspace");
                        assert_eq!(run["chatExecution"]["messageId"], "queued-message");
                        assert_eq!(run["chatExecution"]["text"], original);
                        assert_eq!(run["chatExecution"]["recovery"], false);
                        assert_eq!(run["snapshot"]["agent"]["model"], "gemini-4-neon");
                        let mut message =
                            db.conversation_message("chat", "queued-message")?.unwrap();
                        assert_eq!(message.status, MessageStatus::Sending);
                        assert!(
                            crate::chats::edit(db, "chat", "queued-message", None)
                                .unwrap_err()
                                .is_conflict()
                        );
                        let mut saved = RunCheckpoint::load_in(db, "chat")?.unwrap();
                        assert!(saved.launched());
                        assert!(saved.retries_antigravity_without_session(Some("queued-message")));
                        assert_eq!(saved.workspace_initialized, Some(true));
                        assert_eq!(saved.runner_id(), Some("runner"));

                        // A second attempt can hit the same probe failure while
                        // the executable is still unavailable.
                        saved.record_launch(Some("queued-message".into()));
                        saved.provider_failed = Some(true);
                        saved.start_rejected = Some(false);
                        saved.last_error = Some(Some(unavailable.into()));
                        saved.runner_id = Some(Some("retry-runner".into()));
                        let mut progress = super::super::progress::Progress::launched(
                            "retry-execution".into(),
                            Some("retry-runner".into()),
                            None,
                            Some("queued-message".into()),
                            3,
                        );
                        progress.observe(&json!({ "type": "turn.failed" }), 4);
                        saved.progress = Some(progress);
                        saved.store_in(db, "chat")?;
                        message.status = MessageStatus::Queued;
                        db.save_message(&message)?;
                        db.change_run(
                            "chat",
                            crate::runs::RunChanges {
                                status: Some(RunStatus::Failed),
                                error: Some(Some(unavailable.into())),
                                recovery_pending: Some(false),
                                ..Default::default()
                            },
                        )?;
                        let retry = requeue(db, "chat", Some("queued-message"), None, None, None)?;
                        assert_eq!(retry["status"], "queued");
                        assert_eq!(retry["chatExecution"]["messageId"], "queued-message");
                        assert_eq!(
                            db.conversation_message("chat", "queued-message")?
                                .unwrap()
                                .status,
                            MessageStatus::Sending
                        );

                        // A different failure before the next launch must not
                        // enter the generic replay path for a never-launched run.
                        message.status = MessageStatus::Queued;
                        db.save_message(&message)?;
                        db.change_run(
                            "chat",
                            crate::runs::RunChanges {
                                status: Some(RunStatus::Failed),
                                error: Some(Some("Native cleanup is incomplete.".into())),
                                recovery_pending: Some(false),
                                ..Default::default()
                            },
                        )?;
                        crate::chats::edit(db, "chat", "queued-message", None)?;
                        assert!(
                            requeue(db, "chat", Some("queued-message"), None, None, None)
                                .unwrap_err()
                                .is_conflict()
                        );
                        assert_eq!(db.run("chat")?.unwrap()["status"], "failed");
                    } else {
                        assert!(result.unwrap_err().is_conflict());
                        assert_eq!(db.run("chat")?.unwrap()["status"], "failed");
                    }
                    Ok(())
                })
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn antigravity_probe_retry_rejects_edits_and_withdrawn_message_ids() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.save_conversation_boundary(&json!({
                    "id": "chat",
                    "agentId": crate::config::MAIN_AGENT_ID,
                    "nativeProvenanceUnknown": true,
                }))?;
                let run = json!({
                    "chatId": "chat",
                    "status": "failed",
                    "createdAt": 0,
                    "chatExecution": { "messageId": "message" },
                    "snapshot": {
                        "agent": {
                            "id": crate::config::MAIN_AGENT_ID,
                            "provider": "antigravity",
                        },
                    },
                });
                db.add_run_fixture(&run)?;
                db.put_message(&json!({
                    "id": "message",
                    "chatId": "chat",
                    "text": "Original input",
                    "mode": "queue",
                    "status": "queued",
                }))?;
                let mut message = db.conversation_message("chat", "message")?.unwrap();
                let digest = crate::conversation_writers::entry_digest(&message)?;
                db.change_run(
                    "chat",
                    crate::runs::RunChanges {
                        boundary: Some(json!({ "chatMessageDigest": digest })),
                        ..Default::default()
                    },
                )?;
                let run = db.run("chat")?.unwrap();
                unchanged_retry_input(db, &run, Some(0))?;
                message.mode = cairn_contracts::MessageMode::Steer;
                db.save_message(&message)?;
                assert!(
                    unchanged_retry_input(db, &run, Some(0))
                        .unwrap_err()
                        .is_conflict()
                );

                message.mode = cairn_contracts::MessageMode::Queue;
                db.save_message(&message)?;
                let values = serde_json::to_value(&message)?;
                crate::chats::edit(db, "chat", "message", Some(values))?;
                let edited_run = db.run("chat")?.unwrap();
                assert!(
                    unchanged_retry_input(db, &edited_run, Some(0))
                        .unwrap_err()
                        .is_conflict()
                );

                // Exercise withdrawal independently of the preceding same-content edit.
                db.update_run_boundary("chat", &json!({ "chatMessageChanged": null }))?;
                crate::chats::edit(db, "chat", "message", None)?;
                assert!(db.conversation_message("chat", "message")?.is_none());
                db.save_message(&message)?;
                let run = db.run("chat")?.unwrap();
                assert!(
                    unchanged_retry_input(db, &run, Some(0))
                        .unwrap_err()
                        .is_conflict()
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    async fn chat_resume_store() -> (tempfile::TempDir, crate::store::Store) {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let chat = serde_json::from_value::<crate::chats::Conversation>(json!({
                    "id": "chat",
                    "agentId": crate::config::MAIN_AGENT_ID,
                    "createdAt": 0,
                    "updatedAt": 0,
                }))
                .unwrap();
                db.save_conversation(&chat)?;
                db.add_run_fixture(&json!({
                    "chatId": "chat",
                    "status": "failed",
                    "createdAt": 0,
                    "resumeAvailable": true,
                    "sessionId": "saved-session",
                    "chatExecution": { "messageId": "chat-turn" },
                    "snapshot": {
                        "agent": {
                            "id": crate::config::MAIN_AGENT_ID,
                            "provider": "codex",
                            "model": "",
                            "reasoning": "low",
                            "speed": "",
                        },
                    },
                }))?;
                db.save_checkpoint_boundary(
                    "chat",
                    &json!({
                        "launched": true,
                        "prepared": { "cwd": "/workspace" },
                        "generation": "saved-generation",
                    }),
                )?;
                db.save_engine_switch(&crate::chats::engine_switch::EngineSwitch {
                    chat_id: "chat".into(),
                    request_id: "switch-request".into(),
                    turn_id: "chat-turn".into(),
                    provider: "claude".into(),
                    model: "claude-sonnet".into(),
                    pending: true,
                    error: None,
                    retry_at: None,
                    receipt_expires_at: crate::config::now() + 86_400_000,
                    current_expires_at: None,
                })?;
                Ok(())
            })
            .await
            .unwrap();

        (root, store)
    }

    #[tokio::test]
    async fn preserve_model_rechecks_current_snapshot_before_requeue_mutations() {
        let (_root, store) = chat_resume_store().await;
        let selection = ResumeExecutionSelection {
            model: String::new(),
            preserve_model: true,
            reasoning: "high".into(),
            speed: "standard".into(),
        };
        let preflight_run = store.read(|db| db.run("chat")).await.unwrap().unwrap();
        crate::resume_selection::validate_preserved_model(&preflight_run, &selection).unwrap();

        store
            .transaction(|db| {
                let mut snapshot = db.run("chat")?.unwrap()["snapshot"].clone();
                snapshot["agent"]["model"] = "gpt-6-luna".into();
                db.change_run(
                    "chat",
                    crate::runs::RunChanges::snapshot(serde_json::from_value(snapshot)?),
                )?;
                Ok(())
            })
            .await
            .unwrap();

        let before_run = store.read(|db| db.run("chat")).await.unwrap().unwrap();
        let before_checkpoint = store
            .read(|db| db.checkpoint_boundary("chat"))
            .await
            .unwrap()
            .unwrap();
        let before_switch = store
            .read(|db| db.engine_switch("chat"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(before_run["snapshot"]["agent"]["model"], "gpt-6-luna");
        assert!(before_switch.pending);

        let rejected = store
            .transaction(move |db| {
                requeue(
                    db,
                    "chat",
                    Some("chat-turn"),
                    Some(&selection),
                    Some(crate::provider::Provider::Codex),
                    None,
                )
            })
            .await
            .unwrap_err();
        assert_eq!(rejected.status, 400);
        assert!(rejected.message.contains("Preserving the saved model"));

        let after_run = store.read(|db| db.run("chat")).await.unwrap().unwrap();
        let after_checkpoint = store
            .read(|db| db.checkpoint_boundary("chat"))
            .await
            .unwrap()
            .unwrap();
        let after_switch = store
            .read(|db| db.engine_switch("chat"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after_run, before_run);
        assert_eq!(after_checkpoint, before_checkpoint);
        assert_eq!(
            serde_json::to_value(after_switch).unwrap(),
            serde_json::to_value(before_switch).unwrap()
        );
    }

    #[tokio::test]
    async fn preserve_model_blank_and_explicit_model_requeue_controls() {
        let (_blank_root, blank_store) = chat_resume_store().await;
        let preserve = ResumeExecutionSelection {
            model: String::new(),
            preserve_model: true,
            reasoning: "high".into(),
            speed: "standard".into(),
        };
        let blank_before = blank_store
            .read(|db| db.run("chat"))
            .await
            .unwrap()
            .unwrap();
        crate::resume_selection::validate_preserved_model(&blank_before, &preserve).unwrap();
        let blank_after = blank_store
            .transaction(move |db| {
                requeue(
                    db,
                    "chat",
                    Some("chat-turn"),
                    Some(&preserve),
                    Some(crate::provider::Provider::Codex),
                    None,
                )
            })
            .await
            .unwrap();
        assert_eq!(blank_after["status"], "queued");
        assert_eq!(blank_after["snapshot"]["agent"]["model"], "");
        assert_eq!(blank_after["snapshot"]["agent"]["reasoning"], "high");
        assert_eq!(blank_after["snapshot"]["agent"]["speed"], "standard");
        let cancelled_switch = blank_store
            .read(|db| db.engine_switch("chat"))
            .await
            .unwrap()
            .unwrap();
        assert!(!cancelled_switch.pending);

        let (_explicit_root, explicit_store) = chat_resume_store().await;
        let explicit = ResumeExecutionSelection {
            model: "gpt-6-luna".into(),
            preserve_model: false,
            reasoning: "xhigh".into(),
            speed: "standard".into(),
        };
        let explicit_after = explicit_store
            .transaction(move |db| {
                requeue(
                    db,
                    "chat",
                    Some("chat-turn"),
                    Some(&explicit),
                    Some(crate::provider::Provider::Codex),
                    None,
                )
            })
            .await
            .unwrap();
        assert_eq!(explicit_after["status"], "queued");
        assert_eq!(explicit_after["snapshot"]["agent"]["model"], "gpt-6-luna");
        assert_eq!(explicit_after["snapshot"]["agent"]["reasoning"], "xhigh");
        assert_eq!(explicit_after["snapshot"]["agent"]["speed"], "standard");
    }

    #[tokio::test]
    async fn manual_resume_keeps_the_saved_turn_and_clears_transient_state() {
        for completed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let store = crate::store::Store::open(root.path()).unwrap();
            store
                .transaction(move |db| {
                    db.add_run_fixture(&json!({
                    "id": "run", "taskId": "chat", "status": "cancelled", "createdAt": 0,
                    "resumeAvailable": true, "chatExecution": { "messageId": "previous-turn" },
                }))?;
                    db.save_checkpoint_boundary("run", &json!({
                    "completed": completed, "outputInterrupted": true, "launched": true, "prepared": { "cwd": "/workspace" },
                        "retiredEnvironmentDeadline": 1000,
                        "retainedCompletion": {"messageId": "previous", "finishedAt": 900},
                }))?;
                    let resumed = requeue(db, "run", None, None, None, None)?;
                    assert_eq!(resumed["status"], "queued");
                    let checkpoint = db.checkpoint_boundary("run")?.unwrap();
                    assert!(checkpoint["outputInterrupted"].is_null());
                    assert!(checkpoint["retiredEnvironmentDeadline"].is_null());
                    assert!(checkpoint["retainedCompletion"].is_null());
                    assert_eq!(resumed["chatExecution"]["messageId"], "previous-turn");
                    Ok(())
                })
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn stop_during_recovery_supersedes_even_a_late_retry_notice() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let retry = super::super::schedule::RETRY_AFTER_STOP;
                db.add_run_fixture(&json!({
                    "id": "run", "taskId": "chat", "status": "queued",
                    "recoveryPending": true, "accountWaitReason": retry,
                }))?;
                request_cancel(db, "run", false)?;
                for late_fence in [false, true] {
                    if late_fence {
                        db.change_run(
                            "run",
                            crate::runs::RunChanges {
                                account_wait_reason: Some(Some(retry.into())),
                                ..Default::default()
                            },
                        )?;
                    }
                    let run = db.run_state("run")?.unwrap();
                    assert!(run.cancel_requested_at.is_some());
                    assert_eq!(run.status, RunStatus::Queued);
                    assert!(
                        run.account_wait_reason
                            .unwrap()
                            .starts_with("Stop requested.")
                    );
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn stop_before_worker_restoration_queues_managed_antigravity_fencing() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.add_run_fixture(&json!({
                    "id": "run", "taskId": "chat", "status": "running",
                    "sessionId": "saved-session", "resumeAvailable": true,
                    "chatExecution": { "messageId": "message" },
                }))?;
                let saved = RunCheckpoint::from_value(json!({
                    "runnerId": "runner", "launched": true, "launchedTurn": "message",
                    "antigravityControllerTurn": "controller-turn",
                    "prepared": { "backend": "firecracker", "isolated": true },
                }))?;
                saved.store_in(db, "run")?;

                request_cancel(db, "run", false)?;

                let run = db.run_state("run")?.unwrap();
                assert_eq!(run.status, RunStatus::Queued);
                assert!(run.recovery_pending);
                assert!(run.cancel_requested_at.is_some());
                assert!(!super::super::schedule::finish_recovery(
                    db,
                    "run",
                    Some(&saved)
                )?);
                let run = db.run_state("run")?.unwrap();
                assert_eq!(run.status, RunStatus::Cancelled);
                assert!(!run.resume_available);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn cancelling_a_conversation_run_pauses_it_at_once() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.save_conversation_boundary(&json!({ "id": "chat" }))?;
                db.add_run_fixture(&json!({
                    "chatId": "chat",
                    "status": "running",
                    "createdAt": 0,
                }))?;
                request_cancel(db, "chat", true)?;
                assert_eq!(db.conversation_boundary("chat")?.unwrap()["paused"], true);
                Ok(())
            })
            .await
            .unwrap();
        // Cancelling only a scheduled wakeup pauses the conversation too.
        store
            .transaction(|db| {
                db.save_conversation_boundary(&json!({
                    "id": "waiting-chat",
                    "wakeup": {
                        "id": "wake", "messageId": null, "reason": "Wait for CI",
                        "seconds": 3600, "createdAt": 0, "wakeAt": 3600000,
                    },
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": "waiting-chat",
                    "status": "succeeded",
                    "createdAt": 0,
                }))?;
                request_cancel(db, "waiting-chat", false)?;
                let chat = db.conversation_boundary("waiting-chat")?.unwrap();
                assert_eq!(chat["paused"], true);
                assert!(chat["wakeup"].is_null());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn completed_provider_with_live_jobs_can_be_cancelled() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.add_run_fixture(&json!({"id":"held", "taskId":"task", "status":"succeeded"}))?;
                let mut saved = RunCheckpoint::fresh(None);
                saved.runner_id = Some(Some("attempt".into()));
                saved.held_environment = Some(super::super::checkpoint::HeldEnvironment {
                    attempt: "attempt".into(),
                    generation: "generation".into(),
                    expires_at: now() + 60_000,
                });
                saved.store_in(db, "held")?;
                request_cancel(db, "held", true)?;
                assert!(db.run_state("held")?.unwrap().cancel_requested_at.is_some());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn cancellation_settles_a_wait_even_while_release_still_holds_the_worker_slot() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.add_run_fixture(&json!({
                    "id": "mission", "taskId": "task", "status": "waiting", "createdAt": 0,
                    "wakeup": { "id": "wake" },
                }))?;
                request_cancel(db, "mission", true)?;
                let run = db.run("mission")?.unwrap();
                assert_eq!(run["status"], "cancelled");
                assert!(run["finishedAt"].is_number());
                assert!(run["wakeup"].is_null());
                Ok(())
            })
            .await
            .unwrap();
    }
}
