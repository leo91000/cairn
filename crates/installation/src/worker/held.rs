//! A live environment can outlast its provider turn. Its original execution
//! future remains the sole owner of cleanup, cancellation and the node lease.
use futures_util::TryStreamExt;
use std::{collections::HashSet, time::Duration};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

tokio::task_local! {
    /// Stable JSON-RPC identity scoped to the authenticated request.
    pub(crate) static CALL_ID: serde_json::Value;
}

use super::{
    Worker,
    checkpoint::{HeldEnvironment, NativeResume, RunCheckpoint, Settled},
};
use crate::{
    config::now,
    error::{Error, Result},
    nodes::LeaseGrant,
    run_status::RunStatus,
    service::Service,
    store::Db,
    validation::text,
};
use cairn_contracts::EventKind;
use serde_json::Value;

pub(super) const DEADLINE_MESSAGE: &str = "Environment background work reached its time limit.";
pub(super) const HELD_DEADLINE_CODE: &str = "environment_background_deadline";
pub(super) const OBSERVATION_STOPPED: &str = "environment_observation_stopped";
pub(super) const OBSERVATION_HANDED_OFF: &str = "environment_observation_handed_off";
const ENVIRONMENT_UNAVAILABLE: &str = "environment_observation_unavailable";
const OBSERVATION_TRANSPORT_INTERRUPTED: &str = "environment_observation_transport_interrupted";
const OBSERVATION_RETRY_GRACE: Duration = Duration::from_secs(30);
const ENVIRONMENT_REQUEST_TIMEOUT: Duration = Duration::from_secs(12);

pub(super) fn observation_ended(error: &Error) -> bool {
    matches!(
        error.code.as_deref(),
        Some(HELD_DEADLINE_CODE | ENVIRONMENT_UNAVAILABLE | OBSERVATION_TRANSPORT_INTERRUPTED)
    )
}

pub(super) fn observation_transport_failed(error: &Error) -> bool {
    error.code.as_deref() == Some(OBSERVATION_TRANSPORT_INTERRUPTED)
}

/// Consecutive read-only queries that could not reach the controller.
#[derive(Default)]
pub(super) struct TransportOutage {
    since: Option<Instant>,
}

impl TransportOutage {
    /// Records one query result. An answer, even a refusal, ends the outage.
    pub(super) fn observe(&mut self, unreachable: bool, at: Instant) {
        self.since = unreachable.then(|| self.since.unwrap_or(at));
    }

    pub(super) fn ongoing(&self) -> bool {
        self.since.is_some()
    }

    /// Whether the caller may repeat its query.
    pub(super) fn tolerated(&self, at: Instant) -> bool {
        self.until().is_some_and(|until| at < until)
    }

    /// When a query sent at `at` stops waiting for its answer. A repeated query
    /// ends with the outage, as for other observations.
    pub(super) fn query_deadline(&self, at: Instant) -> Instant {
        let answer = at + READINESS_TIMEOUT;
        self.until().map_or(answer, |until| answer.min(until))
    }

    fn until(&self) -> Option<Instant> {
        self.since.map(|since| since + READINESS_RETRY_GRACE)
    }
}

/// A node relay gives up on its controller after the same time. Within a quota
/// wait, this limit leaves time to ask again.
#[cfg(not(test))]
const READINESS_TIMEOUT: Duration = Duration::from_secs(25);
#[cfg(test)]
const READINESS_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(not(test))]
const READINESS_RETRY_GRACE: Duration = OBSERVATION_RETRY_GRACE;
#[cfg(test)]
const READINESS_RETRY_GRACE: Duration = Duration::from_secs(10);

pub(super) fn readiness_unreachable() -> Error {
    observation_transport_interrupted(
        "Cairn could not confirm with the node that this workspace can continue. The message was not sent.",
    )
}

fn observation_retry_deadline(until: Instant, expires_at: i64) -> Instant {
    let remaining = expires_at.saturating_sub(now()).max(0) as u64;
    until.min(Instant::now() + Duration::from_millis(remaining))
}

pub(super) fn reported_control_failure(error: &Error) -> bool {
    use crate::background_jobs::protocol::{CONTROL_INTERRUPTED, INVALID_CONTROL_FRAME};
    matches!(
        error.code.as_deref(),
        Some(CONTROL_INTERRUPTED | INVALID_CONTROL_FRAME)
    )
}

fn observation_reply_matches(
    request: &crate::background_jobs::protocol::Request,
    reply: &crate::background_jobs::protocol::Event,
) -> bool {
    use crate::background_jobs::protocol::{Event, Request};
    match (request, reply) {
        (
            Request::LookupJob { request_id, .. },
            Event::JobLookup {
                request_id: returned,
                ..
            }
            | Event::Refused {
                request_id: returned,
                ..
            },
        )
        | (
            Request::JobStatus { request_id, .. },
            Event::Refused {
                request_id: returned,
                ..
            },
        ) => request_id == returned,
        (
            Request::Activity { request_id },
            Event::Activity {
                request_id: returned,
                ..
            }
            | Event::Refused {
                request_id: returned,
                ..
            },
        ) => request_id == returned,
        (
            Request::JobStatus { request_id, job_id },
            Event::JobStatus {
                request_id: returned,
                job_id: observed,
                ..
            },
        ) => request_id == returned && job_id == observed,
        (
            Request::ResumeTurn {
                request_id, plan, ..
            },
            Event::ResumeQuotaPending {
                request_id: returned,
                ..
            },
        ) => request_id == returned && plan["nativeResumeQuotaRequired"] == true,
        (
            Request::ResumeTurn { request_id, .. },
            Event::Accepted {
                request_id: returned,
            },
        ) => request_id == returned,
        (_, Event::ResumeQuotaPending { .. }) => false,
        (Request::LookupJob { .. } | Request::JobStatus { .. } | Request::Activity { .. }, _) => {
            false
        }
        _ => true,
    }
}

pub(super) fn close_control_failure(
    reply: Result<crate::background_jobs::protocol::Event>,
    expected_request: &str,
) -> Option<Error> {
    use crate::background_jobs::protocol::{Event, invalid_control_frame};

    match reply {
        Ok(Event::Accepted { request_id }) if request_id == expected_request => None,
        Ok(_) => Some(invalid_control_frame()),
        Err(error) if reported_control_failure(&error) => Some(error),
        Err(_) => None,
    }
}

fn observation_unavailable(message: &str) -> Error {
    Error::coded(503, ENVIRONMENT_UNAVAILABLE, message)
}

fn observation_transport_interrupted(message: &str) -> Error {
    Error::coded(503, OBSERVATION_TRANSPORT_INTERRUPTED, message)
}

fn environment_request_rejected(status: reqwest::StatusCode, transport_unavailable: bool) -> Error {
    const MESSAGE: &str = "Execution environment rejected the request.";
    match status {
        // The native controller returns 408 after it cancels its helper channel.
        reqwest::StatusCode::SERVICE_UNAVAILABLE if transport_unavailable => {
            observation_transport_interrupted(MESSAGE)
        }
        reqwest::StatusCode::REQUEST_TIMEOUT | reqwest::StatusCode::SERVICE_UNAVAILABLE => {
            observation_unavailable(MESSAGE)
        }
        reqwest::StatusCode::GATEWAY_TIMEOUT => observation_transport_interrupted(MESSAGE),
        _ => Error::unavailable(MESSAGE),
    }
}

fn control_failure_key(run: &str) -> String {
    format!("environment-control-failure:{run}")
}

pub(super) fn control_failure_reported(db: &Db<'_>, run: &str) -> Result<bool> {
    Ok(db.kv(&control_failure_key(run))?.is_some())
}

pub(super) fn take_observed_control_failure(
    db: &Db<'_>,
    run: &str,
    saved: &RunCheckpoint,
) -> Result<Option<String>> {
    let key = control_failure_key(run);
    let Some(receipt) = db.kv(&key)? else {
        return Ok(None);
    };
    db.delete(&key)?;
    if saved.runner_id().is_some() && receipt["attemptId"].as_str() == saved.runner_id() {
        return Ok(receipt["message"].as_str().map(str::to_owned));
    }
    Ok(None)
}

