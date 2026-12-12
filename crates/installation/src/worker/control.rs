use super::{ResumeSelectionContext, Worker, checkpoint::RunCheckpoint};
use crate::{
    config::now,
    error::{Error, Result, required},
    process::{Environment, Output, bounded_output, command},
    run_status::RunStatus,
    service::{Service, run_projects},
    store::Db,
    validation::text,
};
use cairn_contracts::{
    ChatExecution, EventKind, MessageStatus, ResumeExecutionSelection, RunState,
};
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const CLEANUP_RESERVATION_PREFIX: &str = "workspace-cleanup-reservation:";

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
        &self,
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
        &self,
        s: &Service,
        id: &str,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        authorize.recheck().await?;
        let active = self.active.lock().await;
        authorize.recheck().await?;
        let executing: std::collections::HashSet<_> = active.keys().cloned().collect();
        let id = id.to_owned();
        let chat = s
            .store
            .transaction(move |db| {
                authorize.authorize(db)?;
                stop_chat_in(db, &id, &executing)
            })
            .await?;
        s.accepted_jobs.revoke_chat(text(&chat, "id"));
        if let Some(cancel) = chat["runId"].as_str().and_then(|id| active.get(id)) {
            cancel.cancel();
        }
        self.notify();
        Ok(chat)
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

    pub async fn cleanup(&self, s: &Service, id: &str) -> Result<Value> {
        self.cleanup_authorized(s, id, |_| Ok(())).await
    }

    pub(crate) async fn cleanup_authorized<F>(
        &self,
        s: &Service,
        id: &str,
        authorize: F,
    ) -> Result<Value>
    where
        F: Fn(&Db<'_>) -> Result<()> + Clone + Send + Sync + 'static,
    {
        self.cleanup_live(s, id, crate::authorization::Authorization::local(authorize))
            .await
    }

    pub(crate) async fn cleanup_live(
        &self,
        s: &Service,
        id: &str,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        authorize.recheck().await?;
        let active = self.active.lock().await;
        authorize.recheck().await?;
        let proof = authorize.clone();
        let run_id = id.to_owned();
        let run = s
            .store
            .read(move |db| {
                proof.authorize(db)?;
                let run = required(db.run_record(&run_id)?, "Run not found")?;
                require_cleanup_ready(db, &run)?;
                Ok(run)
            })
            .await?;
        if active.contains_key(id) {
            return Err(Error::conflict(
                "Wait for this run to finish before cleaning up.",
            ));
        }
        let run = run.wire()?;
        if run["isolated"] == true {
            return Err(Error::conflict(
                "This workspace is retained on a private VM disk. Resume the run to review and preserve its work.",
            ));
        }
        let managed = managed_workspaces(&run);
        if !run["workspace"].is_string() || managed.is_empty() {
            return Err(Error::conflict(
                "This run has no managed worktree to clean up.",
            ));
        }
        if managed.iter().any(|workspace| workspace["kind"] == "clone") {
            return Err(Error::conflict(
                "This run has a Git clone with its own history. Preserve it before discarding the working environment.",
            ));
        }
        if managed
            .iter()
            .any(|workspace| workspace["kind"] != "worktree")
        {
            return Err(Error::conflict(
                "This run contains workspace copies whose changes cannot be checked before cleanup.",
            ));
        }
        let generation = RunCheckpoint::load(&s.store, id)
            .await?
            .and_then(|checkpoint| checkpoint.generation);
        let root = s
            .config
            .data_dir
            .join("runs")
            .join(id)
            .join(generation.map_or_else(|| "workspace".into(), |g| format!("workspace-{g}")));
        let mut env: Environment = std::env::vars().collect();
        env.insert("LC_ALL".into(), "C".into());
        for workspace in &managed {
            ensure_clean(workspace, &root, &env).await?;
            ensure_removable_worktree(&run, workspace, &env).await?;
        }
        authorize.recheck().await?;
        let proof = authorize.clone();
        let run_id = id.to_owned();
        let (cleaned_at, resume_available) = s
            .store
            .transaction(move |db| {
                proof.authorize(db)?;
                let current = required(db.run_record(&run_id)?, "Run not found")?;
                require_cleanup_ready(db, &current)?;
                reserve_workspace_cleanup(db, &current.state)?;
                Ok((
                    current.state.workspace_cleaned_at,
                    current.state.resume_available,
                ))
            })
            .await?;
        let mut removed = false;
        for workspace in &managed {
            let removal = remove_workspace(s, &run, workspace, &root, &env, &authorize).await;
            match removal {
                Ok(deleted) => removed |= deleted,
                Err(WorktreeRemovalError::Refused(error)) if !removed => {
                    // No files were removed. Restore the state that the claim replaced.
                    let run_id = id.to_owned();
                    s.store
                        .transaction(move |db| {
                            db.delete(&format!("{CLEANUP_RESERVATION_PREFIX}{run_id}"))?;
                            db.change_run(
                                &run_id,
                                crate::runs::RunChanges {
                                    workspace_cleaned_at: Some(cleaned_at),
                                    resume_available: Some(resume_available),
                                    ..Default::default()
                                },
                            )?;
                            Ok(())
                        })
                        .await?;
                    return Err(error);
                }
                Err(
                    WorktreeRemovalError::Refused(error) | WorktreeRemovalError::Uncertain(error),
                ) => {
                    return Err(error);
                }
            }
        }
        let patch = crate::runs::RunChanges {
            workspace: Some(None),
            ..Default::default()
        };
        let id = id.to_owned();
        authorize.recheck().await?;
        s.store
            .transaction(move |db| {
                authorize.authorize(db)?;
                db.delete(&format!("{CLEANUP_RESERVATION_PREFIX}{id}"))?;
                db.change_run(&id, patch)?;
                db.audit("run.workspace.cleaned", &json!({ "id": id }))
            })
            .await?;
        Ok(json!({ "cleaned": true }))
    }

    pub(crate) async fn recover_workspace_cleanup_reservations(&self, s: &Service) -> Result<()> {
        s.store
            .transaction(|db| {
                let prefix = format!("{CLEANUP_RESERVATION_PREFIX}*");
                let reservations =
                    db.json_rows("SELECT data FROM kv WHERE key GLOB ?", [prefix])?;
                for reservation in reservations {
                    let run = text(&reservation, "runId");
                    if let Some(state) = db.run_state(run)?
                        && state.workspace_cleaned_at == reservation["reservedAt"].as_i64()
                    {
                        db.change_run(
                            run,
                            crate::runs::RunChanges {
                                workspace_cleaned_at: Some(None),
                                resume_available: reservation["resumeAvailable"].as_bool(),
                                ..Default::default()
                            },
                        )?;
                    }
                    db.delete(&format!("{CLEANUP_RESERVATION_PREFIX}{run}"))?;
                }
                Ok(())
            })
            .await
    }
}

