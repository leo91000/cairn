use super::{
    Admission,
    checkpoint::{Checkpoint, RunCheckpoint, Settled},
    launch,
};
use crate::{
    accounts::{Lease, output_redactions::History},
    config::now,
    error::{Error, Result},
    provider::Provider,
    recovery, run_limits, run_output,
    run_status::RunStatus,
    service::Service,
    validation::text,
};
use cairn_contracts::EventKind;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

pub(super) const MAX_CONTROLLER_RECOVERIES: u64 = 3;
const RECEIPT_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const CODEX_RECEIPT_TIMEOUT: Duration = Duration::from_secs(10);
// Job drain, guest sync, VMM shutdown and host image sync all precede the exit.
pub(super) const CODEX_CLOSE_TIMEOUT: Duration = Duration::from_secs(90);
const VM_STOP_WAIT_REASON: &str = "Waiting for the previous VM to stop.";
pub(super) const CONTROLLER_CAPACITY_RETRY_MS: i64 = 30_000;
pub(super) const MEASUREMENT_RETRY_MS: i64 = 1_000; // One worker scheduling tick.

/// Executes a run, records how it ended and releases what it held once its
/// process is confirmed stopped.
pub(super) async fn execute(
    s: &Arc<Service>,
    mut run: Value,
    mut admission: Admission,
    cancel: CancellationToken,
) -> Result<()> {
    let run_id = text(&run, "chatId").to_owned();
    let admission_revision = run["environmentAdmissionRevision"].clone();
    let saved = load_to_start(&s.store, &run_id).await?;
    let existing = saved.is_some();
    let state = saved
        .unwrap_or_else(|| RunCheckpoint::fresh(run_limits::budget_ms(&run["snapshot"]["agent"])));
    let checkpoint = Arc::new(Checkpoint::new(s.store.clone(), run_id, state));
    let stop_heartbeat = CancellationToken::new();
    let _heartbeat_guard = stop_heartbeat.clone().drop_guard();
    let heartbeat = tokio::spawn(heartbeat(
        s.clone(),
        checkpoint.clone(),
        stop_heartbeat.clone(),
    ));
    let sensitive = History::default();
    s.worker.job_contexts.lock().await.insert(
        text(&run, "chatId").to_owned(),
        super::jobs::JobContext::new(sensitive.clone()),
    );
    let result = launch::execute(
        s,
        &mut run,
        &mut admission,
        &cancel,
        &checkpoint,
        existing,
        &sensitive,
    )
    .await;
    if let Err(error) = result {
        record_failure_for_revision(
            s,
            &checkpoint,
            &cancel,
            &error,
            &sensitive.snapshot(),
            Some(admission_revision),
        )
        .await?;
    }
    if s.shutdown.is_cancelled() {
        // An otherwise finished relay may have lost the race to shutdown
        // after emitting the provider failure but before reconciliation.
        let _ = confirm_provider_failure(s, &checkpoint, &cancel).await;
        let state = s.store.run_state(&checkpoint.id).await?;
        if state.status == RunStatus::Queued
            && state.recovery_pending
            && state.cancel_requested_at.is_none()
            && !cancel.is_cancelled()
            && !checkpoint.expired()
            && checkpoint
                .read(RunCheckpoint::needs_codex_close_recovery)
                .await
        {
            // Restart recovery owns the bounded graceful close. Forcing DELETE
            // here could interrupt a healthy guest or host filesystem sync.
            stop_heartbeat.cancel();
            let _ = heartbeat.await;
            return checkpoint.persist().await;
        }
    }
    let fenced = fence(s, &checkpoint).await?;
    if fenced {
        let saved = checkpoint.snapshot().await;
        settle_native_recovery_refusal(s, &checkpoint, &saved).await?;
    }
    stop_heartbeat.cancel();
    let _ = heartbeat.await;
    #[cfg(feature = "worker-fixture-hooks")]
    await_fixture_retirement(s, checkpoint.id.as_str()).await?;
    checkpoint.persist().await?;
    release(s, &checkpoint, admission.account.as_ref(), fenced).await
}

/// The checkpoint of a new execution, whose previous environment is fenced.
pub(super) async fn load_to_start(
    store: &crate::store::Store,
    run_id: &str,
) -> Result<Option<RunCheckpoint>> {
    let id = run_id.to_owned();
    store
        .read(move |db| {
            let mut saved = RunCheckpoint::load_in(db, &id)?;
            if let (Some(saved), Some(run)) = (&mut saved, db.run(&id)?)
                && super::idle::left_no_hold(db, &id, &run, saved)?
            {
                saved.held_environment = None;
            }
            Ok(saved)
        })
        .await
}