async fn remember_observed_control_failure(
    s: &crate::service::Service,
    run: &str,
    attempt: &str,
    message: &str,
) -> Result<()> {
    let (run, attempt, message) = (run.to_owned(), attempt.to_owned(), message.to_owned());
    s.store
        .transaction(move |db| {
            let Some(mut saved) = RunCheckpoint::load_in(db, &run)? else {
                return Ok(());
            };
            if saved.runner_id() != Some(attempt.as_str()) {
                return Ok(());
            }
            let Some(current) = db.run_state(&run)? else {
                return Ok(());
            };
            let retiring = saved.settled().is_some() && current.recovery_pending;
            if saved.held_environment.is_some() || retiring {
                db.set(
                    &control_failure_key(&run),
                    &serde_json::json!({ "attemptId": attempt, "message": message }),
                    None,
                )?;
            } else if current.cancel_requested_at.is_none()
                && saved.retired_environment_deadline.is_some()
                && saved.settled().is_some_and(|outcome| {
                    (outcome.status == RunStatus::Succeeded
                        && current.status == RunStatus::Succeeded)
                        || (outcome.error.as_deref() == Some(DEADLINE_MESSAGE)
                            && current.error.as_deref() == Some(DEADLINE_MESSAGE))
                })
            {
                // A reply already in flight may arrive after the physical fence.
                // Only amend the retired turn while it still owns the run result.
                let failure = Settled::failure(RunStatus::Failed, &message);
                crate::chats::continuation::cancel_for_run(db, &run)?;
                db.event(&run, &EventKind::Error, &message, None)?;
                db.change_run(&run, failure.run_changes())?;
                saved.settled = Some(Some(failure));
                saved.store_in(db, &run)?;
            }
            Ok(())
        })
        .await
}

#[derive(Clone, Copy)]
pub(super) enum Retirement<'a> {
    Close,
    Deadline,
    Interrupted(&'a str),
}

pub(super) fn completed_chat(db: &Db<'_>, run: &cairn_contracts::ExecutionState) -> Result<bool> {
    Ok(run.status == RunStatus::Succeeded
        && db.conversation(&run.chat_id)?.is_some_and(|chat| {
            // The next turn of a goal starts by itself: this one left nothing unfinished.
            chat.wakeup
                .is_none_or(|wakeup| crate::chats::goals::owns(&wakeup.id))
        }))
}

/// Record who owns retirement and the outcome to publish after the outer fence.
pub(super) fn settle_retirement(
    db: &Db<'_>,
    id: &str,
    saved: &mut RunCheckpoint,
    reason: Retirement<'_>,
    held_deadline: i64,
    expired_at: Option<i64>,
) -> Result<()> {
    let run = db
        .run_state(id)?
        .ok_or_else(|| Error::not_found("Run not found"))?;
    if matches!(reason, Retirement::Deadline)
        && let Some(attempt) = saved.runner_id()
    {
        // A keep that lasted to the fixed deadline ran out there. One an agent
        // time limit cut short ends with its environment, without a card.
        super::keep::expire(db, id, attempt, now())?;
    }
    // The keep belongs to the environment being retired.
    super::keep::forget(db, id)?;
    if let Some(deadline) = expired_at.or_else(|| {
        run.cancel_requested_at
            .filter(|cancelled| *cancelled >= held_deadline)
            .map(|_| held_deadline)
    }) {
        saved.retired_environment_deadline = Some(deadline);
    }
    let observed_control_failure = take_observed_control_failure(db, id, saved)?;
    let interruption = match reason {
        Retirement::Close => observed_control_failure.as_deref(),
        Retirement::Deadline => observed_control_failure
            .as_deref()
            .or(Some(DEADLINE_MESSAGE)),
        Retirement::Interrupted(message) => Some(message),
    };
    let parked_past_hold = if matches!(reason, Retirement::Deadline)
        && observed_control_failure.is_none()
        && let Some(attempt) = saved.runner_id().map(str::to_owned)
    {
        saved.remember_native_wake(db, id, &attempt, held_deadline)?
    } else {
        false
    };
    let settled = if run.cancel_requested_at.is_some() {
        let message = if super::idle::resting(db, id, saved)? {
            "Run stopped. You can resume this conversation."
        } else {
            "Background work was stopped."
        };
        Settled::failure(RunStatus::Cancelled, message)
    } else if let Some(message) = interruption {
        // A wait or an accepted continuation is still unfinished even when
        // the last provider turn succeeded. The cutoff for new input also
        // applies when a separate error interrupted supervision.
        if matches!(reason, Retirement::Deadline)
            && observed_control_failure.is_none()
            && (parked_past_hold || completed_chat(db, &run)?)
        {
            if !parked_past_hold {
                db.event(id, &EventKind::Diagnostic, message, None)?;
            }
            Settled::from_state(&run)
        } else {
            crate::chats::continuation::cancel_for_run(db, id)?;
            db.event(id, &EventKind::Error, message, None)?;
            Settled::failure(RunStatus::Failed, message)
        }
    } else if run.status == RunStatus::Succeeded {
        if let Some(attempt) = saved.runner_id().map(str::to_owned) {
            saved.remember_native_wake(db, id, &attempt, held_deadline)?;
        }
        saved.retired_environment_deadline = Some(held_deadline);
        Settled::from_state(&run)
    } else {
        return Ok(());
    };
    let unfinished = settled.status != RunStatus::Succeeded;
    saved.settled = Some(Some(settled));
    db.change_run(
        id,
        crate::runs::RunChanges {
            status: unfinished.then_some(RunStatus::Queued),
            finished_at: unfinished.then_some(None),
            recovery_pending: Some(true),
            ..Default::default()
        },
    )?;
    Ok(())
}

pub(super) fn record_close_failure(
    db: &Db<'_>,
    id: &str,
    saved: &mut RunCheckpoint,
    held: &HeldEnvironment,
    expired_at: Option<i64>,
    message: &str,
) -> Result<()> {
    if saved.runner_id() == Some(held.attempt.as_str())
        && saved.settled().is_some_and(|outcome| {
            outcome.status == RunStatus::Succeeded
                || outcome.error.as_deref() == Some(DEADLINE_MESSAGE)
        })
    {
        settle_retirement(
            db,
            id,
            saved,
            Retirement::Interrupted(message),
            held.expires_at,
            expired_at,
        )?;
    }
    Ok(())
}

/// Read-only credential observation for one retained environment. This grants
/// no tool access and cannot survive replacement, expiry or revocation.
#[derive(Clone)]
pub(crate) struct Observation {
    run: String,
    execution: serde_json::Value,
    attempt: String,
    generation: String,
}

impl Observation {
    pub(crate) fn capture(run: &serde_json::Value, saved: &RunCheckpoint) -> Option<Self> {
        Some(Self::for_held(run, saved.held_environment.as_ref()?))
    }

    pub(super) fn for_held(run: &serde_json::Value, held: &HeldEnvironment) -> Self {
        Self {
            run: text(run, "chatId").into(),
            execution: crate::waits::execution_id(run).clone(),
            attempt: held.attempt.clone(),
            generation: held.generation.clone(),
        }
    }

    pub(crate) fn authorize(&self, db: &Db<'_>) -> crate::error::Result<()> {
        self.authorize_current(db, None)
    }

    pub(crate) fn authorize_current(
        &self,
        db: &Db<'_>,
        admission_revision: Option<&serde_json::Value>,
    ) -> Result<()> {
        use crate::error::{Error, required};
        let run = required(db.run(&self.run)?, "Run not found")?;
        let saved = required(
            RunCheckpoint::load_in(db, &self.run)?,
            "Environment missing",
        )?;
        let current = required(
            db.agent_snapshot(text(&run["snapshot"]["agent"], "id"))?,
            "Agent not found",
        )?;
        let changed = || Error::forbidden("The observed environment ended or changed.");
        let held = owned_hold(db, &run, &saved, &self.attempt).ok_or_else(changed)?;
        if let Some(revision) = admission_revision {
            crate::environment_expiration::require_admission_revision(&run, revision)?;
            crate::nodes::require_node(&current)?;
            let node = saved
                .node_id
                .as_ref()
                .and_then(|id| id.as_deref())
                .unwrap_or(crate::nodes::LOCAL_NODE_ID);
            if !crate::nodes::agent_allows(&current, node) {
                return Err(Error::forbidden(
                    "This agent cannot use the observed execution node.",
                ));
            }
            if node != crate::nodes::LOCAL_NODE_ID {
                let enrolled = required(db.node_boundary(node)?, "Execution node removed.")?;
                if enrolled["revoked"] == true
                    || crate::native::policy::node_native(&enrolled)
                        && !crate::native::policy::allows(db, &run, &enrolled)?
                {
                    return Err(Error::forbidden(
                        "The observed execution node is no longer authorized.",
                    ));
                }
            }
            if crate::waits::execution_id(&run) != &self.execution
                && held.generation == self.generation
                && run["status"] == RunStatus::Queued
            {
                return Err(Error::coded(
                    409,
                    OBSERVATION_HANDED_OFF,
                    "The observed turn changed.",
                ));
            }
        }
        if crate::waits::execution_id(&run) != &self.execution
            || held.generation != self.generation
            || crate::waits::Owner::for_run(db, &run)?.run_id() != self.run
        {
            return Err(changed());
        }
        if !crate::service::covers(&current, &run["snapshot"]["agent"]) {
            return Err(Error::forbidden(crate::agent_grants::ACCESS_REDUCED));
        }
        crate::delegation::authorize_run(db, &run)?;
        if now() >= held.expires_at {
            return Err(Error::coded(403, HELD_DEADLINE_CODE, DEADLINE_MESSAGE));
        }
        Ok(())
    }

