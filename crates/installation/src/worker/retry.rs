//! Commit an agent retry once; admission waits without retaining an account.
use super::checkpoint::{Checkpoint, RunCheckpoint};
use crate::{
    config::now,
    error::{Error, Result},
    run_retry::{Cause, Retry},
    run_status::RunStatus,
    service::Service,
    store::Db,
};
use cairn_contracts::EventKind;
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn unconfirmed_managed_failure(saved: &RunCheckpoint, cause: &Cause) -> bool {
    saved.managed()
        && saved.provider_failed()
        && (!cause.startup || saved.controller_turn_id.is_some())
        && saved.confirmed_provider_failure() != Some(cause)
}

pub(super) async fn schedule(
    s: &Service,
    checkpoint: &Checkpoint,
    cancel: &CancellationToken,
    error: &Error,
) -> Result<bool> {
    if cancel.is_cancelled() || s.shutdown.is_cancelled() || checkpoint.expired() {
        return Ok(false);
    }
    let saved = checkpoint.snapshot().await;
    let Some(cause) = saved.retry_cause.as_ref().and_then(Option::as_ref) else {
        return Ok(false);
    };
    if saved.completed()
        || unconfirmed_managed_failure(&saved, cause)
        || saved.finalization_error().is_some()
        || (cause.message != error.message && saved.confirmed_provider_failure() != Some(cause))
    {
        return Ok(false);
    }
    let id = checkpoint.id.clone();
    let cancel = cancel.clone();
    let shutdown = s.shutdown.clone();
    let cause = cause.clone();
    let error_message = error.message.clone();
    checkpoint
        .decide(move |current, db| {
            let run = db
                .run_record(&id)?
                .ok_or_else(|| Error::not_found("Run not found"))?;
            if cancel.is_cancelled()
                || shutdown.is_cancelled()
                || current.budget_spent()
                || current.completed()
                || current.finalization_error().is_some()
                || unconfirmed_managed_failure(current, &cause)
                || current.retry_cause.as_ref().and_then(Option::as_ref) != Some(&cause)
                || (cause.message != error_message
                    && current.confirmed_provider_failure() != Some(&cause))
                || run.state.cancel_requested_at.is_some()
                || (run.state.session_id.is_none() && !cause.startup)
                || !run.state.status.is_active()
            {
                return Ok(false);
            }
            schedule_in(db, &id, current, &run.state, &run.boundary, cause)
        })
        .await
}

/// Commit a provider retry and its attempt-bound authorization together.
pub(super) fn schedule_in(
    db: &Db<'_>,
    id: &str,
    current: &mut super::checkpoint::RunCheckpoint,
    run: &cairn_contracts::ExecutionState,
    boundary: &serde_json::Value,
    cause: crate::run_retry::Cause,
) -> Result<bool> {
    let claimed_wait = current.wait_launch_claimed(boundary);
    let confirmed_unsent = cause.startup
        && current.confirmed_provider_failure() == Some(&cause)
        && current.launched_turn_before != current.launched_turn;
    // A confirmed startup failure only proves the replacement did not
    // submit. Its bounded retry must keep the original history obligation.
    let retry_history = current.native_history.is_some()
        && cause.startup
        && current.confirmed_provider_failure() == Some(&cause)
        && current.native_recovery_turn.is_some()
        && current.native_steering_ready != Some(true)
        && current.launched_turn.is_some()
        && current.launched_turn_before == current.launched_turn
        && matches!(
            current.native_resume,
            Some(super::checkpoint::NativeResume::Dispatched { .. })
        );
    if !retry_history && (current.native_replay_refused() || (claimed_wait && !confirmed_unsent)) {
        return Ok(false);
    }
    let native_preparation = match current.native_resume {
        // Only an idle environment was left to continue, and no engine ever
        // received the message: its next start is an ordinary one.
        Some(_) if confirmed_unsent && super::idle::took(db, id, boundary)? => None,
        Some(super::checkpoint::NativeResume::Dispatched {
            deadline: Some(deadline),
        }) if cause.startup => Some(super::checkpoint::NativeResume::Preparing { deadline }),
        _ => None,
    };
    let at = now();
    let Some(mut retry) = Retry::next(run.retry.as_ref(), cause, at) else {
        return Ok(false);
    };
    if let Some(not_before) = current.provider_retry_not_before
        && let Some(next) = &mut retry.next_attempt_at
    {
        *next = (*next).max(not_before);
        if retry.deadline_at.is_some_and(|deadline| *next >= deadline) {
            return Ok(false);
        }
    }
    if let Some(super::checkpoint::NativeResume::Preparing { deadline }) = native_preparation
        && retry.next_attempt_at.is_some_and(|next| next >= deadline)
    {
        return Ok(false);
    }
    let delay_ms = retry.next_attempt_at.unwrap().saturating_sub(at);
    let seconds = (delay_ms + 999) / 1000;
    let reason = format!(
        "Temporary agent error. Retrying in {seconds} seconds (attempt {}/{}).",
        retry.attempt, retry.limit
    );
    // A native first-message retry is authorized by the controller's
    // refusal. It has no provider session to advertise if the retry fails.
    let unsent_native = run.session_id.is_none()
        && !current.launched()
        && current.start_rejected == Some(true)
        && current.native_execution(boundary);
    let patch = crate::runs::RunChanges {
        status: Some(RunStatus::Queued),
        retry: Some(Some(retry.clone())),
        recovery_pending: Some(true),
        resume_available: Some(!unsent_native && !retry_history),
        finished_at: Some(None),
        error: Some(None),
        account_wait_reason: Some(Some(reason.clone())),
        account_required: Some(None),
        ..Default::default()
    };
    if current.managed() {
        current.provider_retry_reservation = current.runner_id().map(str::to_owned);
    }
    // A native startup refusal can retry known-unsent input under the same cutoff.
    if claimed_wait && native_preparation.is_none() {
        current.launched = current.launched_before;
        current.launched_turn = current.launched_turn_before.take();
    }
    current.native_resume_refused(native_preparation);
    if native_preparation.is_none() {
        current.native_resume_quota_required = None;
    }
    db.change_run(id, patch)?;
    db.event(
        id,
        &EventKind::RetryScheduled,
        &reason,
        Some(&json!({ "retry": retry })),
    )?;
    db.audit("run.retry.scheduled", &json!({ "id": id, "retry": retry }))?;
    Ok(true)
}