/// The disposable worker fixture can retain the actual final checkpoint write.
/// Default production builds contain neither the socket probe nor this barrier.
#[cfg(feature = "worker-fixture-hooks")]
async fn await_fixture_retirement(s: &Service, run_id: &str) -> Result<()> {
    use tokio::io::AsyncReadExt;

    let socket = s
        .config
        .data_dir
        .join("runs")
        .join(run_id)
        .join("fixture-retirement.sock");
    if !tokio::fs::try_exists(&socket).await? {
        return Ok(());
    }
    let state = s.store.run_state(run_id).await?;
    if !matches!(state.status, RunStatus::Failed | RunStatus::Cancelled) {
        return Ok(());
    }

    let mut gate = tokio::net::UnixStream::connect(socket).await?;
    let mut released = [0];
    // Match the fixture's existing observation budget, without changing any run deadline.
    tokio::select! {
        () = s.shutdown.cancelled() => return Ok(()),
        result = tokio::time::timeout(Duration::from_secs(60), gate.read_exact(&mut released)) => {
            result.map_err(|_| Error::timeout("Fixture retirement release was not received."))??;
        },
    }
    if released != [1] {
        return Err(Error::bad("Invalid fixture retirement release."));
    }
    Ok(())
}

/// Keeps the checkpoint and node lease current while the run executes.
async fn heartbeat(s: Arc<Service>, checkpoint: Arc<Checkpoint>, stop: CancellationToken) {
    let renewal_stop = stop.clone();
    let renewal_service = s.clone();
    let renewal_checkpoint = checkpoint.clone();
    let renewal = tokio::spawn(async move {
        let mut attempt = None;
        let mut timer = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                () = renewal_stop.cancelled() => break,
                _ = timer.tick() => {
                    if let Some(saved) = renewal_checkpoint.try_snapshot() {
                        attempt = saved.runner_id().map(str::to_owned);
                    }
                    let run_id = renewal_checkpoint.id.as_str();
                    if let Some(attempt) = &attempt {
                        let _ = crate::nodes::placement::renew_preparation(&renewal_service, run_id, attempt).await;
                    }
                    let _ = crate::nodes::placement::renew_local(&renewal_service, run_id).await;
                }
            }
        }
    });
    let mut timer = tokio::time::interval(Duration::from_secs(5));
    loop {
        tokio::select! {
            () = stop.cancelled() => break,
            _ = timer.tick() => {
                let _ = checkpoint.refresh_pause(&s).await;
                if checkpoint.read(|state| state.held_environment.is_some() && state.completed()).await
                    || s.worker.held.lock().await.contains_key(&checkpoint.id) {
                    // A queued continuation updates this same durable row. The
                    // live owner adopts it before its next provider turn.
                    continue;
                }
                if let Err(error) = checkpoint.persist().await {
                    tracing::warn!(run_id = checkpoint.id, error = %error, "Could not save the run checkpoint");
                }
            }
        }
    }
    let _ = renewal.await;
}

async fn settle_native_recovery_refusal(
    s: &Service,
    checkpoint: &Checkpoint,
    saved: &RunCheckpoint,
) -> Result<bool> {
    let Some(refusal) = super::held::read_native_recovery_refusal(s, saved).await else {
        return Ok(false);
    };
    let id = checkpoint.id.clone();
    checkpoint
        .decide(move |current, db| current.settle_native_recovery_refusal_in(db, &id, &refusal))
        .await
}