    /// Refusals can arrive after Stop or revocation. They can update the same
    /// turn's receipt, but must never overwrite a replacement owner's state.
    pub(super) fn require_resume_identity(
        &self,
        db: &Db<'_>,
        saved: &RunCheckpoint,
        admission_revision: Option<&Value>,
    ) -> Result<()> {
        let run = crate::error::required(db.run(&self.run)?, "Run not found")?;
        if let Some(revision) = admission_revision {
            crate::environment_expiration::require_admission_revision(&run, revision)?;
        }
        let same_hold = saved
            .held_environment
            .as_ref()
            .is_some_and(|held| held.attempt == self.attempt && held.generation == self.generation);
        if !same_hold
            || saved.runner_id() != Some(&self.attempt)
            || crate::waits::execution_id(&run) != &self.execution
        {
            return Err(Error::conflict(
                "The observed environment ended or changed.",
            ));
        }
        Ok(())
    }

    pub(super) fn rollback_unsent_wait_launch(
        &self,
        db: &Db<'_>,
        saved: &mut RunCheckpoint,
        native_turn: Option<&str>,
        native_prior: Option<NativeResume>,
    ) -> Result<()> {
        // Retirement changes the admission revision before stopping the
        // worker. The exact old hold can still prove its dispatch was unsent.
        self.require_resume_identity(db, saved, None)?;
        let changed = || Error::conflict("The prepared continuation changed.");
        let turn = self.execution.as_str().ok_or_else(changed)?;
        if saved.launched_turn.as_deref() != Some(turn)
            || native_turn.is_some_and(|wire| {
                !matches!(saved.native_resume, Some(NativeResume::Dispatched { .. }))
                    || saved.native_recovery_turn.as_deref() != Some(wire)
            })
        {
            return Err(changed());
        }
        if native_turn.is_some() {
            saved.native_resume_refused(native_prior);
        } else {
            saved.launched_turn = saved.launched_turn_before.take();
        }
        Ok(())
    }

    pub(crate) fn authority(&self) -> crate::capabilities::plugin_packages::Authority {
        let observation = self.clone();
        crate::capabilities::plugin_packages::Authority::default()
            .with_guard(move |db| observation.authorize(db))
    }
}

pub(super) struct ObservationRetry<'a> {
    pub owner: &'a Observation,
    pub expires_at: i64,
    pub cancel: &'a tokio_util::sync::CancellationToken,
    pub admission_revision: &'a serde_json::Value,
}

impl ObservationRetry<'_> {
    fn check_running(&self, s: &crate::service::Service) -> Result<()> {
        if self.cancel.is_cancelled() || s.shutdown.is_cancelled() {
            return Err(observation_stopped());
        }
        if now() >= self.expires_at {
            return Err(Error::coded(503, HELD_DEADLINE_CODE, DEADLINE_MESSAGE));
        }
        Ok(())
    }

    async fn authorize(&self, s: &crate::service::Service, run: &serde_json::Value) -> Result<()> {
        let owner = self.owner.clone();
        let revision = self.admission_revision.clone();
        let authority = crate::capabilities::plugin_packages::Authority::default()
            .with_guard(move |db| owner.authorize_current(db, Some(&revision)));
        crate::delegation::authorize_async_with(s, run, authority).await?;
        self.check_running(s)
    }
}

pub(super) enum ObservationRequest<'a> {
    LookupJob(&'a str),
    JobStatus(&'a str),
    Activity,
}

impl ObservationRequest<'_> {
    fn request(&self) -> crate::background_jobs::protocol::Request {
        use crate::background_jobs::protocol::Request;
        let request_id = crate::config::id();
        match self {
            Self::LookupJob(call_id) => Request::LookupJob {
                request_id,
                call_id: (*call_id).into(),
            },
            Self::JobStatus(job_id) => Request::JobStatus {
                request_id,
                job_id: (*job_id).into(),
            },
            Self::Activity => Request::Activity { request_id },
        }
    }
}

/// Observe the capture job from an active delegation call using normal fault settlement.
pub(crate) async fn observe_job_status(
    s: &crate::service::Service,
    run: &serde_json::Value,
    attempt: &str,
    job: &str,
) -> Result<crate::background_jobs::protocol::Event> {
    observe(s, run, attempt, ObservationRequest::JobStatus(job), None).await
}

pub(super) async fn observe(
    s: &crate::service::Service,
    run: &serde_json::Value,
    attempt: &str,
    request: ObservationRequest<'_>,
    retry: Option<&ObservationRetry<'_>>,
) -> Result<crate::background_jobs::protocol::Event> {
    let result = if let Some(retry) = retry.filter(|retry| retry.owner.attempt == attempt) {
        observe_with_retry(s, run, attempt, &request, retry).await
    } else {
        request_bound(s, run, Some(attempt), &request.request()).await
    };
    // Persist a received controller fault even when its retry budget expired
    // while the manager was reading the response.
    if matches!(
        request,
        ObservationRequest::LookupJob(_) | ObservationRequest::JobStatus(_)
    ) {
        record_job_control_failure(s, text(run, "chatId"), attempt, &result).await;
    }
    result
}

async fn observe_with_retry(
    s: &crate::service::Service,
    run: &serde_json::Value,
    attempt: &str,
    request: &ObservationRequest<'_>,
    retry: &ObservationRetry<'_>,
) -> Result<crate::background_jobs::protocol::Event> {
    let mut result = request_after_preparation(
        s,
        run,
        Some(attempt),
        "environment",
        &request.request(),
        RequestControl::default(),
        async || retry.check_running(s),
    )
    .await;

    // Each read owns its recovery window. A previous job's outage does not
    // constrain the remaining jobs after that particular read recovers.
    let until = Instant::now() + OBSERVATION_RETRY_GRACE;
    while result.as_ref().is_err_and(observation_transport_failed) {
        retry.check_running(s)?;
        let deadline = observation_retry_deadline(until, retry.expires_at);
        if Instant::now() >= deadline {
            break;
        }
        let read = async {
            use crate::background_jobs::{Outcome, protocol::Event};

            tokio::time::sleep(Duration::from_secs(1)).await;
            let response = request_after_preparation(
                s,
                run,
                Some(attempt),
                "environment",
                &request.request(),
                RequestControl::default(),
                async || {
                    retry.authorize(s, run).await?;
                    if Instant::now() >= deadline {
                        return Err(observation_transport_interrupted(
                            "Execution environment observation did not recover.",
                        ));
                    }
                    Ok(())
                },
            )
            .await;
            // Grants can change while the read is on the wire. Controller
            // refusals and confirmed faults go straight to settlement.
            if matches!(
                &response,
                Ok(Event::Activity { .. }
                    | Event::JobLookup { .. }
                    | Event::JobStatus {
                        outcome: Outcome::Running | Outcome::Finished { .. },
                        ..
                    })
            ) {
                retry.authorize(s, run).await?;
            }
            response
        };
        // The enrolled-node relay owns the forwarded call. Stop the manager's
        // read-only retry when its owner stops or its observation budget ends.
        result = tokio::select! {
            biased;
            response = read => response,
            () = retry.cancel.cancelled() => return Err(observation_stopped()),
            () = s.shutdown.cancelled() => return Err(observation_stopped()),
            () = tokio::time::sleep_until(deadline) => return retry.check_running(s).and(result),
        };
    }
    result
}

fn observation_stopped() -> Error {
    Error::coded(
        503,
        OBSERVATION_STOPPED,
        "Execution environment observation stopped.",
    )
}