/// Expire a delayed recovery only after its old execution has been fenced.
pub(super) async fn expire(s: &Service, id: &str) -> Result<bool> {
    let id = id.to_owned();
    s.store.transaction(move |db| expire_in(db, &id)).await
}

/// Admission calls this again after asynchronous preparation. Both callers have
/// fenced the previous execution before entering the transaction.
pub(super) fn expire_in(db: &Db<'_>, id: &str) -> Result<bool> {
    let record = db
        .run_record(id)?
        .ok_or_else(|| Error::not_found("Run not found"))?;
    let run = record.state;
    if run.status != RunStatus::Queued || run.cancel_requested_at.is_some() {
        return Ok(false);
    }
    let saved = RunCheckpoint::load_in(db, id)?;
    let quota_expired = saved
        .as_ref()
        .and_then(RunCheckpoint::account_wait_deadline)
        .is_some_and(|deadline| now() >= deadline);
    // An earlier transient retry can have completed its delay long before
    // this quota refusal. Keep its budget for future transient errors only.
    let rotating = saved.as_ref().is_some_and(|saved| {
        saved.codex_quota == Some(true)
            && (saved.turn_pending == Some(true) || saved.confirmed_codex_quota())
    });
    let pending_retry = run
        .retry
        .as_ref()
        .is_some_and(|retry| retry.next_attempt_at.is_some());
    if !quota_expired
        && ((rotating && !pending_retry) || !Retry::expired(run.retry.as_ref(), now()))
    {
        return Ok(false);
    }
    match crate::conversation_lifecycle::require_active_run(db, id) {
        Ok(()) => {}
        Err(error) if error.is_conflict() => return Ok(false),
        Err(error) => return Err(error),
    }
    let turn = super::checkpoint::antigravity_execution_id(&record.boundary).or(Some(id));
    let needs_input = saved
        .as_ref()
        .is_some_and(|saved| saved.antigravity_replay_refused(turn));
    let reconciling = saved
        .as_ref()
        .is_some_and(|saved| saved.native_history.is_some());
    let message = if quota_expired {
        crate::run_limits::EXCEEDED_MESSAGE
    } else if needs_input {
        crate::antigravity::RETRY_UNCONFIRMED_MESSAGE
    } else {
        let expired = crate::run_retry::CHAT_RECOVERY_EXPIRED;
        saved
            .as_ref()
            .map_or(expired, |saved| saved.native_start_failure(expired))
    };
    let mut retry = run.retry;
    if let Some(retry) = &mut retry {
        retry.next_attempt_at = None;
    }
    db.change_run(
        id,
        crate::runs::RunChanges {
            status: Some(RunStatus::Failed),
            finished_at: Some(Some(now())),
            error: Some(Some((message).to_owned())),
            summary: Some((message).to_owned()),
            account_wait_reason: Some(None),
            recovery_pending: Some(false),
            retry: Some(retry),
            resume_available: (needs_input || reconciling).then_some(false),
            ..Default::default()
        },
    )?;
    db.event(
        id,
        &EventKind::Status,
        RunStatus::Failed.as_str(),
        Some(&json!({ "error": { "message": message } })),
    )?;
    Ok(true)
}