/// Last read of the same attempt before spending a replay or settling a failure.
/// The active heartbeat retains existing leases; cancellation and time limits
/// interrupt this read without opening or transferring disk ownership.
pub(super) async fn reconcile(
    s: &Service,
    checkpoint: &Checkpoint,
    cancel: &CancellationToken,
) -> Result<()> {
    let saved = checkpoint.snapshot().await;
    // First-message recovery needs the final fence, including its flush verdict.
    if saved.native_resume_uncertain()
        && settle_native_recovery_refusal(s, checkpoint, &saved).await?
    {
        return Ok(());
    }
    if !saved.managed()
        || saved.native_turn_paused()
        || saved.terminal_code.is_some()
        || saved.start_rejected == Some(true)
        || checkpoint.expired()
        || cancel.is_cancelled()
        || s.shutdown.is_cancelled()
    {
        return Ok(());
    }
    if saved.confirmed_provider_failure().is_some() {
        return Ok(());
    }
    confirm_provider_failure(s, checkpoint, cancel).await?;
    let saved = checkpoint.snapshot().await;
    if saved.terminal_code.is_some() || saved.confirmed_provider_failure().is_some() {
        return Ok(());
    }
    let Some(attempt) = saved.runner_id() else {
        return Ok(());
    };
    let remaining_ms = checkpoint
        .deadline()
        .map_or(5000, |deadline| deadline.saturating_sub(now()).max(0));
    recovery::terminal_code(
        s,
        attempt,
        saved.node_id.as_ref().and_then(|node| node.as_deref()),
        cancel,
        Duration::from_millis(remaining_ms as u64),
        false,
        |action| {
            let attempt = attempt.to_owned();
            let shutdown = s.shutdown.clone();
            let id = checkpoint.id.clone();
            async move {
                checkpoint
                    .decide(move |current, _db| {
                        let mut reserved = false;
                        match action {
                            recovery::ObservationAction::Reserve => {
                                reserved = current.reserve_observation(&attempt);
                            }
                            recovery::ObservationAction::Release => {
                                current.release_observation(&attempt);
                            }
                            recovery::ObservationAction::Exhausted => {
                                if !shutdown.is_cancelled()
                                    && current.runner_id() == Some(attempt.as_str())
                                    && current.terminal_code.is_none()
                                    && current.settled().is_none()
                                {
                                    current.release_observation(&attempt);
                                    current.terminal_code = Some(None);
                                }
                            }
                            recovery::ObservationAction::Record(code) => {
                                current.release_observation(&attempt);
                                if current.runner_id() == Some(attempt.as_str())
                                    && current.terminal_code.is_none()
                                    && current.settled().is_none()
                                    && (!shutdown.is_cancelled() || code.is_some())
                                {
                                    current
                                        .record_controller_observation(_db, &id, &attempt, code)?;
                                }
                            }
                            recovery::ObservationAction::PublishCleanup(result) => {
                                if !shutdown.is_cancelled() {
                                    current
                                        .publish_cleanup_observation(_db, &id, &attempt, result)?;
                                }
                            }
                        }
                        Ok(reserved)
                    })
                    .await
            }
        },
    )
    .await
}

pub(super) async fn confirm_provider_failure(
    s: &Service,
    checkpoint: &Checkpoint,
    cancel: &CancellationToken,
) -> Result<()> {
    let saved = checkpoint.snapshot().await;
    let receipt = tokio::select! {
        () = cancel.cancelled() => return Ok(()),
        () = s.shutdown.cancelled(), if saved.needs_codex_close_recovery() => return Ok(()),
        receipt = read_provider_failure_receipt(s, &checkpoint.id, &saved, checkpoint.deadline()) => receipt,
    };
    if let Some(receipt) = receipt {
        checkpoint
            .decide(move |current, _| {
                current.record_provider_retry_receipt(&receipt);
                Ok(())
            })
            .await?;
    }
    let saved = checkpoint.snapshot().await;
    let observation = tokio::select! {
        () = cancel.cancelled() => return Ok(()),
        result = observe_codex_failure_close(
            s, &checkpoint.id, &saved, checkpoint.deadline()
        ) => result,
    };
    let Some((attempt, result)) = observation else {
        return Ok(());
    };
    let run_id = checkpoint.id.clone();
    checkpoint
        .decide(move |current, db| {
            if current.codex_failure_close_attempt() == Some(attempt.as_str()) {
                current.record_controller_observation(db, &run_id, &attempt, Some(result))?;
            }
            Ok(())
        })
        .await
}