/// A paused lease needs either a live hold or a bounded close observation.
pub(crate) fn execution_lease(
    db: &Db<'_>,
    run: &serde_json::Value,
    attempt: &str,
    requested_ms: u64,
    current_time: i64,
) -> Result<LeaseGrant> {
    if !run["cancelRequestedAt"].is_null() {
        return Ok(LeaseGrant::default());
    }
    if run["status"] == RunStatus::Running {
        return Ok(LeaseGrant {
            remaining_ms: requested_ms,
            ..Default::default()
        });
    }
    let id = text(run, "chatId");
    let Some(saved) = RunCheckpoint::load_in(db, id)? else {
        return Ok(LeaseGrant::default());
    };
    if run["status"] == RunStatus::Queued
        && run["recoveryPending"] == true
        && saved.runner_id() == Some(attempt)
        && (saved.codex_close_lease_until.is_some() || saved.needs_codex_close_recovery())
    {
        let Some(until) = saved
            .codex_close_lease_until
            .filter(|_| saved.needs_codex_close_recovery())
        else {
            return Ok(LeaseGrant::default());
        };
        if crate::conversation_lifecycle::require_active_run(db, id).is_err() {
            return Ok(LeaseGrant::default());
        }
        let until = saved
            .recovery_deadline_at(current_time)
            .map_or(until, |deadline| until.min(deadline));
        return Ok(LeaseGrant {
            remaining_ms: requested_ms.min(until.saturating_sub(current_time).max(0) as u64),
            preserve_existing: true,
        });
    }
    Ok(LeaseGrant {
        remaining_ms: if owned_hold(db, run, &saved, attempt)
            .is_some_and(|held| held.expires_at > current_time)
        {
            requested_ms
        } else {
            0
        },
        ..Default::default()
    })
}

pub(crate) fn owns_held_work_for_growth(
    db: &Db<'_>,
    run: &serde_json::Value,
    attempt: &str,
    at: i64,
) -> Result<bool> {
    let id = text(run, "chatId");
    let Some(saved) = RunCheckpoint::load_in(db, id)? else {
        return Ok(false);
    };
    if !owned_hold(db, run, &saved, attempt).is_some_and(|held| {
        held.expires_at > at
            && saved.closing_held_generation.as_deref() != Some(held.generation.as_str())
    }) || crate::environment_expiration::pending(db, id)?
    {
        return Ok(false);
    }
    if super::jobs::has_pending_job(db, id, Some(attempt))? {
        return Ok(true);
    }
    has_foreground_disk_failure(db, id, attempt, at)
}

fn has_foreground_disk_failure(db: &Db<'_>, run_id: &str, attempt: &str, at: i64) -> Result<bool> {
    use crate::background_jobs::protocol::DISK_RECOVERY_WINDOW_MS;

    Ok(db.0.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE chat_id=?1 AND type='engine.notice'
         AND created_at BETWEEN ?2 AND ?3 AND json_extract(payload,'$.diskFailureAttempt')=?4)",
        rusqlite::params![run_id, at - DISK_RECOVERY_WINDOW_MS, at, attempt],
        |row| row.get(0),
    )?)
}

pub(super) async fn record_disk_activity(
    s: &crate::service::Service,
    run: &str,
    attempt: &str,
    seen: &mut Vec<String>,
    disk: crate::background_jobs::protocol::DiskActivity,
) -> Result<()> {
    use crate::background_jobs::DiskRecovery;
    use cairn_contracts::EventKind;

    let results: Vec<_> = disk
        .results
        .into_iter()
        .take(4)
        .filter(|result| {
            result.recovery != DiskRecovery::Pending && crate::validation::uuid(&result.id).is_ok()
        })
        .collect();
    let writes: Vec<_> = results
        .iter()
        .filter(|result| !seen.contains(&result.id))
        .cloned()
        .collect();
    if writes.is_empty() {
        return Ok(());
    }

    let run = run.to_owned();
    let attempt = attempt.to_owned();
    s.store
        .transaction(move |db| {
            let checkpoint = RunCheckpoint::load_in(db, &run)?;
            if let Some(checkpoint) = checkpoint.as_ref() {
                require_attempt(checkpoint, Some(&attempt))?;
            } else {
                return Ok(());
            }
            for result in writes {
                let published: bool = db.0.query_row(
                    "SELECT EXISTS(SELECT 1 FROM events WHERE chat_id=?1 AND type='engine.notice'
                 AND json_extract(payload,'$.diskRecoveryId')=?2)",
                    rusqlite::params![run, result.id],
                    |row| row.get(0),
                )?;
                if !published {
                    let message = result.recovery.message();
                    db.event(&run, &EventKind::EngineNotice, &message, Some(&serde_json::json!({
                    "level": "suggestion", "message": message, "diskRecovery": result.recovery,
                    "diskRecoveryId": result.id,
                })))?;
                }
            }
            Ok(())
        })
        .await?;
    *seen = results.into_iter().map(|result| result.id).collect();
    Ok(())
}

async fn read_native_disk_activity(
    s: &crate::service::Service,
    run: &serde_json::Value,
    attempt: &str,
) -> Result<Option<crate::background_jobs::protocol::DiskActivity>> {
    use crate::background_jobs::protocol::{Event, Request};
    let request = Request::Activity {
        request_id: crate::config::id(),
    };
    let response = tokio::time::timeout(
        Duration::from_millis(750),
        request_disk_receipt(s, run, attempt, &request),
    )
    .await
    .map_err(|_| observation_transport_interrupted("Native disk observation timed out."))?;
    match response {
        Ok(Event::Activity { disk, .. }) => Ok(disk),
        Ok(_) => Err(crate::background_jobs::protocol::invalid_control_frame()),
        Err(error) => Err(error),
    }
}

pub(super) async fn harvest_native_disk_activity(
    s: &crate::service::Service,
    run: &serde_json::Value,
    attempt: &str,
) {
    use crate::background_jobs::{DiskRecovery, protocol::DiskActivityResult};

    let collect = async {
        let Some(mut disk) = read_native_disk_activity(s, run, attempt).await? else {
            return Ok(());
        };
        if disk.pending {
            disk.results.push(DiskActivityResult {
                id: crate::config::id(),
                recovery: DiskRecovery::ObservationTimedOut,
            });
            if disk.results.len() > 4 {
                disk.results.remove(0);
            }
        }
        record_disk_activity(s, text(run, "chatId"), attempt, &mut Vec::new(), disk).await
    };
    if let Ok(Err(error)) = tokio::time::timeout(Duration::from_secs(1), collect).await {
        tracing::debug!(run_id = text(run, "chatId"), %attempt, %error, "Cannot collect cached disk recovery activity");
    }
}

pub(crate) async fn harvest_fenced_native_disk_activity(
    s: &crate::service::Service,
    run: &serde_json::Value,
    attempt: &str,
    saved: &RunCheckpoint,
) {
    if !saved.confirmed_disk_failure_before_expiry() {
        return;
    }
    let at = now();
    let deadline = saved
        .recovery_deadline_at(at)
        .into_iter()
        .chain(saved.held_environment.as_ref().map(|held| held.expires_at))
        .min();
    let remaining = deadline.map_or(1_000, |deadline| deadline.saturating_sub(at).min(1_000));
    if remaining > 0 {
        let _ = tokio::time::timeout(
            Duration::from_millis(remaining as u64),
            harvest_native_disk_activity(s, run, attempt),
        )
        .await;
    }
}

pub(super) async fn settle_failed_native_turn_disk_activity(
    s: &crate::service::Service,
    run: &serde_json::Value,
    attempt: &str,
    cancel: &tokio_util::sync::CancellationToken,
    deadline_ms: Option<i64>,
) {
    use crate::background_jobs::protocol::DISK_RECOVERY_WINDOW_MS;

    // Reserve room for a final cache read within the caller's deadline.
    let budget = deadline_ms.map_or(DISK_RECOVERY_WINDOW_MS + 1_000, |deadline| {
        deadline
            .saturating_sub(now())
            .clamp(0, DISK_RECOVERY_WINDOW_MS + 1_000)
    });
    if budget == 0 {
        return;
    }
    let collect = async {
        let mut seen = Vec::new();
        let run_id = text(run, "chatId").to_owned();
        let owner = attempt.to_owned();
        let mut pending = s
            .store
            .read(move |db| has_foreground_disk_failure(db, &run_id, &owner, now()))
            .await?;
        loop {
            match read_native_disk_activity(s, run, attempt).await {
                Ok(Some(disk)) => {
                    pending = disk.pending;
                    record_disk_activity(s, text(run, "chatId"), attempt, &mut seen, disk).await?;
                    if !pending {
                        break;
                    }
                }
                Ok(None) => break,
                Err(_) if pending => {}
                Err(error) => return Err(error),
            }
            // The provider already ended. Only the current controller's
            // supervised quota check and existing lease can make progress.
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Ok::<(), Error>(())
    };
    let observe = async {
        let polling = Duration::from_millis(budget.saturating_sub(1_000).max(0) as u64);
        match tokio::time::timeout(polling, collect).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::debug!(run_id = text(run, "chatId"), %attempt, %error, "Native disk recovery activity unavailable");
            }
            Err(_) => harvest_native_disk_activity(s, run, attempt).await,
        }
    };
    tokio::select! {
        () = cancel.cancelled() => {},
        () = s.shutdown.cancelled() => {},
        _ = tokio::time::timeout(Duration::from_millis(budget as u64), observe) => {},
    }
}