fn reserve_workspace_cleanup(db: &Db<'_>, state: &cairn_contracts::RunState) -> Result<()> {
    // The claim excludes new input without clearing the path. Startup can safely
    // undo a first claim until a destructive command has been admitted.
    let reserved_at = state.workspace_cleaned_at.unwrap_or_else(now);
    if state.workspace_cleaned_at.is_none() {
        db.set(
            &format!("{CLEANUP_RESERVATION_PREFIX}{}", state.id),
            &json!({
                "runId": state.id,
                "reservedAt": reserved_at,
                "resumeAvailable": state.resume_available,
            }),
            None,
        )?;
    }
    db.change_run(
        &state.id,
        crate::runs::RunChanges {
            workspace_cleaned_at: Some(Some(reserved_at)),
            resume_available: Some(false),
            ..Default::default()
        },
    )?;
    Ok(())
}

fn require_cleanup_ready(db: &Db<'_>, run: &crate::runs::RunRecord) -> Result<()> {
    if run.state.status.is_active() || run.state.recovery_pending {
        return Err(Error::conflict(
            "Wait for this run to finish before cleaning up.",
        ));
    }
    if run.wakeup.is_some() {
        return Err(Error::conflict(
            "Finish or cancel the scheduled continuation before cleaning up.",
        ));
    }
    if db.conversation_has_pending_work(&run.state.id)? {
        return Err(Error::conflict(
            "Resolve pending questions and messages and finish any coding agent change before cleaning up.",
        ));
    }
    Ok(())
}