pub(super) async fn read_provider_failure_receipt(
    s: &Service,
    run_id: &str,
    saved: &RunCheckpoint,
    deadline: Option<i64>,
) -> Option<crate::background_jobs::controller::TurnReceipt> {
    let turn = saved.provider_receipt_to_observe()?;
    let nonblocking = saved.needs_codex_close_recovery();
    let limit = if nonblocking {
        CODEX_RECEIPT_TIMEOUT
    } else {
        RECEIPT_REQUEST_TIMEOUT
    };
    let budget = observation_budget(limit, deadline);
    tokio::time::timeout(budget, async {
        loop {
            let request = super::held::turn_receipt(s, run_id, turn, nonblocking);
            match tokio::time::timeout(RECEIPT_REQUEST_TIMEOUT, request).await {
                Ok(Ok(receipt)) => return (receipt.code == 1).then_some(receipt),
                Ok(Err(error)) if !super::held::observation_ended(&error) => return None,
                _ => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    })
    .await
    .ok()?
}

fn observation_budget(limit: Duration, deadline: Option<i64>) -> Duration {
    deadline.map_or(limit, |deadline| {
        Duration::from_millis(deadline.saturating_sub(now()).max(0) as u64).min(limit)
    })
}

/// Provider failure leaves the managed helper alive. Its normal Close request
/// drains background work and publishes the environment's actual exit.
pub(super) async fn observe_codex_failure_close(
    s: &Service,
    run_id: &str,
    saved: &RunCheckpoint,
    deadline: Option<i64>,
) -> Option<(String, crate::runner::ControllerResult)> {
    let close_deadline = [deadline, saved.codex_close_lease_until]
        .into_iter()
        .flatten()
        .min();
    let close_budget = observation_budget(CODEX_CLOSE_TIMEOUT, close_deadline);
    let result = observe_codex_exit(s, run_id, saved, close_budget, true).await;
    if result.is_some()
        || saved
            .codex_close_lease_until
            .is_none_or(|until| now() < until)
    {
        return result;
    }

    // The runner can persist a healthy exit while the manager is offline.
    // Once the lease expires, only read the result of that same attempt.
    let read_budget = observation_budget(RECEIPT_REQUEST_TIMEOUT, deadline);
    observe_codex_exit(s, run_id, saved, read_budget, false).await
}

async fn observe_codex_exit(
    s: &Service,
    run_id: &str,
    saved: &RunCheckpoint,
    budget: Duration,
    request_close: bool,
) -> Option<(String, crate::runner::ControllerResult)> {
    use crate::background_jobs::protocol::Request;
    if budget.is_zero() || s.shutdown.is_cancelled() {
        return None;
    }
    let attempt = saved.codex_failure_close_attempt()?;
    let observation = tokio::time::timeout(budget, async {
        let url = crate::nodes::transport::url_for_node(
            s,
            saved.node_id.as_ref().and_then(|node| node.as_deref()),
        );
        let token = crate::execution::secret(&s.config.data_dir, "runner-secret").await?;
        let url = format!("{url}/runs/{attempt}");
        let retry_delay = Duration::from_millis(200);
        let read_timeout = RECEIPT_REQUEST_TIMEOUT.min(budget);
        let read_exit = || crate::runner::read_codex_close(&s.http, &url, &token, read_timeout);
        if request_close {
            let run = s.store.run(run_id).await?;
            let request = Request::Close {
                request_id: crate::config::id(),
            };
            // Send Close before polling so outstanding observations cannot
            // take the relay slots needed to deliver the Close commands.
            loop {
                let outcome = super::held::request_bound(s, &run, Some(attempt), &request).await;
                if !outcome.as_ref().is_err_and(super::held::observation_ended) {
                    break;
                }
                if let Ok(Some(result)) = read_exit().await {
                    return Ok::<_, Error>(result);
                }
                tokio::time::sleep(retry_delay).await;
            }
        }
        loop {
            if let Ok(Some(result)) = read_exit().await {
                return Ok(result);
            }
            tokio::time::sleep(retry_delay).await;
        }
    });
    let result = tokio::select! {
        () = s.shutdown.cancelled() => return None,
        result = observation => result.ok()?.ok()?,
    };
    Some((attempt.to_owned(), result))
}

#[cfg(test)]
pub(super) async fn record_failure_fixture(
    s: &Service,
    checkpoint: &Checkpoint,
    cancel: &CancellationToken,
    error: &Error,
    sensitive: &[String],
) -> Result<()> {
    record_failure(s, checkpoint, cancel, error, sensitive).await
}

#[cfg(test)]
async fn record_failure(
    s: &Service,
    checkpoint: &Checkpoint,
    cancel: &CancellationToken,
    error: &Error,
    sensitive: &[String],
) -> Result<()> {
    record_failure_for_revision(s, checkpoint, cancel, error, sensitive, None).await
}

async fn record_failure_for_revision(
    s: &Service,
    checkpoint: &Checkpoint,
    cancel: &CancellationToken,
    error: &Error,
    sensitive: &[String],
    admission_revision: Option<Value>,
) -> Result<()> {
    let run_id = checkpoint.id.as_str();
    reconcile(s, checkpoint, cancel).await?;
    let saved = checkpoint.snapshot().await;
    let startup_wait = saved
        .startup_capacity_rejected()
        .then(|| saved.startup_capacity_error());
    let provider_error = saved.provider_failed().then(|| {
        Error::conflict(if saved.last_error().is_empty() {
            "Agent turn failed."
        } else {
            saved.last_error()
        })
    });
    let error = provider_error
        .as_ref()
        .or(startup_wait.as_ref())
        .unwrap_or(error);
    let observation_deferred = s.shutdown.is_cancelled() && saved.terminal_observation_pending();
    if !cancel.is_cancelled()
        && !observation_deferred
        && ((saved.terminal_code() == Some(0) && !saved.provider_failed())
            || saved.finalization_error().is_some()
            || saved.output_error().is_some())
    {
        // Do not let the transport error or its exhausted replay budget hide
        // a healthy controller result, or replay a completed failed flush.
        let id = run_id.to_owned();
        checkpoint
            .decide(move |current, db| {
                let may_resume = super::schedule::finish_recovery(db, &id, Some(current))?;
                if let Some(published) = RunCheckpoint::load_in(db, &id)? {
                    // This decision will write `current` again. Keep the Stop
                    // fence written by recovery even when it refused another launch.
                    current.antigravity_fresh_input_for = published.antigravity_fresh_input_for;
                    current.antigravity_unobserved_stop_for =
                        published.antigravity_unobserved_stop_for;
                    if may_resume {
                        current.controller_recoveries = published.controller_recoveries;
                        current.controller_recovery_reservation =
                            published.controller_recovery_reservation;
                        current.provider_retry_reservation = published.provider_retry_reservation;
                    }
                }
                Ok(())
            })
            .await?;
        return Ok(());
    }
    if super::retry::schedule(s, checkpoint, cancel, error).await? {
        return Ok(());
    }
    let id = run_id.to_owned();
    let summary = run_output::redact(&error.message, sensitive);
    let unavailable = error.is_unavailable();
    // A lost or unreadable answer proves nothing about the delivery. A recognized
    // refusal or a revoked access ends the turn.
    let answer_lost = matches!(error.status, 502..=504);
    let capacity = crate::nodes::placement::is_no_capacity(error);
    let capacity_retry_ms = if error.code.as_deref()
        == Some(crate::nodes::placement::RECLAMATION_MEASUREMENT_PENDING)
    {
        MEASUREMENT_RETRY_MS
    } else {
        CONTROLLER_CAPACITY_RETRY_MS
    };
    let cancel = cancel.clone();
    let shutdown = s.shutdown.clone();
    let paused_before_dispatch = error.code.as_deref() == Some(super::held::PAUSE_DURING_ADMISSION);
    let capacity_detail = error.message.clone();
    let capacity_nodes = error.capacity_nodes.clone();
    if capacity {
        let refused = match capacity_nodes.as_deref() {
            Some(nodes) => nodes.to_vec(),
            None => saved.node_id.clone().flatten().into_iter().collect(),
        };
        s.worker.release_idle_nodes(&refused).await;
    }
    // A recovered attempt can fail during staging while the checkpoint
    // still records a previous launch. Its selected node is already known.
    let staging_refused = error.code.as_deref() == Some(crate::native::ingress::CAPACITY_REFUSAL);
    checkpoint
        .decide(move |saved, db| {
            let run = db
                .run_record(&id)?
                .ok_or_else(|| Error::not_found("Run not found"))?;
            let cancelled = cancel.is_cancelled() || run.state.cancel_requested_at.is_some();
            let restart_cleanup = shutdown.is_cancelled() && saved.cleanup_observation_pending();
            let expired = saved.budget_spent() && !restart_cleanup;
            let selection_replaced = admission_revision.as_ref().is_some_and(|revision| run.boundary["environmentAdmissionRevision"] != *revision)
                && run.boundary["environmentExpired"] == true
                && !crate::environment_expiration::pending(db, &id)?;
            if (capacity || selection_replaced) && !cancelled && !expired && !shutdown.is_cancelled() {
                let restored_retry = saved.restore_capacity_rejection(&run.state);
                saved.capacity_retry_at = Some(now() + capacity_retry_ms);
                // Capacity can fail before the first reservation. An
                // isolated plan alone owns no runner to fence.
                let before_first_attempt = capacity && saved.before_first_attempt(db, &run)?;
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        recovery_pending: Some(!before_first_attempt),
                        finished_at: Some(None),
                        retry: restored_retry.map(Some),
                        // It never started: it has waited since the same time.
                        boundary: Some(serde_json::json!({
                            "requeuedAt": run.boundary["requeuedAt"],
                        })),
                        ..Default::default()
                    },
                )?;
                let detail = if selection_replaced {
                    "The destination or backend changed during preparation. Retrying its first admission.".to_owned()
                } else if capacity_nodes.is_none() && (staging_refused || saved.start_rejected == Some(true)) {
                    super::schedule::controller_wait_detail(db, saved, &capacity_detail)?
                } else {
                    capacity_detail
                };
                let nodes = capacity_nodes.map_or_else(
                    || saved.node_id.clone().flatten().into_iter().collect(),
                    Vec::from,
                );
                return super::schedule::report_capacity_wait_in(db, &id, &detail, nodes);
            }
            let switch_account = !cancelled
                && !expired
                && run.state.status.is_active()
                && run.state.session_id.is_some()
                && saved.confirmed_codex_quota()
                && !saved.wait_launch_claimed(&run.boundary);
            if switch_account {
                saved.recovery_deadline_ms = saved.recovery_deadline_at(now());
                let reason = "Usage exhausted. Waiting for an available Codex account to resume.";
                db.change_run(&id, crate::runs::RunChanges {
                    status: Some(RunStatus::Queued),
                    recovery_pending: Some(true),
                    account_wait_reason: Some(Some(reason.into())),
                    finished_at: Some(None),
                    error: Some(None),
                    ..Default::default()
                })?;
                db.event(&id, &EventKind::Status, reason, None)?;
                return Ok(());
            }
            let recover_controller = can_recover_controller(
                saved,
                &run,
                unavailable,
                cancelled || expired || shutdown.is_cancelled(),
            );
            let reconcile_wakeup = answer_lost
                && !cancelled
                && !expired
                && !shutdown.is_cancelled()
                && (saved.controller_recoveries() < MAX_CONTROLLER_RECOVERIES
                    || saved.has_controller_recovery_reservation())
                && db
                    .run(&id)?
                    .is_some_and(|run| saved.reconciles_lost_wakeup(&run));
            if reconcile_wakeup {
                saved.retire_lost_wakeup_environment();
            }
            let recover_controller = recover_controller || reconcile_wakeup;
            if recover_controller && !saved.has_controller_recovery_reservation() {
                saved.controller_recoveries = Some(saved.controller_recoveries() + 1);
                saved.controller_recovery_reservation = saved.runner_id().map(str::to_owned);
            }
            let paused = saved.native_turn_paused() || (paused_before_dispatch
                && saved.turn_pending == Some(true)
                && (matches!(saved.native_resume, Some(super::checkpoint::NativeResume::Preparing { .. }))
                    || saved.native_admission_deferred()));
            let status = if cancelled {
                RunStatus::Cancelled
            } else if expired {
                RunStatus::Failed
            } else if shutdown.is_cancelled() || paused || recover_controller {
                RunStatus::Queued
            } else {
                RunStatus::Failed
            };
            let turn = super::checkpoint::antigravity_execution_id(&run.boundary).or(Some(&id));
            if cancelled {
                saved.fence_unobserved_antigravity_stop(turn);
            }
            let native_uncertain = saved.native_resume_uncertain();
            let replay_refused = saved.antigravity_replay_refused(turn)
                || saved.native_replay_refused()
                || saved.wait_launch_claimed(&run.boundary);
            let message = if cancelled && replay_refused {
                "Run stopped. Send a new message to continue."
            } else if cancelled {
                "Run stopped. You can resume this conversation."
            } else if expired && !saved.confirmed_disk_failure_before_expiry() {
                crate::run_limits::EXCEEDED_MESSAGE
            } else if paused {
                "Native turn paused. The saved conversation will resume automatically."
            } else if native_uncertain && shutdown.is_cancelled() {
                "Recovering after worker restart."
            } else if reconcile_wakeup {
                // The transport error can advise against a restart that Cairn now prepares.
                tracing::warn!(run_id = id, reason = %summary, "Lost the answer to a Codex wakeup");
                super::schedule::RETRY_AFTER_STOP
            } else if native_uncertain {
                super::checkpoint::NativeResume::UNCERTAIN_MESSAGE
            } else if status == RunStatus::Failed {
                let message = saved.native_start_failure(&summary);
                if message != summary {
                    tracing::warn!(run_id = id, reason = %summary, "A native reconciliation could not start");
                }
                message
            } else {
                &summary
            };
            let needs_fence = saved.isolated() && saved.runner_id().is_some();
            if needs_fence && status != RunStatus::Queued {
                saved.settled = Some(Some(Settled::failure(status, message)));
            }
            let mut patch = failure_changes(status, needs_fence, message);
            if status == RunStatus::Queued && saved.native_admission_deferred() {
                // A planned stop before dispatch cannot spend a paid retry.
                patch.retry = saved.restore_capacity_rejection(&run.state).map(Some);
            }
            if replay_refused {
                patch.resume_available = Some(false);
            }
            // A retry already reserved by this transaction is progress. Keep
            // the diagnostic in the run log without ending the conversation
            // with a failure card. A refusal or spent budget remains an error.
            let retrying = recover_controller
                && status == RunStatus::Queued
                && (!replay_refused || reconcile_wakeup);
            if retrying {
                let reason = if needs_fence {
                    super::schedule::RETRY_AFTER_STOP
                } else {
                    "Execution interrupted. Cairn will retry automatically."
                };
                patch.account_wait_reason = Some(Some(reason.into()));
            }
            if status == RunStatus::Queued && shutdown.is_cancelled()
                && !paused && !native_uncertain && super::disk_wait::pending_admission(&run.state)
            {
                patch.account_wait_reason = None;
            }
            let kind = if shutdown.is_cancelled() || paused || retrying {
                EventKind::Status
            } else {
                EventKind::Error
            };
            db.change_run(&id, patch)?;
            if unavailable && !reconcile_wakeup && !paused && !cancelled && !expired && !shutdown.is_cancelled() && saved.native_start_outcome_unknown() {
                saved.pending_native_start_error = Some(message.to_owned());
            } else {
                db.event(&id, &kind, message, None)?;
            }
            // Managed executions publish this boundary when their fence settles.
            if cancelled && !needs_fence {
                let run = crate::error::required(db.run(&id)?, "Run not found")?;
                let payload = crate::chats::continuation::stop_event_payload(db, &run)?;
                db.event(&id, &EventKind::Status, RunStatus::Cancelled.as_str(), payload.as_ref())?;
            }
            Ok(())
        })
        .await
}