pub(super) fn foreground_recovery_context(db: &Db<'_>, run_id: &str) -> Result<Vec<String>> {
    use crate::background_jobs::DiskRecovery;
    let reports =
        db.0.prepare(
            "SELECT json_extract(payload,'$.diskRecovery') FROM events
         WHERE chat_id=?1 AND type='engine.notice' AND json_type(payload,'$.diskRecoveryId')='text'
         AND id>COALESCE((SELECT max(id) FROM events WHERE chat_id=?1 AND type='turn.started'),0)
         ORDER BY id DESC LIMIT 4",
        )?
        .query_map([run_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(reports
        .into_iter()
        .rev()
        .filter_map(|value| serde_json::from_str::<DiskRecovery>(&value).ok())
        .map(DiskRecovery::message)
        .collect())
}

fn owned_hold<'a>(
    db: &Db<'_>,
    run: &serde_json::Value,
    saved: &'a RunCheckpoint,
    attempt: &str,
) -> Option<&'a HeldEnvironment> {
    if crate::conversation_lifecycle::require_active_run(db, text(run, "chatId")).is_err() {
        return None;
    }
    saved.held_environment.as_ref().filter(|held| {
        held.attempt == attempt
            && saved.runner_id() == Some(attempt)
            && run["cancelRequestedAt"].is_null()
            && matches!(
                run["status"].as_str(),
                Some("succeeded" | "waiting" | "queued" | "running")
            )
    })
}

impl Worker {
    pub(super) async fn provider_active(&self, active: &HashSet<String>) -> HashSet<String> {
        let held = self.held.lock().await;
        active
            .iter()
            .filter(|id| !held.contains_key(*id))
            .cloned()
            .collect()
    }
}

/// The controller owns each admission receipt; a late manager response must
/// never be routed through a newly selected attempt.
fn require_attempt(saved: &RunCheckpoint, expected: Option<&str>) -> crate::error::Result<()> {
    if expected.is_some_and(|expected| saved.runner_id() != Some(expected)) {
        return Err(crate::error::Error::conflict(
            "The job's environment was replaced.",
        ));
    }
    Ok(())
}

/// Calls only the already admitted controller. This path never prepares a disk
/// or launches a replacement environment after an ambiguous response.
pub(crate) async fn request_bound(
    s: &crate::service::Service,
    run: &serde_json::Value,
    expected_attempt: Option<&str>,
    request: &crate::background_jobs::protocol::Request,
) -> crate::error::Result<crate::background_jobs::protocol::Event> {
    request_after_preparation(
        s,
        run,
        expected_attempt,
        "environment",
        request,
        RequestControl::default(),
        async || Ok(()),
    )
    .await
}

pub(super) async fn request_disk_receipt(
    s: &crate::service::Service,
    run: &serde_json::Value,
    expected_attempt: &str,
    request: &crate::background_jobs::protocol::Request,
) -> Result<crate::background_jobs::protocol::Event> {
    use crate::background_jobs::protocol::NATIVE_DISK_RECEIPTS_PATH;
    request_after_preparation(
        s,
        run,
        Some(expected_attempt),
        NATIVE_DISK_RECEIPTS_PATH,
        request,
        RequestControl::default(),
        async || Ok(()),
    )
    .await
}

/// Read the retained node's boot clock before sending a command that can start a turn.
/// The sample predates receipt, so adding the time left at receipt gives a conservative
/// node-local cutoff without assuming that wall clocks on both machines agree.
pub(super) async fn resume_clock(
    s: &Service,
    run: &Value,
    attempt: &str,
) -> Result<(crate::nodes::disk_capacity::PoolStamp, Instant)> {
    use crate::background_jobs::protocol::NATIVE_RESUME_CLOCK_PATH;
    use crate::nodes::disk_capacity::PoolStamp;

    let saved = RunCheckpoint::load(&s.store, text(run, "chatId"))
        .await?
        .ok_or_else(|| Error::conflict("No active environment."))?;
    require_attempt(&saved, Some(attempt))?;
    let url = crate::nodes::transport::url_for_node(
        s,
        saved.node_id.as_ref().and_then(|value| value.as_deref()),
    );
    let response = s
        .http
        .get(format!("{url}/runs/{attempt}/{NATIVE_RESUME_CLOCK_PATH}"))
        .bearer_auth(crate::execution::secret(&s.config.data_dir, "runner-secret").await?)
        .timeout(ENVIRONMENT_REQUEST_TIMEOUT)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| Error::unavailable("Could not read the native node's continuation clock."))?;
    let body = crate::process::read_bounded(
        tokio_util::io::StreamReader::new(response.bytes_stream().map_err(std::io::Error::other)),
        1024,
    )
    .await?;
    let received_at = Instant::now();
    let sampled: PoolStamp = serde_json::from_slice(&body)?;
    if sampled.boot_ms == u64::MAX || crate::validation::uuid(&sampled.boot_id).is_err() {
        return Err(Error::bad_gateway("Invalid native continuation clock."));
    }
    Ok((sampled, received_at))
}

pub(super) fn native_workspace_wait_error() -> crate::error::Error {
    crate::error::Error::unavailable(format!(
        "{} can accept this execution right now. {}",
        crate::nodes::placement::NO_CAPACITY,
        crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY_MESSAGE,
    ))
}

/// Only the authenticated controller's exact attempt and turn can establish
/// that the initial or recovered turn was refused before sending provider input.
pub(super) async fn read_native_recovery_refusal(
    s: &Service,
    saved: &RunCheckpoint,
) -> Option<crate::background_jobs::protocol::NativeRecoveryRefusal> {
    use crate::background_jobs::protocol::{NATIVE_RECOVERY_REFUSAL_PATH, NativeRecoveryRefusal};

    let attempt = saved.runner_id()?;
    let turn = if saved.native_resume_uncertain() {
        saved.native_recovery_turn.as_deref()?
    } else {
        saved.initial_native_input()?
    };
    let url = crate::nodes::transport::url_for_node(
        s,
        saved.node_id.as_ref().and_then(|value| value.as_deref()),
    );
    let read = || async {
        let response = s
            .http
            .get(format!(
                "{url}/runs/{attempt}/turn/{turn}/{NATIVE_RECOVERY_REFUSAL_PATH}"
            ))
            .bearer_auth(crate::execution::secret(&s.config.data_dir, "runner-secret").await?)
            .send()
            .await
            .map_err(|_| crate::error::Error::unavailable("Native refusal observation failed."))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let response = response
            .error_for_status()
            .map_err(|_| crate::error::Error::unavailable("Native refusal observation failed."))?;
        let body = crate::process::read_bounded(
            tokio_util::io::StreamReader::new(
                response.bytes_stream().map_err(std::io::Error::other),
            ),
            4096,
        )
        .await?;
        let refusal: NativeRecoveryRefusal = serde_json::from_slice(&body)?;
        Ok::<_, crate::error::Error>(
            (refusal.attempt_id == attempt && refusal.turn_id == turn).then_some(refusal),
        )
    };
    // A transient relay failure after fencing must not turn a durable refusal
    // into an ambiguous launch. Keep the existing continuation budget intact.
    let attempts = if saved.initial_native_input().is_some() {
        3
    } else {
        1
    };
    for index in 0..attempts {
        if index > 0 {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if let Ok(Ok(receipt)) = tokio::time::timeout(Duration::from_secs(2), read()).await {
            return receipt;
        }
    }
    None
}

pub(super) async fn resume_readiness(
    s: &Service,
    run: &Value,
    attempt: &str,
    request: &crate::background_jobs::protocol::Request,
    cancel: &CancellationToken,
) -> Result<crate::background_jobs::protocol::Event> {
    use crate::background_jobs::protocol::{NATIVE_RESUME_READINESS_PATH, Request};
    let Request::ResumeTurn {
        request_id,
        turn_id,
        plan,
    } = request
    else {
        return Err(Error::bad(
            "Expected a native continuation readiness query.",
        ));
    };
    let request = Request::ResumeTurn {
        request_id: request_id.clone(),
        turn_id: turn_id.clone(),
        plan: serde_json::json!({
            "nativeResumeQuotaRequired": plan["nativeResumeQuotaRequired"],
            "resumeBootId": plan["resumeBootId"],
            "resumeBeforeBootMs": plan["resumeBeforeBootMs"],
        }),
    };
    request_after_preparation(
        s,
        run,
        Some(attempt),
        NATIVE_RESUME_READINESS_PATH,
        &request,
        RequestControl {
            cancel: Some(cancel),
            ..Default::default()
        },
        async || Ok(()),
    )
    .await
}

pub(super) async fn request_tracking_dispatch(
    s: &crate::service::Service,
    run: &serde_json::Value,
    expected_attempt: &str,
    request: &crate::background_jobs::protocol::Request,
    control: RequestControl<'_>,
    authorize: impl AsyncFnOnce() -> Result<()>,
) -> crate::error::Result<crate::background_jobs::protocol::Event> {
    request_after_preparation(
        s,
        run,
        Some(expected_attempt),
        "environment",
        request,
        control,
        authorize,
    )
    .await
}

pub(super) const PAUSE_DURING_ADMISSION: &str = "pause_during_admission";

pub(super) async fn wait_for_pause(
    s: &crate::service::Service,
    maintenance: Option<&mut tokio::sync::watch::Receiver<()>>,
) {
    if let Some(pause) = maintenance {
        tokio::select! {
            () = s.shutdown.cancelled() => {},
            _ = pause.changed() => {},
        }
    } else {
        s.shutdown.cancelled().await;
    }
}

#[derive(Default)]
pub(super) struct RequestControl<'a> {
    pub cancel: Option<&'a CancellationToken>,
    pub attempted: Option<&'a mut bool>,
    pub maintenance: Option<tokio::sync::watch::Receiver<()>>,
    pub deadline: Option<Instant>,
}

