#[cfg(test)]
mod terminal_tests;

pub(crate) const PREPARED_BEFORE_PLACEMENT: &str = "preparedBeforePlacement";

pub(crate) const WAIT_CONTINUATION_UNCERTAIN_MESSAGE: &str =
    "The wait continuation may already have run. Check its effects before repeating any work.";

use crate::{
    config::now,
    error::Result,
    recovery::ProcessIdentity,
    run_status::RunStatus,
    store::{Db, Store},
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{
    Mutex as SyncMutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio::sync::Mutex;

/// Absent (`None`), explicitly `null` (`Some(None)`) or set (`Some(Some(_))`).
type Nullable<T> = Option<Option<T>>;

pub(super) fn antigravity_execution_id(run: &Value) -> Option<&str> {
    crate::waits::execution_id(run)
        .as_str()
        .or_else(|| run["chatId"].as_str())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AntigravityProbeRetry {
    pub message_id: String,
    /// A launched wrapper may have reached the provider until a trusted
    /// controller rejection proves that it did not start.
    pub started: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AntigravityManualResume {
    pub(crate) message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) attempt_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PausedNativeInput {
    message_id: String,
    /// Only preparation is free of controller retries. Keep the input binding
    /// after dispatch so recovery still requires the provider's saved history.
    awaiting_dispatch: bool,
}

/// A fenced dispatch can authorize a history check, never a blind resend.
/// Keep this binding across placement failures and repeated manager restarts.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct NativeHistory {
    message_id: String,
    session_id: String,
    provider: crate::provider::Provider,
    require_saved: bool,
}

impl NativeHistory {
    pub(super) fn matches(&self, run: &Value) -> bool {
        run["chatExecution"]["messageId"] == self.message_id
            && run["chatExecution"]["operation"].is_null()
            && run["sessionId"] == self.session_id
            && crate::provider::Provider::of_run(run).ok() == Some(self.provider)
    }

    pub(super) fn configure(&self, run: &Value, plan: &mut Value) -> Result<()> {
        if !self.matches(run) || plan["sessionId"] != self.session_id {
            return Err(crate::error::Error::conflict(
                NativeResume::UNCERTAIN_MESSAGE,
            ));
        }
        plan["execution"]["recovery"] = true.into();
        plan["reconcileNativeInput"] = true.into();
        if self.require_saved {
            plan["requireNativeInput"] = true.into();
        }
        Ok(())
    }
}

/// Unconverted chat/node boundaries still serialize these named fields. Nullable
/// assignments retain null versus absent; no untyped decision fields round-trip.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunCheckpoint {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_environment: Option<HeldEnvironment>,
    /// The controller has been asked to close this generation for an ordinary stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) closing_held_generation: Option<String>,
    /// A new turn was explicitly queued after this attempt's failure was shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) acknowledged_finalization_failure_attempt: Option<String>,
    /// Retirement evidence for a fenced native attempt and its retained workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pending_native_cleanup: Option<crate::recovery::PendingNativeCleanup>,
    /// Positive flush evidence persisted by the fence before the turn is settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) native_flushed_attempt: Option<String>,
    /// A successful controller turn receipt, recorded before the run view is settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) retained_completion: Option<RetainedCompletion>,
    /// Input at or after this deadline cannot belong to the retired turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) retired_environment_deadline: Option<i64>,
    /// A scheduled wake that still belonged to a live native hold at shutdown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) retired_native_wake: Option<RetiredNativeWake>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launched: Option<bool>,
    /// Whether a launch was already recorded before this candidate reported startup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) launched_before: Option<bool>,
    /// The chat message (or wakeup) whose turn last launched a process, empty for a launch
    /// without one. A turn's own message the agent never received goes
    /// back to its author (ADR-0091).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launched_turn: Option<String>,
    /// `launched_turn` before the current attempt's launch, put back if the controller
    /// rejects that start: an earlier agent may still have the message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launched_turn_before: Option<String>,
    /// The held message accepted for retry after a confirmed Antigravity CLI
    /// probe failure. It needs the prepared environment and no provider session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) antigravity_probe_retry: Option<AntigravityProbeRetry>,
    /// One explicit Resume of this Antigravity input, consumed before launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) antigravity_manual_resume: Option<AntigravityManualResume>,
    /// Small durable row, loaded separately from the retained workspace.
    #[serde(skip)]
    pub progress: Option<super::progress::Progress>,
    /// Preserved when an engine session is replaced on the same workspace disk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_initialized: Option<bool>,
    /// Explicit controller rejection of this attempt; absent is not proof of rejection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_rejected: Option<bool>,
    /// Activity error waiting for evidence about a refused native startup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) pending_native_start_error: Option<String>,
    /// Canonical capacity refusal before the native attempt started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_preparation_refused_at: Option<i64>,
    /// The first admission consumed an explicit target or movement reservation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixed_destination_admission: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automatic_backend_admission: Option<bool>,
    /// Output was truncated for this attempt; completion may be missing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_interrupted: Option<bool>,
    /// A new explicit turn is queued but has not yet acquired an attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_pending: Option<bool>,
    /// Absolute deadline while fencing an interrupted attempt, retained across crashes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_deadline_ms: Option<i64>,
    /// Absolute limit for keeping the previous Codex guest alive during close recovery.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) codex_close_lease_until: Option<i64>,
    /// `null` means the run has no time limit; absent means its budget is spent.
    #[serde(default, with = "nullable", skip_serializing_if = "Option::is_none")]
    pub remaining_ms: Nullable<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    #[serde(default, with = "nullable", skip_serializing_if = "Option::is_none")]
    pub prepared: Nullable<Value>,
    #[serde(default, with = "nullable", skip_serializing_if = "Option::is_none")]
    pub runner_id: Nullable<String>,
    #[serde(default, with = "nullable", skip_serializing_if = "Option::is_none")]
    pub node_id: Nullable<String>,
    #[serde(default, with = "nullable", skip_serializing_if = "Option::is_none")]
    pub runtime_id: Nullable<Value>,
    #[serde(default, with = "nullable", skip_serializing_if = "Option::is_none")]
    pub process: Nullable<ProcessIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed: Option<bool>,
    /// The adapter confirmed failure, independently of controller transport/exit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_failed: Option<bool>,
    /// Whether the reported terminal disk failure was observed before expiry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) terminal_disk_failure_in_budget: Option<bool>,
    /// Retained native continuation for this checkpoint's current environment and input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) native_resume: Option<NativeResume>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) native_history: Option<NativeHistory>,
    /// Automatic wakeups require fresh project headroom before they dispatch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) native_resume_quota_required: Option<bool>,
    /// First native input. The wire turn is distinct from the conversation message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) native_initial_turn: Option<String>,
    /// Exact controller turn whose authenticated receipt may settle native dispatch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) native_recovery_turn: Option<String>,
    /// An exact, fully drained stop. Consumed on the next execution.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) paused_native_turn: Option<crate::background_jobs::controller::TurnReceipt>,
    /// The paused input stays bound across replacement preparation, even
    /// after the old runner's receipt has been consumed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) paused_native_input: Option<PausedNativeInput>,
    /// The current native adapter acknowledged this continuation's input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) native_steering_ready: Option<bool>,
    /// The adapter stopped in Antigravity's CLI probe, before sending input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub antigravity_probe_failed: Option<bool>,
    /// A terminated Antigravity turn with steering can only continue with a new input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) antigravity_fresh_input_for: Option<String>,
    /// Runner whose unconfirmed Stop provisionally required fresh input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) antigravity_unobserved_stop_for: Option<String>,
    /// Attempt whose adapter reported its input disposition on Stop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) antigravity_stop_observed_for: Option<String>,
    /// This automatic retry was admitted and may have submitted its turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) antigravity_paid_turn: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) antigravity_account_refusal: Option<String>,
    /// Controller result for runner_id, distinct from the provider turn and logs.
    /// Absent: an attempt may need observation. Null: observation was exhausted
    /// or a new turn invalidated the old result; recovery must only fence it.
    /// Neither absent nor null proves success.
    #[serde(default, with = "nullable", skip_serializing_if = "Option::is_none")]
    pub terminal_code: Nullable<i32>,
    /// Fixed authenticated controller cause, bound to its attempt independently
    /// of child stdout and the ordinary output budget.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controller_failure: Option<ControllerFailure>,
    /// Durable reservations for reads of one controller attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controller_observation: Option<ControllerObservation>,
    #[serde(default, with = "nullable", skip_serializing_if = "Option::is_none")]
    pub last_error: Nullable<String>,
    #[serde(default, with = "nullable", skip_serializing_if = "Option::is_none")]
    pub retry_cause: Nullable<crate::run_retry::Cause>,
    /// Earliest retry the provider announced for this failed attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_retry_not_before: Option<i64>,
    /// The execution observed when the adapter authorized replay of its input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) antigravity_retry_execution: Option<String>,
    /// Native Codex only uses the managed close protocol for quota rotation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) native_codex_turn: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) codex_quota: Option<bool>,
    /// The managed Codex turn whose receipt can authorize closure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) controller_turn_id: Option<String>,
    /// The controller's unique turn id, distinct from the Cairn message id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) antigravity_controller_turn: Option<String>,
    /// Per-turn failure proof from the controller. The environment may still live.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) turn_failure_confirmed: Option<bool>,
    /// A classified turn.failed durably recorded for this exact managed attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_failure_attempt: Option<String>,
    /// A finalization failure or native cleanup response that stops replay for this attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finalization_failure_attempt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controller_recoveries: Option<u64>,
    /// A recovery already charged to the budget, bound to the stopped attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controller_recovery_reservation: Option<String>,
    /// A provider retry already scheduled and charged to this attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_retry_reservation: Option<String>,
    /// Previously paid admission carried into an attempt until its start is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_paid_admission: Option<PaidAdmission>,
    /// A controller's capacity refusal delays admission without consuming a recovery attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capacity_retry_at: Option<i64>,
    #[serde(default, with = "nullable", skip_serializing_if = "Option::is_none")]
    pub settled: Nullable<Settled>,
    /// The node domain owns the resource negotiation at this boundary (A9/A10).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resources: Option<crate::nodes::Resources>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub administrative_pause_observation: Option<AdministrativePauseObservation>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HeldEnvironment {
    pub attempt: String,
    pub generation: String,
    pub expires_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RetainedCompletion {
    pub message_id: String,
    pub finished_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_summary: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaidAdmission {
    pub attempt: String,
    pub controller: bool,
    #[serde(default)]
    pub capacity_refused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_cause: Option<crate::run_retry::Cause>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerObservation {
    pub attempt: String,
    pub requests: u8,
    #[serde(default)]
    pub in_flight: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControllerFailure {
    pub attempt: String,
    pub reason: crate::runner::TerminalReason,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub consumed: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdministrativePauseObservation {
    pub attempt: String,
    pub total_ms: u64,
}

/// Final run fields recorded before the previous execution was fenced. They are
/// applied to the run only once fencing confirms nothing is still running.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settled {
    pub status: RunStatus,
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub finished_at: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_failure_event: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum NativeResume {
    Preparing {
        deadline: i64,
    },
    WaitingForStorage {
        deadline: i64,
    },
    /// A replacement of a paused first turn has no inherited hold deadline.
    /// Its dispatch still requires proof before another automatic launch.
    Dispatched {
        deadline: Option<i64>,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RetiredNativeWake {
    pub(crate) id: String,
    pub(crate) deadline: Option<i64>,
}

impl NativeResume {
    pub(super) const PREPARATION_EXPIRED: &'static str =
        "The original native continuation deadline elapsed before startup.";

    pub(crate) const UNCERTAIN_MESSAGE: &'static str = "The native continuation may already have reached the agent. Check its partial output and send a new message to continue.";

    pub(crate) fn failure(self) -> Option<&'static str> {
        match self {
            Self::Preparing { .. } => None,
            Self::WaitingForStorage { .. } => Some(
                "The native storage wait was interrupted. The agent did not receive this continuation.",
            ),
            Self::Dispatched { .. } => Some(Self::UNCERTAIN_MESSAGE),
        }
    }

    pub(super) fn preparing_until(self) -> Option<i64> {
        match self {
            Self::Preparing { deadline } => Some(deadline),
            _ => None,
        }
    }

    pub(super) fn dispatched_until(self) -> Option<i64> {
        match self {
            Self::Dispatched { deadline } => deadline,
            _ => None,
        }
    }

    pub(super) fn preparation_expired(self) -> bool {
        self.preparing_until()
            .is_some_and(|deadline| now() >= deadline)
    }
}

impl Settled {
    pub fn failure(status: RunStatus, summary: &str) -> Self {
        Self {
            status,
            summary: Some(summary.to_owned()),
            error: Some(summary.to_owned()),
            finished_at: Some(now()),
            pending_failure_event: false,
        }
    }

    /// Publish this failure with the final status after fencing, once a
    /// concurrent Stop can no longer supersede it.
    fn pending_failure(message: &str) -> Self {
        Self {
            pending_failure_event: true,
            ..Self::failure(RunStatus::Failed, message)
        }
    }

    /// Captures the outcome already recorded by a typed lifecycle transition.
    pub fn from_state(run: &cairn_contracts::ExecutionState) -> Self {
        Self {
            status: run.status,
            summary: Some(run.summary.clone()),
            error: None,
            finished_at: run.finished_at,
            pending_failure_event: false,
        }
    }

    pub fn run_changes(&self) -> crate::runs::RunChanges {
        crate::runs::RunChanges {
            status: Some(self.status),
            summary: self.summary.clone(),
            error: self.error.clone().map(Some),
            finished_at: Some(self.finished_at),
            account_wait_reason: Some(None),
            recovery_pending: Some(false),
            retry: (self.status == RunStatus::Cancelled).then_some(None),
            ..Default::default()
        }
    }

    pub(super) fn publish_status(&self, db: &Db<'_>, id: &str) -> Result<()> {
        let details = self
            .error
            .as_ref()
            .map(|message| serde_json::json!({ "error": { "message": message } }));
        db.event(
            id,
            &cairn_contracts::EventKind::Status,
            self.status.as_str(),
            details.as_ref(),
        )
    }
}

impl RunCheckpoint {
    pub(super) fn remember_native_wake(
        &mut self,
        db: &Db<'_>,
        run_id: &str,
        attempt: &str,
        deadline: i64,
    ) -> Result<bool> {
        if self.runner_id() != Some(attempt) {
            return Ok(false);
        }
        let Some(run) = db.run(run_id)? else {
            return Ok(false);
        };
        if run["status"] != cairn_contracts::RunStatus::Succeeded
            || !run["sessionId"].is_string()
            || !run["cancelRequestedAt"].is_null()
            || !self.native_execution(&run)
        {
            return Ok(false);
        }
        if let Some(chat) = db.conversation(run_id)?
            && chat.lifecycle == cairn_contracts::ConversationLifecycle::Active
            && let Some(wake) = chat.wakeup
            && wake.message_id.as_deref() == run["chatExecution"]["messageId"].as_str()
        {
            let at = now();
            // The current condition snapshot is evidence while the hold is
            // live. After expiry, results may already belong to a later wake.
            // A goal's next turn does not finish this one: it gets its own time.
            let within_hold = !crate::chats::goals::owns(&wake.id)
                && (wake.wake_at <= deadline
                    || (at < deadline
                        && crate::waits::observation(db, &chat.id, &run, at)?.is_some()));
            let previous = self
                .retired_native_wake
                .as_ref()
                .filter(|saved| saved.id == wake.id)
                .and_then(|saved| saved.deadline);
            let deadline = previous
                .into_iter()
                .chain(within_hold.then_some(deadline))
                .min();
            self.retired_native_wake = Some(RetiredNativeWake {
                id: wake.id,
                deadline,
            });
            return Ok(deadline.is_none());
        }
        Ok(false)
    }

    pub(crate) fn manual_antigravity_resume_pending(&self, message_id: &str) -> bool {
        self.antigravity_manual_resume
            .as_ref()
            .is_some_and(|resume| resume.message_id == message_id && resume.attempt_id.is_none())
    }

    pub(crate) fn bind_manual_antigravity_resume(
        &mut self,
        message_id: &str,
        attempt: &str,
    ) -> bool {
        let Some(resume) = self.antigravity_manual_resume.as_mut() else {
            return false;
        };
        if resume.message_id != message_id || resume.attempt_id.is_some() {
            return false;
        }
        resume.attempt_id = Some(attempt.to_owned());
        true
    }

    pub(crate) fn restore_rejected_manual_antigravity_resume(&mut self) {
        if self.start_rejected == Some(true)
            && let Some(progress) = self.progress.as_ref()
            && progress.runner_id.as_deref() == self.runner_id()
            && let Some(resume) = self.antigravity_manual_resume.as_mut()
            && resume.attempt_id.as_deref() == Some(progress.execution_id.as_str())
            && progress.turn_id.as_deref() == Some(resume.message_id.as_str())
        {
            resume.attempt_id = None;
        }
    }

    pub(super) fn restore_capacity_rejection(
        &mut self,
        state: &cairn_contracts::ExecutionState,
    ) -> Option<crate::run_retry::Retry> {
        self.restore_rejected_manual_antigravity_resume();
        if self.start_rejected != Some(true) {
            return None;
        }
        let mut paid = self.pending_paid_admission.take()?;
        if self.runner_id() != Some(paid.attempt.as_str()) {
            return None;
        }
        if paid.controller && self.controller_recoveries() > 0 {
            self.controller_recovery_reservation = Some(paid.attempt.clone());
            paid.capacity_refused = true;
        }
        let mut restored_retry = None;
        if let Some(cause) = paid.provider_cause.as_ref()
            && let Some(mut retry) = state.retry.clone()
            && &retry.cause == cause
        {
            retry.next_attempt_at.get_or_insert_with(now);
            self.retry_cause = Some(Some(cause.clone()));
            self.provider_retry_reservation = Some(paid.attempt.clone());
            paid.capacity_refused = true;
            restored_retry = Some(retry);
        }
        if paid.capacity_refused {
            self.pending_paid_admission = Some(paid);
        }
        restored_retry
    }

    pub fn reserve_observation(&mut self, attempt: &str) -> bool {
        if self.runner_id() != Some(attempt)
            || self.terminal_code.is_some()
            || self.settled().is_some()
        {
            return false;
        }

        let fresh = || ControllerObservation {
            attempt: attempt.to_owned(),
            requests: 0,
            in_flight: false,
        };
        let observation = self.controller_observation.get_or_insert_with(fresh);
        if observation.attempt != attempt {
            *observation = fresh();
        }

        if observation.requests >= 3 || observation.in_flight {
            return false;
        }
        observation.requests += 1;
        observation.in_flight = true;
        true
    }

    pub fn release_observation(&mut self, attempt: &str) {
        if let Some(observation) = &mut self.controller_observation
            && observation.attempt == attempt
        {
            observation.in_flight = false;
        }
    }

    pub fn fresh(budget_ms: Option<i64>) -> Self {
        Self {
            launched: Some(false),
            remaining_ms: Some(budget_ms),
            ..Self::default()
        }
    }

    /// Placeholder saved when a run is recovered without any checkpoint.
    pub fn exhausted() -> Self {
        Self {
            remaining_ms: Some(Some(0)),
            ..Self::default()
        }
    }

    pub fn from_value(value: Value) -> Result<Self> {
        Ok(serde_json::from_value(value)?)
    }

    pub fn to_value(&self) -> Result<Value> {
        Ok(serde_json::to_value(self)?)
    }

    pub async fn load(store: &Store, run_id: &str) -> Result<Option<Self>> {
        let run_id = run_id.to_owned();
        store.read(move |db| Self::load_in(db, &run_id)).await
    }

    pub fn load_in(db: &Db<'_>, run_id: &str) -> Result<Option<Self>> {
        let encoded: Option<String> =
            db.0.prepare_cached("SELECT state FROM conversation_checkpoints WHERE chat_id=?")?
                .query_row([run_id], |row| row.get(0))
                .optional()?;
        let Some(encoded) = encoded else {
            return Ok(None);
        };
        let mut saved: Self = serde_json::from_str(&encoded)?;
        let progress: Option<String> =
            db.0.prepare_cached("SELECT state FROM conversation_progress WHERE chat_id=?")?
                .query_row([run_id], |row| row.get(0))
                .optional()?;
        saved.progress = progress
            .map(|value| serde_json::from_str(&value))
            .transpose()?;
        Ok(Some(saved))
    }

    /// A relay stopping independently of its manager uses only committed recovery
    /// evidence for its exact turn. It never opens the database for writing.
    pub(crate) fn pending_codex_close_on_disk(
        directory: &std::path::Path,
        run: &str,
        attempt: &str,
        turn: &str,
    ) -> Result<bool> {
        let connection = rusqlite::Connection::open_with_flags(
            directory.join("manager.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        connection.busy_timeout(std::time::Duration::from_millis(250))?;
        let db = Db(&connection);
        let active = db
            .run_state(run)?
            .is_some_and(|state| state.status.is_active() && state.cancel_requested_at.is_none());
        if !active {
            return Ok(false);
        }
        Ok(Self::load_in(&db, run)?.is_some_and(|saved| {
            saved.runner_id() == Some(attempt)
                && saved.controller_turn_id.as_deref() == Some(turn)
                && saved.needs_codex_close_recovery()
        }))
    }

    /// A display decision must not decode the retained workspace, tool sources,
    /// process identity and recovery state merely to inspect the hold.
    pub(crate) fn held_deadline_elapsed_in(db: &Db<'_>, run_id: &str, at: i64) -> Result<bool> {
        let deadline: Option<Option<i64>> = db
            .0
            .prepare_cached(
                "SELECT json_extract(state,'$.heldEnvironment.expiresAt') FROM conversation_checkpoints WHERE chat_id=?",
            )?
            .query_row([run_id], |row| row.get(0))
            .optional()?;
        Ok(deadline.flatten().is_some_and(|deadline| at >= deadline))
    }

    /// A native continuation is marked Running before its provider relay is admitted.
    pub(crate) fn held_steering_blocked_in(
        db: &Db<'_>,
        run_id: &str,
        message: Option<&str>,
        at: i64,
    ) -> Result<bool> {
        let blocked =
            db.0.prepare_cached(
                "SELECT COALESCE(json_extract(state,'$.heldEnvironment.expiresAt') <= ?2 OR (
                json_type(state,'$.heldEnvironment') = 'object'
                AND json_extract(state,'$.turnPending') = 1
                AND json_extract(state,'$.prepared.backend') = 'native'
            ) OR json_extract(state,'$.nativeResume.state') IN ('preparing','waiting_for_storage')
              OR (
                json_extract(state,'$.pausedNativeInput.awaitingDispatch') = 1
                AND json_extract(state,'$.pausedNativeInput.messageId') = ?3
              )
              OR (
                (json_extract(state,'$.nativeRecoveryTurn') IS NOT NULL
                 OR json_extract(state,'$.nativeHistory.messageId') = ?3)
                AND COALESCE(json_extract(state,'$.nativeSteeringReady'), 0) = 0
              ), 0) FROM conversation_checkpoints WHERE chat_id=?1",
            )?
            .query_row(rusqlite::params![run_id, at, message], |row| {
                row.get::<_, bool>(0)
            })
            .optional()?;
        Ok(blocked.unwrap_or(false))
    }

    /// An expired live hold owns its wait until retirement, unless ordinary
    /// closure already selected a cause before the controller request.
    pub(crate) fn expired_hold_owns_wait_in(db: &Db<'_>, run_id: &str, at: i64) -> Result<bool> {
        let owns_wait = db.0.prepare_cached(
            "SELECT COALESCE(
                json_extract(state,'$.heldEnvironment.expiresAt') <= ?2
                AND json_extract(state,'$.heldEnvironment.attempt') = json_extract(state,'$.runnerId')
                AND json_extract(state,'$.closingHeldGeneration') IS NOT json_extract(state,'$.heldEnvironment.generation'),
                0
            ) FROM conversation_checkpoints WHERE chat_id=?1",
        )?.query_row(rusqlite::params![run_id, at], |row| row.get::<_, bool>(0)).optional()?;
        Ok(owns_wait.unwrap_or(false))
    }

    pub(crate) fn retained_input_deadline_in(db: &Db<'_>, run_id: &str) -> Result<Option<i64>> {
        let deadline: Option<Option<i64>> = db
            .0
            .prepare_cached(
                "SELECT COALESCE(
                    CASE WHEN json_extract(state,'$.heldEnvironment.attempt') = json_extract(state,'$.runnerId')
                         THEN json_extract(state,'$.heldEnvironment.expiresAt') END,
                    json_extract(state,'$.retiredEnvironmentDeadline')
                ) FROM conversation_checkpoints WHERE chat_id=?",
            )?
            .query_row([run_id], |row| row.get(0))
            .optional()?;
        Ok(deadline.flatten())
    }

    pub async fn store(&self, store: &Store, run_id: &str) -> Result<()> {
        let (state, run_id) = (self.clone(), run_id.to_owned());
        store.write(move |db| state.store_in(db, &run_id)).await
    }

    pub fn store_in(&self, db: &Db<'_>, run_id: &str) -> Result<()> {
        db.0.prepare_cached(
            "INSERT INTO conversation_checkpoints(chat_id,state) VALUES(?,?) ON CONFLICT(chat_id) DO UPDATE SET state=excluded.state"
        )?.execute(params![run_id, serde_json::to_string(self)?])?;
        if let Some(progress) = &self.progress {
            progress.store_in(db, run_id)?;
        }
        Ok(())
    }

    pub fn launched(&self) -> bool {
        self.launched == Some(true)
    }

    /// Queue admission freezes an input before the worker creates a
    /// checkpoint. A Stop while waiting for capacity can leave only this row.
    pub(crate) fn frozen_before_native_placement(run: &Value) -> bool {
        run["startedAt"].is_null()
            && run["chatMessageDigest"].is_string()
            && Self::default().unlaunched_native_message(run)
    }

    /// Only an ordinary message can be edited in the queue. A scheduled
    /// continuation retains its input in the wakeup event across switches.
    pub(crate) fn unlaunched_native_message(&self, run: &Value) -> bool {
        // An automatic profile can still be waiting for its first node.
        // Match the digest recorded at admission until a concrete placement exists.
        let backend = self
            .prepared()
            .and_then(|plan| plan["backend"].as_str())
            .or_else(|| run["executionBackend"].as_str());
        let native_candidate = match backend {
            Some("native") => true,
            None | Some("auto") => {
                crate::native::policy::supports(&run["snapshot"]["agent"], "native")
            }
            _ => false,
        };
        !self.launched()
            && native_candidate
            && run["chatExecution"]["operation"].is_null()
            && run["chatExecution"]["messageId"]
                .as_str()
                .is_some_and(|id| !id.is_empty() && run["waitInputId"] != id)
            && (run["chatMessageDigest"].is_string() || self.start_rejected == Some(true))
    }

    /// Admission claims a wakeup before sending it. Only a proven refusal
    /// can restore the earlier launch identity and allow another attempt. A goal's
    /// turn carries no observation to protect: it recovers like one for a message.
    pub(crate) fn wait_launch_claimed(&self, boundary: &Value) -> bool {
        boundary["waitInputId"].as_str().is_some_and(|id| {
            !id.is_empty()
                && !crate::chats::goals::owns(id)
                && boundary["chatExecution"]["messageId"] == id
                && self.launched_turn.as_deref() == Some(id)
        })
    }

    pub(crate) fn wait_launch_claimed_in(db: &Db<'_>, run: &Value) -> Result<bool> {
        Ok(run["waitInputId"].is_string()
            && Self::load_in(db, crate::validation::text(run, "chatId"))?
                .is_some_and(|saved| saved.wait_launch_claimed(run)))
    }

    pub(super) fn antigravity_turn_never_started(&self, message: &str) -> bool {
        // An absent checkpoint is not affirmative evidence of a rejected launch.
        self.launched_turn
            .as_deref()
            .map_or(self.launched == Some(false), |turn| turn != message)
    }

    pub(super) fn authorize_antigravity_input(
        &self,
        plan: &mut Value,
        has_saved_session: bool,
    ) -> Result<()> {
        let execution = &plan["execution"];
        let message = execution["messageId"].as_str();
        let manual_resume =
            message.is_some_and(|message| self.manual_antigravity_resume_pending(message));
        if manual_resume && !has_saved_session {
            if plan["provider"] == "acp" {
                return Err(crate::error::Error::coded(
                    409,
                    "acp_session_unconfirmed",
                    "The saved ACP session is unavailable. Send a new message to continue.",
                ));
            }
            return Err(crate::error::Error::coded(
                409,
                crate::antigravity::SESSION_UNAVAILABLE_CODE,
                "The saved Antigravity conversation is unavailable.",
            ));
        }

        let input_never_started = (execution["recovery"] == true || manual_resume)
            && message.is_some_and(|message| self.antigravity_turn_never_started(message));
        if manual_resume {
            plan["antigravityManualResume"] = true.into();
        }
        if input_never_started {
            plan["antigravityInputNeverStarted"] = true.into();
        }
        Ok(())
    }

    /// The native supervisor has not been sent its start command. Keep
    /// previous launch evidence intact, including a prior use of this input.
    pub(super) fn defer_native_admission(&mut self) {
        self.turn_pending = Some(true);
        self.start_rejected = Some(true);
        self.restore_rejected_manual_antigravity_resume();
    }

    pub(super) fn native_admission_deferred(&self) -> bool {
        self.turn_pending == Some(true)
            && self.start_rejected == Some(true)
            && self
                .prepared()
                .is_some_and(|plan| plan["backend"] == "native")
    }

    pub(super) fn native_turn_paused(&self) -> bool {
        self.paused_native_turn.as_ref().is_some_and(|receipt| {
            self.runner_id() == Some(receipt.attempt_id.as_str())
                && receipt.code == crate::background_jobs::environment::NATIVE_TURN_PAUSED
        })
    }

    /// Keep the input marked as launched. A stopped provider must continue its
    /// saved conversation, never take the path for an unsent message.
    pub(super) fn record_native_pause(
        &mut self,
        run: &Value,
        execution: &str,
        dispatched: Option<NativeResume>,
        receipt: crate::background_jobs::controller::TurnReceipt,
    ) {
        let Some(message) = run["chatExecution"]["messageId"].as_str() else {
            return;
        };
        if self.runner_id() != Some(&receipt.attempt_id)
            || receipt.code != crate::background_jobs::environment::NATIVE_TURN_PAUSED
            || self
                .progress
                .as_ref()
                .is_none_or(|progress| progress.execution_id != execution)
            || !run["sessionId"].is_string()
            || !run["cancelRequestedAt"].is_null()
            || self.wait_launch_claimed(run)
            || self.completed()
            || self.provider_failed()
            || self.output_error().is_some()
            || self.finalization_error().is_some()
            || self.settled().is_some()
        {
            return;
        }
        let antigravity = self.antigravity_controller_turn.as_deref();
        if antigravity.is_some()
            && (antigravity != Some(&receipt.turn_id)
                || self.antigravity_stop_observed_for.as_deref() != Some(execution)
                || self.antigravity_replay_refused(Some(message)))
        {
            return;
        }
        // An exact no-send disposition already restored the prior input and
        // cleared the live dispatch. Keep its original cutoff, and never turn
        // a previous submission of this same input into a fresh send.
        let unsent = self.start_rejected == Some(true);
        if unsent {
            // A second pause can stop an already authorized history resume
            // before submission. Rearm only that exact bound attempt.
            let unsent_resume = self.launched_turn.as_deref() == Some(message)
                && self
                    .antigravity_manual_resume
                    .as_ref()
                    .is_some_and(|resume| {
                        resume.message_id == message
                            && resume.attempt_id.as_deref() == Some(execution)
                    });
            if antigravity.is_none()
                || !(self.antigravity_turn_never_started(message) || unsent_resume)
                || run["retry"].is_object()
            {
                return;
            }
        } else if self.launched_turn.as_deref() != Some(message) {
            return;
        }

        if let Some(resume) = dispatched
            && !self.idle_input_acknowledged()
        {
            let NativeResume::Dispatched { deadline } = resume else {
                return;
            };
            if !unsent && self.native_recovery_turn.as_deref() != Some(&receipt.turn_id) {
                return;
            }
            // A pause receipt proves that the wrapper stopped, not that
            // the provider accepted its input. Preserve that distinction.
            // Claude Code cannot check an input it had not accepted yet, so a
            // confirmed pause keeps its ordinary continuation.
            if !unsent
                && crate::provider::Provider::of_run(run).ok()
                    != Some(crate::provider::Provider::Claude)
                && self.native_resume == dispatched
                && let Some(history) = self.native_history_for(run)
            {
                self.native_history = Some(history);
            }
            self.native_resume = deadline.map(|deadline| NativeResume::Preparing { deadline });
            self.native_recovery_turn = None;
            self.native_steering_ready = None;
        }
        if antigravity.is_some() {
            // Reuse the same single-use, session-bound continuation as Resume.
            // ACP must still verify delivery before continuing from history.
            self.antigravity_manual_resume = Some(AntigravityManualResume {
                message_id: message.to_owned(),
                attempt_id: None,
            });
        }
        self.paused_native_input = Some(PausedNativeInput {
            message_id: message.to_owned(),
            awaiting_dispatch: true,
        });
        self.paused_native_turn = Some(receipt);
    }

    pub(super) fn resumes_paused_native_input(&self, run: &Value) -> bool {
        self.paused_native_input
            .as_ref()
            .is_some_and(|input| run["chatExecution"]["messageId"] == input.message_id)
    }

    pub(crate) fn preparing_paused_native_input(&self, run: &Value) -> bool {
        self.resumes_paused_native_input(run)
            && self
                .paused_native_input
                .as_ref()
                .is_some_and(|input| input.awaiting_dispatch)
    }

    /// Called only when the replacement was proved unsent.
    pub(super) fn restore_paused_native_preparation(&mut self) {
        if let Some(input) = &mut self.paused_native_input {
            input.awaiting_dispatch = true;
        }
    }

    pub(super) fn record_launch(&mut self, turn: Option<String>) {
        self.native_initial_turn = None;
        if let Some(input) = &mut self.paused_native_input {
            if Some(input.message_id.as_str()) == turn.as_deref() {
                input.awaiting_dispatch = false;
            } else {
                self.paused_native_input = None;
            }
        }
        self.launched_before = Some(self.launched());
        self.terminal_disk_failure_in_budget = None;
        self.native_resume = None;
        self.native_recovery_turn = None;
        self.native_steering_ready = None;
        self.antigravity_probe_failed = None;
        let probe_retry = self
            .antigravity_probe_retry
            .take()
            .filter(|retry| !retry.started && Some(retry.message_id.as_str()) == turn.as_deref());
        self.launched_turn_before = self.launched_turn.take();
        if let Some(mut retry) = probe_retry {
            // The last wrapper failed before the provider received this turn.
            self.launched_turn_before = None;
            retry.started = true;
            self.antigravity_probe_retry = Some(retry);
        }
        self.launched = Some(true);
        self.launched_turn = turn;
    }

    pub(crate) fn record_native_dispatch(
        &mut self,
        message: Option<String>,
        turn: String,
        deadline: Option<i64>,
    ) {
        self.record_launch(message);
        self.native_resume = Some(NativeResume::Dispatched { deadline });
        self.native_recovery_turn = Some(turn);
    }

    pub(super) fn native_resume_refused(&mut self, prior: Option<NativeResume>) {
        if let Some(NativeResume::Dispatched { deadline }) = self.native_resume {
            self.launched_turn = self.launched_turn_before.take();
            if deadline.is_none() || matches!(prior, Some(NativeResume::Preparing { .. })) {
                self.restore_paused_native_preparation();
            }
        }
        self.native_resume = prior;
        self.native_recovery_turn = None;
        self.native_steering_ready = None;
    }

    pub(super) fn record_native_recovery_refusal(
        &mut self,
        refusal: &crate::background_jobs::protocol::NativeRecoveryRefusal,
    ) -> bool {
        let Some(NativeResume::Dispatched { deadline }) = self.native_resume else {
            return false;
        };
        if self.runner_id() != Some(refusal.attempt_id.as_str())
            || self.native_recovery_turn.as_deref() != Some(refusal.turn_id.as_str())
            || !self.native_resume_uncertain()
            || self.native_steering_ready == Some(true)
        {
            return false;
        }
        self.resolve_unobserved_antigravity_stop();
        if refusal.capacity {
            self.refund_provisional_recovery(&refusal.attempt_id);
        }
        self.native_resume_refused(
            deadline
                .filter(|_| refusal.capacity)
                .map(|deadline| NativeResume::Preparing { deadline }),
        );
        self.start_rejected = Some(true);
        if refusal.capacity {
            if let Some(paid) = self
                .pending_paid_admission
                .as_mut()
                .filter(|paid| paid.controller && paid.attempt == refusal.attempt_id)
            {
                paid.capacity_refused = true;
                self.controller_recovery_reservation = Some(paid.attempt.clone());
            }
            self.native_preparation_refused_at = Some(now());
            let message = format!(
                "{} can accept this execution right now. {}",
                crate::nodes::placement::NO_CAPACITY,
                refusal.message,
            );
            self.last_error = Some(Some(message));
            self.settled = Some(None);
        } else {
            self.last_error = Some(Some(refusal.message.clone()));
            let message = self.native_start_failure(&refusal.message);
            self.settled = Some(Some(Settled::failure(RunStatus::Failed, message)));
        }
        true
    }

    pub(super) fn native_recovery_capacity_refused(&self) -> bool {
        self.start_rejected == Some(true)
            && self.native_preparation_refused_at.is_some()
            && (matches!(self.native_resume, Some(NativeResume::Preparing { .. }))
                || self
                    .paused_native_input
                    .as_ref()
                    .is_some_and(|input| input.awaiting_dispatch))
    }

    /// Refusing the current attempt cannot undo an older delivery claim.
    pub(crate) fn initial_native_input(&self) -> Option<&str> {
        if self.launched_before != Some(false)
            || self.launched_turn_before.is_some()
            || !self.is_native_start()
        {
            return None;
        }
        // Older Codex checkpoints kept the controller turn for quota handling.
        // Automatic recovery always needs the exact wire turn and its receipt.
        self.native_initial_turn
            .as_deref()
            .or(self.native_codex_turn.as_deref())
    }

    /// Manual queue recovery may also use an older checkpoint that kept
    /// the message and progress but did not record the controller turn.
    pub(crate) fn is_native_start(&self) -> bool {
        let repeated =
            self.launched_turn.is_some() && self.launched_turn_before == self.launched_turn;
        self.prepared()
            .is_some_and(|plan| plan["backend"] == "native")
            && (self.launched_before == Some(false) || repeated)
            && self.launched()
            && self.turn_pending != Some(true)
            && self.held_environment.is_none()
            && self.native_resume.is_none()
            && !self.completed()
            && !self.provider_failed()
    }

    /// A controller identifies the runner, while the review claim belongs to
    /// the execution published with that runner. Progress can outlive a turn.
    pub(super) fn release_unstarted_review(
        &self,
        db: &Db<'_>,
        id: &str,
        turn: Option<&str>,
    ) -> Result<()> {
        if self.turn_pending != Some(true)
            && turn.is_some()
            && let Some(runner) = self.runner_id()
            && let Some(progress) = &self.progress
            && progress.runner_id.as_deref() == Some(runner)
            && progress.turn_id.as_deref() == turn
        {
            crate::review::unstarted(db, id, &progress.execution_id)?;
        }
        Ok(())
    }

    fn settle_initial_refusal(&mut self, db: &Db<'_>, id: &str, refusal: &str) -> Result<bool> {
        let Some(record) = db.run_record(id)? else {
            return Ok(false);
        };
        let run = &record.state;
        let mut execution = record.boundary["chatExecution"].clone();
        if run.session_id.is_some()
            || !(run.recovery_pending || run.status.is_resumable())
            || self.launched_turn.is_none()
            || self.launched_turn.as_deref() != execution["messageId"].as_str()
            || self.wait_launch_claimed(&record.boundary)
        {
            return Ok(false);
        }

        // The controller sealed dispatch for this exact input. Undo only the
        // relay claim so even Stop or exhaustion can return it under ADR-0091.
        self.release_unstarted_review(db, id, self.launched_turn.as_deref())?;
        let lost_start = self.pending_native_start_error.take().is_some();
        let interrupted =
            (lost_start || self.settled().is_none()) && self.terminal_code().is_none();
        let restored_stop = self.resolve_unobserved_antigravity_stop();
        self.native_initial_turn = None;
        self.launched = Some(false);
        self.launched_turn = None;
        self.start_rejected = Some(true);
        if restored_stop && run.status == RunStatus::Cancelled {
            db.change_run(
                id,
                crate::runs::RunChanges {
                    summary: Some("Run stopped before the agent received your message.".into()),
                    error: Some(None),
                    ..Default::default()
                },
            )?;
        }
        execution["recovery"] = false.into();
        db.update_run_boundary(id, &serde_json::json!({ "chatExecution": execution }))?;

        // A controlled mode change has already reserved this restart. Its
        // old controller may exit with 143 or lose the relay. Leave settlement
        // (including cancellation, deadline and flush checks) to finish_recovery.
        if run.status == RunStatus::Queued
            && record.placement.native_mode_interruption.is_some()
            && self.has_controller_recovery_reservation()
            && self.settled().is_none()
        {
            return Ok(true);
        }

        let explain = |outcome: &str| {
            crate::background_jobs::controller::shown_no_start_reason(refusal).map_or_else(
                || format!("{outcome}."),
                |reason| format!("{outcome}: {reason}"),
            )
        };

        // A no-send proof alone says nothing about whether retry can help.
        // Only a transient loss of the relay while awaiting startup qualifies.
        // A completed refusal, Stop or time-limit outcome stays terminal.
        if !interrupted && self.settled().is_none() && run.status == RunStatus::Queued {
            let failure = Settled::pending_failure(&format!(
                "{} Your message and workspace were preserved.",
                explain("Native preparation failed before delivery"),
            ));
            self.settled = Some(Some(failure));
        }
        if !interrupted
            || run.status != RunStatus::Queued
            || run.cancel_requested_at.is_some()
            || self.finalization_error().is_some()
            || self.output_error().is_some()
            || self.budget_spent()
            || self
                .recovery_deadline_ms
                .is_some_and(|deadline| now() >= deadline)
        {
            return Ok(true);
        }

        let cause = crate::run_retry::Cause {
            kind: crate::run_retry::FailureKind::Connection,
            message: explain(
                "Native startup was interrupted before the agent received your message",
            ),
            startup: true,
        };
        self.retry_cause = Some(Some(cause.clone()));
        if super::retry::schedule_in(db, id, self, run, &record.boundary, cause)? {
            self.settled = Some(None);
        } else {
            self.settled = Some(Some(Settled::pending_failure(&format!(
                "{} Automatic retries are exhausted. Your message and workspace were preserved.",
                explain("Native preparation stopped before delivery"),
            ))));
        }
        Ok(true)
    }

    pub(super) fn settle_native_recovery_refusal_in(
        &mut self,
        db: &Db<'_>,
        run_id: &str,
        refusal: &crate::background_jobs::protocol::NativeRecoveryRefusal,
    ) -> Result<bool> {
        if self.runner_id() == Some(&refusal.attempt_id)
            && self.initial_native_input() == Some(&refusal.turn_id)
        {
            return self.settle_initial_refusal(db, run_id, &refusal.message);
        }
        let had_unobserved_stop = self.antigravity_unobserved_stop_for.is_some();
        let input = self.launched_turn.clone();
        if !self.record_native_recovery_refusal(refusal) {
            return Ok(false);
        }
        self.release_unstarted_review(db, run_id, input.as_deref())?;
        let Some(run) = db.run_state(run_id)? else {
            return Ok(true);
        };
        let restored_stop = (had_unobserved_stop && self.antigravity_unobserved_stop_for.is_none())
            || run.cancel_requested_at.is_some();
        let resume_available = (restored_stop || !refusal.capacity)
            && !self.antigravity_replay_refused(input.as_deref())
            && !self.native_replay_refused()
            && self.finalization_error().is_none()
            && self.output_error().is_none()
            && run.session_id.is_some();
        let retry = if refusal.capacity && run.cancel_requested_at.is_none() {
            self.restore_capacity_rejection(&run)
        } else {
            None
        };
        if resume_available || retry.is_some() {
            let cancelled = resume_available && restored_stop && run.cancel_requested_at.is_some();
            db.change_run(
                run_id,
                crate::runs::RunChanges {
                    resume_available: resume_available.then_some(true),
                    summary: cancelled
                        .then(|| "Run stopped. You can resume this conversation.".into()),
                    error: cancelled.then_some(None),
                    retry: retry.map(Some),
                    ..Default::default()
                },
            )?;
        }
        Ok(true)
    }

    pub(super) fn native_history_for(&self, run: &Value) -> Option<NativeHistory> {
        use crate::provider::Provider;
        let Some(NativeResume::Dispatched { deadline }) = self.native_resume else {
            return None;
        };
        let Ok(provider @ (Provider::Codex | Provider::Opencode | Provider::Claude)) =
            Provider::of_run(run)
        else {
            return None;
        };
        let session = run["sessionId"].as_str().filter(|id| !id.is_empty())?;
        let message = self.launched_turn.as_deref().filter(|id| !id.is_empty())?;
        if !self.launched()
            || !self.isolated()
            || !self.managed()
            || !self.native_execution(run)
            || self
                .native_recovery_turn
                .as_deref()
                .is_none_or(str::is_empty)
            || self.runner_id().is_none()
            || self.provider_failed()
            || self.completed()
            || self.start_rejected == Some(true)
            || run["chatExecution"]["messageId"] != message
            || !run["chatExecution"]["operation"].is_null()
            || self
                .native_history
                .as_ref()
                .is_some_and(|history| !history.matches(run))
            || (deadline.is_none()
                && !(self.resumes_paused_native_input(run)
                    && run["chatExecution"]["recovery"] == true))
        {
            return None;
        }

        // Claude Code's transcript can prove a delivery, but not rule one out.
        let require_saved = provider == Provider::Claude
            || self.native_steering_ready == Some(true)
            || (self.native_history.is_none() && self.resumes_paused_native_input(run))
            || self
                .native_history
                .as_ref()
                .is_some_and(|history| history.require_saved);
        Some(NativeHistory {
            message_id: message.to_owned(),
            session_id: session.to_owned(),
            provider,
            require_saved,
        })
    }

    /// The answer to a Codex wakeup was lost while its manager kept running. Once the
    /// environment is fenced, the saved thread can tell whether Codex received it.
    pub(super) fn reconciles_lost_wakeup(&self, run: &Value) -> bool {
        let within_deadline = self
            .native_resume
            .and_then(NativeResume::dispatched_until)
            .is_some_and(|deadline| now() < deadline);

        within_deadline
            && self.wait_launch_claimed(run)
            && self.native_resume_uncertain()
            && self.native_steering_ready != Some(true)
            && self
                .native_history_for(run)
                .is_some_and(|history| history.provider == crate::provider::Provider::Codex)
    }

    /// A check that can no longer run in time must not wait for an absent node.
    pub(super) fn codex_wakeup_expired(&self, run: &Value) -> bool {
        self.wait_launch_claimed(run)
            && matches!(
                crate::provider::Provider::of_run(run),
                Ok(crate::provider::Provider::Codex)
            )
            && self
                .native_resume
                .and_then(NativeResume::dispatched_until)
                .is_some_and(|deadline| now() >= deadline)
    }

    /// Leave the environment of a lost wakeup to the fence, as a restart does.
    pub(super) fn retire_lost_wakeup_environment(&mut self) {
        self.closing_held_generation = None;
        if let Some(held) = self.held_environment.take() {
            self.retired_environment_deadline = Some(held.expires_at);
        }
    }

    pub(super) fn prepare_native_history(&mut self, run: &Value) -> bool {
        let Some(NativeResume::Dispatched { deadline }) = self.native_resume else {
            return false;
        };
        let Some(history) = self.native_history_for(run) else {
            return false;
        };
        self.native_history = Some(history);
        self.native_resume = deadline.map(|deadline| NativeResume::Preparing { deadline });
        self.native_recovery_turn = None;
        self.native_steering_ready = None;
        true
    }

    /// The reason a continuation failed. A reconciliation that never started follows a
    /// delivery that may have done work, so it keeps the uncertain outcome instead.
    pub(super) fn native_start_failure<'a>(&self, reason: &'a str) -> &'a str {
        if self.native_history.is_some()
            && !matches!(self.native_resume, Some(NativeResume::Dispatched { .. }))
        {
            NativeResume::UNCERTAIN_MESSAGE
        } else {
            reason
        }
    }

    pub(super) fn preparing_native_history(&self) -> bool {
        self.native_history.is_some()
            && matches!(self.native_resume, Some(NativeResume::Preparing { .. }))
    }

    pub(super) fn acknowledge_native_input(&mut self) {
        self.native_steering_ready = Some(true);
        if let Some(history) = &mut self.native_history {
            history.require_saved = true;
        }
    }

    /// The engine received the message an idle environment took. No uncertain
    /// delivery remains, so failures, Stop and restarts follow the rules of a
    /// turn started in a new environment.
    pub(super) fn acknowledge_idle_input(&mut self) {
        self.acknowledge_native_input();
        if self.native_history.is_none() {
            self.native_resume = None;
            self.native_resume_quota_required = None;
        }
    }

    pub(super) fn idle_input_acknowledged(&self) -> bool {
        self.native_resume.is_none() && self.native_steering_ready == Some(true)
    }

    pub(crate) fn native_replay_refused(&self) -> bool {
        self.native_history.is_some() || self.native_dispatch_unconfirmed()
    }

    fn native_dispatch_unconfirmed(&self) -> bool {
        matches!(self.native_resume, Some(NativeResume::Dispatched { .. }))
            && !self
                .confirmed_provider_failure()
                .is_some_and(|cause| cause.startup)
    }

    pub(crate) fn native_resume_uncertain(&self) -> bool {
        self.native_dispatch_unconfirmed() && !self.completed()
    }

    /// The provider itself reported the end of this turn: nothing it accepted still runs.
    pub(crate) fn ended_by_provider(&self) -> bool {
        self.provider_failed() && !self.completed() && self.native_history.is_none()
    }

    /// Forgets the dispatch of a turn its provider ended, once its environment is fenced.
    pub(crate) fn retire_ended_turn(&mut self) -> bool {
        if !self.ended_by_provider() || self.native_resume.is_none() {
            return false;
        }
        self.native_resume = None;
        self.native_resume_quota_required = None;
        self.native_recovery_turn = None;
        true
    }

    /// Whether stopping now would leave an Antigravity input nobody may send again.
    pub(crate) fn stop_refuses_antigravity_replay(&self, turn: &str) -> bool {
        self.clone().fence_unobserved_antigravity_stop(Some(turn))
    }

    pub(crate) fn native_replay_refused_in(db: &Db<'_>, run_id: &str) -> Result<bool> {
        Ok(Self::load_in(db, run_id)?.is_some_and(|saved| saved.native_replay_refused()))
    }

    pub(super) fn retries_antigravity_without_session(&self, message: Option<&str>) -> bool {
        self.antigravity_probe_retry
            .as_ref()
            .is_some_and(|retry| !retry.started && Some(retry.message_id.as_str()) == message)
    }

    pub(super) fn antigravity_start_unconfirmed(&self) -> bool {
        self.antigravity_probe_retry
            .as_ref()
            .is_some_and(|retry| retry.started)
    }

    pub fn completed(&self) -> bool {
        self.completed == Some(true)
    }

    pub fn provider_failed(&self) -> bool {
        self.provider_failed == Some(true)
    }

    pub(super) fn confirmed_disk_failure_before_expiry(&self) -> bool {
        self.provider_failed() && self.terminal_disk_failure_in_budget == Some(true)
    }

    pub(crate) fn antigravity_replay_refused(&self, turn: Option<&str>) -> bool {
        turn.is_some_and(|id| {
            self.antigravity_fresh_input_for.as_deref() == Some(id)
                || self.antigravity_paid_turn.as_deref() == Some(id)
        })
    }

    pub(crate) fn antigravity_replay_refused_for(&self, run: &Value) -> bool {
        self.antigravity_replay_refused(antigravity_execution_id(run))
    }

    pub(super) fn fence_unobserved_antigravity_stop(&mut self, turn: Option<&str>) -> bool {
        let Some(turn) = turn else {
            return false;
        };
        // A matching Resume cannot release the supervisor's start gate
        // until its authorization is bound, even after progress is published.
        if self.antigravity_controller_turn.is_none()
            || self.launched_turn.as_deref() != Some(turn)
            || self.start_rejected == Some(true)
            || self.manual_antigravity_resume_pending(turn)
            || self.completed()
            || self.antigravity_fresh_input_for.as_deref() == Some(turn)
            || self.progress.as_ref().is_some_and(|progress| {
                self.antigravity_stop_observed_for.as_deref()
                    == Some(progress.execution_id.as_str())
            })
        {
            return false;
        }
        self.antigravity_fresh_input_for = Some(turn.into());
        self.antigravity_unobserved_stop_for = self.runner_id().map(str::to_owned);
        true
    }

    pub(super) fn resolve_unobserved_antigravity_stop(&mut self) -> bool {
        if self.antigravity_unobserved_stop_for.is_none()
            || self.antigravity_unobserved_stop_for.as_deref() != self.runner_id()
            || self.antigravity_fresh_input_for != self.launched_turn
        {
            return false;
        }
        self.antigravity_fresh_input_for = None;
        self.antigravity_unobserved_stop_for = None;
        true
    }

    pub(super) fn reject_unstarted_antigravity_launch(
        &mut self,
        execution: &str,
        previously_launched: bool,
    ) -> bool {
        if self
            .progress
            .as_ref()
            .is_none_or(|progress| progress.execution_id != execution)
        {
            return false;
        }
        self.start_rejected = Some(true);
        self.launched = Some(previously_launched);
        self.launched_turn = self.launched_turn_before.take();
        true
    }

    pub(super) fn restore_unstarted_antigravity_stop(
        &mut self,
        db: &Db<'_>,
        run_id: &str,
        execution: &str,
        previously_launched: bool,
    ) -> Result<()> {
        let turn = self.launched_turn.clone();
        if !self.reject_unstarted_antigravity_launch(execution, previously_launched) {
            return Ok(());
        }
        self.native_resume = None;
        self.native_recovery_turn = None;
        self.native_steering_ready = None;
        if turn.is_some() && self.antigravity_paid_turn == turn {
            // The automatic attempt remains spent. Its exact no-send proof
            // restores only the owner's ability to Resume a saved session.
            self.antigravity_paid_turn = None;
            if !self.antigravity_replay_refused(turn.as_deref())
                && db
                    .run_state(run_id)?
                    .is_some_and(|run| run.session_id.is_some())
            {
                db.change_run(
                    run_id,
                    crate::runs::RunChanges {
                        resume_available: Some(true),
                        ..Default::default()
                    },
                )?;
            }
        }
        Ok(())
    }

    pub(crate) fn antigravity_replay_refused_in(db: &Db<'_>, run: &Value) -> Result<bool> {
        let Some(turn) = run["chatExecution"]["messageId"].as_str() else {
            return Ok(false);
        };
        let id = crate::validation::text(run, "chatId");
        Ok(
            Self::load_in(db, id)?
                .is_some_and(|saved| saved.antigravity_replay_refused(Some(turn))),
        )
    }

    pub fn terminal_code(&self) -> Option<i32> {
        self.terminal_code.flatten()
    }

    pub(super) fn startup_capacity_rejected(&self) -> bool {
        self.startup_capacity_refusal()
            .is_some_and(|failure| !failure.consumed)
    }

    pub(crate) fn native_start_outcome_unknown(&self) -> bool {
        self.prepared()
            .is_some_and(|plan| plan["backend"] == "native")
            && self.managed_start_outcome_unknown()
    }

    pub(crate) fn managed_start_outcome_unknown(&self) -> bool {
        self.managed()
            && self.isolated()
            && self.runner_id().is_some()
            && self.held_environment.is_none()
            && self.terminal_code().is_none()
            && self.start_rejected != Some(true)
            && !self.completed()
            && !self.provider_failed()
            && self.output_error().is_none()
            && self.finalization_error().is_none()
    }

    fn startup_capacity_refusal(&self) -> Option<&ControllerFailure> {
        self.controller_failure.as_ref().filter(|failure| {
            self.runner_id() == Some(failure.attempt.as_str())
                && matches!(
                    failure.reason,
                    crate::runner::TerminalReason::NativeWorkspaceBusy
                        | crate::runner::TerminalReason::VmDiskRefused
                )
        })
    }

    pub(super) fn startup_capacity_error(&self) -> crate::error::Error {
        if self
            .startup_capacity_refusal()
            .is_some_and(|failure| failure.reason == crate::runner::TerminalReason::VmDiskRefused)
        {
            crate::runner::vm_disk_wait_error()
        } else {
            super::held::native_workspace_wait_error()
        }
    }

    pub(super) fn consume_startup_capacity_refusal(&mut self) {
        if self.startup_capacity_refusal().is_some()
            && let Some(failure) = &mut self.controller_failure
        {
            failure.consumed = true;
        }
    }

    /// A relay status can infer success only for a completed environment.
    /// Preserve any authenticated whole-attempt result already observed.
    pub(super) fn record_relay_exit(&mut self, code: Option<i32>, retained_turn: bool) {
        if code == Some(0) && !retained_turn && self.terminal_code().is_none() {
            self.terminal_code = Some(Some(0));
        }
    }

    /// A healthy controller exit cannot prove that the provider finished its turn.
    pub fn output_error(&self) -> Option<&'static str> {
        if !self.managed() || self.completed() || self.provider_failed() {
            return None;
        }
        if self.confirmed_provider_failure().is_some() {
            return None;
        }
        if self.output_interrupted == Some(true) {
            return Some(
                "Execution output was interrupted before the agent's completion was recorded. The response may be incomplete; automatic replay was stopped.",
            );
        }
        (self.terminal_code() == Some(0)).then_some("Execution ended before the agent's completion was recorded. The response may be incomplete; automatic replay was stopped.")
    }

    /// A classified provider ending needs proof of failure from its own
    /// execution. A Codex turn receipt also needs a healthy environment close.
    pub fn confirmed_provider_failure(&self) -> Option<&crate::run_retry::Cause> {
        let receipt_confirmed =
            self.turn_failure_confirmed == Some(true) && self.retry_receipt_turn().is_some();
        let managed_proof = if self.controller_turn_id.is_some() {
            // Exit 1 from a managed helper can denote a cleanup error.
            receipt_confirmed && self.terminal_code() == Some(0)
        } else {
            let native_startup = self.native_startup_receipt_turn().is_some();
            receipt_confirmed || (!native_startup && self.terminal_code() == Some(1))
        };
        let managed_failure = self.managed()
            && self.runner_id().is_some()
            && self.runner_id() == self.provider_failure_attempt.as_deref()
            && managed_proof;
        let local_failure = !self.isolated()
            && self.runner_id().is_none()
            && self.matches_antigravity_retry_execution();
        (!self.completed() && (managed_failure || local_failure))
            .then(|| self.retry_cause.as_ref().and_then(Option::as_ref))
            .flatten()
    }

    fn matches_antigravity_retry_execution(&self) -> bool {
        self.provider_failed()
            && self.output_interrupted != Some(true)
            && self.progress.as_ref().is_some_and(|progress| {
                self.antigravity_retry_execution.as_deref() == Some(progress.execution_id.as_str())
            })
    }

    fn native_startup_receipt_turn(&self) -> Option<&str> {
        self.native_recovery_turn.as_deref().filter(|_| {
            self.native_steering_ready != Some(true)
                && self
                    .retry_cause
                    .as_ref()
                    .and_then(Option::as_ref)
                    .is_some_and(|cause| cause.startup)
        })
    }

    fn retry_receipt_turn(&self) -> Option<&str> {
        if !self.provider_failed() || self.output_interrupted == Some(true) {
            return None;
        }
        self.controller_turn_id
            .as_deref()
            .or_else(|| self.native_startup_receipt_turn())
            .or_else(|| {
                self.antigravity_controller_turn
                    .as_deref()
                    .filter(|_| self.matches_antigravity_retry_execution())
            })
    }

    pub(super) fn provider_receipt_to_observe(&self) -> Option<&str> {
        self.retry_receipt_attempt()?;
        if self.turn_failure_confirmed == Some(true)
            || (self.controller_turn_id.is_some() && self.terminal_code().is_some())
            || self.confirmed_provider_failure().is_some()
        {
            return None;
        }
        self.retry_receipt_turn()
    }

    pub(super) fn record_provider_retry_receipt(
        &mut self,
        receipt: &crate::background_jobs::controller::TurnReceipt,
    ) -> bool {
        if receipt.code != 1
            || self.runner_id() != Some(receipt.attempt_id.as_str())
            || self.provider_receipt_to_observe() != Some(receipt.turn_id.as_str())
        {
            return false;
        }
        self.turn_failure_confirmed = Some(true);
        true
    }

    /// Changing accounts requires the failed turn's own receipt and a clean
    /// environment close. A transient retry budget is unrelated to capacity.
    pub(super) fn confirmed_codex_quota(&self) -> bool {
        self.codex_quota == Some(true)
            && self.retry_receipt_attempt().is_some()
            && self.retry_receipt_turn().is_some()
            && self.turn_failure_confirmed == Some(true)
            && self.terminal_code() == Some(0)
            && self.finalization_error().is_none()
            && (self.native_resume.is_none()
                || (self.native_recovery_turn.is_some()
                    && self.native_recovery_turn == self.controller_turn_id
                    && matches!(self.native_resume, Some(NativeResume::Dispatched { .. }))))
    }

    fn retry_receipt_attempt(&self) -> Option<&str> {
        let attempt = self.runner_id()?;
        (self.managed()
            && !self.completed()
            && self.settled().is_none()
            && self.turn_pending != Some(true)
            && self.provider_failure_attempt.as_deref() == Some(attempt)
            && (self.codex_quota == Some(true)
                || self.retry_cause.as_ref().and_then(Option::as_ref).is_some()))
        .then_some(attempt)
    }

    pub(super) fn codex_failure_close_attempt(&self) -> Option<&str> {
        let attempt = self.retry_receipt_attempt()?;
        (self.controller_turn_id.is_some()
            && self.turn_failure_confirmed == Some(true)
            && self.terminal_code().is_none()
            && self.retry_receipt_turn().is_some())
        .then_some(attempt)
    }

    pub(super) fn needs_codex_close_recovery(&self) -> bool {
        self.controller_turn_id.is_some()
            && self.prepared().is_some_and(|plan| {
                plan["backend"] == "firecracker"
                    || (plan["backend"] == "native" && self.codex_quota == Some(true))
            })
            && (self.codex_failure_close_attempt().is_some()
                || self.provider_receipt_to_observe().is_some())
    }

    pub(super) fn recovery_deadline_at(&self, at: i64) -> Option<i64> {
        self.recovery_deadline_ms.or_else(|| {
            self.remaining_ms
                .flatten()
                .map(|remaining| at.saturating_add(remaining))
        })
    }

    pub(super) fn pause_recovery_budget(&mut self, at: i64) {
        if let Some(deadline) = self.recovery_deadline_ms.take() {
            let remaining = deadline.saturating_sub(at).max(0);
            let remaining = self
                .remaining_ms
                .flatten()
                .map_or(remaining, |budget| budget.min(remaining));
            self.remaining_ms = Some(Some(remaining));
        }
    }

    pub(super) fn record_manager_startup_failure(
        &mut self,
        error: &crate::error::Error,
        cause: Option<crate::run_retry::Cause>,
    ) {
        if self.controller_turn_id.take().is_some() {
            self.provider_failure_attempt = None;
            self.turn_failure_confirmed = None;
        }
        self.completed = Some(false);
        self.provider_failed = Some(true);
        self.terminal_code = Some(None);
        self.last_error = Some(Some(error.message.clone()));
        self.retry_cause = Some(cause);
    }

    pub(super) fn native_cleanup_failure(&self) -> bool {
        self.prepared()
            .is_some_and(|plan| plan["backend"] == "native")
            && self.runner_id().is_some()
            && self.runner_id() == self.finalization_failure_attempt.as_deref()
            && self.last_error().starts_with("Native cleanup: ")
    }

    pub(crate) fn pending_native_cleanup(&self) -> Option<&crate::recovery::PendingNativeCleanup> {
        let pending = self.pending_native_cleanup.as_ref()?;
        (self.runner_id() == Some(pending.attempt.as_str())).then_some(pending)
    }

    pub(super) fn native_flush_confirmed(&self) -> bool {
        self.runner_id()
            .is_some_and(|attempt| self.native_flushed_attempt.as_deref() == Some(attempt))
    }

    /// Project the closing attempt without loading its workspace plan or provider progress.
    pub(crate) fn finishing_native_turn_in(
        db: &Db<'_>,
        run_id: &str,
        completing_chat: bool,
    ) -> Result<bool> {
        let finishing =
            db.0.prepare_cached(
                "SELECT COALESCE(json_extract(state,'$.pendingNativeCleanup.attempt') =
                             json_extract(state,'$.runnerId'), 0)
                 OR (?2 AND json_extract(state,'$.heldEnvironment') IS NULL
                        AND json_extract(state,'$.prepared.backend')='native'
                        AND json_extract(state,'$.settled.status')='succeeded')
             FROM conversation_checkpoints WHERE chat_id=?1",
            )?
            .query_row(params![run_id, completing_chat], |row| {
                row.get::<_, Option<bool>>(0)
            })
            .optional()?
            .flatten();
        Ok(finishing.unwrap_or_default())
    }

    pub(super) fn supervision_error(&self) -> Option<&str> {
        let failure = self.controller_failure.as_ref()?;
        (self.runner_id() == Some(failure.attempt.as_str())
            && matches!(
                failure.reason,
                crate::runner::TerminalReason::UnstoppedProcess(_)
            )
            && self.turn_pending != Some(true)
            && !self.provider_failed()
            && !self.last_error().is_empty())
        .then(|| self.last_error())
    }

    pub fn finalization_error(&self) -> Option<&str> {
        if self.runner_id().is_some()
            && self.runner_id() == self.finalization_failure_attempt.as_deref()
        {
            return Some(self.last_error().strip_prefix("Native cleanup: ").unwrap_or(
                "The filesystem could not be flushed. Working files were preserved; automatic replay was stopped.",
            ));
        }
        if let Some(message) = self.supervision_error() {
            return Some(message);
        }
        if !self.managed()
            || !self.completed()
            || self.terminal_code() == Some(0)
            || self.held_environment.as_ref().is_some_and(|held| {
                self.runner_id() == Some(held.attempt.as_str()) && self.terminal_code.is_none()
            })
        {
            return None;
        }
        Some(if self.last_error().is_empty() {
            "Agent turn completed, but execution finalization was not confirmed healthy. Working files were preserved; automatic replay was stopped."
        } else {
            self.last_error()
        })
    }

    pub fn terminal_observation_pending(&self) -> bool {
        self.managed() && (self.terminal_code.is_none() || self.cleanup_observation_pending())
    }

    fn cleanup_observation(&self) -> Option<&ControllerObservation> {
        // Ordinary terminal reads reserve at least one request. Zero records
        // the later cleanup observation, using the same checkpoint format.
        self.controller_observation.as_ref().filter(|observation| {
            self.native_cleanup_failure()
                && self.runner_id() == Some(observation.attempt.as_str())
                && observation.requests == 0
        })
    }

    pub fn cleanup_observation_pending(&self) -> bool {
        self.cleanup_observation()
            .is_some_and(|observation| observation.in_flight)
    }

    pub fn reset_finalization_observation(&mut self) {
        if self.cleanup_observation().is_some() {
            self.controller_observation = None;
        }
        self.finalization_failure_attempt = None;
        self.pending_native_cleanup = None;
        self.native_flushed_attempt = None;
    }

    pub fn acknowledge_finalization_observation(&mut self) {
        if let Some(attempt) = &self.finalization_failure_attempt {
            self.acknowledged_finalization_failure_attempt = Some(attempt.clone());
        }
        let prior_cleanup = self.pending_native_cleanup.take().filter(|pending| {
            pending.awaiting_retirement()
                || pending.state == crate::recovery::DeferredCleanupState::Retired
        });
        self.reset_finalization_observation();
        self.pending_native_cleanup = prior_cleanup;
    }

    /// Before dispatch freezes a follow-up, resume observation of an interrupted
    /// close that failed without going through deferred successful-turn settlement.
    pub(crate) fn hold_for_failed_native_cleanup_in(db: &Db<'_>, run_id: &str) -> Result<bool> {
        let Some(mut saved) = Self::load_in(db, run_id)? else {
            return Ok(false);
        };
        if !saved.native_cleanup_failure() || saved.pending_native_cleanup().is_some() {
            return Ok(false);
        }
        let Some(attempt) = saved.runner_id() else {
            return Ok(false);
        };

        saved.pending_native_cleanup = Some(crate::recovery::PendingNativeCleanup::new(
            attempt,
            crate::recovery::DeferredCleanupState::AwaitingRetirement,
            saved.last_error(),
        ));
        saved.store_in(db, run_id)?;
        Ok(true)
    }

    pub(crate) fn awaiting_native_retirement_in(db: &Db<'_>, run_id: &str) -> Result<bool> {
        Ok(db.0.prepare_cached(
            "SELECT 1 FROM conversation_checkpoints WHERE chat_id=?
              AND json_extract(state,'$.pendingNativeCleanup.attempt')=json_extract(state,'$.runnerId')
              AND json_extract(state,'$.pendingNativeCleanup.state')='awaitingRetirement'",
        )?.exists([run_id])?)
    }

    /// Publish the cleanup failure once the optional proof has settled.
    /// Explicit Resume clears the attempt marker before fencing.
    pub fn publish_cleanup_observation(
        &mut self,
        db: &Db<'_>,
        id: &str,
        attempt: &str,
        result: Option<crate::runner::ControllerResult>,
    ) -> Result<()> {
        if self.runner_id() != Some(attempt)
            || !self.cleanup_observation_pending()
            || self.settled().is_some()
        {
            return Ok(());
        }
        if db
            .run_state(id)?
            .is_none_or(|run| run.cancel_requested_at.is_some())
        {
            return Ok(());
        }
        let retired = result.is_some();
        if let Some(result) = result {
            self.record_controller_result(db, id, attempt, Some(result))?;
        }
        if let Some(message) = self.finalization_error() {
            db.event(id, &cairn_contracts::EventKind::Error, message, None)?;
        }
        self.controller_observation = retired.then(|| ControllerObservation {
            attempt: attempt.to_owned(),
            requests: 0,
            in_flight: false,
        });
        Ok(())
    }

    pub fn record_controller_observation(
        &mut self,
        db: &Db<'_>,
        id: &str,
        attempt: &str,
        result: Option<crate::runner::ControllerResult>,
    ) -> Result<()> {
        let pending_cleanup = self.finalization_failure_attempt.as_deref() != Some(attempt)
            && self
                .prepared()
                .is_some_and(|plan| plan["backend"] == "native")
            && result.as_ref().is_some_and(|result| {
                result.finalization_failed && result.native_cleanup.is_some()
            });
        self.record_controller_result_with_reporting(db, id, attempt, result, !pending_cleanup)?;
        if pending_cleanup {
            self.controller_observation = Some(ControllerObservation {
                attempt: attempt.to_owned(),
                requests: 0,
                in_flight: true,
            });
        }
        Ok(())
    }

    fn refund_provisional_recovery(&mut self, attempt: &str) {
        let already_restored = self.pending_paid_admission.as_ref().is_some_and(|paid| {
            paid.attempt == attempt && paid.controller && paid.capacity_refused
        });
        if self.has_controller_recovery_reservation() && !already_restored {
            // A transport failure may have reserved another recovery before
            // the no-start receipt arrived. Undo only that provisional charge.
            self.controller_recoveries = Some(self.controller_recoveries().saturating_sub(1));
            self.controller_recovery_reservation = None;
        }
    }

    /// Commit the controller's typed finalization evidence with its status.
    pub fn record_controller_result(
        &mut self,
        db: &Db<'_>,
        id: &str,
        attempt: &str,
        result: Option<crate::runner::ControllerResult>,
    ) -> Result<()> {
        self.record_controller_result_with_reporting(db, id, attempt, result, true)
    }

    fn record_controller_result_with_reporting(
        &mut self,
        db: &Db<'_>,
        id: &str,
        attempt: &str,
        result: Option<crate::runner::ControllerResult>,
        report_failure: bool,
    ) -> Result<()> {
        use crate::runner::TerminalReason;

        if self.runner_id() != Some(attempt) {
            return Err(crate::error::Error::conflict(
                "Execution attempt changed during observation.",
            ));
        }
        if let Some(reason) = result.as_ref().and_then(|result| result.terminal_reason)
            && self.prepared().is_some_and(|plan| {
                matches!(
                    (plan["backend"].as_str(), reason),
                    (Some("native"), TerminalReason::NativeWorkspaceBusy)
                        | (Some("firecracker"), TerminalReason::VmDiskRefused)
                )
            })
        {
            if self.startup_capacity_refusal().is_none() {
                self.refund_provisional_recovery(attempt);
                self.terminal_code = Some(Some(crate::runner::CONTROLLER_INTERRUPTED));
                super::output::record_capacity_refusal(
                    self,
                    db,
                    id,
                    reason == TerminalReason::VmDiskRefused,
                )?;
                self.output_interrupted = None;
                self.controller_failure = Some(ControllerFailure {
                    attempt: attempt.to_owned(),
                    reason,
                    consumed: false,
                });
            }
            return Ok(());
        }
        self.terminal_code = Some(result.as_ref().map(|result| result.code));
        if result
            .as_ref()
            .is_some_and(|result| result.physical_finalized && !result.finalization_failed)
            && let Some(progress) = &mut self.progress
            && progress.runner_id.as_deref() == Some(attempt)
        {
            progress.confirm_finalized(now());
        }
        let native_cleanup = self
            .prepared()
            .is_some_and(|prepared| prepared["backend"] == "native")
            .then(|| {
                result
                    .as_ref()
                    .and_then(|result| result.native_cleanup.as_ref())
            })
            .flatten();
        let retired = self
            .cleanup_observation()
            .is_some_and(|observation| !observation.in_flight);
        if let Some(message) = native_cleanup
            && self.finalization_failure_attempt.as_deref() == Some(attempt)
            && !retired
        {
            self.last_error = Some(Some(format!("Native cleanup: {message}")));
        }
        // Native cleanup evidence still stops automatic replay after the
        // disk retires. Retirement cannot recover the workload's exit status.
        if (native_cleanup.is_some()
            || result
                .as_ref()
                .is_some_and(|result| result.finalization_failed))
            && self.finalization_failure_attempt.as_deref() != Some(attempt)
        {
            self.finalization_failure_attempt = Some(attempt.to_owned());
            if let Some(message) = native_cleanup {
                self.last_error = Some(Some(format!("Native cleanup: {message}")));
            }
            if report_failure {
                let message = self.finalization_error().unwrap();
                db.event(id, &cairn_contracts::EventKind::Error, message, None)?;
            }
        }
        if let Some(result) = result
            && result.code != 0
            && result.native_cleanup.is_none()
            && let Some(reason) = result.terminal_reason
            && (matches!(reason, crate::runner::TerminalReason::UnstoppedProcess(_))
                || (result.code == crate::runner::CONTROLLER_FAILED
                    && !result.finalization_failed
                    && result.physical_finalized
                    && self
                        .prepared()
                        .is_some_and(|prepared| prepared["backend"] == "native")))
        {
            if self.native_cleanup_failure()
                && result.physical_finalized
                && matches!(reason, crate::runner::TerminalReason::UnstoppedProcess(_))
            {
                // A later DELETE can confirm retirement after /wait reported
                // pending cleanup. Preserve the attempt's no-replay marker.
                self.last_error = Some(Some(format!(
                    "Native cleanup: Native disk cleanup completed. {}",
                    reason.message()
                )));
            }
            self.record_terminal_reason(db, id, attempt, reason)?;
        }
        Ok(())
    }

    /// The caller has verified the attempt. A pending disk close can carry
    /// a process failure before its physical retirement is known.
    pub(crate) fn record_terminal_reason(
        &mut self,
        db: &Db<'_>,
        id: &str,
        attempt: &str,
        reason: crate::runner::TerminalReason,
    ) -> Result<()> {
        if !self
            .controller_failure
            .as_ref()
            .is_some_and(|failure| failure.attempt == attempt && failure.reason == reason)
        {
            let message = reason.message();
            let payload = serde_json::json!({
                "attemptId": attempt,
                "error": { "code": reason, "message": message },
            });
            db.event(
                id,
                &cairn_contracts::EventKind::RunnerFailed,
                &message,
                Some(&payload),
            )?;
            self.controller_failure = Some(ControllerFailure {
                attempt: attempt.to_owned(),
                reason,
                consumed: false,
            });
            // A confirmed process failure supersedes a generic relay error.
            // Keep the provider's own failure authoritative.
            if !self.provider_failed()
                && self.finalization_failure_attempt.as_deref() != Some(attempt)
                && (self.last_error().is_empty()
                    || matches!(reason, crate::runner::TerminalReason::UnstoppedProcess(_)))
            {
                self.last_error = Some(Some(message));
            }
        }
        Ok(())
    }

    pub fn prepared(&self) -> Option<&Value> {
        self.prepared.as_ref()?.as_ref().filter(|p| p.is_object())
    }

    pub(crate) fn native_execution(&self, run: &Value) -> bool {
        self.prepared()
            .and_then(|plan| plan["backend"].as_str())
            .map_or_else(
                || crate::native::policy::native(&run["snapshot"]["agent"]),
                |backend| backend == "native",
            )
    }

    pub(crate) fn prepared_before_placement(&self) -> bool {
        self.prepared()
            .is_some_and(|plan| plan[PREPARED_BEFORE_PLACEMENT] == true)
    }

    pub(crate) fn before_first_attempt(
        &self,
        db: &Db<'_>,
        run: &crate::runs::RunRecord,
    ) -> Result<bool> {
        if self.runner_id().is_some()
            || self.node_id.as_ref().and_then(Option::as_ref).is_some()
            || self.process().is_some()
            || self.launched()
            || run.placement.node_id.is_some()
            || run.state.session_id.is_some()
        {
            return Ok(false);
        }
        let environment_since = run.boundary["environmentExpiredAt"].as_i64().unwrap_or(0);
        Ok(!db.run_attempts(&run.state.chat_id)?.iter().any(|attempt| {
            crate::nodes::is_active_attempt(attempt)
                || attempt.disk_materialized && attempt.created_at >= environment_since
        }))
    }

    pub fn isolated(&self) -> bool {
        self.prepared().is_some_and(|p| p["isolated"] == true)
    }

    pub fn managed(&self) -> bool {
        self.prepared()
            .is_some_and(|p| matches!(p["backend"].as_str(), Some("firecracker" | "native")))
    }

    pub fn runner_id(&self) -> Option<&str> {
        self.runner_id.as_ref()?.as_deref()
    }

    pub fn process(&self) -> Option<&ProcessIdentity> {
        self.process.as_ref()?.as_ref()
    }

    pub(super) fn confirmed_retained_completion(
        &self,
        attempt: &str,
        message: Option<&str>,
    ) -> Option<&RetainedCompletion> {
        self.retained_completion.as_ref().filter(|receipt| {
            message == Some(receipt.message_id.as_str())
                && self.runner_id() == Some(attempt)
                && self.completed()
                && self.process().is_none()
                && !self.provider_failed()
                && self.finalization_failure_attempt.as_deref() != Some(attempt)
        })
    }

    pub fn last_error(&self) -> &str {
        self.last_error
            .as_ref()
            .and_then(Option::as_deref)
            .unwrap_or("")
    }

    pub fn last_message(&self) -> &str {
        self.last_message.as_deref().unwrap_or("")
    }

    pub fn controller_recoveries(&self) -> u64 {
        self.controller_recoveries.unwrap_or(0)
    }

    /// Transfer a paid authorization to a candidate attempt, without allowing
    /// it to be reused until an explicit capacity rejection proves no start.
    pub fn bind_paid_admission(&mut self, runner: &str, state: &cairn_contracts::ExecutionState) {
        if self.runner_id() != Some(runner) {
            if self.native_preparation_refused_at.take().is_some() {
                self.capacity_retry_at = None;
                self.start_rejected = None;
            }
            self.acknowledged_finalization_failure_attempt = None;
            let controller =
                self.controller_recoveries() > 0 && self.has_controller_recovery_reservation();
            let provider_paid = self.turn_pending != Some(true)
                && self.has_provider_retry_reservation()
                && state.retry.as_ref().is_some_and(|retry| {
                    (retry.next_attempt_at.is_some()
                        || state.status == cairn_contracts::RunStatus::Running)
                        && self.retry_cause.as_ref().and_then(Option::as_ref) == Some(&retry.cause)
                });
            let provider_cause = if provider_paid {
                state.retry.as_ref().map(|retry| retry.cause.clone())
            } else {
                None
            };
            self.pending_paid_admission =
                (controller || provider_cause.is_some()).then(|| PaidAdmission {
                    attempt: runner.to_owned(),
                    controller,
                    capacity_refused: false,
                    provider_cause,
                });
        }
        if self
            .held_environment
            .as_ref()
            .is_some_and(|held| held.attempt != runner)
        {
            // A retained environment only authorizes completions for its own attempt.
            self.held_environment = None;
        }
        self.runner_id = Some(Some(runner.to_owned()));
        self.retained_completion = None;
        self.retired_environment_deadline = None;
        self.closing_held_generation = None;
        self.provider_failure_attempt = None;
        self.codex_quota = None;
        self.native_initial_turn = None;
        self.native_codex_turn = None;
        self.provider_retry_not_before = None;
        self.reset_finalization_observation();
        self.controller_recovery_reservation = None;
        self.provider_retry_reservation = None;
    }

    pub fn has_provider_retry_reservation(&self) -> bool {
        self.runner_id()
            .is_some_and(|id| self.provider_retry_reservation.as_deref() == Some(id))
    }

    pub fn has_controller_recovery_reservation(&self) -> bool {
        self.runner_id()
            .is_some_and(|id| self.controller_recovery_reservation.as_deref() == Some(id))
    }

    pub fn settled(&self) -> Option<&Settled> {
        self.settled.as_ref()?.as_ref()
    }

    /// Time spent waiting for a replacement account consumes the same run budget.
    pub(super) fn account_wait_deadline(&self) -> Option<i64> {
        self.recovery_deadline_ms
            .filter(|_| self.codex_quota == Some(true))
    }

    /// Whether the checkpoint proves that no active time remains. An absent budget
    /// was never recorded, so recovery must not settle the run as out of time, even
    /// though `deadline` grants it none until a turn records one.
    pub(super) fn budget_spent(&self) -> bool {
        matches!(self.remaining_ms, Some(Some(i64::MIN..=0)))
    }

    /// Absolute deadline for a checkpoint resumed now.
    fn deadline(&self) -> Option<i64> {
        if let Some(deadline) = self.account_wait_deadline() {
            return Some(deadline);
        }
        if let Some(held) = &self.held_environment {
            return Some(held.expires_at);
        }
        match self.remaining_ms {
            Some(None) => None,
            Some(Some(remaining)) => Some(now() + remaining),
            None => Some(now()),
        }
    }
}

/// A canonical agent message update has no terminal, retry or run effects.
pub(super) struct TextSnapshot {
    pub kind: cairn_contracts::EventKind,
    pub payload: Value,
    pub progress_complete: bool,
    pub last_message: Option<String>,
}

/// Effects of one redacted engine frame. A streamed message changes only its
/// last-message field; it never clones the prepared workspace per token.
pub struct EventChanges {
    pub run: Option<crate::runs::RunChanges>,
    pub failure: Option<(String, Option<crate::run_retry::Cause>, bool)>,
    pub quota_failure: bool,
    pub antigravity_quota_refusal: bool,
    /// An eligible Antigravity failure, with its optional provider delay.
    pub antigravity_retry: Option<Option<i64>>,
    pub antigravity_requires_fresh_input: bool,
    pub antigravity_paid_outcome: bool,
    pub antigravity_probe_failed: bool,
    pub completed: bool,
    pub finalizing: bool,
    pub progress_complete: bool,
    pub last_message: Option<String>,
}

/// Live checkpoint of the run this worker is executing.
pub struct Checkpoint {
    store: Store,
    pub id: String,
    state: Mutex<RunCheckpoint>,
    deadline_base: Option<i64>,
    /// Set while the saved budget can already belong to the next message.
    budget_released: AtomicBool,
    /// The current turn took an idle environment. Nothing else runs there, so
    /// this turn alone decides what its failure means.
    took_idle: AtomicBool,
    administrative_pause_ms: AtomicU64,
    pause_observation: SyncMutex<(String, u64)>,
    // Ephemeral evidence from validated final comparisons. Never persist
    // checkout fingerprints or re-use them after worker recovery.
    branches: SyncMutex<Vec<crate::chats::github::Branch>>,
}

impl Checkpoint {
    pub fn new(store: Store, id: String, state: RunCheckpoint) -> Self {
        let previous = state
            .administrative_pause_observation
            .clone()
            .unwrap_or_default();
        Self {
            branches: SyncMutex::default(),
            deadline_base: state.deadline(),
            budget_released: AtomicBool::new(false),
            took_idle: AtomicBool::new(false),
            administrative_pause_ms: AtomicU64::new(0),
            pause_observation: SyncMutex::new((previous.attempt, previous.total_ms)),
            state: Mutex::new(state),
            store,
            id,
        }
    }

    pub(super) fn note_branch(&self, branch: crate::chats::github::Branch) {
        let mut branches = self.branches.lock().unwrap();
        if branches.len() < 8 && !branches.iter().any(|b| b.project == branch.project) {
            branches.push(branch);
        }
    }

    pub(super) fn take_branches(&self) -> Vec<crate::chats::github::Branch> {
        std::mem::take(&mut *self.branches.lock().unwrap())
    }

    pub fn expired(&self) -> bool {
        self.deadline().is_some_and(|deadline| now() >= deadline)
    }

    pub fn deadline(&self) -> Option<i64> {
        self.deadline_base.map(|deadline| {
            deadline.saturating_add(
                self.administrative_pause_ms
                    .load(Ordering::SeqCst)
                    .min(i64::MAX as u64) as i64,
            )
        })
    }

    /// While its environment is idle, this worker leaves the saved budget to the
    /// message that comes next. Its own writes must not replace that budget.
    pub(super) fn release_budget(&self, released: bool) {
        self.budget_released.store(released, Ordering::SeqCst);
    }

    pub(super) fn set_took_idle(&self, took: bool) {
        self.took_idle.store(took, Ordering::SeqCst);
    }

    pub(super) fn took_idle(&self) -> bool {
        self.took_idle.load(Ordering::SeqCst)
    }

    // A deadline including pause credit and its cumulative counter must be
    // captured together. account_pause holds this same lock while changing both.
    fn budget_snapshot(&self) -> (Nullable<i64>, AdministrativePauseObservation) {
        let previous = self.pause_observation.lock().unwrap();
        let observation = AdministrativePauseObservation {
            attempt: previous.0.clone(),
            total_ms: previous.1,
        };
        let owned = !self.budget_released.load(Ordering::SeqCst);
        (owned.then(|| self.deadline()), observation)
    }

    pub fn account_pause(&self, attempt: &str, total_ms: u64) {
        let mut previous = self.pause_observation.lock().unwrap();
        if previous.0 != attempt {
            *previous = (attempt.into(), 0);
        }
        if total_ms > previous.1 {
            self.administrative_pause_ms
                .fetch_add(total_ms - previous.1, Ordering::SeqCst);
            previous.1 = total_ms;
        }
    }

    pub async fn refresh_pause(&self, service: &crate::service::Service) -> Result<()> {
        let state = self.snapshot().await;
        if state.managed()
            && let Some(attempt) = state.runner_id()
        {
            let total =
                crate::nodes::exclusive::administrative_pause_ms(service, &self.id, attempt)
                    .await?;
            self.account_pause(attempt, total);
        }
        Ok(())
    }

    /// Serialize controller fencing with every live checkpoint writer. Recovery
    /// may add authenticated evidence directly to the store, including on a
    /// partially failed fence; reload it before permitting another write.
    pub async fn fence(&self, service: &crate::service::Service, run: &Value) -> Result<()> {
        let mut state = self.state.lock().await;
        // A continuation can be queued while the live owner closes an idle
        // environment. Fence from that newest durable row, never overwrite it
        // with the completed provider turn kept in memory.
        if let Some(current) = RunCheckpoint::load(&self.store, &self.id).await? {
            if !crate::recovery::same_execution(Some(&current), Some(&state)) {
                return Err(crate::error::Error::conflict(
                    "Execution changed before fencing.",
                ));
            }
            *state = current;
        }
        let result = crate::recovery::fence_attempt(service, run, Some(&state)).await;
        let saved = RunCheckpoint::load(&self.store, &self.id)
            .await?
            .ok_or_else(|| {
                crate::error::Error::conflict("Execution checkpoint disappeared during fencing.")
            })?;
        if saved.runner_id() != state.runner_id()
            || saved.node_id != state.node_id
            || (saved.process() != state.process() && saved.process().is_some())
        {
            return Err(crate::error::Error::conflict(
                "Execution attempt changed during fencing.",
            ));
        }
        *state = saved;
        result.map(|_| ())
    }

    pub fn try_snapshot(&self) -> Option<RunCheckpoint> {
        self.state.try_lock().ok().map(|state| state.clone())
    }

    pub async fn snapshot(&self) -> RunCheckpoint {
        self.state.lock().await.clone()
    }

    pub async fn read<T>(&self, read: impl FnOnce(&RunCheckpoint) -> T) -> T {
        read(&*self.state.lock().await)
    }

    /// Applies a checkpoint change only after its durable write succeeds.
    pub async fn update(&self, change: impl FnOnce(&mut RunCheckpoint)) -> Result<()> {
        self.update_and_publish(change, |_| Ok(())).await
    }

    /// Publishes a launcher checkpoint and its corresponding run changes/events
    /// together. Neither live readers nor this worker see a partial transition.
    pub async fn update_and_publish(
        &self,
        change: impl FnOnce(&mut RunCheckpoint),
        publish: impl FnOnce(&mut Db<'_>) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        self.update_and_publish_if(
            move |saved| {
                change(saved);
                true
            },
            publish,
        )
        .await
    }

    /// Commits an event only when its checkpoint transition is new.
    pub async fn update_and_publish_if(
        &self,
        change: impl FnOnce(&mut RunCheckpoint) -> bool,
        publish: impl FnOnce(&mut Db<'_>) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let mut state = self.state.lock().await;
        let mut saved = state.clone();
        if !change(&mut saved) {
            return Ok(());
        }
        let (deadline, observation) = self.budget_snapshot();
        saved.administrative_pause_observation = Some(observation);
        let id = self.id.clone();
        let saved = self
            .store
            .transaction(move |db| {
                spend_budget(&mut saved, deadline);
                saved.store_in(db, &id)?;
                publish(db)?;
                Ok(saved)
            })
            .await?;
        *state = saved;
        Ok(())
    }

    /// Decide a run transition and its checkpoint under the same store transaction.
    pub async fn decide<T: Send + 'static>(
        &self,
        decision: impl FnOnce(&mut RunCheckpoint, &mut Db<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let mut state = self.state.lock().await;
        let expected = state.clone();
        let id = self.id.clone();
        let (deadline, observation) = self.budget_snapshot();
        let (saved, value) = self
            .store
            .transaction(move |db| {
                let current = RunCheckpoint::load_in(db, &id)?;
                if current.is_none()
                    && (expected.runner_id().is_some() || expected.process().is_some())
                {
                    return Err(crate::error::Error::conflict(
                        "Execution checkpoint disappeared during settlement.",
                    ));
                }
                if current.is_some()
                    && !crate::recovery::same_execution(current.as_ref(), Some(&expected))
                {
                    return Err(crate::error::Error::conflict(
                        "Execution attempt changed during settlement.",
                    ));
                }

                let mut saved = current.unwrap_or(expected);
                spend_budget(&mut saved, deadline);
                saved.administrative_pause_observation = Some(observation);
                let value = decision(&mut saved, db)?;
                saved.store_in(db, &id)?;
                Ok((saved, value))
            })
            .await?;
        *state = saved;
        Ok(value)
    }

    /// Keep the same progress publication points as individual writes, including
    /// unchanged replays. Only the last published value is visible at commit.
    pub(super) async fn record_text_snapshots(
        &self,
        mut snapshots: Vec<TextSnapshot>,
    ) -> Result<()> {
        let mut state = self.state.lock().await;
        let mut progress = state.progress.clone();
        let mut published = None;
        let mut last_message = None;
        for snapshot in &mut snapshots {
            if let Some(next) = &mut progress
                && next.observe_frame(&snapshot.payload, false, snapshot.progress_complete)
            {
                published = Some(next.clone());
            }
            if snapshot.last_message.is_some() {
                last_message = snapshot.last_message.take();
            }
        }

        let id = self.id.clone();
        let expected = state.progress.clone();
        self.store
            .transaction(move |db| {
                if let Some(expected) = expected
                    && !expected.bound_in(db, &id)?
                {
                    return Err(crate::error::Error::conflict(
                        "Execution changed while recording progress.",
                    ));
                }
                if let Some(progress) = published {
                    progress.store_in(db, &id)?;
                }
                for snapshot in snapshots {
                    let text = crate::validation::text(&snapshot.payload["item"], "text");
                    db.event(&id, &snapshot.kind, text, Some(&snapshot.payload))?;
                }
                Ok(())
            })
            .await?;

        state.progress = progress;
        if let Some(message) = last_message {
            state.last_message = Some(message);
        }
        Ok(())
    }

    /// Publishes engine state, its checkpoint and the event in one commit. A
    /// streamed text snapshot only changes memory; it does not rewrite the
    /// checkpoint per token. Memory advances only after successful publication.
    pub async fn record_event(
        &self,
        kind: cairn_contracts::EventKind,
        text: String,
        payload: Value,
        changes: EventChanges,
    ) -> Result<()> {
        let mut state = self.state.lock().await;
        let terminal_disk_failure = payload["runtimeDiskFailure"] == true;
        let disk_failure_in_budget = terminal_disk_failure.then(|| !self.expired());
        let failure = changes.failure.filter(|(_, _, provider)| {
            state.last_error().is_empty()
                || (*provider && (!state.provider_failed() || terminal_disk_failure))
        });
        let refusal_id = payload["error"]["refusalId"]
            .as_str()
            .filter(|id| crate::validation::uuid(id).is_ok())
            .map(str::to_owned);
        let antigravity_quota_refusal = changes.antigravity_quota_refusal
            && failure.as_ref().is_some_and(|(_, _, provider)| *provider)
            && (refusal_id.is_none() || refusal_id != state.antigravity_account_refusal);
        let mut progress = state.progress.clone();
        let publish_progress = progress.as_mut().is_some_and(|progress| {
            progress.observe_frame(&payload, changes.finalizing, changes.progress_complete)
        });
        let persist = changes.completed || failure.is_some();
        let paid_turn = state.antigravity_paid_turn.is_some()
            && state.antigravity_paid_turn == state.launched_turn;
        let paid_failure = paid_turn
            && changes.antigravity_paid_outcome
            && failure.as_ref().is_some_and(|(_, _, provider)| *provider);
        let paid_outcome = paid_turn && (changes.completed || paid_failure);
        let paid_failure_can_resume = paid_failure
            && !changes.antigravity_requires_fresh_input
            && state.antigravity_fresh_input_for != state.launched_turn;
        let mut last_message = changes.last_message;
        let mut saved = persist.then(|| state.clone());
        if let Some(saved) = &mut saved {
            saved.progress = progress.clone();
            if paid_outcome {
                saved.antigravity_paid_turn = None;
            }
            if let Some((message, cause, provider_failure)) = failure {
                if antigravity_quota_refusal {
                    saved.antigravity_account_refusal = refusal_id;
                }
                let codex_quota = changes.quota_failure
                    && provider_failure
                    && (saved.controller_turn_id.is_some() || saved.native_codex_turn.is_some());
                saved.codex_quota = codex_quota.then_some(true);
                if codex_quota && saved.controller_turn_id.is_none() {
                    saved.controller_turn_id = saved.native_codex_turn.take();
                }
                if terminal_disk_failure {
                    if saved.terminal_disk_failure_in_budget != Some(true) {
                        saved.terminal_disk_failure_in_budget = disk_failure_in_budget;
                    }
                    saved.provider_failure_attempt = None;
                } else if provider_failure && (cause.is_some() || codex_quota) {
                    saved.provider_failure_attempt = saved.runner_id().map(str::to_owned);
                }
                saved.last_error = Some(Some(message));
                saved.provider_retry_not_before = changes
                    .antigravity_retry
                    .flatten()
                    .filter(|delay| *delay > 0)
                    .and_then(|delay| now().checked_add(delay));
                saved.antigravity_retry_execution = changes.antigravity_retry.and_then(|_| {
                    saved
                        .progress
                        .as_ref()
                        .map(|progress| progress.execution_id.clone())
                });
                saved.retry_cause = Some(if codex_quota { None } else { cause });
                if changes.antigravity_requires_fresh_input {
                    saved.antigravity_fresh_input_for = saved.launched_turn.clone();
                    saved.antigravity_unobserved_stop_for = None;
                }
                saved.antigravity_probe_failed = changes.antigravity_probe_failed.then_some(true);
                if provider_failure {
                    saved.provider_failed = Some(true);
                    saved.completed = Some(false);
                    // The provider ending does not prove controller finalization;
                    // leave the attempt observable if the worker crashes here.
                    saved.terminal_code = None;
                }
            }
            if let Some(message) = last_message.take() {
                saved.last_message = Some(message);
            }
            if changes.completed {
                saved.completed = Some(true);
                saved.provider_failed = None;
            }
        }
        let deadline = if let Some(saved) = &mut saved {
            let (deadline, observation) = self.budget_snapshot();
            saved.administrative_pause_observation = Some(observation);
            deadline
        } else {
            None
        };
        let id = self.id.clone();
        let expected_progress = state.progress.clone();
        let published_progress = (publish_progress && saved.is_none())
            .then(|| progress.clone())
            .flatten();
        let saved = self
            .store
            .transaction(move |db| {
                if let Some(expected) = &expected_progress
                    && !expected.bound_in(db, &id)?
                {
                    return Err(crate::error::Error::conflict(
                        "Execution changed while recording progress.",
                    ));
                }
                if let Some(progress) = &published_progress {
                    progress.store_in(db, &id)?;
                }
                if let Some(saved) = &mut saved {
                    spend_budget(saved, deadline);
                }
                if let Some(mut changes) = changes.run
                    && !crate::environment_expiration::pending(db, &id)?
                {
                    if paid_turn && !paid_outcome && changes.resume_available == Some(true) {
                        changes.resume_available = Some(false);
                    } else if paid_failure_can_resume
                        && db
                            .run_state(&id)?
                            .is_some_and(|run| run.session_id.is_some())
                    {
                        changes.resume_available = Some(true);
                    }
                    // Late engine events still belong to the history, but cannot
                    // reattach a session to the environment already detached.
                    db.change_run(&id, changes)?;
                }
                if let Some(saved) = &mut saved {
                    if saved.codex_quota == Some(true)
                        && !changes.completed
                        && !db.record_lease_exhaustion(&id, crate::provider::Provider::Codex)?
                    {
                        saved.codex_quota = None;
                    }
                    saved.store_in(db, &id)?;
                }
                if antigravity_quota_refusal {
                    db.record_lease_exhaustion(&id, crate::provider::Provider::Antigravity)?;
                }
                db.event(&id, &kind, &text, Some(&payload))?;
                Ok(saved)
            })
            .await?;
        if let Some(saved) = saved {
            *state = saved;
        } else {
            state.progress = progress;
            if let Some(message) = last_message {
                state.last_message = Some(message);
            }
        }
        Ok(())
    }

    /// A monitor coverage gap is not a provider/control failure. Persist only
    /// the bounded progress row; leave execution and retry policy unchanged.
    pub(super) async fn mark_progress_incomplete(&self) -> Result<()> {
        let mut state = self.state.lock().await;
        let Some(current) = state.progress.as_ref().filter(|progress| progress.complete) else {
            return Ok(());
        };
        let mut progress = current.clone();
        progress.mark_incomplete();
        let id = self.id.clone();
        let saved = self
            .store
            .transaction(move |db| {
                if !progress.bound_in(db, &id)? {
                    return Err(crate::error::Error::conflict(
                        "Execution changed while recording a coverage gap.",
                    ));
                }
                progress.store_in(db, &id)?;
                Ok(progress)
            })
            .await?;
        state.progress = Some(saved);
        Ok(())
    }

    /// Adopt a scheduler-authored continuation without replacing its original
    /// environment deadline. The current generation must still own the row.
    pub async fn adopt_continuation(&self) -> Result<()> {
        let mut state = self.state.lock().await;
        let saved = RunCheckpoint::load(&self.store, &self.id)
            .await?
            .ok_or_else(|| crate::error::Error::conflict("Continuation checkpoint disappeared."))?;
        if saved.runner_id() != state.runner_id()
            || saved
                .held_environment
                .as_ref()
                .map(|held| (&held.attempt, &held.generation))
                != state
                    .held_environment
                    .as_ref()
                    .map(|held| (&held.attempt, &held.generation))
        {
            return Err(crate::error::Error::conflict(
                "Continuation changed its environment.",
            ));
        }
        *state = saved;
        Ok(())
    }

    pub async fn persist(&self) -> Result<()> {
        self.update(|_| {}).await
    }
}

/// `None` leaves a budget this worker no longer owns.
fn spend_budget(saved: &mut RunCheckpoint, deadline: Nullable<i64>) {
    if let Some(deadline) = deadline {
        saved.remaining_ms = Some(deadline.map(|deadline| deadline.saturating_sub(now()).max(0)));
    }
}

/// Serde adapter keeping an explicit `null` distinct from an absent field.
mod nullable {
    use super::Nullable;
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};
    use serde_json::Value;

    pub fn serialize<S: Serializer, T: Serialize>(
        value: &Nullable<T>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value
            .as_ref()
            .and_then(Option::as_ref)
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: DeserializeOwned>(
        deserializer: D,
    ) -> Result<Nullable<T>, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_null() {
            return Ok(Some(None));
        }
        T::deserialize(value)
            .map(|value| Some(Some(value)))
            .map_err(serde::de::Error::custom)
    }
}

// Temporary JSON adapters are owned by the unconverted node/chat domains. They
// cannot persist arbitrary checkpoint fields or create a second source of truth.
impl Db<'_> {
    pub fn checkpoint_boundary(&self, run_id: &str) -> Result<Option<Value>> {
        RunCheckpoint::load_in(self, run_id)?
            .map(|state| state.to_value())
            .transpose()
    }

    pub fn save_checkpoint_boundary(&self, run_id: &str, value: &Value) -> Result<()> {
        RunCheckpoint::from_value(value.clone())?.store_in(self, run_id)
    }

    pub fn delete_checkpoint(&self, run_id: &str) -> Result<()> {
        self.0.execute(
            "DELETE FROM conversation_checkpoints WHERE chat_id=?",
            [run_id],
        )?;
        Ok(())
    }
}

impl Store {
    pub async fn checkpoint_boundary(&self, run_id: &str) -> Result<Option<Value>> {
        let run_id = run_id.to_owned();
        self.read(move |db| db.checkpoint_boundary(&run_id)).await
    }

    pub async fn save_checkpoint_boundary(&self, run_id: &str, value: Value) -> Result<()> {
        RunCheckpoint::from_value(value)?.store(self, run_id).await
    }

    pub async fn delete_checkpoint(&self, run_id: &str) -> Result<()> {
        let run_id = run_id.to_owned();
        self.write(move |db| db.delete_checkpoint(&run_id)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_fixture::DbRunFixture;
    use serde_json::json;

    #[test]
    fn antigravity_no_start_requires_manager_evidence_for_the_current_input() {
        let mut checkpoint = RunCheckpoint::default();
        assert!(!checkpoint.antigravity_turn_never_started("input"));
        checkpoint.record_launch(Some("prior".into()));
        assert!(checkpoint.antigravity_turn_never_started("input"));
        assert!(!checkpoint.antigravity_turn_never_started("prior"));
        checkpoint.record_launch(Some("input".into()));
        assert!(!checkpoint.antigravity_turn_never_started("input"));

        checkpoint.launched = Some(false);
        checkpoint.launched_turn = checkpoint.launched_turn_before.take();
        assert!(checkpoint.antigravity_turn_never_started("input"));
    }

    #[test]
    fn round_trips_named_checkpoint_fields_and_preserves_null_versus_absent() {
        let stored = json!({
            "launched": true,
            "workspaceInitialized": true,
            "remainingMs": null,
            "process": null,
            "settled": null,
            "prepared": { "isolated": true, "backend": "firecracker" },
            "runnerId": "runner",
            "administrativePauseObservation": {"attempt":"attempt", "totalMs":123},
        });
        let checkpoint = RunCheckpoint::from_value(stored.clone()).unwrap();
        assert!(checkpoint.launched());
        assert_eq!(checkpoint.workspace_initialized, Some(true));
        assert_eq!(checkpoint.remaining_ms, Some(None));
        assert_eq!(checkpoint.deadline(), None);
        assert!(checkpoint.isolated() && checkpoint.managed());
        assert_eq!(checkpoint.runner_id(), Some("runner"));
        assert_eq!(checkpoint.to_value().unwrap(), stored);

        let empty = RunCheckpoint::from_value(json!({})).unwrap();
        assert_eq!(empty.to_value().unwrap(), json!({}));
        assert!(empty.deadline().is_some());
    }

    #[test]
    fn only_a_recorded_budget_can_be_spent() {
        // An absent budget grants no time to a new launch, yet it is not evidence
        // that the previous one ran out.
        for (stored, spent, reached) in [
            (json!({}), false, true),
            (json!({ "remainingMs": -1 }), true, true),
            (json!({ "remainingMs": 0 }), true, true),
            (json!({ "remainingMs": 60_000 }), false, false),
            (json!({ "remainingMs": null }), false, false),
        ] {
            let saved = RunCheckpoint::from_value(stored.clone()).unwrap();
            assert_eq!(saved.budget_spent(), spent, "{stored}");
            let deadline = saved.deadline();
            assert_eq!(deadline.is_some_and(|at| at <= now()), reached, "{stored}");
        }
    }

    #[test]
    fn mistyped_fields_are_rejected() {
        assert!(RunCheckpoint::from_value(json!({ "unknownDecision": true })).is_err());
        assert!(RunCheckpoint::from_value(json!({ "launched": "yes" })).is_err());
        assert!(RunCheckpoint::from_value(json!({ "remainingMs": 1.5 })).is_err());
    }

    #[test]
    fn held_environment_preserves_its_original_absolute_deadline() {
        let expiry = now() + 60_000;
        let mut saved = RunCheckpoint::fresh(None);
        saved.held_environment = Some(HeldEnvironment {
            attempt: "attempt".into(),
            generation: "generation".into(),
            expires_at: expiry,
        });
        assert_eq!(saved.deadline(), Some(expiry));
        saved.remaining_ms = Some(Some(900_000));
        assert_eq!(saved.deadline(), Some(expiry));
        let restored = RunCheckpoint::from_value(serde_json::to_value(&saved).unwrap()).unwrap();
        assert_eq!(restored.deadline(), Some(expiry));
    }

    async fn checkpoint_store(run: Value) -> (tempfile::TempDir, Store) {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(move |db| db.add_run_fixture(&run))
            .await
            .unwrap();
        (root, store)
    }

    #[tokio::test]
    async fn checkpoint_budget_includes_time_waiting_for_the_store() {
        let (_root, store) =
            checkpoint_store(json!({ "chatId": "deadline-fixture", "status": "running" })).await;
        let checkpoint = std::sync::Arc::new(Checkpoint::new(
            store.clone(),
            "deadline-fixture".into(),
            RunCheckpoint::fresh(Some(100)),
        ));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocking_store = store.clone();
        let blocker = tokio::spawn(async move {
            blocking_store
                .transaction(move |_| {
                    let _ = entered_tx.send(());
                    release_rx.recv().unwrap();
                    Ok(())
                })
                .await
                .unwrap();
        });
        entered_rx.await.unwrap();
        let writer = checkpoint.clone();
        let update = tokio::spawn(async move {
            writer
                .update(|saved| saved.terminal_code = Some(Some(0)))
                .await
                .unwrap();
        });
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        release_tx.send(()).unwrap();
        blocker.await.unwrap();
        update.await.unwrap();
        let saved = RunCheckpoint::load(&store, "deadline-fixture")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.terminal_code(), Some(0));
        assert_eq!(saved.remaining_ms, Some(Some(0)));
        assert!(checkpoint.expired());
        store
            .transaction(move |db| {
                assert!(!super::super::schedule::finish_recovery(
                    db,
                    "deadline-fixture",
                    Some(&saved)
                )?);
                let state = db.run_state("deadline-fixture")?.unwrap();
                assert_eq!(state.status, RunStatus::Failed);
                assert_eq!(state.error.as_deref(), Some("Run exceeded its time limit."));
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn pause_credit_is_monotonic_per_attempt_and_survives_checkpoint_recovery() {
        let (_root, store) =
            checkpoint_store(json!({ "chatId": "budget-fixture", "status": "running" })).await;
        let checkpoint = Checkpoint::new(
            store.clone(),
            "budget-fixture".into(),
            RunCheckpoint::fresh(Some(60_000)),
        );
        let original = checkpoint.deadline().unwrap();
        checkpoint.account_pause("attempt-a", 30_000);
        checkpoint.account_pause("attempt-a", 29_000);
        checkpoint.account_pause("attempt-a", 30_000);
        assert_eq!(checkpoint.deadline(), Some(original + 30_000));
        checkpoint.account_pause("attempt-b", 10_000);
        assert_eq!(checkpoint.deadline(), Some(original + 40_000));
        checkpoint.persist().await.unwrap();
        let saved = RunCheckpoint::load(&store, "budget-fixture")
            .await
            .unwrap()
            .unwrap();
        let recovered = Checkpoint::new(store, "budget-fixture".into(), saved);
        let before = recovered.deadline();
        recovered.account_pause("attempt-b", 10_000);
        assert_eq!(
            recovered.deadline(),
            before,
            "already persisted credit is not counted twice"
        );
        recovered.account_pause("attempt-b", 12_000);
        assert_eq!(
            recovered.deadline(),
            before.map(|deadline| deadline + 2_000)
        );
    }

    #[tokio::test]
    async fn paid_admission_is_bound_to_one_candidate_without_authorizing_an_uncertain_start() {
        let (_root, store) =
            checkpoint_store(json!({ "chatId": "paid-binding", "status": "running" })).await;
        let mut state = store.run_state("paid-binding").await.unwrap();
        let cause = crate::run_retry::Cause::classify(
            &json!({ "code": "server_overloaded", "message": "busy" }),
        )
        .unwrap();
        state.retry = Some(crate::run_retry::Retry::next(None, cause.clone(), now()).unwrap());
        state.retry.as_mut().unwrap().next_attempt_at = None;
        for provider in [false, true] {
            let mut saved = RunCheckpoint::from_value(json!({
                "prepared": { "backend": "native", "isolated": true }, "runnerId": "old",
                "controllerRecoveries": 3,
                "controllerRecoveryReservation": if provider { None } else { Some("old") },
                "providerRetryReservation": if provider { Some("old") } else { None },
            }))
            .unwrap();
            if provider {
                saved.retry_cause = Some(Some(cause.clone()));
            }
            saved.bind_paid_admission("candidate", &state);
            assert!(!saved.has_controller_recovery_reservation());
            assert!(!saved.has_provider_retry_reservation());
            let pending = saved.pending_paid_admission.as_ref().unwrap();
            assert_eq!(pending.attempt, "candidate");
            assert!(!pending.capacity_refused);
            assert_eq!(pending.controller, !provider);
            assert_eq!(pending.provider_cause.is_some(), provider);
            saved.bind_paid_admission("candidate", &state);
            assert!(saved.pending_paid_admission.is_some());
            saved.bind_paid_admission("replacement", &state);
            assert!(
                saved.pending_paid_admission.is_none(),
                "an uncertain candidate cannot fund another attempt"
            );
        }
        let mut stale = RunCheckpoint::from_value(json!({
            "runnerId": "replacement", "providerRetryReservation": "old", "controllerRecoveries": 3,
        }))
        .unwrap();
        stale.retry_cause = Some(Some(cause));
        stale.bind_paid_admission("candidate", &state);
        assert!(stale.pending_paid_admission.is_none());
    }

    #[tokio::test]
    async fn admitting_a_replacement_detaches_the_old_retained_environment() {
        let (_root, store) =
            checkpoint_store(json!({ "chatId": "replacement", "status": "running" })).await;
        let state = store.run_state("replacement").await.unwrap();
        let mut saved = RunCheckpoint::from_value(json!({
            "runnerId": "old",
            "heldEnvironment": {
                "attempt": "old",
                "generation": "old-generation",
                "expiresAt": now() + 60_000,
            },
        }))
        .unwrap();

        saved.bind_paid_admission("old", &state);
        assert!(saved.held_environment.is_some());

        saved.bind_paid_admission("replacement", &state);
        assert_eq!(saved.runner_id(), Some("replacement"));
        assert!(saved.held_environment.is_none());
    }

    #[tokio::test]
    async fn decision_persists_the_pause_counter_that_extended_its_budget() {
        let (_root, store) =
            checkpoint_store(json!({ "chatId": "pause-decision", "status": "running" })).await;
        let checkpoint = Checkpoint::new(
            store.clone(),
            "pause-decision".into(),
            RunCheckpoint::fresh(Some(60_000)),
        );
        checkpoint.account_pause("attempt-a", 30_000);
        checkpoint.decide(|_, _| Ok(())).await.unwrap();
        let saved = RunCheckpoint::load(&store, "pause-decision")
            .await
            .unwrap()
            .unwrap();
        let observation = saved.administrative_pause_observation.as_ref().unwrap();
        assert_eq!(
            (observation.attempt.as_str(), observation.total_ms),
            ("attempt-a", 30_000)
        );
        let recovered = Checkpoint::new(store, "pause-decision".into(), saved);
        let deadline = recovered.deadline().unwrap();
        recovered.account_pause("attempt-a", 30_000);
        recovered.account_pause("attempt-a", 29_000);
        assert_eq!(recovered.deadline(), Some(deadline));
        recovered.account_pause("attempt-a", 32_000);
        assert_eq!(recovered.deadline(), Some(deadline + 2_000));
    }

    #[tokio::test]
    async fn no_op_run_transition_keeps_checkpoint_evidence_events_and_node_ownership() {
        let (_root, store) = checkpoint_store(json!({
            "chatId": "ownership",
            "status": "queued",
            "recoveryPending": true,
            "nodeId": "node-a",
        }))
        .await;
        let saved = RunCheckpoint::from_value(json!({
            "prepared": { "backend": "native", "isolated": true },
            "runnerId": "attempt-a", "nodeId": "node-a", "remainingMs": null,
        }))
        .unwrap();
        saved.store(&store, "ownership").await.unwrap();
        let checkpoint = Checkpoint::new(store.clone(), "ownership".into(), saved);
        let changes = store.subscribe();
        checkpoint
            .decide(|saved, db| {
                db.change_run(
                    "ownership",
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        recovery_pending: Some(true),
                        placement: Some(Box::new(crate::nodes::run_placement::PlacementChanges {
                            node_id: Some(Some("node-a".into())),
                            ..Default::default()
                        })),
                        ..Default::default()
                    },
                )?;
                assert!(saved.reserve_observation("attempt-a"));
                Ok(())
            })
            .await
            .unwrap();
        assert!(changes.has_changed().unwrap());
        let reserved = RunCheckpoint::load(&store, "ownership")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            reserved.controller_observation.as_ref().unwrap().requests,
            1
        );
        assert!(reserved.controller_observation.as_ref().unwrap().in_flight);
        checkpoint
            .decide(|saved, db| {
                db.change_run(
                    "ownership",
                    crate::runs::RunChanges::status(RunStatus::Queued),
                )?;
                saved.release_observation("attempt-a");
                saved.record_controller_result(
                    db,
                    "ownership",
                    "attempt-a",
                    Some(crate::runner::ControllerResult {
                        code: 70,
                        finalization_failed: true,
                        physical_finalized: false,
                        native_cleanup: None,
                        terminal_reason: None,
                    }),
                )?;
                Ok(())
            })
            .await
            .unwrap();
        store
            .read(|db| {
                let saved = RunCheckpoint::load_in(db, "ownership")?.unwrap();
                assert_eq!(saved.terminal_code(), Some(70));
                assert_eq!(
                    saved.finalization_failure_attempt.as_deref(),
                    Some("attempt-a")
                );
                assert!(!saved.controller_observation.unwrap().in_flight);
                let events = db.events_fixture("ownership", 0, 100)?;
                assert_eq!(
                    events
                        .iter()
                        .filter(|event| event["text"]
                            .as_str()
                            .is_some_and(|text| text.contains("filesystem could not be flushed")))
                        .count(),
                    1
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn launcher_publication_rolls_back_checkpoint_state_and_event_together() {
        let (_root, store) = checkpoint_store(json!({ "chatId": "run", "status": "queued" })).await;
        let mut saved = RunCheckpoint::fresh(None);
        saved.capacity_retry_at = Some(123);
        saved.store(&store, "run").await.unwrap();
        let checkpoint = Checkpoint::new(store.clone(), "run".into(), saved);
        let mut changes = store.subscribe();
        for reject in [true, false] {
            store.write(move |db| {
                db.0.execute_batch(if reject {
                    "CREATE TRIGGER reject_launch_event BEFORE INSERT ON events BEGIN SELECT RAISE(ABORT,'event rejected'); END;"
                } else {
                    "DROP TRIGGER reject_launch_event;"
                })?;
                Ok(())
            }).await.unwrap();
            let result = checkpoint
                .update_and_publish(
                    |saved| saved.capacity_retry_at = None,
                    |db| {
                        db.change_run("run", crate::runs::RunChanges::status(RunStatus::Running))?;
                        db.event(
                            "run",
                            &cairn_contracts::EventKind::Status,
                            "Preparing workspace",
                            Some(&json!({ "attempt": true })),
                        )
                    },
                )
                .await;
            assert_eq!(result.is_err(), reject);
            assert_eq!(changes.has_changed().unwrap(), !reject);
            let expected_retry = reject.then_some(123);
            assert_eq!(
                checkpoint.read(|saved| saved.capacity_retry_at).await,
                expected_retry
            );
            assert_eq!(
                RunCheckpoint::load(&store, "run")
                    .await
                    .unwrap()
                    .unwrap()
                    .capacity_retry_at,
                expected_retry
            );
            assert_eq!(
                store.run_state("run").await.unwrap().status,
                if reject {
                    RunStatus::Queued
                } else {
                    RunStatus::Running
                }
            );
            assert_eq!(
                store
                    .read(|db| db.event_page("run", 0, 100))
                    .await
                    .unwrap()
                    .len(),
                usize::from(!reject)
            );
            changes.borrow_and_update();
        }
    }

    #[test]
    fn administrative_pause_never_creates_a_deadline_for_an_unlimited_run() {
        let root = tempfile::tempdir().unwrap();
        let checkpoint = Checkpoint::new(
            Store::open(root.path()).unwrap(),
            "unlimited-fixture".into(),
            RunCheckpoint::fresh(None),
        );
        checkpoint.account_pause("attempt", 30_000);
        assert_eq!(checkpoint.deadline(), None);
        assert!(!checkpoint.expired());
    }

    #[test]
    fn manual_antigravity_resume_can_prove_input_unsent_before_recovery_is_recorded() {
        let mut saved = RunCheckpoint {
            launched: Some(true),
            launched_turn: Some("previous".into()),
            antigravity_manual_resume: Some(AntigravityManualResume {
                message_id: "message".into(),
                attempt_id: None,
            }),
            ..Default::default()
        };
        let plan = |message| serde_json::json!({ "execution": { "messageId": message, "recovery": false } });

        let mut manual = plan("message");
        saved
            .authorize_antigravity_input(&mut manual, true)
            .unwrap();
        assert_eq!(manual["antigravityManualResume"], true);
        assert_eq!(manual["antigravityInputNeverStarted"], true);
        let error = saved
            .authorize_antigravity_input(&mut plan("message"), false)
            .unwrap_err();
        assert_eq!(
            error.code.as_deref(),
            Some(crate::antigravity::SESSION_UNAVAILABLE_CODE)
        );

        let mut acp = plan("message");
        acp["provider"] = "acp".into();
        let error = saved
            .authorize_antigravity_input(&mut acp, false)
            .unwrap_err();
        assert_eq!(error.code.as_deref(), Some("acp_session_unconfirmed"));
        assert!(!error.message.contains("Antigravity"));

        let mut other = plan("other");
        saved.authorize_antigravity_input(&mut other, true).unwrap();
        assert!(other["antigravityManualResume"].is_null());
        assert!(other["antigravityInputNeverStarted"].is_null());

        saved.launched_turn = Some("message".into());
        let mut started = plan("message");
        saved
            .authorize_antigravity_input(&mut started, true)
            .unwrap();
        assert_eq!(started["antigravityManualResume"], true);
        assert!(started["antigravityInputNeverStarted"].is_null());
    }

    #[test]
    fn planned_native_pause_requires_the_current_safe_antigravity_disposition() {
        let run = serde_json::json!({
            "sessionId": "session",
            "chatExecution": { "messageId": "message" },
        });
        let receipt = crate::background_jobs::controller::TurnReceipt {
            attempt_id: "runner".into(),
            generation: "generation".into(),
            turn_id: "turn".into(),
            code: crate::background_jobs::environment::NATIVE_TURN_PAUSED,
            log_start: 10,
            log_end: 20,
        };
        let saved = RunCheckpoint {
            progress: Some(super::super::progress::Progress::launched(
                "execution".into(),
                Some("runner".into()),
                None,
                Some("message".into()),
                0,
            )),
            runner_id: Some(Some("runner".into())),
            launched_turn: Some("message".into()),
            native_resume: Some(NativeResume::Dispatched {
                deadline: Some(now() + 60_000),
            }),
            native_recovery_turn: Some("turn".into()),
            antigravity_controller_turn: Some("turn".into()),
            antigravity_stop_observed_for: Some("execution".into()),
            ..Default::default()
        };
        let mut confirmed = saved.clone();
        confirmed.record_native_pause(&run, "execution", saved.native_resume, receipt.clone());
        assert!(confirmed.native_turn_paused());
        assert!(confirmed.bind_manual_antigravity_resume("message", "replacement"));
        assert!(!confirmed.bind_manual_antigravity_resume("message", "another"));

        let mut replacement = confirmed.clone();
        let other = serde_json::json!({ "chatExecution": { "messageId": "other" } });
        assert!(replacement.preparing_paused_native_input(&run));
        assert!(!replacement.preparing_paused_native_input(&other));
        let preparation = replacement.native_resume;
        replacement.record_launch(Some("message".into()));
        replacement.native_resume = saved.native_resume;
        assert!(replacement.resumes_paused_native_input(&run));
        assert!(!replacement.preparing_paused_native_input(&run));
        replacement.native_resume_refused(preparation);
        assert!(replacement.preparing_paused_native_input(&run));
        replacement.record_launch(Some("other".into()));
        assert!(!replacement.resumes_paused_native_input(&run));

        let mut repeated = saved.clone();
        repeated.start_rejected = Some(true);
        repeated.record_native_pause(&run, "execution", saved.native_resume, receipt.clone());
        assert!(!repeated.native_turn_paused());
        assert!(repeated.native_replay_refused());

        for reason in [
            "missing",
            "stale",
            "unconfirmed",
            "cancelled",
            "wait",
            "failed",
            "signal",
        ] {
            let mut interrupted = saved.clone();
            let mut current = run.clone();
            let mut proof = receipt.clone();
            match reason {
                "missing" => interrupted.antigravity_stop_observed_for = None,
                "stale" => interrupted.antigravity_stop_observed_for = Some("old".into()),
                "unconfirmed" => interrupted.antigravity_fresh_input_for = Some("message".into()),
                "cancelled" => current["cancelRequestedAt"] = now().into(),
                "wait" => current["waitInputId"] = "message".into(),
                "failed" => interrupted.provider_failed = Some(true),
                "signal" => proof.code = 143,
                _ => unreachable!(),
            }
            interrupted.record_native_pause(&current, "execution", saved.native_resume, proof);
            assert!(!interrupted.native_turn_paused(), "{reason}");
            assert!(interrupted.native_replay_refused(), "{reason}");
            assert!(
                !interrupted.manual_antigravity_resume_pending("message"),
                "{reason}"
            );
        }
    }

    #[test]
    fn manual_antigravity_resume_requires_a_matching_no_start_proof_to_rearm() {
        let progress = |attempt: &str| {
            super::super::progress::Progress::launched(
                attempt.into(),
                Some("runner".into()),
                None,
                Some("message".into()),
                0,
            )
        };
        let mut saved = RunCheckpoint {
            antigravity_manual_resume: Some(AntigravityManualResume {
                message_id: "message".into(),
                attempt_id: None,
            }),
            runner_id: Some(Some("runner".into())),
            ..Default::default()
        };
        assert!(saved.manual_antigravity_resume_pending("message"));
        assert!(!saved.bind_manual_antigravity_resume("another-message", "attempt"));
        assert!(saved.bind_manual_antigravity_resume("message", "attempt"));
        assert!(!saved.bind_manual_antigravity_resume("message", "another-attempt"));

        saved.progress = Some(progress("attempt"));
        saved.restore_rejected_manual_antigravity_resume();
        assert!(!saved.manual_antigravity_resume_pending("message"));

        saved.start_rejected = Some(true);
        saved.progress = Some(progress("another-attempt"));
        saved.restore_rejected_manual_antigravity_resume();
        assert!(!saved.manual_antigravity_resume_pending("message"));

        saved.progress = Some(progress("attempt"));
        saved.restore_rejected_manual_antigravity_resume();
        assert!(saved.manual_antigravity_resume_pending("message"));
    }
}