/// Apply the same bounded recovery policy at the durable decision point.
fn can_recover_controller(
    saved: &RunCheckpoint,
    run: &crate::runs::RunRecord,
    unavailable: bool,
    stopped: bool,
) -> bool {
    let mode_change = run.placement.native_mode_interruption.is_some();
    let may_retry = mode_change
        || saved.controller_recoveries() < MAX_CONTROLLER_RECOVERIES
        || saved.has_controller_recovery_reservation();
    unavailable
        && !saved.native_turn_paused()
        && saved.managed()
        && saved
            .native_resume
            .and_then(super::checkpoint::NativeResume::failure)
            .is_none()
        && !saved.completed()
        && !saved.provider_failed()
        && may_retry
        && (mode_change || run.state.session_id.is_some())
        && !(run.state.session_id.is_none() && saved.antigravity_start_unconfirmed())
        && !stopped
}

#[cfg(test)]
async fn recovers_controller(
    s: &Service,
    checkpoint: &Checkpoint,
    saved: &RunCheckpoint,
    cancel: &CancellationToken,
    error: &Error,
) -> Result<bool> {
    let run = s.store.run_record(&checkpoint.id).await?;
    Ok(can_recover_controller(
        saved,
        &run,
        error.is_unavailable(),
        checkpoint.expired() || cancel.is_cancelled() || s.shutdown.is_cancelled(),
    ))
}