async fn request_after_preparation(
    s: &crate::service::Service,
    run: &serde_json::Value,
    expected_attempt: Option<&str>,
    route: &str,
    request: &crate::background_jobs::protocol::Request,
    control: RequestControl<'_>,
    on_dispatch: impl AsyncFnOnce() -> Result<()>,
) -> crate::error::Result<crate::background_jobs::protocol::Event> {
    use crate::background_jobs::protocol::Request;
    let id = text(run, "chatId");
    let RequestControl {
        cancel,
        attempted,
        mut maintenance,
        deadline,
    } = control;
    let deadline_elapsed = || Error::conflict("The native continuation deadline elapsed.");
    let prepare = async {
        let saved = RunCheckpoint::load(&s.store, id)
            .await?
            .ok_or_else(|| Error::conflict("No active environment."))?;
        let attempt = saved
            .runner_id()
            .ok_or_else(|| Error::conflict("No active environment."))?;
        require_attempt(&saved, expected_attempt)?;
        let url = crate::nodes::transport::url_for_node(
            s,
            saved.node_id.as_ref().and_then(|value| value.as_deref()),
        );
        let dispatch = s
            .http
            .post(format!("{url}/runs/{attempt}/{route}"))
            .bearer_auth(crate::execution::secret(&s.config.data_dir, "runner-secret").await?)
            .json(request)
            .timeout(if matches!(request, Request::ResumeTurn { .. }) {
                Duration::from_secs(60)
            } else {
                ENVIRONMENT_REQUEST_TIMEOUT
            });
        Ok::<_, Error>((dispatch, attempt.to_owned()))
    };
    let (dispatch, attempt) = if let Some(deadline) = deadline {
        tokio::time::timeout_at(deadline, prepare)
            .await
            .map_err(|_| deadline_elapsed())??
    } else {
        prepare.await?
    };
    // Dropping the writer's reply cannot cancel an enqueued transaction.
    // Resolve the launch claim before enforcing the transport deadline again.
    on_dispatch().await?;
    let response = async move {
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err(deadline_elapsed());
        }
        // A cancellation that wins before this future is polled leaves the
        // request unsent even though the checkpoint was already published.
        if let Some(attempted) = attempted {
            *attempted = true;
        }
        environment_response(dispatch, id, &attempt, request).await
    };
    let observe = async {
        if let Some(cancel) = cancel {
            tokio::select! {
                biased;
                () = cancel.cancelled() => Err(Error::conflict("Execution stopped during native continuation.")),
                () = wait_for_pause(s, maintenance.as_mut()) => Err(Error::coded(
                    409, PAUSE_DURING_ADMISSION, "Execution stopped during retained continuation.",
                )),
                result = response => result,
            }
        } else {
            response.await
        }
    };
    if let Some(deadline) = deadline {
        tokio::time::timeout_at(deadline, observe)
            .await
            .map_err(|_| deadline_elapsed())?
    } else {
        observe.await
    }
}

async fn environment_response(
    dispatch: reqwest::RequestBuilder,
    id: &str,
    attempt: &str,
    request: &crate::background_jobs::protocol::Request,
) -> Result<crate::background_jobs::protocol::Event> {
    use crate::background_jobs::protocol::Request;

    let response = dispatch.send().await.map_err(|error| {
        tracing::debug!(
            run_id = id,
            %attempt,
            timeout = error.is_timeout(),
            connect = error.is_connect(),
            "Environment request failed before response headers"
        );
        observation_transport_interrupted(
            "Environment request outcome is unknown; do not restart this job.",
        )
    })?;
    let status = response.status();
    if !status.is_success() && status != reqwest::StatusCode::BAD_GATEWAY {
        let transport_unavailable = response
            .headers()
            .get(crate::nodes::transport::NODE_TRANSPORT_UNAVAILABLE_HEADER)
            .is_some_and(|value| value == "1");
        let error = environment_request_rejected(status, transport_unavailable);
        // The error shown in the conversation does not say which refusal ended the
        // turn. Closing and observing repeat their requests, so they stay silent.
        if matches!(request, Request::ResumeTurn { .. }) && !observation_transport_failed(&error) {
            tracing::warn!(
                run_id = id,
                %attempt,
                status = status.as_u16(),
                "Continuation request rejected"
            );
        }
        return Err(error);
    }
    crate::process::read_bounded(
        tokio_util::io::StreamReader::new(response.bytes_stream().map_err(std::io::Error::other)),
        256 * 1024,
    )
    .await
    .map_err(|error| {
        if error.is_internal() || !status.is_success() {
            observation_transport_interrupted("Execution environment response was interrupted.")
        } else {
            crate::background_jobs::protocol::invalid_control_frame()
        }
    })
    .and_then(|bytes| {
        if status == reqwest::StatusCode::BAD_GATEWAY {
            use crate::background_jobs::protocol::{
                CONTROL_INTERRUPTED, INVALID_CONTROL_FRAME, RESUME_ATTACHMENTS_UNAVAILABLE,
                RESUME_DEADLINE_ELAPSED, RESUME_PAUSED_BY_STORAGE, RESUME_STAGING_FAILED,
            };

            let body = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_default();
            let message = "Execution controller failed to complete the control request.";
            if matches!(request, Request::ResumeTurn { .. })
                && let Some(
                    code @ (RESUME_PAUSED_BY_STORAGE
                    | RESUME_DEADLINE_ELAPSED
                    | RESUME_ATTACHMENTS_UNAVAILABLE
                    | RESUME_STAGING_FAILED),
                ) = body["code"].as_str()
            {
                return Err(Error::coded(502, code, message));
            }
            if let Some(code @ (CONTROL_INTERRUPTED | INVALID_CONTROL_FRAME)) =
                body["code"].as_str()
            {
                return Err(Error::coded(502, code, message));
            }
            // A gateway-generated failure carries no proof of a controller fault.
            return Err(observation_transport_interrupted(message));
        }
        serde_json::from_slice(&bytes)
            .ok()
            .filter(|reply| observation_reply_matches(request, reply))
            .ok_or_else(crate::background_jobs::protocol::invalid_control_frame)
    })
}

async fn record_job_control_failure(
    s: &crate::service::Service,
    id: &str,
    attempt: &str,
    result: &Result<crate::background_jobs::protocol::Event>,
) {
    use crate::background_jobs::{Outcome, protocol::Event};

    let failure = match result {
        Err(error) if reported_control_failure(error) => Some(error.message.as_str()),
        Ok(Event::JobStatus {
            outcome: Outcome::Unknown { .. },
            ..
        }) => {
            // Only the controller can report an unknown workload here. The
            // manager's expiry marker is stored locally and cannot be returned.
            Some("Workload ownership is unknown; environment fencing is required.")
        }
        _ => None,
    };
    if let Some(message) = failure
        && let Err(error) = remember_observed_control_failure(s, id, attempt, message).await
    {
        tracing::warn!(run_id = id, %attempt, %error, "Could not save an observed background control failure");
    }
}