/// Pauses queued follow-ups and requests the chat's current turn to stop, in the
/// caller's transaction. `executing` holds the runs this process is executing.
pub(crate) fn stop_chat_in(
    db: &Db<'_>,
    id: &str,
    executing: &std::collections::HashSet<String>,
) -> Result<Value> {
    let chat = crate::chats::pause_in(db, id, true)?;
    if let Some(run_id) = chat["runId"].as_str() {
        crate::chats::coding_agent::cancel_in(db, run_id)?;
        crate::environment_expiration::cancel_continuation_in(db, run_id)?;
        crate::chats::continuation::cancel_for_run(db, run_id)?;
        let run = required(db.run_state(run_id)?, "Run not found")?;
        if can_cancel(db, &run, executing.contains(run_id))? {
            request_cancel(db, run_id, executing.contains(run_id))?;
        }
    }
    required(db.conversation_boundary(id)?, "Chat not found")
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
    let run_id = required(chat.run_id.clone(), "Run not found")?;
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

fn can_cancel(db: &Db<'_>, run: &cairn_contracts::RunState, executing: bool) -> Result<bool> {
    if run.status.is_active() || native_cleanup_pending_in(db, run)? {
        return Ok(true);
    }
    if !executing {
        return Ok(false);
    }
    Ok(RunCheckpoint::load_in(db, &run.id)?.is_some_and(|saved| saved.held_environment.is_some()))
}

/// The retiring attempt can still accept Stop while placement shows a new destination.
pub(crate) fn native_cleanup_pending_in(
    db: &Db<'_>,
    run: &cairn_contracts::RunState,
) -> Result<bool> {
    if run.status != RunStatus::Succeeded || !run.recovery_pending {
        return Ok(false);
    }
    RunCheckpoint::finishing_native_turn_in(db, &run.id, true)
}

/// Cancelling a conversation's run or its wakeup pauses it as Stop does, in the same
/// transaction: no rule or later writer slips in before a person continues it (ADR-0091).
fn pause_conversation(db: &Db<'_>, run: &str) -> Result<()> {
    if let Some(chat) = db.conversation_for_run(run)?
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
    let checkpoint = if running_without_owner || record.boundary["waitInputId"].is_string() {
        RunCheckpoint::load_in(db, id)?
    } else {
        None
    };
    let claimed_wait = checkpoint
        .as_ref()
        .is_some_and(|saved| saved.wait_launch_claimed(&record.boundary));
    let recover_unowned_execution = running_without_owner
        && checkpoint.as_ref().is_some_and(|saved| {
            ((stop == Stop::Takeover || claimed_wait)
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
            resume_available: claimed_wait.then_some(false),
            summary: Some(
                if stop == Stop::Takeover {
                    "Stopped to resume the scheduled wait."
                } else if claimed_wait {
                    super::checkpoint::WAIT_CONTINUATION_UNCERTAIN_MESSAGE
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

fn resume_paths(run: &Value, state: &RunState, checkpoint: Option<&RunCheckpoint>) -> ResumePaths {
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
            c.prepared().is_some()
                && (state.session_id.is_some() || c.initial_native_input().is_none())
        });
    ResumePaths {
        before_launch,
        saved_session: resumable,
        failed_probe_started_at,
    }
}

/// A stopped run still offers a retry or session resume from its own work.
pub(crate) fn has_saved_work_resume(db: &Db<'_>, run: &Value, state: &RunState) -> Result<bool> {
    let checkpoint = RunCheckpoint::load_in(db, &state.id)?;
    if checkpoint.as_ref().is_some_and(|saved| {
        saved.antigravity_replay_refused_for(run)
            || saved.native_replay_refused()
            || saved.wait_launch_claimed(run)
    }) {
        return Ok(false);
    }
    let paths = resume_paths(run, state, checkpoint.as_ref());
    Ok(
        (paths.before_launch || paths.saved_session)
            && !crate::chats::turn_returned(db, &state.id)?,
    )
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
    crate::chats::require_workspace_not_cleaned(&run)?;
    let replay_refused = db.conversations_boundary()?.iter().any(|chat| {
        chat["runId"] == id
            && (chat["cancelledByDeletion"] == true || chat["environmentExpired"] == true)
    });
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
        let mut snapshot: cairn_contracts::RunSnapshot =
            serde_json::from_value(run["snapshot"].clone())?;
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
        && checkpoint.as_ref().is_some_and(|saved| {
            !saved.launched()
                && saved.native_execution(&run)
                && (run["chatMessageDigest"].is_string() || saved.start_rejected == Some(true))
        }) {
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
    let chat = db
        .conversation_for_run(text(run, "id"))?
        .ok_or_else(changed)?;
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

/// Workspaces the run created; direct workspaces belong to the user.
fn managed_workspaces(run: &Value) -> Vec<Value> {
    let workspaces = run["workspaces"].as_array().cloned().unwrap_or_default();
    workspaces
        .into_iter()
        .filter(|workspace| workspace["kind"] != "direct")
        .collect()
}

async fn ensure_clean(workspace: &Value, root: &PathBuf, env: &Environment) -> Result<()> {
    let target = Path::new(text(workspace, "path"));
    if !target.starts_with(root)
        || target.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(Error::conflict(
            "Workspace is outside this run’s managed directory.",
        ));
    }
    // A revocation can interrupt a cleanup between workspaces. A retry may
    // acknowledge an already absent directory, but may never follow an alias.
    let boundary = root
        .parent()
        .ok_or_else(|| Error::conflict("Managed directory is missing."))?;
    let mut ancestor = target;
    loop {
        match tokio::fs::symlink_metadata(ancestor).await {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && ancestor != boundary => {
                ancestor = ancestor
                    .parent()
                    .ok_or_else(|| Error::conflict("Managed directory is missing."))?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    if crate::skills::workspace(ancestor, &[boundary.to_path_buf()]).await? != ancestor {
        return Err(Error::conflict(
            "Workspace is outside this run’s managed directory.",
        ));
    }
    if ancestor != target {
        return Ok(());
    }
    let target = target.to_string_lossy().into_owned();
    verify_worktree_index(&target, env).await?;
    let output = git(
        &[
            "-C",
            &target,
            "status",
            "--porcelain",
            "--ignored",
            "--ignore-submodules=none",
            "--untracked-files=all",
        ],
        env,
    )
    .await?;
    if !output.success || !output.stdout.trim().is_empty() {
        return Err(Error::conflict(
            "This worktree contains changes or untracked files. Commit or move them before cleanup.",
        ));
    }
    Ok(())
}

async fn verify_worktree_index(target: &str, env: &Environment) -> Result<()> {
    let args = ["-C", target, "ls-files", "-v", "-z"]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut child = command("git", &args, env, None)
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut entries = BufReader::new(child.stdout.take().unwrap());
    let scan = async {
        let mut entry = Vec::new();
        while entries.read_until(0, &mut entry).await? != 0 {
            let tag = entry[0];
            if tag.is_ascii_lowercase() {
                return Ok(false);
            }
            if tag == b'S' && entry.len() > 3 {
                let name = OsStr::from_bytes(&entry[2..entry.len() - 1]);
                match tokio::fs::symlink_metadata(Path::new(target).join(name)).await {
                    Ok(_) => return Ok(false),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            entry.clear();
        }
        Ok(child.wait().await?.success())
    };
    let verified = tokio::time::timeout(Duration::from_secs(10), scan)
        .await
        .map_err(|_| Error::conflict("Git could not check the worktree index in time."))??;
    if !verified {
        return Err(Error::conflict(
            "Git cannot verify all files in this worktree. Preserve them before cleaning up.",
        ));
    }
    Ok(())
}

enum WorktreeRemovalError {
    Refused(Error),
    Uncertain(Error),
}

async fn remove_workspace(
    s: &Service,
    run: &Value,
    workspace: &Value,
    root: &PathBuf,
    env: &Environment,
    authorize: &crate::authorization::Authorization,
) -> std::result::Result<bool, WorktreeRemovalError> {
    ensure_clean(workspace, root, env)
        .await
        .map_err(WorktreeRemovalError::Refused)?;
    ensure_removable_worktree(run, workspace, env)
        .await
        .map_err(WorktreeRemovalError::Refused)?;
    let path = text(workspace, "path");
    match tokio::fs::symlink_metadata(path).await {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(WorktreeRemovalError::Refused(error.into())),
        Ok(_) => {}
    }
    let project = cleanup_project_path(run, workspace).map_err(WorktreeRemovalError::Refused)?;
    authorize
        .recheck()
        .await
        .map_err(WorktreeRemovalError::Refused)?;
    let proof = authorize.clone();
    let key = format!("{CLEANUP_RESERVATION_PREFIX}{}", text(run, "id"));
    s.store
        .transaction(move |db| {
            proof.authorize(db)?;
            // Once Git can modify the directory, startup preserves the exclusion.
            db.delete(&key)
        })
        .await
        .map_err(WorktreeRemovalError::Refused)?;
    let output = git(
        &[
            "-C",
            &project,
            "-c",
            "status.showUntrackedFiles=all",
            "worktree",
            "remove",
            path,
        ],
        env,
    )
    .await
    .map_err(WorktreeRemovalError::Uncertain)?;
    if output.success {
        return Ok(true);
    }
    let error = Error::conflict("Git could not remove this worktree.");
    let first_error = output.stderr.lines().next().unwrap_or("");
    // These C-locale diagnostics come from Git's validation before deletion.
    let refused = first_error.starts_with("fatal: cannot remove a locked working tree")
        || first_error == "fatal: working trees containing submodules cannot be moved or removed"
        || first_error.starts_with("fatal: validation failed, cannot remove working tree:")
        || first_error.starts_with(&format!(
            "fatal: '{path}' contains modified or untracked files,"
        ));
    if output.exit_code == Some(128) && refused {
        return Err(WorktreeRemovalError::Refused(error));
    }
    Err(WorktreeRemovalError::Uncertain(error))
}

fn cleanup_project_path(run: &Value, workspace: &Value) -> Result<String> {
    run_projects(run)
        .into_iter()
        .find(|project| project["id"] == workspace["projectId"])
        .map(|project| text(&project, "path").to_owned())
        .filter(|path| !path.is_empty())
        .ok_or_else(|| Error::bad("Project not found"))
}

async fn ensure_removable_worktree(
    run: &Value,
    workspace: &Value,
    env: &Environment,
) -> Result<()> {
    let target = text(workspace, "path");
    if !tokio::fs::try_exists(target).await? {
        return Ok(());
    }
    let project = cleanup_project_path(run, workspace)?;
    let common = git(&["-C", &project, "rev-parse", "--git-common-dir"], env).await?;
    let directory = git(&["-C", target, "rev-parse", "--absolute-git-dir"], env).await?;
    if !common.success || !directory.success {
        return Err(Error::conflict(
            "Git could not verify this linked worktree.",
        ));
    }
    let common =
        tokio::fs::canonicalize(Path::new(&project).join(common.stdout.trim_end())).await?;
    let directory = tokio::fs::canonicalize(directory.stdout.trim_end()).await?;
    if directory.parent() != Some(common.join("worktrees").as_path()) {
        return Err(Error::conflict(
            "Git could not verify this linked worktree.",
        ));
    }
    if tokio::fs::try_exists(directory.join("locked")).await? {
        return Err(Error::conflict("Unlock this worktree before cleaning up."));
    }
    // Git also refuses removal after deinit if the worktree retains submodule metadata.
    match tokio::fs::metadata(directory.join("modules")).await {
        Ok(metadata) if metadata.is_dir() => {
            return Err(Error::conflict(
                "This worktree retains submodule data. Preserve its files before cleaning up.",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let submodules = git(&["-C", target, "submodule", "status"], env).await?;
    if !submodules.success {
        return Err(Error::conflict(
            "Git could not verify the worktree's submodules.",
        ));
    }
    if submodules
        .stdout
        .lines()
        .any(|line| !line.is_empty() && !line.starts_with('-'))
    {
        return Err(Error::conflict(
            "This worktree has initialized submodules. Preserve their files before cleaning up.",
        ));
    }
    verify_worktree_history(target, &directory, env).await
}

async fn verify_worktree_history(target: &str, directory: &Path, env: &Environment) -> Result<()> {
    // These refs disappear with the linked checkout. Shared branches and tags remain.
    let local = git(
        &[
            "-C",
            target,
            "for-each-ref",
            "--count=1",
            "refs/bisect/",
            "refs/worktree/",
            "refs/rewritten/",
        ],
        env,
    )
    .await?;
    if !local.success || !local.stdout.is_empty() {
        return Err(Error::conflict(
            "Save this worktree's private Git references before cleaning it up.",
        ));
    }
    let mut entries = tokio::fs::read_dir(directory).await?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        let private_ref = !matches!(
            name,
            b"HEAD" | b"ORIG_HEAD" | b"COMMIT_EDITMSG" | b"TAG_EDITMSG"
        ) && name
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || *byte == b'_');
        if private_ref || matches!(name, b"rebase-apply" | b"rebase-merge" | b"sequencer") {
            return Err(Error::conflict(
                "Save or finish the worktree's Git operation before cleaning it up.",
            ));
        }
    }
    let mut logs = match tokio::fs::read_dir(directory.join("logs")).await {
        Ok(logs) => Some(logs),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if let Some(logs) = &mut logs {
        while let Some(entry) = logs.next_entry().await? {
            if entry.file_name() != "HEAD" {
                return Err(Error::conflict(
                    "Save this worktree's private Git logs before cleaning it up.",
                ));
            }
        }
    }
    let format = git(
        &[
            "-C",
            target,
            "config",
            "--local",
            "--get",
            "extensions.refStorage",
        ],
        env,
    )
    .await?;
    if format.exit_code != Some(1) && !(format.success && format.stdout.trim() == "files") {
        return Err(Error::conflict(
            "Git could not verify this worktree's reference storage format. Preserve the workspace before cleanup.",
        ));
    }
    let log = git(&["-C", target, "rev-parse", "--git-path", "logs/HEAD"], env).await?;
    if !log.success || log.stdout.trim_end().is_empty() {
        return Err(Error::conflict(
            "Git could not locate this worktree's HEAD log.",
        ));
    }
    let log = Path::new(target).join(log.stdout.trim_end());
    let mut revisions = vec![
        "-C",
        target,
        "--no-replace-objects",
        "rev-list",
        "--max-count=1",
        "HEAD",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    if tokio::fs::try_exists(directory.join("ORIG_HEAD")).await? {
        let original = git(
            &["-C", target, "rev-parse", "--verify", "ORIG_HEAD^{commit}"],
            env,
        )
        .await?;
        if !original.success {
            return Err(Error::conflict(
                "Git could not verify the worktree's original HEAD.",
            ));
        }
        revisions.push(original.stdout.trim().to_owned());
    }
    revisions.extend(["--not", "--glob=refs/*", "--stdin"].map(str::to_owned));
    let mut check = command("git", &revisions, env, None)
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdin = check.stdin.take().unwrap();
    let mut stdout = check.stdout.take().unwrap();
    let ((), unique_commits, status) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::try_join! {
            write_worktree_reflog(&log, stdin),
            async { Ok::<_, Error>(stdout.read(&mut [0]).await? != 0) },
            async { Ok::<_, Error>(check.wait().await?) },
        }
    })
    .await
    .map_err(|_| Error::conflict("Git could not verify this worktree's history in time."))??;
    if !status.success() || unique_commits {
        return Err(Error::conflict(
            "Save this worktree's commits on a shared branch before cleaning it up.",
        ));
    }
    Ok(())
}

async fn write_worktree_reflog(log: &Path, mut stdin: tokio::process::ChildStdin) -> Result<()> {
    let log = match tokio::fs::File::open(log).await {
        Ok(log) => log,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut history = BufReader::new(log);
    let mut entry = Vec::new();
    while (&mut history)
        .take(256 * 1024)
        .read_until(b'\n', &mut entry)
        .await?
        != 0
    {
        if entry.last() != Some(&b'\n') {
            return Err(Error::conflict(
                "Git could not verify an entry in this worktree's HEAD log.",
            ));
        }
        let mut fields = entry.splitn(3, |byte| *byte == b' ');
        // Git's formatted reflog lists the new commit only. The old commit can
        // remain the sole reference after a reflog expiration without rewriting.
        for endpoint in [fields.next(), fields.next()] {
            let Some(oid) = endpoint.filter(|oid| {
                matches!(oid.len(), 40 | 64) && oid.iter().all(u8::is_ascii_hexdigit)
            }) else {
                return Err(Error::conflict(
                    "Git could not verify an entry in this worktree's HEAD log.",
                ));
            };
            if oid.iter().any(|byte| *byte != b'0') {
                stdin.write_all(oid).await?;
                stdin.write_all(b"\n").await?;
            }
        }
        entry.clear();
    }
    stdin.shutdown().await?;
    Ok(())
}

async fn git(args: &[&str], env: &Environment) -> Result<Output> {
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    bounded_output(
        command("git", &args, env, None),
        Duration::from_secs(10),
        100_000,
    )
    .await
}

pub async fn routes(s: &Arc<Service>, input: &crate::http::Input) -> Option<Result<Value>> {
    if input.method != "POST" {
        return None;
    }
    let segments = input
        .path
        .trim_start_matches("/api/")
        .split('/')
        .collect::<Vec<_>>();
    let result = match segments.as_slice() {
        ["runs", id, action @ ("cancel" | "cleanup")] => {
            async {
                let name = match *action {
                    "cancel" => "cancel_run",
                    _ => "cleanup_run",
                };
                crate::capabilities::run_operation(name)
                    .expect("run operation")
                    .invoke(
                        s,
                        json!({ "runId": id }),
                        crate::capabilities::ResumeContext::http(input)?,
                        crate::capabilities::member_account(input.identity.as_ref()),
                    )
                    .await
            }
            .await
        }
        ["runs", id, "resume"] => {
            async {
                let mut body = if input.body.is_null() {
                    json!({})
                } else {
                    input.body.clone()
                };
                let Some(fields) = body.as_object_mut() else {
                    return Err(Error::bad("Resume input must be an object."));
                };
                if fields
                    .get("runId")
                    .is_some_and(|requested| requested.as_str() != Some(id))
                {
                    return Err(Error::conflict(
                        "Resume runId must match the run in the request path.",
                    ));
                }
                fields.insert("runId".into(), (*id).into());
                let command = crate::capabilities::RESUME_RUN.decode(body)?;
                let context = crate::capabilities::ResumeContext::http(input)?;
                let output = crate::capabilities::RESUME_RUN
                    .invoke(
                        s,
                        command,
                        context,
                        crate::capabilities::member_account(input.identity.as_ref()),
                    )
                    .await?;
                Ok(serde_json::to_value(output)?)
            }
            .await
        }
        _ => return None,
    };
    Some(result)
}

#[cfg(test)]
use crate::run_fixture::DbRunFixture;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_resume_response_keeps_the_accepted_stop_snapshot_after_the_wait_is_consumed() {
        use crate::config::MAIN_AGENT_ID;

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        let accepted = store
            .transaction(|db| {
                let run = db.add_run_fixture(&json!({
                    "id": "run", "taskId": "chat", "status": "running",
                    "chatExecution": { "messageId": "turn", "text": "Check the job", "attachments": [] },
                    "snapshot": { "agent": { "id": MAIN_AGENT_ID, "provider": "codex" } },
                }))?;
                db.save_agent(&serde_json::from_value(run["snapshot"]["agent"].clone())?)?;
                let idle = now() - 11 * 60_000;
                db.save_conversation_boundary(&json!({
                    "id": "chat", "runId": "run", "agentId": MAIN_AGENT_ID,
                    "wakeup": {
                        "id": "wake", "messageId": "turn", "reason": "Wait", "seconds": 60,
                        "createdAt": idle, "wakeAt": idle + 60_000,
                    },
                }))?;
                let (accepted, stopping) =
                    resume_chat_wait_in(db, "chat", "wake", &std::collections::HashSet::new())?;
                assert_eq!(stopping.as_deref(), Some("run"));
                Ok(accepted)
            })
            .await
            .unwrap();
        let continued = store
            .transaction(|db| {
                db.save_wakeup("chat", None)?;
                db.change_run("run", crate::runs::RunChanges {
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
                db.add_run_fixture(&json!({
                    "id": "run", "taskId": "chat", "status": "running",
                    "chatExecution": { "messageId": "turn", "text": "Check the job", "attachments": [] },
                    "snapshot": { "agent": agent },
                }))?;
                let idle = now() - 11 * 60_000;
                db.save_conversation_boundary(&json!({
                    "id": "chat", "runId": "run", "agentId": MAIN_AGENT_ID,
                    "wakeup": {
                        "id": "wake", "messageId": "turn", "reason": "Wait", "seconds": 60,
                        "createdAt": idle, "wakeAt": idle + 60_000,
                    },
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
            .insert("run".into(), token.clone());

        let (entered, in_transaction) = tokio::sync::oneshot::channel();
        let (release, allow_commit) = std::sync::mpsc::channel();
        let request = tokio::spawn({
            let s = s.clone();
            async move {
                let authorize = crate::authorization::Authorization::once(move |_| {
                    entered.send(()).unwrap();
                    allow_commit.recv_timeout(Duration::from_secs(5)).unwrap();
                    Ok(())
                });
                s.worker
                    .resume_chat_wait_live(&s, "chat", "wake", authorize)
                    .await
            }
        });
        tokio::time::timeout(Duration::from_secs(5), in_transaction)
            .await
            .unwrap()
            .unwrap();
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        release.send(()).unwrap();

        tokio::time::timeout(Duration::from_secs(5), token.cancelled())
            .await
            .expect("A committed stop must signal the worker without its caller");
        let stopped = s.store.run("run").await.unwrap();
        assert!(stopped["cancelRequestedAt"].is_number());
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
                    db.add_run_fixture(
                        &json!({
                            "id": "run",
                            "taskId": "chat",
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
                    db.save_conversation_boundary(&json!({ "id": "chat", "runId": "run" }))?;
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
                            "run",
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
                    checkpoint.store_in(db, "run")?;

                    let result = requeue(db, "run", Some("queued-message"), None, None, None);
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
                        let mut saved = RunCheckpoint::load_in(db, "run")?.unwrap();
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
                        saved.store_in(db, "run")?;
                        message.status = MessageStatus::Queued;
                        db.save_message(&message)?;
                        db.change_run(
                            "run",
                            crate::runs::RunChanges {
                                status: Some(RunStatus::Failed),
                                error: Some(Some(unavailable.into())),
                                recovery_pending: Some(false),
                                ..Default::default()
                            },
                        )?;
                        let retry = requeue(db, "run", Some("queued-message"), None, None, None)?;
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
                            "run",
                            crate::runs::RunChanges {
                                status: Some(RunStatus::Failed),
                                error: Some(Some("Native cleanup is incomplete.".into())),
                                recovery_pending: Some(false),
                                ..Default::default()
                            },
                        )?;
                        crate::chats::edit(db, "chat", "queued-message", None)?;
                        assert!(
                            requeue(db, "run", Some("queued-message"), None, None, None)
                                .unwrap_err()
                                .is_conflict()
                        );
                        assert_eq!(db.run("run")?.unwrap()["status"], "failed");
                    } else {
                        assert!(result.unwrap_err().is_conflict());
                        assert_eq!(db.run("run")?.unwrap()["status"], "failed");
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
                let run = json!({
                    "id": "run",
                    "taskId": "chat",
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
                db.save_conversation_boundary(&json!({
                    "id": "chat",
                    "runId": "run",
                    "agentId": crate::config::MAIN_AGENT_ID,
                    "nativeProvenanceUnknown": true,
                }))?;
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
                    "run",
                    crate::runs::RunChanges {
                        boundary: Some(json!({ "chatMessageDigest": digest })),
                        ..Default::default()
                    },
                )?;
                let run = db.run("run")?.unwrap();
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
                let edited_run = db.run("run")?.unwrap();
                assert!(
                    unchanged_retry_input(db, &edited_run, Some(0))
                        .unwrap_err()
                        .is_conflict()
                );

                // Exercise withdrawal independently of the preceding same-content edit.
                db.update_run_boundary("run", &json!({ "chatMessageChanged": null }))?;
                crate::chats::edit(db, "chat", "message", None)?;
                assert!(db.conversation_message("chat", "message")?.is_none());
                db.save_message(&message)?;
                let run = db.run("run")?.unwrap();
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
                db.add_run_fixture(&json!({
                    "id": "chat-run",
                    "taskId": "chat-task",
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
                    "chat-run",
                    &json!({
                        "launched": true,
                        "prepared": { "cwd": "/workspace" },
                        "generation": "saved-generation",
                    }),
                )?;
                let chat = serde_json::from_value::<crate::chats::Conversation>(json!({
                    "id": "chat",
                    "agentId": crate::config::MAIN_AGENT_ID,
                    "runId": "chat-run",
                    "createdAt": 0,
                    "updatedAt": 0,
                }))
                .unwrap();
                db.save_conversation(&chat)?;
                db.save_engine_switch(&crate::chats::engine_switch::EngineSwitch {
                    chat_id: "chat".into(),
                    request_id: "switch-request".into(),
                    run_id: "chat-run".into(),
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
        let preflight_run = store.read(|db| db.run("chat-run")).await.unwrap().unwrap();
        crate::resume_selection::validate_preserved_model(&preflight_run, &selection).unwrap();

        store
            .transaction(|db| {
                let mut snapshot = db.run("chat-run")?.unwrap()["snapshot"].clone();
                snapshot["agent"]["model"] = "gpt-6-luna".into();
                db.change_run(
                    "chat-run",
                    crate::runs::RunChanges {
                        snapshot: Some(serde_json::from_value(snapshot)?),
                        ..Default::default()
                    },
                )?;
                Ok(())
            })
            .await
            .unwrap();

        let before_run = store.read(|db| db.run("chat-run")).await.unwrap().unwrap();
        let before_checkpoint = store
            .read(|db| db.checkpoint_boundary("chat-run"))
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
                    "chat-run",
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

        let after_run = store.read(|db| db.run("chat-run")).await.unwrap().unwrap();
        let after_checkpoint = store
            .read(|db| db.checkpoint_boundary("chat-run"))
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
            .read(|db| db.run("chat-run"))
            .await
            .unwrap()
            .unwrap();
        crate::resume_selection::validate_preserved_model(&blank_before, &preserve).unwrap();
        let blank_after = blank_store
            .transaction(move |db| {
                requeue(
                    db,
                    "chat-run",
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
                    "chat-run",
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
    async fn worktree_refusals_are_identified_before_cleanup_claims_the_run() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let module = root.path().join("module");
        let target = root.path().join("worktree");
        let source = source.to_str().unwrap();
        let module = module.to_str().unwrap();
        let target = target.to_str().unwrap();
        let env = std::env::vars().collect();
        for command in [
            vec!["init", "-q", source],
            vec!["init", "-q", module],
            vec![
                "-C",
                module,
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "commit",
                "--allow-empty",
                "-qm",
                "Module",
            ],
            vec![
                "-C",
                source,
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                module,
                "nested",
            ],
            vec![
                "-C",
                source,
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "commit",
                "-qm",
                "Project",
            ],
            vec!["-C", source, "worktree", "add", "-q", "--detach", target],
        ] {
            assert!(git(&command, &env).await.unwrap().success, "{command:?}");
        }
        let run = json!({ "snapshot": { "projects": [{ "id": "project", "path": source }] } });
        let workspace = json!({ "kind": "worktree", "projectId": "project", "path": target });
        assert!(
            git(
                &["-C", source, "config", "status.showUntrackedFiles", "no"],
                &env
            )
            .await
            .unwrap()
            .success
        );
        let untracked = Path::new(target).join("untracked.txt");
        tokio::fs::write(&untracked, "Keep this file")
            .await
            .unwrap();
        let dirty = ensure_clean(&workspace, &root.path().to_path_buf(), &env)
            .await
            .unwrap_err();
        assert!(dirty.message.contains("untracked files"));
        assert!(untracked.is_file());
        tokio::fs::remove_file(untracked).await.unwrap();
        let tracked = Path::new(target).join(".gitmodules");
        let original = tokio::fs::read(&tracked).await.unwrap();
        for (hide, restore) in [
            ("--assume-unchanged", "--no-assume-unchanged"),
            ("--skip-worktree", "--no-skip-worktree"),
        ] {
            assert!(
                git(&["-C", target, "update-index", hide, ".gitmodules"], &env)
                    .await
                    .unwrap()
                    .success
            );
            tokio::fs::write(&tracked, "# Keep this local change\n")
                .await
                .unwrap();
            let hidden_change = ensure_clean(&workspace, &root.path().to_path_buf(), &env)
                .await
                .unwrap_err();
            assert!(hidden_change.message.contains("cannot verify all files"));
            assert_eq!(
                tokio::fs::read(&tracked).await.unwrap(),
                b"# Keep this local change\n"
            );
            tokio::fs::write(&tracked, &original).await.unwrap();
            assert!(
                git(
                    &["-C", target, "update-index", restore, ".gitmodules"],
                    &env
                )
                .await
                .unwrap()
                .success
            );
        }
        ensure_removable_worktree(&run, &workspace, &env)
            .await
            .unwrap();
        assert!(
            git(
                &[
                    "-C",
                    target,
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.test",
                    "commit",
                    "--allow-empty",
                    "-qm",
                    "Detached work"
                ],
                &env,
            )
            .await
            .unwrap()
            .success
        );
        let detached = ensure_removable_worktree(&run, &workspace, &env)
            .await
            .unwrap_err();
        assert!(detached.message.contains("shared branch"));
        let detached_tip = git(&["-C", target, "rev-parse", "HEAD"], &env)
            .await
            .unwrap();
        assert!(detached_tip.success);
        assert!(
            git(
                &["-C", target, "update-ref", "refs/worktree/private", "HEAD"],
                &env
            )
            .await
            .unwrap()
            .success
        );
        let private = ensure_removable_worktree(&run, &workspace, &env)
            .await
            .unwrap_err();
        assert!(private.message.contains("private Git references"));
        assert!(
            git(
                &["-C", target, "update-ref", "-d", "refs/worktree/private"],
                &env
            )
            .await
            .unwrap()
            .success
        );
        assert!(
            git(&["-C", target, "switch", "--detach", "HEAD~1"], &env)
                .await
                .unwrap()
                .success
        );
        let reflog_only = ensure_removable_worktree(&run, &workspace, &env)
            .await
            .unwrap_err();
        assert!(reflog_only.message.contains("shared branch"));
        let current = git(&["-C", target, "rev-parse", "HEAD"], &env)
            .await
            .unwrap();
        let current = current.stdout.trim();
        let detached_oid = detached_tip.stdout.trim();
        let log = git(
            &["-C", target, "rev-parse", "--git-path", "logs/HEAD"],
            &env,
        )
        .await
        .unwrap();
        let log = Path::new(target).join(log.stdout.trim());
        let entries = format!(
            "{current} {detached_oid} Fixture <fixture@example.test> 1700000000 +0000\tcommit\n\
             {detached_oid} {current} Fixture <fixture@example.test> 1750000000 +0000\treset\n"
        );
        tokio::fs::write(&log, entries).await.unwrap();
        assert!(
            git(
                &[
                    "-C",
                    target,
                    "reflog",
                    "expire",
                    "--expire=2024-01-01",
                    "--expire-unreachable=never",
                    "HEAD",
                ],
                &env
            )
            .await
            .unwrap()
            .success
        );
        let remaining = git(
            &["-C", target, "reflog", "show", "--format=%H", "HEAD"],
            &env,
        )
        .await
        .unwrap();
        assert_eq!(remaining.stdout.trim(), current);
        let old_endpoint = ensure_removable_worktree(&run, &workspace, &env)
            .await
            .unwrap_err();
        assert!(old_endpoint.message.contains("shared branch"));
        assert!(
            git(
                &["-C", target, "reflog", "expire", "--expire=all", "HEAD"],
                &env
            )
            .await
            .unwrap()
            .success
        );
        assert!(
            git(
                &["-C", target, "update-ref", "ORIG_HEAD", detached_oid],
                &env
            )
            .await
            .unwrap()
            .success
        );
        let original_head = ensure_removable_worktree(&run, &workspace, &env)
            .await
            .unwrap_err();
        assert!(original_head.message.contains("shared branch"));
        assert!(
            git(
                &[
                    "-C",
                    target,
                    "branch",
                    "saved-work",
                    detached_tip.stdout.trim()
                ],
                &env
            )
            .await
            .unwrap()
            .success
        );
        ensure_removable_worktree(&run, &workspace, &env)
            .await
            .unwrap();
        let head = git(&["-C", target, "rev-parse", "HEAD"], &env)
            .await
            .unwrap();
        let head = head.stdout.trim();
        let log = git(
            &["-C", target, "rev-parse", "--git-path", "logs/HEAD"],
            &env,
        )
        .await
        .unwrap();
        let log = Path::new(target).join(log.stdout.trim());
        let mut entries = tokio::fs::read(&log).await.unwrap();
        // Each Git log record is valid and refers to the same retained commit.
        let entry =
            format!("{head} {head} Fixture <fixture@example.test> 1700000000 +0000\tFixture\n");
        entries.extend_from_slice(entry.repeat(2502).as_bytes());
        tokio::fs::write(log, entries).await.unwrap();
        ensure_removable_worktree(&run, &workspace, &env)
            .await
            .unwrap();

        assert!(
            git(&["-C", source, "worktree", "lock", target], &env)
                .await
                .unwrap()
                .success
        );
        let locked = ensure_removable_worktree(&run, &workspace, &env)
            .await
            .unwrap_err();
        assert!(locked.message.contains("Unlock this worktree"));
        assert!(
            git(&["-C", source, "worktree", "unlock", target], &env)
                .await
                .unwrap()
                .success
        );
        assert!(
            git(
                &[
                    "-C",
                    target,
                    "-c",
                    "protocol.file.allow=always",
                    "submodule",
                    "update",
                    "--init"
                ],
                &env,
            )
            .await
            .unwrap()
            .success
        );
        let initialized = ensure_removable_worktree(&run, &workspace, &env)
            .await
            .unwrap_err();
        assert!(initialized.message.contains("submodule"));
        assert!(Path::new(target).join("nested/.git").is_file());
        assert!(
            git(&["-C", target, "submodule", "deinit", "--all"], &env)
                .await
                .unwrap()
                .success
        );
        assert!(!Path::new(target).join("nested/.git").exists());
        let retained = ensure_removable_worktree(&run, &workspace, &env)
            .await
            .unwrap_err();
        assert!(retained.message.contains("retains submodule data"));
    }

    #[tokio::test]
    async fn cleanup_preserves_the_workspace_needed_to_answer_a_question() {
        let f = crate::plugin_grant_fixture::Fixture::new().await;
        let running = f.s.store.run(&f.run).await.unwrap();
        f.s.chat_acknowledge(&f.run, text(&running["chatExecution"], "messageId"))
            .await
            .unwrap();
        let run = f.run.clone();
        f.s.store
            .transaction(move |db| {
                let chat = db.conversation_for_run(&run)?.unwrap();
                db.change_run(
                    &run,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Succeeded),
                        workspace: Some(Some("/saved/workspace".into())),
                        ..Default::default()
                    },
                )?;
                db.save_question(&cairn_contracts::ChatQuestion {
                    id: crate::config::id(),
                    chat_id: chat.id,
                    run_id: run,
                    blocking: true,
                    source: String::new(),
                    status: crate::chats::QuestionStatus::Pending,
                    fields: vec![serde_json::from_value(json!({
                        "id": "review",
                        "title": "What should I review next?",
                    }))?],
                    created_at: Some(now()),
                    message_id: None,
                })
            })
            .await
            .unwrap();
        let refused = f.s.worker.cleanup(&f.s, &f.run).await.unwrap_err();
        assert_eq!(refused.status, 409);
        assert!(refused.message.contains("pending questions and messages"));
        let run = f.s.store.run(&f.run).await.unwrap();
        assert_eq!(run["workspace"], "/saved/workspace");
        assert!(run["workspaceCleanedAt"].is_null());
        f.s.shutdown.cancel();
    }

    #[tokio::test]
    async fn cleanup_can_retry_after_revocation_between_managed_directories() {
        use crate::common::ProjectFixture;
        use std::sync::atomic::{AtomicBool, Ordering};

        let f = crate::plugin_grant_fixture::Fixture::new().await;
        let running = f.s.store.run(&f.run).await.unwrap();
        f.s.chat_acknowledge(&f.run, text(&running["chatExecution"], "messageId"))
            .await
            .unwrap();
        let root =
            f.s.config
                .data_dir
                .join("runs")
                .join(&f.run)
                .join("workspace");
        let first = root.join("first");
        let second = root.join("second");
        let source = f._root.path().join("cleanup-source");
        let source_path = source.to_str().unwrap();
        let env = std::env::vars().collect();
        tokio::fs::create_dir_all(&root).await.unwrap();
        for args in [
            vec!["init", "-q", source_path],
            vec![
                "-C",
                source_path,
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "commit",
                "--allow-empty",
                "-qm",
                "Project",
            ],
        ] {
            assert!(git(&args, &env).await.unwrap().success);
        }
        let project =
            f.s.project_fixture(json!({ "name": "Cleanup source", "path": source }), None)
                .await
                .unwrap();
        for path in [&first, &second] {
            assert!(
                git(
                    &[
                        "-C",
                        source_path,
                        "worktree",
                        "add",
                        "--detach",
                        path.to_str().unwrap()
                    ],
                    &env
                )
                .await
                .unwrap()
                .success
            );
        }
        let mut snapshot = f.s.store.run(&f.run).await.unwrap()["snapshot"].clone();
        snapshot["projects"] = json!([project]);
        f.s.store
            .change_run(
                &f.run,
                crate::runs::RunChanges {
                    status: Some(RunStatus::Cancelled),
                    snapshot: Some(serde_json::from_value(snapshot).unwrap()),
                    workspace: Some(Some(root.to_string_lossy().into_owned())),
                    resume_available: Some(true),
                    boundary: Some(json!({
                        "isolated": false,
                        "workspaces": [
                            { "path": first, "kind": "worktree", "projectId": project["id"] },
                            { "path": second, "kind": "worktree", "projectId": project["id"] },
                        ],
                    })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let reserved_run = f.run.clone();
        f.s.store
            .transaction(move |db| {
                let run = db.run_state(&reserved_run)?.unwrap();
                reserve_workspace_cleanup(db, &run)
            })
            .await
            .unwrap();
        let reserved = f.s.store.run(&f.run).await.unwrap();
        assert!(crate::chats::require_workspace_not_cleaned(&reserved).is_err());

        // A restart before authorizing the first Git removal leaves both paths intact.
        let restarted = Service::new(f.s.config.clone()).await.unwrap();
        let recovered = restarted.store.run(&f.run).await.unwrap();
        assert!(first.exists() && second.exists());
        assert!(recovered["workspaceCleanedAt"].is_null());
        assert_eq!(recovered["resumeAvailable"], true);
        crate::chats::require_workspace_not_cleaned(&recovered).unwrap();
        restarted.shutdown.cancel();

        let claimed_run = f.run.clone();
        let revoke_before_removal = crate::authorization::Authorization::new(&f.s, move |db| {
            let state = db.run_state(&claimed_run)?.unwrap();
            if state.workspace_cleaned_at.is_some() {
                return Err(Error::forbidden("Revoked before removal."));
            }
            Ok(())
        });
        let error =
            f.s.worker
                .cleanup_live(&f.s, &f.run, revoke_before_removal)
                .await
                .unwrap_err();
        assert_eq!(error.status, 403);
        assert!(first.exists() && second.exists());
        let untouched = f.s.store.run(&f.run).await.unwrap();
        assert!(untouched["workspaceCleanedAt"].is_null());
        assert_eq!(untouched["resumeAvailable"], true);

        let claimed_run = f.run.clone();
        let lock_source = source.clone();
        let locked_target = first.clone();
        let locked = AtomicBool::new(false);
        let lock_after_claim = crate::authorization::Authorization::new(&f.s, move |db| {
            let state = db.run_state(&claimed_run)?.unwrap();
            if state.workspace_cleaned_at.is_some() && !locked.swap(true, Ordering::SeqCst) {
                assert!(
                    std::process::Command::new("git")
                        .arg("-C")
                        .arg(&lock_source)
                        .args(["worktree", "lock"])
                        .arg(&locked_target)
                        .status()
                        .unwrap()
                        .success()
                );
            }
            Ok(())
        });
        let error =
            f.s.worker
                .cleanup_live(&f.s, &f.run, lock_after_claim)
                .await
                .unwrap_err();
        assert_eq!(error.status, 409);
        assert!(first.exists() && second.exists());
        let untouched = f.s.store.run(&f.run).await.unwrap();
        assert!(untouched["workspaceCleanedAt"].is_null());
        assert_eq!(untouched["resumeAvailable"], true);
        assert!(
            git(
                &[
                    "-C",
                    source_path,
                    "worktree",
                    "unlock",
                    first.to_str().unwrap()
                ],
                &env
            )
            .await
            .unwrap()
            .success
        );

        let watched = first.clone();
        let authorize = crate::authorization::Authorization::new(&f.s, move |_| {
            if !watched.exists() {
                return Err(Error::forbidden("Revoked during cleanup."));
            }
            Ok(())
        });
        let error =
            f.s.worker
                .cleanup_live(&f.s, &f.run, authorize)
                .await
                .unwrap_err();
        assert_eq!(error.status, 403);
        assert!(!first.exists());
        assert!(second.exists());
        let retry = f.s.worker.cleanup(&f.s, &f.run).await.unwrap();
        assert_eq!(retry["cleaned"], true);
        assert!(!second.exists());
        assert!(f.s.store.run(&f.run).await.unwrap()["workspace"].is_null());
        f.s.shutdown.cancel();
    }

    #[tokio::test]
    async fn absent_cleanup_paths_must_still_resolve_under_the_managed_root() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = root.path().join("alias");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        let env = std::env::vars().collect();
        let removed_root = root.path().join("removed-workspace-root");
        ensure_clean(&json!({ "path": removed_root }), &removed_root, &env)
            .await
            .unwrap();
        let missing = root.path().join("already-removed");
        ensure_clean(
            &json!({ "path": missing }),
            &root.path().to_path_buf(),
            &env,
        )
        .await
        .unwrap();
        assert!(
            ensure_clean(
                &json!({ "path": link.join("missing") }),
                &root.path().to_path_buf(),
                &env
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn cleanup_claim_prevents_resuming_a_run_that_has_not_launched() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.add_run_fixture(&json!({
                    "id": "run", "taskId": "chat", "status": "cancelled",
                    "workspace": "/saved/workspace", "workspaceCleanedAt": 10,
                    "chatExecution": { "messageId": "held-turn" },
                }))?;
                let error = requeue(db, "run", Some("held-turn"), None, None, None).unwrap_err();
                assert_eq!(error.status, 409);
                assert!(error.message.contains("cleanup is in progress"));
                assert_eq!(db.run("run")?.unwrap()["status"], "cancelled");
                Ok(())
            })
            .await
            .unwrap();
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
                db.add_run_fixture(&json!({
                    "id": "run",
                    "taskId": "chat",
                    "status": "running",
                    "createdAt": 0,
                }))?;
                db.save_conversation_boundary(&json!({ "id": "chat", "runId": "run" }))?;
                // As from the run view or cancel_run: no rule can write before it pauses.
                request_cancel(db, "run", true)?;
                assert_eq!(db.conversation_boundary("chat")?.unwrap()["paused"], true);
                Ok(())
            })
            .await
            .unwrap();
        // Cancelling only a scheduled wakeup pauses the conversation too.
        store
            .transaction(|db| {
                db.add_run_fixture(&json!({
                    "id": "waiting",
                    "taskId": "waiting-chat",
                    "status": "succeeded",
                    "createdAt": 0,
                }))?;
                db.save_conversation_boundary(&json!({
                    "id": "waiting-chat",
                    "runId": "waiting",
                    "wakeup": {
                        "id": "wake", "messageId": null, "reason": "Wait for CI",
                        "seconds": 3600, "createdAt": 0, "wakeAt": 3600000,
                    },
                }))?;
                request_cancel(db, "waiting", false)?;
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