/// A run whose VM may still be running stays queued for recovery; its final
/// fields are settled from the checkpoint once the VM is fenced.
fn failure_changes(status: RunStatus, needs_fence: bool, summary: &str) -> crate::runs::RunChanges {
    let recovery_pending = needs_fence || status == RunStatus::Queued;
    let finished_at = (!recovery_pending).then(now);
    let error = (status == RunStatus::Failed).then_some(summary);
    let wait_reason = if needs_fence {
        Some(VM_STOP_WAIT_REASON)
    } else if status == RunStatus::Queued {
        Some("Paused for worker restart. This run will resume automatically.")
    } else {
        None
    };
    let status = if needs_fence {
        RunStatus::Queued
    } else {
        status
    };
    crate::runs::RunChanges {
        status: Some(status),
        recovery_pending: Some(recovery_pending),
        finished_at: Some(finished_at),
        summary: Some(summary.to_owned()),
        error: Some(error.map(str::to_owned)),
        account_wait_reason: Some(wait_reason.map(str::to_owned)),
        ..Default::default()
    }
}

/// Returns whether the execution is confirmed stopped. Otherwise recovery
/// still owes the fence, with the outcome saved in the checkpoint.
pub(super) async fn fence(s: &Service, checkpoint: &Checkpoint) -> Result<bool> {
    let run_id = checkpoint.id.as_str();
    let has_runner = checkpoint
        .read(|c| c.isolated() && c.runner_id().is_some())
        .await;
    if !has_runner
        || checkpoint
            .fence(s, &s.store.run(run_id).await?)
            .await
            .is_ok()
    {
        return Ok(true);
    }
    let current = s.store.run_state(run_id).await?;
    let preserves_success = current.status == RunStatus::Succeeded && current.recovery_pending;
    if current.status != RunStatus::Queued {
        let settled = Settled::from_state(&current);
        checkpoint
            .update(|c| c.settled = Some(Some(settled)))
            .await?;
    }
    let patch = crate::runs::RunChanges {
        status: (!preserves_success).then_some(RunStatus::Queued),
        recovery_pending: Some(true),
        finished_at: (!preserves_success).then_some(None),
        account_wait_reason: Some(Some(
            current
                .account_wait_reason
                .filter(|reason| super::schedule::preserve_recovery_notice(reason))
                .unwrap_or_else(|| VM_STOP_WAIT_REASON.to_owned()),
        )),
        ..Default::default()
    };
    s.store.change_run(run_id, patch).await?;
    Ok(false)
}