/// The identity of one authenticated tool call within its turn, for idempotent retries.
pub(super) fn job_request_id(
    bearer: &str,
    run: &serde_json::Value,
    call: &serde_json::Value,
) -> String {
    crate::auth::digest(&format!(
        "{}:{}:{}",
        crate::mcps::grant_key(bearer),
        crate::waits::execution_id(run),
        call
    ))
}

async fn job_attempt(
    s: &crate::service::Service,
    run: &serde_json::Value,
    expected_attempt: Option<&str>,
) -> Result<String> {
    if crate::chats::planning(run)
        || crate::execution::Sandbox::is_read_only(
            &crate::service::policy(&run["snapshot"]["agent"])["sandbox"],
        )
    {
        return Err(Error::forbidden(
            "Background jobs require a writable execution turn.",
        ));
    }
    let checkpoint = RunCheckpoint::load(&s.store, text(run, "chatId"))
        .await?
        .ok_or_else(|| Error::conflict("No active environment."))?;
    require_attempt(&checkpoint, expected_attempt)?;
    let attempt = checkpoint
        .runner_id()
        .ok_or_else(|| Error::conflict("No active environment."))?;
    Ok(attempt.to_owned())
}

/// Reserve the capture and its cleanup together before either can start.
pub(crate) async fn reserve_job_pair(
    s: &crate::service::Service,
    bearer: &str,
    attempt: &str,
    jobs: [(&serde_json::Value, &serde_json::Value); 2],
) -> Result<()> {
    let run = crate::project_workspaces::authorize(s, bearer).await?;
    job_attempt(s, &run, Some(attempt)).await?;
    let jobs = jobs
        .into_iter()
        .map(|(call, args)| {
            (
                job_request_id(bearer, &run, call),
                crate::auth::digest(&args.to_string()),
            )
        })
        .collect();
    super::jobs::reserve_many(s, bearer, &run, attempt, jobs).await
}

pub(crate) async fn start_job(
    s: &crate::service::Service,
    bearer: &str,
    args: &serde_json::Value,
) -> Result<serde_json::Value> {
    start_job_bound(s, bearer, args, None).await
}

pub(crate) async fn start_job_bound(
    s: &crate::service::Service,
    bearer: &str,
    args: &serde_json::Value,
    expected_attempt: Option<&str>,
) -> Result<serde_json::Value> {
    use crate::background_jobs::protocol::{Event, Request};

    let run = crate::project_workspaces::authorize(s, bearer).await?;
    let attempt = job_attempt(s, &run, expected_attempt).await?;
    let call = CALL_ID
        .try_with(Clone::clone)
        .map_err(|_| Error::bad("A JSON-RPC request identity is required."))?;
    if !(call.is_string() || call.is_number()) {
        return Err(Error::bad("A JSON-RPC request identity is required."));
    }
    let name = args["name"]
        .as_str()
        .ok_or_else(|| Error::bad("Missing job name."))?;
    let command = args["command"]
        .as_str()
        .ok_or_else(|| Error::bad("Missing job command."))?;
    if args.as_object().is_none_or(|object| object.len() != 2) {
        return Err(Error::bad("Provide only name and command."));
    }
    let key = job_request_id(bearer, &run, &call);
    super::jobs::reserve(
        s,
        bearer,
        &run,
        &attempt,
        &key,
        &crate::auth::digest(&args.to_string()),
    )
    .await?;
    let result = request_bound(
        s,
        &run,
        Some(&attempt),
        &Request::StartJob {
            request_id: key.clone(),
            name: name.into(),
            command: command.into(),
        },
    )
    .await?;
    match result {
        Event::JobStarted { job_id, .. } => {
            super::jobs::track(s, &run, &attempt, &key, &job_id).await?;
            if let Some(context) = s
                .worker
                .job_contexts
                .lock()
                .await
                .get_mut(text(&run, "chatId"))
            {
                context.names.insert(job_id.clone(), name.to_owned());
            }
            Ok(serde_json::json!({ "jobId": job_id }))
        }
        Event::Refused { message, .. } => {
            super::jobs::refused(s, &run, &attempt, &key).await?;
            Err(Error::conflict(message))
        }
        _ => Err(Error::unavailable("Invalid job acknowledgement.")),
    }
}

pub(crate) fn tool() -> serde_json::Value {
    serde_json::json!({
        "name": "start_job",
        "description": "Start background work owned by this run. Give it a short, descriptive name for the wait card, without secrets or commands. Use job_finished with wait_for to end this agent turn while the job keeps running; a running job keeps the environment alive. Completion includes exit status, duration and a bounded log tail. To keep an idle service such as a database for the next message, run it as a container and use keep_environment instead of a job that never ends.",
        "inputSchema": { "type": "object", "properties": {
            "name": { "type": "string", "minLength": 1, "maxLength": 256 },
            "command": { "type": "string", "minLength": 1, "maxLength": 131072 }
        }, "required": ["name", "command"], "additionalProperties": false }
    })
}

