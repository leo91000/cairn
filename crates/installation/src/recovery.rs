use crate::{
    config::now,
    error::{Error, Result},
    execution::secret,
    provider::Provider,
    run_status::RunStatus,
    service::Service,
    validation::text,
    worker::checkpoint::RunCheckpoint,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{path::Path, time::Duration};

/// Identifies one process instance across PID reuse and host reboots.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessIdentity {
    pub pid: u64,
    pub start: String,
    pub boot: String,
}

pub async fn process_identity(pid: u32) -> Result<Option<ProcessIdentity>> {
    let stat = match tokio::fs::read_to_string(format!("/proc/{pid}/stat")).await {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let fields = stat
        .rsplit_once(") ")
        .map(|(_, s)| s.split(' ').collect::<Vec<_>>())
        .ok_or_else(|| Error::internal("Invalid process status"))?;
    if fields.first() == Some(&"Z") {
        return Ok(None);
    }
    let start = fields
        .get(19)
        .ok_or_else(|| Error::internal("Invalid process status"))?;
    let boot = tokio::fs::read_to_string("/proc/sys/kernel/random/boot_id").await?;
    Ok(Some(ProcessIdentity {
        pid: pid.into(),
        start: (*start).to_owned(),
        boot: boot.trim().to_owned(),
    }))
}

async fn is_running(pid: u32, identity: &ProcessIdentity) -> Result<bool> {
    Ok(process_identity(pid)
        .await?
        .is_some_and(|current| current.start == identity.start && current.boot == identity.boot))
}

pub async fn fence_process(identity: &ProcessIdentity) -> Result<()> {
    let pid = i32::try_from(identity.pid)
        .ok()
        .filter(|pid| *pid > 1)
        .ok_or_else(|| Error::bad("Invalid saved process identity."))?;
    let unsigned_pid = pid.unsigned_abs();
    if !is_running(unsigned_pid, identity).await? {
        return Ok(());
    }
    let result = unsafe { libc::kill(pid, libc::SIGTERM) };
    if result != 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error.into());
        }
    }
    let deadline = now() + 5000;
    while is_running(unsigned_pid, identity).await? {
        if now() >= deadline {
            return Err(Error::unavailable(
                "Waiting for the previous run process to stop.",
            ));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

/// Observe the existing attempt before stopping it or deciding whether to replay.
/// This never acquires a workspace, starts an agent, or replays retained output.
#[derive(Clone)]
pub(crate) enum ObservationAction {
    Reserve,
    Release,
    Exhausted,
    Record(Option<crate::runner::ControllerResult>),
    PublishCleanup(Option<crate::runner::ControllerResult>),
}

pub(crate) async fn terminal_code<F, Fut>(
    s: &Service,
    attempt: &str,
    node: Option<&str>,
    cancel: &tokio_util::sync::CancellationToken,
    limit: Duration,
    cleanup_observation_pending: bool,
    mut persist: F,
) -> Result<()>
where
    F: FnMut(ObservationAction) -> Fut,
    Fut: std::future::Future<Output = Result<bool>>,
{
    let runner_url = crate::nodes::transport::url_for_node(s, node);
    if runner_url.is_empty() {
        let action = if cleanup_observation_pending {
            ObservationAction::PublishCleanup(None)
        } else {
            ObservationAction::Exhausted
        };
        persist(action).await?;
        return Ok(());
    }
    let token = match secret(&s.config.data_dir, "runner-secret").await {
        Ok(token) => token,
        Err(error) if cleanup_observation_pending => {
            tracing::warn!(attempt, %error, "Could not authenticate optional cleanup observation");
            persist(ObservationAction::PublishCleanup(None)).await?;
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let url = format!("{runner_url}/runs/{attempt}");
    let max_observation = Duration::from_secs(5);
    // An interrupted cleanup observation already has a durable workload fence.
    // On restart its read budget is independent of the expired workload budget.
    let budget = if cleanup_observation_pending {
        max_observation
    } else {
        limit.min(max_observation)
    };
    let deadline = tokio::time::Instant::now() + budget;
    if cleanup_observation_pending {
        let result = observe_cleanup_retirement(s, &url, &token, deadline, cancel).await;
        persist(ObservationAction::PublishCleanup(result)).await?;
        return Ok(());
    }
    loop {
        if s.shutdown.is_cancelled() || cancel.is_cancelled() {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            persist(ObservationAction::Exhausted).await?;
            return Ok(());
        }
        // Do not drop an in-flight transaction: it may still commit after its
        // caller is cancelled, leaving an active checkpoint's memory stale.
        if !persist(ObservationAction::Reserve).await? {
            persist(ObservationAction::Exhausted).await?;
            return Ok(());
        }
        if s.shutdown.is_cancelled()
            || cancel.is_cancelled()
            || tokio::time::Instant::now() >= deadline
        {
            persist(ObservationAction::Release).await?;
            if !s.shutdown.is_cancelled() && !cancel.is_cancelled() {
                persist(ObservationAction::Record(None)).await?;
            }
            return Ok(());
        }
        let wait = crate::runner::wait_for_exit(&s.http, &url, &token);
        let result = tokio::select! {
            () = s.shutdown.cancelled() => None,
            () = cancel.cancelled() => None,
            result = tokio::time::timeout_at(deadline, wait) => Some(result),
        };
        match result {
            None => {
                persist(ObservationAction::Release).await?;
                return Ok(());
            }
            Some(Ok(Ok(code))) => {
                let pending_cleanup = code.finalization_failed && code.native_cleanup.is_some();
                persist(ObservationAction::Record(Some(code))).await?;
                // The existing deadline applies to the original observation.
                // Persist the known failure before trying optional retirement.
                if pending_cleanup {
                    let result =
                        observe_cleanup_retirement(s, &url, &token, deadline, cancel).await;
                    persist(ObservationAction::PublishCleanup(result)).await?;
                }
                return Ok(());
            }
            Some(Err(_)) => {
                persist(ObservationAction::Record(None)).await?;
                return Ok(());
            }
            Some(Ok(Err(_))) => {
                persist(ObservationAction::Release).await?;
            }
        }
        let next_read = (tokio::time::Instant::now() + Duration::from_millis(200)).min(deadline);
        tokio::select! {
            () = s.shutdown.cancelled() => return Ok(()),
            () = cancel.cancelled() => return Ok(()),
            () = tokio::time::sleep_until(next_read) => {}
        }
    }
}

/// Optional retirement evidence never replaces the already durable failure.
async fn observe_cleanup_retirement(
    s: &Service,
    url: &str,
    token: &str,
    deadline: tokio::time::Instant,
    cancel: &tokio_util::sync::CancellationToken,
) -> Option<crate::runner::ControllerResult> {
    if tokio::time::Instant::now() >= deadline || s.shutdown.is_cancelled() || cancel.is_cancelled()
    {
        return None;
    }
    let retirement = crate::runner::observe_cleanup_retirement(&s.http, url, token);
    tokio::select! {
        () = s.shutdown.cancelled() => None,
        () = cancel.cancelled() => None,
        result = tokio::time::timeout_at(deadline, retirement) => result.ok().and_then(Result::ok),
    }
    .filter(|result| result.physical_finalized && result.native_cleanup.is_some())
}

/// Stops every trace of the run's previous execution before it may be relaunched.
pub async fn fence(s: &Service, run: &Value) -> Result<()> {
    fence_authorized(s, run, crate::authorization::Authorization::default()).await
}

pub(crate) async fn fence_authorized(
    s: &Service,
    run: &Value,
    authorize: crate::authorization::Authorization,
) -> Result<()> {
    let run_id = text(run, "id");
    let checkpoint = RunCheckpoint::load(&s.store, run_id).await?;
    fence_attempt_authorized(s, run, checkpoint.as_ref(), authorize)
        .await
        .map(|_| ())
}

/// Compare the physical owner, not the checkpoint's mutable evidence.
pub(crate) fn same_execution(left: Option<&RunCheckpoint>, right: Option<&RunCheckpoint>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => {
            left.runner_id() == right.runner_id()
                && left.node_id == right.node_id
                && left.process() == right.process()
        }
        _ => false,
    }
}

fn explicit_native_cleanup_retry(saved: &RunCheckpoint, attempt: &str) -> bool {
    saved.turn_pending == Some(true)
        && saved.acknowledged_finalization_failure_attempt.as_deref() == Some(attempt)
        && saved
            .prepared()
            .is_some_and(|plan| plan["backend"] == "native")
}

/// Fence only the attempt selected by the caller, including its process and node.
pub(crate) async fn fence_attempt(
    s: &Service,
    run: &Value,
    expected: Option<&RunCheckpoint>,
) -> Result<FenceDisposition> {
    fence_attempt_authorized(
        s,
        run,
        expected,
        crate::authorization::Authorization::default(),
    )
    .await
}

pub(crate) enum FenceDisposition {
    Fenced,
    /// Settlement of a completed chat belongs to the durable native observer.
    DeferredNativeCleanup,
}

async fn fence_attempt_authorized(
    s: &Service,
    run: &Value,
    expected: Option<&RunCheckpoint>,
    authorize: crate::authorization::Authorization,
) -> Result<FenceDisposition> {
    let run_id = text(run, "id");
    let checkpoint = RunCheckpoint::load(&s.store, run_id).await?;
    if !same_execution(checkpoint.as_ref(), expected) {
        return Err(Error::conflict(
            "Execution attempt changed during recovery.",
        ));
    }
    let process = checkpoint
        .as_ref()
        .and_then(RunCheckpoint::process)
        .cloned();
    let node = checkpoint
        .as_ref()
        .and_then(|saved| saved.node_id.as_ref())
        .and_then(|node| node.as_deref())
        .map(str::to_owned);
    authorize.recheck().await?;
    if crate::nodes::placement::rejected_native_preparation_state(s, run_id, checkpoint.as_ref())
        .await?
        == Some(crate::nodes::placement::RejectedNativePreparation::Released)
    {
        return Ok(FenceDisposition::Fenced);
    }
    if checkpoint
        .as_ref()
        .is_some_and(RunCheckpoint::prepared_before_placement)
    {
        let expected = checkpoint.clone();
        let id = run_id.to_owned();
        let only_prepared = s
            .store
            .read(move |db| {
                let current = RunCheckpoint::load_in(db, &id)?;
                if !same_execution(current.as_ref(), expected.as_ref()) {
                    return Err(Error::conflict(
                        "Execution attempt changed during recovery.",
                    ));
                }
                let Some(saved) = current.filter(RunCheckpoint::prepared_before_placement) else {
                    return Ok(false);
                };
                let Some(run) = db.run_record(&id)? else {
                    return Ok(false);
                };
                saved.before_first_attempt(db, &run)
            })
            .await?;
        authorize.recheck().await?;
        if only_prepared {
            return Ok(FenceDisposition::Fenced);
        }
    }
    if let Some(process) = &process {
        fence_process(process).await?;
    }
    let isolated =
        run["isolated"] == true || checkpoint.as_ref().is_some_and(RunCheckpoint::isolated);
    let mut confirmed_native_flush = false;
    let mut confirmed_unstarted = false;
    let mut startup_receipt = None;
    if isolated {
        let attempt = expected
            .and_then(RunCheckpoint::runner_id)
            .unwrap_or(run_id);
        let runner_url = crate::nodes::transport::url_for_node(s, node.as_deref());
        let settled_status = checkpoint
            .as_ref()
            .filter(|saved| {
                saved.managed()
                    && saved.finalization_failure_attempt.as_deref() != Some(attempt)
                    && saved.acknowledged_finalization_failure_attempt.as_deref() != Some(attempt)
            })
            .and_then(RunCheckpoint::settled)
            .map(|outcome| outcome.status)
            .filter(|status| matches!(status, RunStatus::Succeeded | RunStatus::Failed));
        let may_defer = settled_status == Some(RunStatus::Succeeded)
            && run["trigger"] == "chat"
            && run["status"] == RunStatus::Succeeded
            && run["recoveryPending"] == true
            && checkpoint
                .as_ref()
                .and_then(RunCheckpoint::prepared)
                .is_some_and(|plan| plan["backend"] == "native");
        let may_wait_for_reuse = run["trigger"] == "chat"
            && run["status"] == RunStatus::Queued
            && run["cancelRequestedAt"].is_null()
            && checkpoint
                .as_ref()
                .is_some_and(|saved| explicit_native_cleanup_retry(saved, attempt));
        let pending = checkpoint
            .as_ref()
            .and_then(RunCheckpoint::pending_native_cleanup);
        authorize.recheck().await?;
        let (cleanup, receipt) = match pending {
            Some(pending) => {
                let mut deferred = pending.clone();
                if may_defer
                    && deferred.state == DeferredCleanupState::Observing
                    && now() >= deferred.until
                    && !s.shutdown.is_cancelled()
                {
                    deferred.state = DeferredCleanupState::Unconfirmed;
                }
                (FencedCleanup::Deferred(deferred), None)
            }
            None => {
                fence_runner(
                    s,
                    &runner_url,
                    attempt,
                    &authorize,
                    StopReceiptPolicy {
                        settled_status,
                        may_defer,
                        may_wait_for_reuse,
                        guarded_turn: checkpoint
                            .as_ref()
                            .and_then(RunCheckpoint::retired_native_startup_receipt),
                        require_native_disposition: checkpoint.as_ref().is_some_and(|saved| {
                            saved.requires_native_start_disposition(run, attempt)
                        }),
                    },
                )
                .await?
            }
        };
        startup_receipt = receipt;
        confirmed_native_flush = may_defer && matches!(cleanup, FencedCleanup::FlushedNative);
        confirmed_unstarted = matches!(cleanup, FencedCleanup::UnstartedNative);
        if !matches!(
            cleanup,
            FencedCleanup::Clear | FencedCleanup::FlushedNative | FencedCleanup::UnstartedNative
        ) {
            if matches!(cleanup, FencedCleanup::Deferred(_)) {
                authorize.recheck().await?;
            }
            let id = run_id.to_owned();
            let attempt = attempt.to_owned();
            let expected = expected.cloned();
            let observed_pending = pending.cloned();
            let cleanup_authorize = authorize.clone();
            let disposition = s
                .store
                .transaction(move |db| {
                    cleanup_authorize.check_local(db)?;
                    let mut current = RunCheckpoint::load_in(db, &id)?;
                    if !same_execution(current.as_ref(), expected.as_ref()) {
                        return Err(Error::conflict(
                            "Execution attempt changed during recovery.",
                        ));
                    }
                    let Some(saved) = &mut current else {
                        return Ok(None);
                    };
                    if saved.runner_id() != Some(attempt.as_str())
                        || saved.pending_native_cleanup() != observed_pending.as_ref()
                    {
                        return Ok(None);
                    }
                    let cleanup = match cleanup {
                        FencedCleanup::Clear
                        | FencedCleanup::FlushedNative
                        | FencedCleanup::UnstartedNative => return Ok(None),
                        FencedCleanup::Failed(result) => result,
                        FencedCleanup::Deferred(pending) => {
                            let state = db.run_state(&id)?;
                            let settles_completed_turn = state.as_ref().is_some_and(|state| {
                                state.trigger == "chat"
                                    && state.status == RunStatus::Succeeded
                                    && state.recovery_pending
                            });
                            let waits_for_reuse = pending.awaiting_retirement()
                                && explicit_native_cleanup_retry(saved, &attempt)
                                && state.is_some_and(|state| {
                                    state.trigger == "chat"
                                        && state.status == RunStatus::Queued
                                        && state.cancel_requested_at.is_none()
                                });
                            let eligible = observed_pending.is_some()
                                || waits_for_reuse
                                || (saved
                                    .settled()
                                    .is_some_and(|turn| turn.status == RunStatus::Succeeded)
                                    && settles_completed_turn);
                            if eligible {
                                if observed_pending.is_none() {
                                    // A prepared follow-up must re-read the environment
                                    // even if status returns to Succeeded after cleanup.
                                    let boundary = serde_json::json!({
                                        "environmentAdmissionRevision": crate::config::id(),
                                    });
                                    db.update_run_boundary(&id, &boundary)?;
                                }
                                saved.pending_native_cleanup = Some(pending);
                                saved.process = None;
                                saved.store_in(db, &id)?;
                                release_fenced_attempt(db, &id, &attempt, false)?;
                                // A following turn can retain the fence as workspace evidence.
                                // Its launch or cancellation still belongs to ordinary recovery.
                                let disposition = if settles_completed_turn {
                                    FenceDisposition::DeferredNativeCleanup
                                } else {
                                    FenceDisposition::Fenced
                                };
                                return Ok(Some(disposition));
                            }
                            pending.failure()
                        }
                    };
                    if !(cleanup.finalization_failed
                        && cleanup.native_cleanup.is_none()
                        && saved.acknowledged_finalization_failure_attempt.as_deref()
                            == Some(attempt.as_str()))
                        && (settled_status.is_some()
                            || (saved.managed()
                                && cleanup.finalization_failed
                                && cleanup.native_cleanup.is_none())
                            || saved
                                .prepared()
                                .is_some_and(|plan| plan["backend"] == "native"))
                    {
                        saved.record_controller_result(db, &id, &attempt, Some(cleanup))?;
                        saved.store_in(db, &id)?;
                    }
                    Ok(None)
                })
                .await?;
            if let Some(disposition) = disposition {
                return Ok(disposition);
            }
        }
    }
    let id = run_id.to_owned();
    let expected = expected
        .and_then(RunCheckpoint::runner_id)
        .map(str::to_owned);
    let release = isolated.then(|| expected.clone().unwrap_or_else(|| id.clone()));
    authorize.recheck().await?;
    s.store
        .transaction(move |db| {
            authorize.check_local(db)?;
            let mut current = RunCheckpoint::load_in(db, &id)?;
            let current_attempt = current.as_ref().and_then(RunCheckpoint::runner_id);
            let current_node = current
                .as_ref()
                .and_then(|saved| saved.node_id.as_ref())
                .and_then(|node| node.as_deref());
            let current_process = current.as_ref().and_then(RunCheckpoint::process);
            if current_attempt != expected.as_deref()
                || current_node != node.as_deref()
                || current_process != process.as_ref()
            {
                return Err(Error::conflict(
                    "Execution attempt changed during recovery.",
                ));
            }
            if let Some(saved) = &mut current {
                if let Some(receipt) = &startup_receipt {
                    saved.record_retired_native_startup_receipt(receipt);
                }
                saved.process = None;
                if confirmed_native_flush {
                    saved.native_flushed_attempt = expected.clone();
                }
                if confirmed_unstarted
                    && let Some(attempt) = &expected
                    && saved.retained_native_start_attempt.as_ref() == Some(attempt)
                {
                    saved.record_fenced_native_start();
                }
                saved.store_in(db, &id)?;
            }
            if let Some(attempt) = release {
                release_fenced_attempt(db, &id, &attempt, confirmed_unstarted)?;
            }
            Ok(FenceDisposition::Fenced)
        })
        .await
}

fn release_fenced_attempt(
    db: &crate::store::Db<'_>,
    run: &str,
    attempt: &str,
    confirmed_unstarted: bool,
) -> Result<()> {
    crate::worker::jobs::unknown(
        db,
        run,
        attempt,
        "Background supervision ended before job completion was confirmed.",
    )?;
    crate::nodes::placement::release_with_start_fence(db, attempt, confirmed_unstarted)
}

/// Fences the last execution of a detached environment. Its checkpoint has been reset,
/// so the retirement keeps the identity it captured.
pub(crate) async fn fence_retired(
    s: &Service,
    attempt: Option<&str>,
    node: Option<&str>,
    process: Option<&ProcessIdentity>,
    isolated: bool,
) -> Result<()> {
    if let Some(process) = process {
        fence_process(process).await?;
    }
    let Some(attempt) = attempt else {
        return Ok(());
    };
    let owned = s.store.attempt(attempt).await?;
    // A released attempt was confirmed stopped before its capacity was returned.
    let confirmed_unstarted =
        if isolated && owned.is_some_and(|owned| crate::nodes::is_active_attempt(&owned)) {
            let runner_url = crate::nodes::transport::url_for_node(s, node);
            let (result, _) = fence_runner(
                s,
                &runner_url,
                attempt,
                &crate::authorization::Authorization::default(),
                StopReceiptPolicy::default(),
            )
            .await?;
            matches!(result, FencedCleanup::UnstartedNative)
        } else {
            false
        };
    let attempt = attempt.to_owned();
    s.store
        .transaction(move |db| {
            crate::nodes::placement::release_with_start_fence(db, &attempt, confirmed_unstarted)
        })
        .await
}

// Bound settlement of the completed turn while the manager observes retirement.
const NATIVE_CLEANUP_FOLLOW_UP_MS: i64 = 5 * 60 * 1_000;
const LEGACY_NATIVE_CLEANUP_GRACE: Duration = Duration::from_secs(7);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum DeferredCleanupState {
    Observing,
    Retired,
    Unconfirmed,
    AwaitingRetirement,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PendingNativeCleanup {
    pub(crate) attempt: String,
    pub(crate) state: DeferredCleanupState,
    until: i64,
    message: String,
}

impl PendingNativeCleanup {
    pub(crate) fn needs_observation(&self) -> bool {
        self.state == DeferredCleanupState::Observing && now() < self.until
    }

    pub(crate) fn awaiting_retirement(&self) -> bool {
        self.state == DeferredCleanupState::AwaitingRetirement
    }

    pub(crate) fn failure(self) -> crate::runner::ControllerResult {
        crate::runner::ControllerResult {
            code: crate::runner::CONTROLLER_FAILED,
            finalization_failed: true,
            physical_finalized: false,
            terminal_reason: None,
            native_cleanup: Some(self.message),
        }
    }
}

enum FencedCleanup {
    Clear,
    FlushedNative,
    UnstartedNative,
    Failed(crate::runner::ControllerResult),
    Deferred(PendingNativeCleanup),
}

/// Poll a durably fenced attempt without holding the run's preparation lock.
pub(crate) async fn observe_pending_native_cleanup(
    s: &Service,
    run_id: &str,
    expected: RunCheckpoint,
) -> Result<()> {
    let Some(pending) = expected.pending_native_cleanup() else {
        return Ok(());
    };
    if s.shutdown.is_cancelled() || !(pending.needs_observation() || pending.awaiting_retirement())
    {
        return Ok(());
    }
    let url = crate::nodes::transport::url_for_node(
        s,
        expected.node_id.as_ref().and_then(|node| node.as_deref()),
    );
    if url.is_empty() {
        return Ok(());
    }
    let attempt = &pending.attempt;
    let url = format!("{url}/runs/{attempt}");
    let observe = async {
        let credential = secret(&s.config.data_dir, "runner-secret").await?;
        let status = s
            .http
            .get(format!("{url}/cleanup-status"))
            .bearer_auth(&credential)
            .timeout(crate::nodes::EXECUTION_RELAY_HEAD_TIMEOUT)
            .send()
            .await
            .map_err(Error::internal)?;
        if status.status().is_success() {
            let status = status.json::<Value>().await.map_err(Error::internal)?;
            return Ok(status["attemptId"].as_str() == Some(attempt)
                && status["reusable"] == true
                && (pending.awaiting_retirement() || status["flushed"] == true));
        }
        if matches!(
            status.status(),
            reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::SERVICE_UNAVAILABLE
        ) {
            // Older relays report an unsupported controller operation as 503.
            // The retirement wait uses a route they already allow.
            return Ok(observe_legacy_native_cleanup(s, &url, pending, &credential).await);
        }
        Ok::<_, Error>(false)
    };
    // Keep the slot through the bounded manager-side request. Its timeout
    // includes the node relay's budget, reducing overlapping retries.
    let retired = tokio::select! {
        () = s.shutdown.cancelled() => return Ok(()),
        result = observe => matches!(result, Ok(true)),
    };
    let mut verdict = pending.clone();
    if pending.state == DeferredCleanupState::Observing && now() >= pending.until {
        verdict.state = DeferredCleanupState::Unconfirmed;
    } else if retired {
        verdict.state = DeferredCleanupState::Retired;
    } else {
        return Ok(());
    }

    let id = run_id.to_owned();
    s.store
        .transaction(move |db| {
            let mut current = RunCheckpoint::load_in(db, &id)?;
            if !same_execution(current.as_ref(), Some(&expected)) {
                return Ok(());
            }
            if let Some(saved) = &mut current
                && saved.pending_native_cleanup() == expected.pending_native_cleanup()
            {
                saved.pending_native_cleanup = Some(verdict);
                saved.store_in(db, &id)?;
            }
            Ok(())
        })
        .await
}

async fn observe_legacy_native_cleanup(
    s: &Service,
    url: &str,
    pending: &PendingNativeCleanup,
    credential: &str,
) -> bool {
    let observe = async {
        let attempt = pending.attempt.as_str();
        let result = crate::runner::read_cleanup_retirement(&s.http, url, credential).await?;
        if crate::runner::client_cleanup_result(&result, attempt).is_none() {
            return Ok(false);
        }
        if pending.awaiting_retirement()
            && result["NativeCleanupReusable"]["attemptId"].as_str() == Some(attempt)
        {
            return Ok(true);
        }
        if result["NativeCleanup"]["retired"] != true {
            return Ok(false);
        }
        confirm_native_retirement(
            s,
            url,
            attempt,
            credential,
            &crate::authorization::Authorization::default(),
        )
        .await
    };
    matches!(
        tokio::time::timeout(LEGACY_NATIVE_CLEANUP_GRACE, observe).await,
        Ok(Ok(true))
    )
}

#[derive(Default)]
struct StopReceiptPolicy<'a> {
    settled_status: Option<RunStatus>,
    may_defer: bool,
    may_wait_for_reuse: bool,
    require_native_disposition: bool,
    guarded_turn: Option<&'a str>,
}

fn waiting_for_native_start_receipt() -> Error {
    Error::unavailable("Waiting for the previous native start receipt.")
}

async fn fence_runner(
    s: &Service,
    runner_url: &str,
    attempt: &str,
    authorize: &crate::authorization::Authorization,
    policy: StopReceiptPolicy<'_>,
) -> Result<(
    FencedCleanup,
    Option<crate::background_jobs::controller::TurnReceipt>,
)> {
    authorize.recheck().await?;
    if runner_url.is_empty() {
        return Err(Error::unavailable(
            "Waiting for the isolated runner before recovering this run.",
        ));
    }
    let credential = secret(&s.config.data_dir, "runner-secret").await?;
    authorize.recheck().await?;
    let url = format!("{runner_url}/runs/{attempt}");
    let stop_url = if let Some(turn) = policy.guarded_turn {
        crate::validation::uuid(turn)?;
        format!("{url}?turn={turn}")
    } else {
        url.clone()
    };
    let response = s
        .http
        .delete(stop_url)
        .bearer_auth(&credential)
        .timeout(Duration::from_secs(10))
        .send()
        .await;
    let mut cleanup = None;
    let mut startup_receipt = None;
    let require_native_disposition =
        policy.require_native_disposition || policy.guarded_turn.is_some();
    let mut native_disposition = false;
    let confirmed = match response {
        Ok(response) if response.status().is_success() => {
            let mut status_protocol = None;
            if let Ok(value) = response.json::<Value>().await {
                use crate::runner::NativeStartDisposition;
                match NativeStartDisposition::for_attempt(&value, attempt) {
                    Some(NativeStartDisposition::Pending) => {
                        return Err(waiting_for_native_start_receipt());
                    }
                    Some(NativeStartDisposition::Fenced) => {
                        return Ok((FencedCleanup::UnstartedNative, None));
                    }
                    Some(NativeStartDisposition::Materialized) => {
                        native_disposition = true;
                        if let Some(turn) = policy.guarded_turn {
                            // The same reply proves both retirement and the state
                            // of the stopped turn, even if GET is unavailable.
                            let outcome = value["NativeStartMaterialized"]
                                .get("turnReceipt")
                                .ok_or_else(waiting_for_native_start_receipt)?;
                            if !outcome.is_null() {
                                let receipt: crate::background_jobs::controller::TurnReceipt =
                                    serde_json::from_value(outcome.clone())
                                        .map_err(Error::internal)?;
                                if receipt.attempt_id != attempt
                                    || receipt.turn_id != turn
                                    || receipt.generation.is_empty()
                                    || receipt.log_start > receipt.log_end
                                {
                                    return Err(Error::bad_gateway(
                                        "Invalid stopped provider turn receipt.",
                                    ));
                                }
                                startup_receipt = Some(receipt);
                            }
                        }
                    }
                    None => {}
                }
                if require_native_disposition && !native_disposition {
                    return Err(waiting_for_native_start_receipt());
                }
                cleanup = crate::runner::client_cleanup_result(&value, attempt);
                let retired = value["NativeCleanupRetired"]["attemptId"].as_str() == Some(attempt);
                if policy.may_defer
                    && cleanup.is_none()
                    && value["FinalizationFailed"] != true
                    && retired
                {
                    return Ok((FencedCleanup::FlushedNative, startup_receipt));
                }
                status_protocol = value["NativeCleanup"]["cleanupStatusProtocol"].as_u64();
                if cleanup.is_none() {
                    cleanup = crate::runner::plain_finalization_failure(&value);
                }
            }
            if let Some(message) = cleanup
                .as_ref()
                .and_then(|result| result.native_cleanup.as_ref())
            {
                if status_protocol == Some(crate::runner::NATIVE_CLEANUP_STATUS_PROTOCOL)
                    && (policy.may_defer || policy.may_wait_for_reuse)
                {
                    let state = if policy.may_wait_for_reuse {
                        // Older checkpoints lack the durable observation. The
                        // controller can now prove reuse for this exact fence.
                        DeferredCleanupState::AwaitingRetirement
                    } else {
                        DeferredCleanupState::Observing
                    };
                    return Ok((
                        FencedCleanup::Deferred(PendingNativeCleanup {
                            attempt: attempt.to_owned(),
                            state,
                            until: now() + NATIVE_CLEANUP_FOLLOW_UP_MS,
                            message: message.clone(),
                        }),
                        startup_receipt,
                    ));
                }
                if policy.settled_status == Some(RunStatus::Succeeded)
                    && confirm_late_native_cleanup(s, &url, attempt, &credential, authorize).await
                {
                    return Ok((FencedCleanup::FlushedNative, startup_receipt));
                }
            } else if cleanup.is_none() && policy.settled_status.is_some() {
                // Both controllers expose explicit flush failures through the
                // terminal result. DELETE may only acknowledge that they stopped.
                authorize.recheck().await?;
                cleanup = tokio::time::timeout(
                    Duration::from_secs(2),
                    crate::runner::observe_plain_finalization_failure(&s.http, &url, &credential),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .flatten();
            }
            true
        }
        Ok(response) if response.status() == 404 => true,
        _ => false,
    };
    if require_native_disposition && !native_disposition {
        // The lease only fences a workload. It cannot say which retained
        // workspace generation the controller recorded before stopping.
        return Err(waiting_for_native_start_receipt());
    }
    if !confirmed && !node_lease_expired(s, attempt).await? {
        return Err(Error::unavailable(
            "Waiting for the previous VM execution lease to expire.",
        ));
    }
    Ok((
        cleanup.map_or(FencedCleanup::Clear, FencedCleanup::Failed),
        startup_receipt,
    ))
}

/// Keep an acknowledged fence while giving a successful turn's close a short
/// grace. The historical wait proves this attempt flushed. DELETE rechecks
/// the conversation's current quarantine before we discard the pending result.
async fn confirm_late_native_cleanup(
    s: &Service,
    url: &str,
    attempt: &str,
    credential: &str,
    authorize: &crate::authorization::Authorization,
) -> bool {
    let observe = async {
        loop {
            let result =
                crate::runner::observe_cleanup_retirement(&s.http, url, credential).await?;
            if result.native_cleanup.is_none() {
                return Ok(false);
            }
            if result.physical_finalized {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        confirm_native_retirement(s, url, attempt, credential, authorize).await
    };
    tokio::select! {
        () = s.shutdown.cancelled() => false,
        result = tokio::time::timeout(LEGACY_NATIVE_CLEANUP_GRACE, observe) => {
            matches!(result, Ok(Ok(true)))
        }
    }
}

async fn confirm_native_retirement(
    s: &Service,
    url: &str,
    attempt: &str,
    credential: &str,
    authorize: &crate::authorization::Authorization,
) -> Result<bool> {
    authorize.recheck().await?;
    let response = s
        .http
        .delete(url)
        .bearer_auth(credential)
        .send()
        .await
        .map_err(Error::internal)?;
    if !response.status().is_success() {
        return Ok(false);
    }
    let result = response.json::<Value>().await.map_err(Error::internal)?;
    Ok(result["NativeCleanupRetired"]["attemptId"].as_str() == Some(attempt))
}

/// An unreachable runner is only presumed stopped once its node lease has lapsed.
async fn node_lease_expired(s: &Service, attempt: &str) -> Result<bool> {
    let owned = s
        .store
        .attempt(attempt)
        .await?
        .ok_or_else(|| Error::conflict("Attempt removed."))?;
    let leased = owned.lease_required || owned.node_id != crate::nodes::LOCAL_NODE_ID;
    if !leased {
        return Ok(false);
    }
    let deadline = s
        .node_lease_deadlines
        .lock()
        .await
        .get(attempt)
        .copied()
        .unwrap_or_else(|| crate::nodes::restart_lease_deadline(s, &owned));
    Ok(tokio::time::Instant::now() >= deadline + Duration::from_secs(20))
}

pub async fn session(s: &Service, run: &Value, home: &Path, cwd: &Path) -> Result<String> {
    Provider::of_run(run)?
        .adapter()
        .resume_session(s, run, home, cwd)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{common::attempt_fixture::DbAttemptFixture, run_fixture::DbRunFixture};
    use axum::{Json, Router, http::StatusCode, routing::delete};
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    };

    #[tokio::test]
    async fn a_pending_native_stop_receipt_keeps_the_attempt_until_the_final_reply() {
        native_stop_receipt_required("queued", None, NativeStop::Unstarted).await;
    }

    #[tokio::test]
    async fn cancellation_keeps_waiting_for_the_guarded_native_generation_disposition() {
        native_stop_receipt_required("cancelled", Some(10), NativeStop::Unstarted).await;
        native_stop_receipt_required("queued", Some(10), NativeStop::Unstarted).await;
        native_stop_receipt_required("failed", None, NativeStop::Materialized).await;
    }

    #[tokio::test]
    async fn stop_before_worker_restoration_fences_the_guarded_native_start() {
        native_stop_receipt_required("running", None, NativeStop::Unstarted).await;
    }

    #[tokio::test]
    async fn a_fresh_restart_fences_the_previous_ordinary_attempt_with_its_original_protocol() {
        native_stop_receipt_required("queued", None, NativeStop::PriorOrdinary).await;
    }

    #[tokio::test]
    async fn an_ordinary_native_start_fence_returns_provisional_disk_without_resetting_launch() {
        native_stop_receipt_required("queued", None, NativeStop::OrdinaryUnstarted).await;
        native_stop_receipt_required("queued", None, NativeStop::PriorOrdinaryUnstarted).await;
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum NativeStop {
        Unstarted,
        Materialized,
        PriorOrdinary,
        OrdinaryUnstarted,
        PriorOrdinaryUnstarted,
    }

    async fn native_stop_receipt_required(
        status: &'static str,
        cancel_requested_at: Option<i64>,
        stop: NativeStop,
    ) {
        let attempt = crate::config::id();
        let response_stage = Arc::new(AtomicU8::new(0));
        let app = Router::new().route(
            "/runs/{attempt}",
            delete({
                let (attempt, response_stage) = (attempt.clone(), response_stage.clone());
                move || async move {
                    match response_stage.load(Ordering::Acquire) {
                        0 => (
                            StatusCode::OK,
                            Json(json!({
                                "NativeStartFencePending": { "attemptId": attempt },
                            })),
                        ),
                        1 => (StatusCode::SERVICE_UNAVAILABLE, Json(json!({}))),
                        2 => (StatusCode::OK, Json(json!({}))),
                        3 => (StatusCode::NOT_FOUND, Json(json!({}))),
                        4 => (StatusCode::OK, Json(json!(crate::runner::CONTROLLER_INTERRUPTED))),
                        5 => (StatusCode::OK, Json(json!({"StatusCode": 143}))),
                        6 => (StatusCode::OK, Json(json!({
                            "StatusCode": 143,
                            "NativeStartMaterialized": { "attemptId": "another-attempt" },
                        }))),
                        7 => (StatusCode::OK, Json(json!({
                            "StatusCode": crate::runner::CONTROLLER_FAILED,
                            "FinalizationFailed": true,
                            "NativeCleanup": { "attemptId": attempt, "workloadFenced": true, "message": "Fixture pending" },
                        }))),
                        8 => (StatusCode::OK, Json(json!({
                            "StatusCode": 143,
                            "NativeStartMaterialized": { "attemptId": attempt },
                        }))),
                        _ => (
                            StatusCode::OK,
                            Json(json!({
                                "NativeStartFenced": { "attemptId": attempt },
                            })),
                        ),
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::common::config(root.path());
        config.runner_url = format!("http://{}", listener.local_addr().unwrap());
        let service = Service::new(config).await.unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let prior_disk = crate::config::id();
        let ordinary_unstarted = matches!(
            stop,
            NativeStop::OrdinaryUnstarted | NativeStop::PriorOrdinaryUnstarted
        );
        let (run, saved) = service
            .store
            .transaction({
                let (attempt, prior_disk) = (attempt.clone(), prior_disk.clone());
                move |db| {
                    let id = crate::config::id();
                    let node = crate::nodes::LOCAL_NODE_ID;
                    let run = db.add_run_fixture(
                        &json!({
                            "id": id, "taskId": id, "trigger": "chat", "status": status,
                            "recoveryPending": status == "queued", "cancelRequestedAt": cancel_requested_at,
                            "executionBackend": "native", "nodeId": node,
                        }),
                        None,
                    )?;
                    db.put_attempt_fixture(&json!({
                        "id": attempt, "runId": id, "nodeId": node,
                        "leaseRequired": true, "diskMaterialized": true,
                        "released": stop == NativeStop::PriorOrdinary,
                        "additionalDiskMiB": if ordinary_unstarted { 64 } else { 0 },
                    }))?;
                    if ordinary_unstarted {
                        db.put_attempt_fixture(&json!({
                            "id": prior_disk, "runId": id, "nodeId": node,
                            "diskMaterialized": true, "released": true,
                        }))?;
                        db.put("node-volumes", &json!({
                            "id": format!("{id}:{node}"), "runId": id, "nodeId": node,
                            "diskMiB": 128, "materialized": true, "materializedBy": prior_disk,
                            "activeDiskMiB": 64,
                        }))?;
                    }
                    let required_attempt = if stop == NativeStop::PriorOrdinary {
                        attempt.clone()
                    } else {
                        crate::config::id()
                    };
                    let saved = RunCheckpoint::from_value(json!({
                        "runnerId": attempt, "nodeId": node, "launched": true,
                        "startRejected": false,
                        "launchedTurn": "fixture",
                        "launchedTurnBefore": "prior-fixture",
                        "prepared": { "backend": "native", "isolated": true },
                        "terminalCode": crate::runner::CONTROLLER_FAILED,
                        "lastError": "Native cleanup: fixture provisional cleanup",
                        "finalizationFailureAttempt": attempt,
                        "requiredNativeWorkspaceNode": (stop != NativeStop::OrdinaryUnstarted).then_some(node),
                        "requiredNativeWorkspaceAttempt": (stop != NativeStop::OrdinaryUnstarted).then_some(required_attempt),
                        "retainedNativeStartAttempt": matches!(stop, NativeStop::Unstarted | NativeStop::Materialized).then_some(&attempt),
                    }))?;
                    saved.store_in(db, &id)?;
                    Ok((run, saved))
                }
            })
            .await
            .unwrap();
        let run_id = text(&run, "id");
        let cold_stop = status == "running";
        let recovery = service.worker.run_preparation_lock(run_id).await;
        if cold_stop {
            service.worker.cancel(&service, run_id).await.unwrap();
            let cancelling = service.store.run_state(run_id).await.unwrap();
            assert_eq!(cancelling.status, RunStatus::Queued);
            assert!(cancelling.recovery_pending);
            assert!(cancelling.cancel_requested_at.is_some());
        }
        service.node_lease_deadlines.lock().await.insert(
            attempt.clone(),
            tokio::time::Instant::now() - Duration::from_secs(60),
        );
        assert!(node_lease_expired(&service, &attempt).await.unwrap());
        if matches!(stop, NativeStop::Unstarted | NativeStop::Materialized) {
            for stage in 0..8 {
                response_stage.store(stage, Ordering::Release);
                if cold_stop {
                    service.worker.tick(&service).await.unwrap();
                    drop(recovery.lock().await);
                    let pending = service.store.run_state(run_id).await.unwrap();
                    assert_eq!(pending.status, RunStatus::Queued);
                    assert!(pending.recovery_pending);
                } else {
                    let pending = fence_attempt(&service, &run, Some(&saved)).await;
                    assert!(matches!(pending, Err(error) if error.status == 503));
                }
                let retained = service.store.attempt(&attempt).await.unwrap().unwrap();
                assert!(!retained.released && retained.disk_materialized);
            }
        }

        let terminal_stage = match stop {
            NativeStop::Unstarted
            | NativeStop::OrdinaryUnstarted
            | NativeStop::PriorOrdinaryUnstarted => 9,
            NativeStop::Materialized => 8,
            NativeStop::PriorOrdinary => 5,
        };
        response_stage.store(terminal_stage, Ordering::Release);
        if cold_stop {
            service.worker.tick(&service).await.unwrap();
            drop(recovery.lock().await);
            let cancelled = service.store.run_state(run_id).await.unwrap();
            assert_eq!(cancelled.status, RunStatus::Cancelled);
            assert!(!cancelled.recovery_pending);
        } else {
            assert!(matches!(
                fence_attempt(&service, &run, Some(&saved)).await.unwrap(),
                FenceDisposition::Fenced
            ));
        }
        let released = service.store.attempt(&attempt).await.unwrap().unwrap();
        assert!(released.released);
        assert_eq!(
            released.disk_materialized,
            stop != NativeStop::Unstarted && !ordinary_unstarted,
        );
        if ordinary_unstarted {
            let volume_key = format!("{}:{}", text(&run, "id"), crate::nodes::LOCAL_NODE_ID);
            service
                .store
                .read(move |db| {
                    assert!(db.attempt(&prior_disk)?.unwrap().disk_materialized);
                    let volume = db.get("node-volumes", &volume_key)?.unwrap();
                    assert_eq!(volume["materializedBy"], prior_disk);
                    assert_eq!(volume["diskMiB"], 64);
                    Ok(())
                })
                .await
                .unwrap();
        }
        let checkpoint = RunCheckpoint::load(&service.store, text(&run, "id"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            checkpoint.required_native_workspace_attempt,
            saved.required_native_workspace_attempt
        );
        if stop == NativeStop::Unstarted {
            assert_eq!(checkpoint.launched_turn.as_deref(), Some("prior-fixture"));
            assert_eq!(checkpoint.start_rejected, Some(true));
            assert!(checkpoint.finalization_error().is_none());
            assert_eq!(checkpoint.terminal_code(), None);
        } else {
            assert_eq!(checkpoint.launched_turn.as_deref(), Some("fixture"));
            assert_eq!(checkpoint.start_rejected, Some(false));
        }
        server.abort();
        service.shutdown.cancel();
    }
}