pub(super) async fn release(
    s: &Service,
    checkpoint: &Checkpoint,
    account: Option<&Lease>,
    fenced: bool,
) -> Result<()> {
    let run_id = checkpoint.id.as_str();
    let saved = checkpoint.snapshot().await;
    let restart_cleanup = s.shutdown.is_cancelled()
        && saved.cleanup_observation_pending()
        && saved.settled().is_none();
    if fenced && let Some(pending) = saved.pending_native_cleanup() {
        // The live checkpoint has had its last write. Keep its active
        // reservation while allowing deferred recovery to publish the verdict.
        s.worker.held.lock().await.remove(run_id);
        s.worker
            .deferred_cleanup_observers
            .lock()
            .await
            .accept_handoff(run_id, &pending.attempt);
    } else if fenced
        && !restart_cleanup
        && (saved.settled().is_some()
            || saved.finalization_failure_attempt.is_some()
            || saved.native_recovery_capacity_refused()
            || saved.startup_capacity_rejected())
    {
        let id = run_id.to_owned();
        let mut expected = saved.clone();
        expected.process = None;
        s.store
            .transaction(move |db| {
                let current = RunCheckpoint::load_in(db, &id)?;
                if !recovery::same_execution(current.as_ref(), Some(&expected)) {
                    return Err(Error::conflict(
                        "Execution attempt changed before release settlement.",
                    ));
                }
                // Cancellation accepted during fencing wins in this same commit.
                super::schedule::finish_recovery(db, &id, current.as_ref()).map(|_| ())
            })
            .await?;
    } else if fenced && !restart_cleanup {
        // An idle environment is confirmed closed. Its next message can start.
        let (id, mut expected) = (run_id.to_owned(), saved.clone());
        expected.process = None;
        s.store
            .transaction(move |db| {
                if let Some(current) = RunCheckpoint::load_in(db, &id)?
                    && recovery::same_execution(Some(&current), Some(&expected))
                    && super::idle::precedes_queued_message(db, &id, &current)?
                {
                    super::schedule::finish_recovery(db, &id, Some(&current))?;
                }
                Ok(())
            })
            .await?;
    }
    if fenced
        && let Some(account) = account
        && s.accounts.release(s, account).await.is_err()
    {
        let detail = json!({ "id": account.account_id, "runId": run_id });
        s.store.audit("account.release_failed", detail).await?;
    }
    s.mcps.revoke_run(s, run_id).await?;
    if fenced {
        clear_credentials(s, run_id).await;
    }
    if let Some(runner) = saved.runner_id() {
        if fenced {
            crate::nodes::placement::release(s, runner).await?;
        }
        let plan = s
            .config
            .data_dir
            .join("runner-plans")
            .join(format!("{runner}.json"));
        // The plan is gone when the runner never started.
        let _ = tokio::fs::remove_file(plan).await;
    }
    Ok(())
}

async fn clear_credentials(s: &Service, run_id: &str) {
    let directory = s.config.data_dir.join("runs").join(run_id);
    for provider in Provider::ALL {
        if let Err(error) = crate::accounts::clear_run_homes(provider, &directory).await {
            tracing::warn!(run_id, error = %error, "Could not clear run credentials");
        }
    }
    crate::execution::clear_run_credentials(&directory).await;
}

#[cfg(test)]
use crate::run_fixture::DbRunFixture;

#[cfg(test)]
#[path = "execution_tests.rs"]
mod tests;