pub(crate) async fn turn_receipt(
    s: &crate::service::Service,
    run_id: &str,
    turn: &str,
    nonblocking: bool,
) -> crate::error::Result<crate::background_jobs::controller::TurnReceipt> {
    use crate::error::Error;
    use reqwest::StatusCode;
    let saved = RunCheckpoint::load(&s.store, run_id)
        .await?
        .ok_or_else(|| Error::conflict("No environment checkpoint."))?;
    let attempt = saved
        .runner_id()
        .ok_or_else(|| Error::conflict("No environment."))?;
    let url = crate::nodes::transport::url_for_node(
        s,
        saved.node_id.as_ref().and_then(|value| value.as_deref()),
    );
    let mut url = format!("{url}/runs/{attempt}/turn/{turn}");
    if nonblocking {
        url.push('?');
        url.push_str(crate::runner::CODEX_RECEIPT_QUERY);
    }
    let response = s
        .http
        .get(url)
        .bearer_auth(crate::execution::secret(&s.config.data_dir, "runner-secret").await?)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| observation_unavailable("Provider completion could not be verified."))?;
    if matches!(
        response.status(),
        StatusCode::ACCEPTED
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
            | StatusCode::REQUEST_TIMEOUT
    ) {
        return Err(observation_unavailable(
            "Provider completion was not confirmed.",
        ));
    }
    if !response.status().is_success() {
        return Err(Error::unavailable("Provider completion was not confirmed."));
    }
    let receipt: crate::background_jobs::controller::TurnReceipt =
        response.json().await.map_err(|error| {
            if error.is_timeout() || error.is_body() {
                observation_unavailable("Provider completion response was interrupted.")
            } else {
                Error::internal(error)
            }
        })?;
    if receipt.attempt_id != attempt
        || receipt.turn_id != turn
        || receipt.generation.is_empty()
        || receipt.log_start > receipt.log_end
    {
        return Err(Error::bad_gateway("Invalid provider completion identity."));
    }
    if saved
        .held_environment
        .as_ref()
        .is_some_and(|held| held.generation != receipt.generation || held.attempt != attempt)
    {
        return Err(Error::conflict(
            "Execution environment changed between turns.",
        ));
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn observations_retry_only_transport_failures_within_the_original_hold() {
        let unavailable = observation_transport_interrupted("Node response unavailable");
        let invalid = crate::background_jobs::protocol::invalid_control_frame();
        assert!(observation_transport_failed(&unavailable));
        assert!(!observation_transport_failed(&invalid));

        let start = Instant::now();
        let until = start + OBSERVATION_RETRY_GRACE;
        assert_eq!(observation_retry_deadline(until, now() + 60_000), until);
        assert_eq!(observation_retry_deadline(until, now()), start);

        let short_hold = observation_retry_deadline(until, now() + 1_000);
        assert!(short_hold > start && short_hold < until);
    }

    #[test]
    fn a_transport_outage_is_bounded_until_the_controller_answers() {
        let start = Instant::now();
        let almost = start + READINESS_RETRY_GRACE - Duration::from_millis(1);
        let mut outage = TransportOutage::default();
        assert!(!outage.ongoing() && !outage.tolerated(start));
        assert_eq!(outage.query_deadline(start), start + READINESS_TIMEOUT);

        outage.observe(true, start);
        outage.observe(true, almost);
        assert!(outage.tolerated(almost));
        assert_eq!(outage.query_deadline(almost), start + READINESS_RETRY_GRACE);
        assert!(!outage.tolerated(start + READINESS_RETRY_GRACE));

        outage.observe(false, almost);
        assert!(!outage.ongoing() && !outage.tolerated(almost));
        outage.observe(true, start + READINESS_RETRY_GRACE);
        assert!(outage.tolerated(start + READINESS_RETRY_GRACE));
    }

    #[test]
    fn service_unavailable_retries_only_identified_transport_errors() {
        let transport =
            environment_request_rejected(reqwest::StatusCode::SERVICE_UNAVAILABLE, true);
        let controller =
            environment_request_rejected(reqwest::StatusCode::SERVICE_UNAVAILABLE, false);
        assert!(observation_transport_failed(&transport));
        assert!(observation_ended(&controller));
        assert!(!observation_transport_failed(&controller));
    }

    #[test]
    fn a_native_helper_timeout_does_not_get_a_transport_retry() {
        let helper_timeout =
            environment_request_rejected(reqwest::StatusCode::REQUEST_TIMEOUT, false);
        assert!(observation_ended(&helper_timeout));
        assert!(!observation_transport_failed(&helper_timeout));
        let gateway_timeout =
            environment_request_rejected(reqwest::StatusCode::GATEWAY_TIMEOUT, false);
        assert!(observation_transport_failed(&gateway_timeout));
    }

    #[test]
    fn a_native_quota_refusal_requires_the_exact_gated_request() {
        use crate::background_jobs::protocol::{Event, Request};
        let id = "turn".to_owned();
        let request = Request::ResumeTurn {
            request_id: id.clone(),
            turn_id: "turn".into(),
            plan: serde_json::json!({"nativeResumeQuotaRequired": true}),
        };
        let reply = |request_id| Event::ResumeQuotaPending {
            request_id,
            retry_before_boot_ms: 17,
        };
        assert!(observation_reply_matches(&request, &reply(id.clone())));
        assert!(!observation_reply_matches(&request, &reply("other".into())));
        assert!(!observation_reply_matches(
            &Request::Activity {
                request_id: id.clone()
            },
            &reply(id)
        ));
    }

    #[test]
    fn a_job_observation_requires_the_requested_event_and_identity() {
        use crate::background_jobs::{
            Outcome,
            protocol::{Event, Request},
        };
        let request = Request::JobStatus {
            request_id: "request".into(),
            job_id: "job".into(),
        };
        for (request_id, job_id, valid) in [
            ("request", "job", true),
            ("other", "job", false),
            ("request", "other", false),
        ] {
            let reply = Event::JobStatus {
                request_id: request_id.into(),
                job_id: job_id.into(),
                outcome: Outcome::Unknown {
                    message: "No result".into(),
                },
            };
            assert_eq!(observation_reply_matches(&request, &reply), valid);
        }
        assert!(!observation_reply_matches(
            &request,
            &Event::Accepted {
                request_id: "request".into()
            }
        ));
        assert!(!observation_reply_matches(
            &Request::Activity {
                request_id: "request".into()
            },
            &Event::Activity {
                request_id: "other".into(),
                jobs: false,
                containers: false,
                disk: None,
            },
        ));
    }

    #[tokio::test]
    async fn interruption_keeps_its_cause_when_input_cutoff_has_elapsed() {
        use crate::run_fixture::DbRunFixture;
        use serde_json::json;

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let deadline = now() - 1;
                let message = "New credential paths require a fresh environment.";
                for (id, status) in [("active", "running"), ("completed", "succeeded")] {
                    let chat = format!("chat-{id}");
                    db.add_run_fixture(&json!({"id":id, "taskId":chat, "status":status}))?;
                    db.save_conversation_boundary(&json!({"id": chat, "runId": id}))?;
                    let mut saved = RunCheckpoint::fresh(None);
                    settle_retirement(
                        db,
                        id,
                        &mut saved,
                        Retirement::Interrupted(message),
                        deadline,
                        Some(deadline),
                    )?;
                    assert_eq!(saved.retired_environment_deadline, Some(deadline));
                    let settled = saved.settled().unwrap();
                    assert_eq!(settled.status, RunStatus::Failed);
                    assert_eq!(settled.error.as_deref(), Some(message));
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn observation_requires_the_same_live_environment_after_provider_completion() {
        use crate::{run_fixture::DbRunFixture, run_status::RunStatus};
        use serde_json::json;
        let root = tempfile::tempdir().unwrap();
        let config = serde_json::from_value(json!({
            "dataDir":root.path().join("data"),"home":root.path().join("home"),
            "workspaceRoots":[root.path()],"publicUrl":"http://localhost:4310",
            "host":"127.0.0.1","port":4310,"codexBin":"codex","concurrency":1,
            "logger":false,"workerEnabled":false,"runnerUrl":"http://runner.invalid"
        }))
        .unwrap();
        let service = crate::service::Service::new(config).await.unwrap();
        let agent = service
            .agent_snapshot(crate::config::MAIN_AGENT_ID)
            .await
            .unwrap();
        service.store.transaction(move |db| {
            let record = db.add_run_fixture(&json!({"chatId":"observed","status":"succeeded","snapshot":{"agent":agent,"projects":[]}}))?;
            let mut saved = RunCheckpoint::fresh(None);
            saved.runner_id = Some(Some("attempt".into()));
            saved.completed = Some(true);
            saved.held_environment = Some(super::super::checkpoint::HeldEnvironment { attempt:"attempt".into(),generation:"generation".into(),expires_at:now()+60_000 });
            saved.store_in(db,"observed")?;
            let observation = Observation::capture(&record,&saved).unwrap();
            observation.authorize(db)?;
            let revision = &record["environmentAdmissionRevision"];
            observation.authorize_current(db, Some(revision))?;
            assert!(observation.authorize_current(db, Some(&json!("other-revision"))).is_err());

            let mut agent = db.agent(crate::config::MAIN_AGENT_ID)?.unwrap();
            let nodes = agent.settings.access.nodes.replace(Vec::new());
            db.save_agent(&agent)?;
            let error = observation.authorize_current(db, Some(revision)).unwrap_err();
            assert_eq!(error.message, "This agent has no authorized execution node.");
            agent.settings.access.nodes = Some(vec![crate::nodes::LOCAL_NODE_ID.into()]);
            db.save_agent(&agent)?;
            let mut other_node = saved.clone();
            other_node.node_id = Some(Some(crate::config::id()));
            other_node.store_in(db, "observed")?;
            let error = observation.authorize_current(db, Some(revision)).unwrap_err();
            assert_eq!(error.message, "This agent cannot use the observed execution node.");
            saved.store_in(db, "observed")?;
            agent.settings.access.nodes = nodes;
            db.save_agent(&agent)?;

            let mut replaced = saved.clone();
            replaced.held_environment.as_mut().unwrap().generation = "replacement".into();
            replaced.store_in(db,"observed")?;
            assert!(observation.authorize(db).is_err());
            saved.store_in(db,"observed")?;
            db.change_run("observed",crate::runs::RunChanges { cancel_requested_at:Some(Some(now())), ..Default::default() })?;
            assert!(observation.authorize(db).is_err());
            db.change_run("observed",crate::runs::RunChanges { cancel_requested_at:Some(None),status:Some(RunStatus::Failed), ..Default::default() })?;
            assert!(observation.authorize(db).is_err());
            db.change_run("observed",crate::runs::RunChanges { status:Some(RunStatus::Succeeded), ..Default::default() })?;
            saved.held_environment.as_mut().unwrap().expires_at = now()-1;
            saved.store_in(db,"observed")?;
            let error = observation.authorize(db).unwrap_err();
            assert_eq!(error.code.as_deref(), Some(HELD_DEADLINE_CODE));
            Ok(())
        }).await.unwrap();
    }

    #[test]
    fn a_job_request_cannot_follow_a_replacement_environment() {
        let mut saved = RunCheckpoint::fresh(None);
        saved.runner_id = Some(Some("original".into()));
        assert!(require_attempt(&saved, Some("original")).is_ok());
        saved.runner_id = Some(Some("replacement".into()));
        assert!(require_attempt(&saved, Some("original")).is_err());
        assert!(require_attempt(&saved, None).is_ok());
    }

    #[tokio::test]
    async fn a_held_environment_still_owns_cancellation_but_not_a_provider_slot() {
        let worker = Worker::default();
        let active = HashSet::from(["held".into(), "running".into()]);
        worker
            .held
            .lock()
            .await
            .insert("held".into(), std::sync::Arc::default());
        assert_eq!(
            worker.provider_active(&active).await,
            HashSet::from(["running".into()])
        );
        assert!(active.contains("held"));
    }
}
