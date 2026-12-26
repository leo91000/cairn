//! Native implementation of the existing authenticated node controller protocol.
mod cleanup;
mod exclusive;
#[cfg(test)]
mod exclusive_tests;
mod health;
#[cfg(test)]
mod terminal_tests;

use super::{atomic_write, bootstrap, directory, disk, mode, systemd, workspace};
use crate::runner::exclusive::{Ledger, Reservations};
use crate::{
    background_jobs::protocol::Event as EnvironmentEvent,
    error::{Error, Result},
    microvm::{budget::Budget, plan::Plan, protocol::Event, wire},
    skills::private_dir,
    storage,
    validation::{text, uuid},
};
use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    response::{IntoResponse, Response},
    routing::any,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use bootstrap::Phase;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    os::unix::fs::{FileTypeExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::{Mutex, Notify, watch},
};
use tokio_util::sync::CancellationToken;

mod capacity;

pub(super) use capacity::background_headroom;

mod cleanup_attempts;
mod relay;
mod routes;

use cleanup_attempts::*;
use relay::*;
use routes::*;

#[derive(Clone, Copy, Eq, PartialEq)]
enum LogPurpose {
    Execution,
    Diagnostic,
    CapacityNotice,
}

// Readers and pending writes own the signals. Keep subscription and writes
// independent of the active-attempt lock, which spans registration I/O.
#[derive(Default)]
struct LogChanges(std::sync::Mutex<HashMap<String, Weak<LogSignal>>>);

impl LogChanges {
    fn subscribe(&self, id: &str) -> Arc<LogSignal> {
        let mut signals = self.0.lock().unwrap();
        if let Some(signal) = signals.get(id).and_then(Weak::upgrade) {
            return signal;
        }

        signals.retain(|_, signal| signal.strong_count() > 0);
        let signal = Arc::new(LogSignal::default());
        signals.insert(id.into(), Arc::downgrade(&signal));
        signal
    }

    fn begin_write(&self, id: &str) -> Option<PendingWrite> {
        let signal = self.subscribe(id);
        {
            // A reserved producer may still append while draining. Once the
            // last reservation leaves, a late execution cannot reopen the log.
            let mut activity = signal.activity.lock().unwrap();
            if activity.deadline.is_some() && (activity.pending == 0 || activity.expired()) {
                return None;
            }
            activity.pending += 1;
        }
        Some(PendingWrite {
            signal,
            admitted: false,
        })
    }

    fn retire(&self, id: &str) {
        let signal = self.0.lock().unwrap().get(id).and_then(Weak::upgrade);
        if let Some(signal) = signal {
            signal.activity.lock().unwrap().deadline =
                Some(tokio::time::Instant::now() + LOG_RETIREMENT_LIMIT);
            signal.retired.cancel();
            signal.changed.notify_waiters();
        }
    }
}

#[derive(Default)]
struct LogSignal {
    changed: Arc<Notify>,
    activity: std::sync::Mutex<LogActivity>,
    retired: CancellationToken,
}

// A producer's own drain timer may be stranded on a blocked execution
// runtime. Enforce an outer bound on the controller, covering shutdown too.
const LOG_RETIREMENT_LIMIT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct LogActivity {
    pending: usize,
    admitted: usize,
    deadline: Option<tokio::time::Instant>,
}

impl LogActivity {
    fn expired(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| tokio::time::Instant::now() >= deadline)
    }

    fn after_retirement(&self) -> crate::runner::logs::Status {
        use crate::runner::logs::Status;

        if self.pending == 0 {
            Status::Finished
        } else if !self.expired() {
            Status::Active
        } else if self.admitted > 0 {
            // The file can still grow. Let the client retry from its cursor.
            Status::Interrupted
        } else {
            Status::Finished
        }
    }
}

// Cancelling the caller detaches an admitted write. Keep the cursor open
// through retirement until that task flushes or fails, even on reconnect.
struct PendingWrite {
    signal: Arc<LogSignal>,
    admitted: bool,
}

impl PendingWrite {
    fn admit(mut self) -> Result<Self> {
        {
            let mut activity = self.signal.activity.lock().unwrap();
            if activity.expired() {
                return Err(Error::conflict("Native log has retired."));
            }
            activity.admitted += 1;
        }
        self.admitted = true;
        Ok(self)
    }

    // An early supervisor error can detach a reader between records. Give
    // it the normal drain interval after retirement, even for inherited FDs.
    async fn drain<T>(self, reader: impl Future<Output = T>, bound: Duration) -> Option<T> {
        let deadline = async {
            self.signal.retired.cancelled().await;
            tokio::time::sleep(bound).await;
        };
        tokio::select! {
            result = reader => Some(result),
            () = deadline => None,
        }
    }
}

impl Drop for PendingWrite {
    fn drop(&mut self) {
        {
            let mut activity = self.signal.activity.lock().unwrap();
            activity.pending -= 1;
            if self.admitted {
                activity.admitted -= 1;
            }
        }
        self.signal.changed.notify_waiters();
    }
}

struct LogState {
    epoch: uuid::Uuid,
    partial_stdout: HashSet<String>,
    /// Offset where each retained attempt's current output budget begins:
    /// its latest turn start, then that turn's end once it seals.
    budget_starts: HashMap<String, u64>,
}

impl Default for LogState {
    fn default() -> Self {
        Self {
            epoch: uuid::Uuid::new_v4(),
            partial_stdout: HashSet::new(),
            budget_starts: HashMap::new(),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TerminalMetadata {
    reason: crate::runner::TerminalReason,
}

const DISK_RELEASE_WAIT: Duration = Duration::from_secs(120);
const NATIVE_START_REFUSAL_FILE: &str = "startup-refusal";

/// macOS offers no equivalent of the protected sandbox.
pub(super) const PROTECTED_UNAVAILABLE: &str = "macOS nodes run conversations only in Native administrator mode. Turn it on for this machine first.";
const DISK_WAIT_TIMEOUT: &str =
    "Native disk ownership was not released before the preparation deadline.";

fn disk_retirement_busy() -> Error {
    Error::coded(
        503,
        crate::nodes::disk_capacity::NATIVE_DISK_RETIRING,
        crate::nodes::disk_capacity::NATIVE_DISK_RETIRING_MESSAGE,
    )
}

async fn wait_for_disk_retirement(retirements: &mut watch::Receiver<usize>) {
    drop(retirements.wait_for(|pending| *pending > 0).await);
}

/// Publish the intent before waiting for disk ownership and clear it on every exit.
struct PendingDiskRetirement<'a>(&'a watch::Sender<usize>);

impl<'a> PendingDiskRetirement<'a> {
    fn begin(pending: &'a watch::Sender<usize>) -> Self {
        pending.send_modify(|count| *count += 1);
        Self(pending)
    }
}

impl Drop for PendingDiskRetirement<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|count| *count -= 1);
    }
}

fn build_jobs(plan: &Value, budget: &Budget) -> u64 {
    let allocated = plan["resources"]["cpu"].as_u64().unwrap_or(1);
    let pool = u64::from(budget.limits.cpu);
    allocated.min(pool / budget.slots.max(1) as u64).max(1)
}

fn disk_admission_deadline(plan: &Value, wait: Duration) -> (tokio::time::Instant, bool) {
    let execution_wait = plan["expires"].as_i64().map(|until| {
        let remaining = until.saturating_sub(crate::config::now()).max(0) as u64;
        Duration::from_millis(remaining)
    });
    let time_limited = execution_wait.is_some_and(|remaining| remaining <= wait);
    let remaining = execution_wait.map_or(wait, |remaining| remaining.min(wait));
    let deadline = tokio::time::Instant::now() + remaining;
    (deadline, time_limited)
}

fn supervision_stop_reason(
    leased: bool,
    expired: bool,
    conversation_bytes: u64,
    conversation_limit: u64,
    node_bytes: u64,
    node_limit: u64,
) -> Option<&'static str> {
    if !leased {
        return Some("lease_expired");
    }
    if expired {
        return Some("time_limit");
    }
    if conversation_bytes > conversation_limit {
        return Some("conversation_disk_limit");
    }
    if node_bytes > node_limit {
        return Some("node_disk_limit");
    }
    None
}

pub(crate) fn native_budget(value: &Value) -> Result<Budget> {
    if value["nativeModeProtocol"] != 1 {
        return Err(Error::bad("Unknown native mode storage protocol."));
    }
    budget_request(value)
}

fn budget_request(value: &Value) -> Result<Budget> {
    let mut value = value.clone();
    if let Some(protocol) = value
        .as_object_mut()
        .and_then(|value| value.remove("nativeModeProtocol"))
        && protocol != 1
    {
        return Err(Error::bad("Unknown native mode storage protocol."));
    }
    let budget: Budget = serde_json::from_value(value)?;
    budget.limits.validate().map_err(Error::bad)?;
    if !(1..=4096).contains(&budget.slots) {
        return Err(Error::bad("Use between 1 and 4096 execution slots."));
    }
    Ok(budget)
}

fn budget_record(budget: &Budget) -> Value {
    let mut record = json!(budget);
    record["nativeModeProtocol"] = 1.into();
    record
}

async fn load_budget(path: &Path) -> Result<Budget> {
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let value: Value = serde_json::from_slice(&bytes)?;
            native_budget(&value)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            budget_request(&json!({ "slots": 1, "limits": crate::nodes::placement::defaults() }))
        }
        Err(error) => Err(error.into()),
    }
}

struct Attempt {
    run: String,
    expires: Option<i64>,
    stop: CancellationToken,
    started: bool,
    protection: Option<tokio::task::JoinHandle<()>>,
    suspension: Arc<super::suspension::Suspension>,
    // External mounted-filesystem access; pool accounting remains global.
    live_access: Arc<Mutex<()>>,
}

#[derive(Debug)]
struct PreparationSpace {
    incoming: u64,
    /// The base whose prepared environment this start will claim.
    spare: Option<String>,
    spare_outcome: Option<super::spares::SpareUse>,
    usage_sample: (disk::Usage, std::time::Instant),
}

#[cfg_attr(test, derive(Default))]
pub(super) struct StorageClose {
    live_access: Arc<Mutex<()>>,
    mutations_drained: bool,
}

impl StorageClose {
    fn new(live_access: Arc<Mutex<()>>) -> Self {
        Self {
            live_access,
            mutations_drained: false,
        }
    }

    pub(super) async fn finish(
        &mut self,
        closing: impl std::future::Future<Output = Result<directory::Completion>>,
    ) -> Result<directory::Completion> {
        self.drain().await?;
        closing.await
    }

    pub(super) async fn drain(&mut self) -> Result<()> {
        if !self.mutations_drained {
            // Cancellation is already published and the workload is fenced.
            // Drain admitted mutations once; later ones observe cancellation.
            let admitted = tokio::time::timeout(Duration::from_secs(300), self.live_access.lock())
                .await
                .map_err(|_| {
                    Error::unavailable(
                        "Native filesystem mutations did not drain before their deadline.",
                    )
                })?;
            drop(admitted);
            self.mutations_drained = true;
        }
        Ok(())
    }
}

async fn settle_client(child: &mut tokio::process::Child, attempt: &str) {
    let mut kill_requested = false;
    loop {
        match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
            Ok(Ok(_)) => return,
            Ok(Err(error)) => {
                tracing::error!(%attempt, %error, "Native supervisor client wait is unconfirmed; execution ownership retained");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Err(_) => {
                if !kill_requested {
                    let _ = child.start_kill();
                    kill_requested = true;
                }
                tracing::error!(%attempt, "Native supervisor client exit is unconfirmed; execution ownership retained");
            }
        }
    }
}

// systemd-run can exit before the socket reader delivers its final frame.
// The supervisor owns the resulting metadata write after the reader stops.
async fn drain_environment(mut reader: tokio::task::JoinHandle<()>) {
    if tokio::time::timeout(ENVIRONMENT_DRAIN, &mut reader)
        .await
        .is_err()
    {
        reader.abort();
        let _ = reader.await;
    }
}

const ENVIRONMENT_DRAIN: Duration = Duration::from_secs(2);
const OUTPUT_DRAIN: Duration = Duration::from_secs(5);

async fn settle_output(
    task: &mut tokio::task::JoinHandle<Result<()>>,
    bound: Duration,
) -> Result<()> {
    match tokio::time::timeout(bound, &mut *task).await {
        Ok(result) => result.map_err(Error::internal)?,
        Err(_) => {
            // Close only our reader; an inherited output FD never authorizes
            // killing an unrelated host service. Filesystem consumer fencing
            // still runs in the finalizer after this explicit failure.
            task.abort();
            let _ = task.await;
            Err(Error::unavailable(
                "Native output closure is unconfirmed after workload stop.",
            ))
        }
    }
}

fn completion_status(previous: i32, completion: directory::Completion) -> (i32, bool) {
    (
        completion.exit_code(previous),
        completion == directory::Completion::FailedFlush,
    )
}

fn exit_record(
    code: i32,
    finalization_failed: bool,
    terminal_reason: Option<crate::runner::TerminalReason>,
) -> String {
    if finalization_failed {
        return crate::runner::flush_failure(code, terminal_reason).to_string();
    }
    // This function is called for a healthy final write only after the
    // workload, mount ownership and suspension accounting have drained.
    let mut record = json!({ "StatusCode": code, "PhysicalFinalized": true });
    if let Some(reason) = terminal_reason
        && (code == crate::runner::CONTROLLER_FAILED
            || (code != 0 && matches!(reason, crate::runner::TerminalReason::UnstoppedProcess(_))))
    {
        record["TerminalReason"] = json!(reason);
    }
    record.to_string()
}

async fn preserve_interrupted_exit(marker: &std::path::Path) -> Result<()> {
    let exit = marker.with_extension("exit");
    if !exit.try_exists()? {
        // A restart can separate the supervisor's failure record from the
        // final exit write. Recovery proves neither success nor a clean flush.
        let code = crate::runner::CONTROLLER_INTERRUPTED;
        let receipt =
            match Controller::read_terminal_reason(&marker.with_extension("terminal")).await {
                Some(reason @ crate::runner::TerminalReason::UnstoppedProcess(_)) => json!({
                    "StatusCode": code,
                    "TerminalReason": reason,
                })
                .to_string(),
                _ => code.to_string(),
            };
        atomic_write(&exit, receipt.as_bytes()).await?;
    }
    Ok(())
}

#[derive(Clone)]
struct Controller {
    data: PathBuf,
    state: PathBuf,
    active: Arc<Mutex<HashMap<String, Attempt>>>,
    capacity: Arc<Mutex<super::capacity::Capacity>>,
    mounted: Arc<Mutex<HashMap<String, Arc<directory::Handle>>>>,
    leases: Arc<Mutex<HashMap<String, u64>>>,
    admission: Arc<Mutex<()>>,
    starting: Arc<crate::nodes::coordination::Coordination>,
    disk_retirements: watch::Sender<usize>,
    /// When the archive cache last had nothing to give to a waiting start.
    archives_spent: Arc<Mutex<Option<tokio::time::Instant>>>,
    exclusive: Arc<Mutex<Ledger>>,
    base_warmer: Arc<super::bases_warmer::Warmer>,
    budget: Arc<Mutex<Budget>>,
    storage_policy: crate::storage::policy::Control,
    mode: Arc<Mutex<mode::State>>,
    log_changes: Arc<LogChanges>,
    log_lock: Arc<Mutex<LogState>>,
    telemetry: health::Telemetry,
    bootstrap: bootstrap::Registry,
    stop: CancellationToken,
    identity: Arc<systemd::Identity>,
    cleanup: super::cleanup::Registry,
    recovery: cleanup::RecoveryTickets,
    environments: Arc<Mutex<HashMap<String, crate::background_jobs::controller::Control>>>,
}

impl Controller {
    async fn environment(
        &self,
        id: &str,
        plan: &Value,
        expected_uid: u32,
        listener: tokio::net::UnixListener,
        control: crate::background_jobs::controller::Control,
        stop: CancellationToken,
    ) -> Result<()> {
        use crate::background_jobs::{channel::Channel, protocol::Request as EnvironmentRequest};
        let (stream, _) = tokio::time::timeout(Duration::from_secs(30), listener.accept())
            .await
            .map_err(|_| Error::timeout("Execution environment did not connect."))??;
        let peer = stream.peer_cred()?;
        if peer.uid() != expected_uid {
            return Err(Error::forbidden(
                "Unexpected execution environment identity.",
            ));
        }
        let pid = peer
            .pid()
            .and_then(|pid| u32::try_from(pid).ok())
            .ok_or_else(|| Error::forbidden("Missing environment process identity."))?;
        let before = crate::recovery::process_identity(pid)
            .await?
            .ok_or_else(|| Error::forbidden("Environment process exited."))?;
        if !systemd::contains(id, pid).await?
            || crate::recovery::process_identity(pid).await?.as_ref() != Some(&before)
        {
            return Err(Error::forbidden(
                "Environment process is outside its attempt.",
            ));
        }
        let (channel, mut events, _event_reader) = Channel::attach_native(stream);
        let ready = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .map_err(|_| Error::timeout("Execution environment did not become ready."))?;
        let Some(EnvironmentEvent::Ready {
            attempt_id,
            generation,
        }) = ready
        else {
            return Err(if ready.is_none() {
                channel.disconnect_error()
            } else {
                Error::bad_gateway("Invalid environment readiness.")
            });
        };
        if attempt_id != id {
            return Err(Error::forbidden("Environment attempt does not match."));
        }
        control.canonical_plan(plan.clone()).await;
        control.attach(channel.clone(), generation).await?;
        let turn = plan["turnId"]
            .as_str()
            .ok_or_else(|| Error::bad("Missing provider turn identity."))?;
        let start = || EnvironmentRequest::ResumeTurn {
            request_id: format!("start-{turn}"),
            turn_id: turn.into(),
            plan: plan.clone(),
        };
        let initial = if let Some(mut until) = plan["nativeRecoveryBeforeBootMs"].as_u64() {
            use crate::background_jobs::protocol::{
                NATIVE_RECOVERY_ADMISSION_REFUSED, RESUME_PAUSED_BY_STORAGE,
            };

            let storage = self.attempt_storage(id).await;
            let paused = || {
                self.native_stop_pending(id)
                    || stop.is_cancelled()
                    || storage
                        .as_ref()
                        .is_some_and(|storage| storage.blocks_control())
            };
            loop {
                let check = self.wait_for_recovered_quota(
                    id,
                    text(plan, "nativeRecoveryBootId"),
                    &mut until,
                    plan["nativeResumeQuotaRequired"] == true,
                    paused,
                    &stop,
                );
                match control
                    .resume_with_storage_gate(start(), &paused, check)
                    .await
                {
                    Err(error) if error.code.as_deref() == Some(RESUME_PAUSED_BY_STORAGE) => {
                        // This refusal happened before dispatch, after the last
                        // readback. Retry under the same (possibly shortened) cutoff.
                        tokio::select! {
                            () = stop.cancelled() => return Err(Error::coded(
                                409, NATIVE_RECOVERY_ADMISSION_REFUSED,
                                "Execution stopped before the native continuation started.",
                            )),
                            () = tokio::time::sleep(Duration::from_millis(
                                until.saturating_sub(crate::nodes::boot_ms()).min(250)
                            )) => {}
                        }
                    }
                    response => break response?,
                }
            }
        } else {
            tokio::select! {
                () = stop.cancelled() => return Ok(()),
                reply = control.request(start()) => reply?,
            }
        };
        if let EnvironmentEvent::Refused { message, .. } =
            self.retain_native_resume_refusal(id, turn, initial).await?
        {
            if plan["nativeRecoveryBeforeBootMs"].is_u64() {
                return Err(Error::coded(
                    409,
                    crate::background_jobs::protocol::NATIVE_RECOVERY_ADMISSION_REFUSED,
                    "The native environment refused the recovered turn before provider startup.",
                ));
            }
            return Err(Error::unavailable(message));
        }
        self.environment_events(id, text(plan, "runId"), control, (channel, events), stop)
            .await
    }

    async fn environment_events(
        &self,
        id: &str,
        run: &str,
        control: crate::background_jobs::controller::Control,
        (channel, mut events): (
            crate::background_jobs::channel::Channel,
            tokio::sync::mpsc::Receiver<EnvironmentEvent>,
        ),
        stop: CancellationToken,
    ) -> Result<()> {
        let mut command_output = super::disk_recovery::CommandOutput::default();
        let mut commands = tokio::task::JoinSet::new();
        let mut jobs = tokio::task::JoinSet::new();
        let schedule = |checks: &mut tokio::task::JoinSet<bool>| {
            let (controller, run) = (self.clone(), run.to_owned());
            self.spawn_command_check(id, checks, async move {
                controller.check_command_capacity(&run).await
            });
        };
        let mut confirmed = false;
        let result = async {
            loop {
                // Keep the ordered reader responsive. A burst of failed jobs must
                // not consume the supervisor's two-second terminal drain budget.
                if commands.is_empty() && std::mem::take(&mut command_output.check_capacity) {
                    schedule(&mut commands);
                }
                let event = tokio::select! {
                    () = stop.cancelled() => return Ok(()),
                    Some(result) = jobs.join_next(), if !jobs.is_empty() => {
                        result.map_err(Error::internal)?;
                        continue;
                    }
                    Some(result) = commands.join_next(), if !commands.is_empty() => {
                        confirmed |= result.map_err(Error::internal)?;
                        continue;
                    }
                    event = events.recv() => event,
                };
                match event {
                    Some(EnvironmentEvent::TurnStarted { turn_id }) => {
                        command_output = super::disk_recovery::CommandOutput::default();
                        self.turn_started(id, &control, &turn_id).await?;
                    }
                    Some(EnvironmentEvent::Output { stderr, data, .. }) => {
                        let bytes = STANDARD.decode(data).map_err(Error::internal)?;
                        self.workload_output(id, stderr, &bytes, &mut command_output)
                            .await?;
                    }
                    Some(EnvironmentEvent::TurnFinished {
                        turn_id,
                        code,
                        provider_never_started,
                    }) => {
                        if provider_never_started {
                            self.record_native_no_start(id, &turn_id).await?;
                        }
                        // Finish the foreground readback before sealing the log.
                        // The worker needs the attempt-scoped hint to keep growth
                        // eligible even when the provider immediately ends its turn.
                        if std::mem::take(&mut command_output.check_capacity) {
                            schedule(&mut commands);
                        }
                        control
                            .before_native_stop(self.finish_command_checks(
                                id,
                                &mut commands,
                                confirmed,
                            ))
                            .await?;
                        confirmed = false;
                        self.turn_finished(id, &control, &turn_id, code).await?;
                    }
                    Some(EnvironmentEvent::ProcessUnstopped { uid }) => {
                        return Err(self.process_failure(id, &control, uid).await);
                    }
                    Some(EnvironmentEvent::TurnFailed { message, .. }) => {
                        return Err(Error::coded(
                            502,
                            crate::background_jobs::protocol::CONTROL_INTERRUPTED,
                            message,
                        ));
                    }
                    Some(EnvironmentEvent::JobChanged {
                        outcome: crate::background_jobs::Outcome::Unknown { message },
                        ..
                    }) => {
                        return Err(Error::coded(
                            502,
                            crate::background_jobs::protocol::CONTROL_INTERRUPTED,
                            message,
                        ));
                    }
                    Some(EnvironmentEvent::JobChanged { job_id, outcome }) => {
                        if super::disk_recovery::failed_job(&outcome).is_some() {
                            let (controller, attempt) = (self.clone(), id.to_owned());
                            jobs.spawn(async move {
                                controller
                                    .check_failed_job_capacity(&attempt, &job_id, &outcome)
                                    .await;
                            });
                        }
                    }
                    Some(_) => {}
                    // After Close the helper can drop its socket before systemd-run
                    // exits. Let the supervisor observe the process and disk result.
                    None => return channel.finish_native(),
                }
            }
        }
        .await;

        // A disconnected guest can no longer return these receipts. Give
        // accepted probes their retry window, preserving the original error.
        if command_output.check_capacity {
            schedule(&mut commands);
        }
        Self::drain_capacity_checks(id, &mut jobs, &mut commands).await;
        result
    }

    fn spawn_command_check(
        &self,
        id: &str,
        commands: &mut tokio::task::JoinSet<bool>,
        check: impl Future<Output = Option<super::disk_recovery::Observation>> + Send + 'static,
    ) {
        let (capacity, attempt) = (self.capacity.clone(), id.to_owned());
        commands.spawn(async move {
            // Stop can cancel the reader's wait between two samples. Commit
            // each observation in its own task before publishing the result.
            let Some(sample) = check.await else {
                return false;
            };
            capacity
                .lock()
                .await
                .record_disk_failure(&attempt, None, sample.quota_bytes);
            true
        });
    }

    async fn drain_capacity_checks(
        id: &str,
        jobs: &mut tokio::task::JoinSet<()>,
        commands: &mut tokio::task::JoinSet<bool>,
    ) {
        let drain = async {
            // Even without TurnFinished, retain a measured failure for the
            // supervisor's final diagnosis after the process has exited.
            while let Some(result) = commands.join_next().await {
                if let Err(error) = result {
                    tracing::warn!(attempt = id, %error, "Native foreground capacity probe failed");
                }
            }
            while let Some(result) = jobs.join_next().await {
                if let Err(error) = result {
                    tracing::warn!(attempt = id, %error, "Native job capacity probe failed");
                }
            }
        };
        if tokio::time::timeout(Duration::from_millis(1750), drain)
            .await
            .is_err()
        {
            tracing::debug!(
                attempt = id,
                "Native capacity probes exceeded drain deadline"
            );
        }
    }

    async fn finish_command_checks(
        &self,
        id: &str,
        commands: &mut tokio::task::JoinSet<bool>,
        mut confirmed: bool,
    ) -> Result<()> {
        while let Some(result) = commands.join_next().await {
            confirmed |= result.map_err(Error::internal)?;
        }
        let pending = confirmed
            && self
                .capacity
                .lock()
                .await
                .disk_activity(id)
                .is_some_and(|disk| disk.pending);
        if pending
            && let Err(error) = self
                .append(
                    id,
                    false,
                    crate::run_output::NATIVE_CAPACITY_EXHAUSTED,
                    LogPurpose::CapacityNotice,
                )
                .await
        {
            tracing::debug!(
                attempt = id,
                status = error.status,
                "Native capacity observation could not be recorded"
            );
        }
        Ok(())
    }

    /// Records a turn start under the log lock. Its offset also starts the
    /// output budget, so earlier sealed turns of a retained environment do
    /// not count against this continuation.
    async fn turn_started(
        &self,
        id: &str,
        control: &crate::background_jobs::controller::Control,
        turn_id: &str,
    ) -> Result<()> {
        let observed = tokio::time::Instant::now();
        let mut log = self.log_lock.lock().await;
        log.partial_stdout.remove(id);
        let length = match tokio::fs::metadata(self.file(id, "log")).await {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        control.begin_observed(turn_id, length, observed).await?;
        log.budget_starts.insert(id.to_owned(), length);
        Ok(())
    }

    /// Seals a turn under the log lock. Output after it, between turns or
    /// during teardown, gets its own budget from the sealed end.
    async fn turn_finished(
        &self,
        id: &str,
        control: &crate::background_jobs::controller::Control,
        turn_id: &str,
        code: i32,
    ) -> Result<()> {
        let mut log = self.log_lock.lock().await;
        let length = tokio::fs::metadata(self.file(id, "log")).await?.len();
        control.finished(id, turn_id, code, length).await?;
        log.partial_stdout.remove(id);
        log.budget_starts.insert(id.to_owned(), length);
        Ok(())
    }

    fn bases(&self) -> super::bases::Bases {
        super::bases::Bases {
            data: self.data.clone(),
            state: self.state.clone(),
            identity: (self.identity.uid, self.identity.gid),
            #[cfg(test)]
            build_fixture: super::bases::BuildFixture::Real,
        }
    }

    fn file(&self, id: &str, extension: &str) -> PathBuf {
        self.state.join(format!("{id}.{extension}"))
    }

    async fn plan(&self, id: &str) -> Result<Value> {
        uuid(id)?;
        let file = tokio::fs::File::open(self.data.join("runner-plans").join(format!("{id}.json")))
            .await?;
        let mut bytes = Vec::new();
        file.take(MAX_PLAN + 1).read_to_end(&mut bytes).await?;
        if bytes.len() as u64 > MAX_PLAN {
            return Err(Error::bad("Native plan exceeds limit."));
        }
        let plan = Plan::new(serde_json::from_slice(&bytes)?);
        let guest_data = guest_data(plan.as_value(), &self.data);
        let mut checked = plan.as_value().clone();
        for import in checked["imports"]
            .as_array_mut()
            .ok_or_else(|| Error::bad("Missing native imports."))?
        {
            let source = PathBuf::from(text(import, "source"));
            let relative = source
                .strip_prefix(&self.data)
                .map_err(|_| Error::bad("Native seed outside node storage."))?;
            import["source"] = guest_data
                .join(relative)
                .to_string_lossy()
                .into_owned()
                .into();
        }
        crate::runner::validate_plan(&Plan::new(checked), id, &guest_data)?;
        if plan.as_value()["backend"] != "native"
            || !plan.node_lease_required()
            || (!plan.as_value()["nativeRecoveryBeforeBootMs"].is_null()
                && uuid(text(plan.as_value(), "nativeRecoveryBootId")).is_err())
            || plan.as_value().get("command").is_some()
        {
            return Err(Error::bad(
                "Native execution requires an explicit managed plan and lease.",
            ));
        }
        let root = PathBuf::from(text(plan.as_value(), "projectRoot"));
        let run_root = guest_data.join("runs").join(plan.run_id());
        if !root.starts_with(&run_root) || root == run_root || !plan.cwd().starts_with(&root) {
            return Err(Error::bad("Invalid native project root."));
        }
        for import in plan.imports() {
            if tokio::fs::canonicalize(import.source).await? != import.source {
                return Err(Error::bad("Native import changed location."));
            }
        }
        Ok(plan.as_value().clone())
    }

    async fn leased(&self, id: &str) -> bool {
        self.active_lease_deadline(id).await.is_some()
    }

    async fn active_lease_deadline(&self, id: &str) -> Option<u64> {
        self.leases
            .lock()
            .await
            .get(id)
            .copied()
            .filter(|until| *until > crate::nodes::boot_ms())
    }

    async fn continuation_deadline(&self, id: &str, boot_id: &str, cutoff: u64) -> Option<u64> {
        let sample = crate::nodes::disk_capacity::PoolStamp::capture()?;
        if sample.boot_id != boot_id {
            return None;
        }
        self.active_lease_deadline(id)
            .await
            .map(|lease| lease.min(cutoff))
            .filter(|until| *until > crate::nodes::boot_ms())
    }

    async fn revoke_native_startup(&self, id: &str) -> Result<()> {
        let path = self
            .state
            .join("roots")
            .join(id)
            .with_extension("e")
            .join("startup");
        match tokio::fs::remove_file(path).await {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => Ok(result?),
        }
    }

    fn native_stop_pending(&self, id: &str) -> bool {
        self.stop.is_cancelled() || !matches!(self.file(id, "stopped").try_exists(), Ok(false))
    }

    async fn persist_mode(&self, state: &mode::State) -> Result<()> {
        let bytes = serde_json::to_vec(state)?;
        if let Err(error) = atomic_write(&self.state.join(mode::FILE), &bytes).await {
            // Keep the last confirmed mode and target, but report the actual
            // failure through health even when the disk cannot record it.
            let mut observed = self.mode.lock().await;
            observed.fail(error.message.clone());
            return Err(error);
        }
        Ok(())
    }

    async fn change_mode(&self, value: Value) -> Result<mode::State> {
        let request = mode::request(value)?;
        let _admission = self.admission.lock().await;
        let previous = self.mode.lock().await.clone();
        if previous.confirms(&request) {
            return Ok(previous);
        }
        let mut pending = previous.pending(request.clone());
        // Refuse old leased plans even if persisting intent fails. No sudo
        // mutation or applied acknowledgement may precede durable intent.
        *self.mode.lock().await = pending.clone();
        self.persist_mode(&pending).await?;
        let result = tokio::time::timeout(Duration::from_secs(270), async {
            // Signal every preparation/workload first; all process descendants
            // belong to the managed cgroup. Root can escape it: this is cooperative.
            let active: Vec<_> = self
                .active
                .lock()
                .await
                .iter()
                .map(|(id, attempt)| {
                    attempt.stop.cancel();
                    id.clone()
                })
                .collect();
            for id in active {
                self.stop_admitted(&id).await?;
            }
            if !self.active.lock().await.is_empty() {
                return Err(Error::conflict(
                    "Native executions have not finished stopping.",
                ));
            }
            mode::sudo(
                &self.identity,
                request.mode == crate::nodes::native_mode::Mode::Administrator,
            )
            .await
        })
        .await;
        let state = match result {
            Ok(Ok(())) => mode::State::applied(request),
            result => {
                pending.fail(match result {
                    Ok(Err(error)) => error.message,
                    _ => "Native privilege transition stop confirmation timed out.".into(),
                });
                pending
            }
        };
        self.persist_mode(&state).await?;
        *self.mode.lock().await = state.clone();
        Ok(state)
    }

    /// Admission precedes the attempt's lease watcher. Keep its initial storage
    /// wait bounded too, and observe stop markers without blocking DELETE.
    async fn start_storage(&self, id: &str, plan: &Value) -> Result<disk::StorageGuard> {
        let (deadline, time_limited) = disk_admission_deadline(plan, DISK_RELEASE_WAIT);
        let waiting = disk::observed_lock(&self.state, "native_storage_admission", id);
        let mut retirements = self.disk_retirements.subscribe();
        tokio::pin!(waiting);
        let mut acquired = None;
        loop {
            let rejected = if self.stop.is_cancelled() {
                Some((
                    "controller_shutdown",
                    Error::unavailable("Native controller is stopping."),
                ))
            } else if plan["expires"]
                .as_i64()
                .is_some_and(|until| crate::config::now() >= until)
            {
                Some((
                    "time_limit",
                    Error::timeout(
                        "Native execution exceeded its time limit before disk admission.",
                    ),
                ))
            } else if self.file(id, "stopped").exists() || self.file(id, "exit").exists() {
                Some(("cancelled", Error::conflict("Attempt has already stopped.")))
            } else if !self.leased(id).await {
                Some((
                    "lease_expired",
                    Error::coded(
                        409,
                        crate::runner::START_LEASE_EXPIRED,
                        "Native execution lease is missing or expired.",
                    ),
                ))
            } else {
                None
            };
            if let Some((reason, error)) = rejected {
                drop(acquired);
                self.record_stop(id, reason, Value::Null).await;
                return Err(error);
            }
            // Recheck the deadline/lease/stop state even after acquiring the lock.
            if let Some(owner) = acquired {
                return Ok(owner);
            }
            tokio::select! {
                biased;
                () = self.stop.cancelled() => {},
                () = tokio::time::sleep_until(deadline) => {
                    return Err(self.disk_admission_timeout(id, time_limited).await);
                }
                () = wait_for_disk_retirement(&mut retirements) => {
                    return Err(disk_retirement_busy());
                }
                result = &mut waiting => acquired = Some(result?),
                () = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
        }
    }

    async fn start(&self, id: &str) -> Result<()> {
        uuid(id)?;
        // A duplicate must never receive a no-start proof while its predecessor
        // may still activate this same attempt.
        let _attempt = self.starting.lock(id).await;
        let mut observation = self.bootstrap.begin(id);
        let active = self.active.lock().await.contains_key(id);
        if !active {
            self.require_unstarted(id)?;
        }
        let mut retirements = self.disk_retirements.subscribe();
        let admission = tokio::select! {
            biased;
            () = wait_for_disk_retirement(&mut retirements), if !active => None,
            admission = self.admission.lock() => Some(admission),
        };
        let result = if let Some(_admission) = admission {
            self.start_observed(id, &mut observation).await
        } else {
            Err(disk_retirement_busy())
        };
        if let Err(error) = &result {
            observation.rejected();
            self.record_recovered_capacity_refusal(id, error).await;
        }
        result
    }

    async fn record_recovered_capacity_refusal(&self, id: &str, error: &Error) {
        let canonical = crate::nodes::disk_capacity::native_preparation_refused(
            error.status,
            Some(&error.message),
            error.code.as_deref(),
        );
        if !canonical || self.active.lock().await.contains_key(id) || !self.was_never_registered(id)
        {
            return;
        }
        let Ok(plan) = self.plan(id).await else {
            return;
        };
        let Some(turn) = plan["turnId"]
            .as_str()
            .filter(|_| plan["nativeRecoveryBeforeBootMs"].is_u64())
        else {
            return;
        };
        // The per-attempt start lock is still held. Seal this attempt before
        // making the no-start receipt readable, even if a POST is duplicated.
        if !matches!(
            tokio::time::timeout(
                Duration::from_secs(1),
                atomic_write(&self.file(id, "stopped"), b"1")
            )
            .await,
            Ok(Ok(()))
        ) {
            return;
        }
        if let Err(failure) = self
            .record_native_refusal(
                id,
                turn,
                &crate::nodes::disk_capacity::preparation_detail(
                    &error.message,
                    error.disk_shortfall_bytes,
                ),
                true,
            )
            .await
        {
            tracing::warn!(attempt = id, turn, error = %failure.message, "Could not persist native capacity refusal");
        }
    }

    async fn record_native_refusal(
        &self,
        id: &str,
        turn: &str,
        message: &str,
        capacity: bool,
    ) -> Result<()> {
        use crate::background_jobs::controller::{
            NATIVE_RECOVERY_REFUSAL_FILE, record_native_recovery_refusal,
        };
        let starting = self.starting.clone();
        let path = self.file(id, NATIVE_RECOVERY_REFUSAL_FILE);
        let (attempt, turn, message) = (id.to_owned(), turn.to_owned(), message.to_owned());
        let writing = tokio::spawn(async move {
            let _ledger = starting.lock(&format!("native-refusals/{attempt}")).await;
            record_native_recovery_refusal(&path, &attempt, &turn, &message, capacity)
                .await
                .inspect_err(|error| {
                    tracing::warn!(attempt, turn, error = %error.message, "Could not persist native refusal");
                })
        });
        if matches!(
            tokio::time::timeout(Duration::from_secs(1), writing).await,
            Ok(Ok(Ok(())))
        ) {
            return Ok(());
        }
        // A dropped request leaves the writer holding the lock until its atomic
        // update settles, so a delayed rename cannot erase a later receipt.
        Err(Error::unavailable(
            "Could not confirm the native continuation was declined.",
        ))
    }

    /// The submitted unit can exit before connecting. Both its normal
    /// teardown and early preparation failures retire the same control.
    async fn retire_environment(&self, id: &str, plan: &Value, failure: Option<&Error>) {
        let control = self.environments.lock().await.remove(id);
        let Some(control) = control else { return };
        // Seal under the same mutex as dispatch. The separate recovery
        // protocol retains its own refusal and original quota cutoff.
        if plan["nativeRecoveryBeforeBootMs"].is_null()
            && let Some(turn) = plan["turnId"].as_str()
            && control.seal_native_admission(Some(turn)).await
        {
            let _ = self.record_native_no_start(id, turn).await;
        }
        let message = failure.map_or_else(
            || "Execution environment stopped.".to_owned(),
            |error| error.message.clone(),
        );
        control.fail(message).await;
    }

    async fn record_native_no_start(&self, id: &str, turn: &str) -> Result<()> {
        self.record_native_refusal(
            id,
            turn,
            "The native continuation stopped before sending input to the agent.",
            false,
        )
        .await
    }

    async fn retain_native_resume_refusal(
        &self,
        id: &str,
        expected_turn: &str,
        reply: EnvironmentEvent,
    ) -> Result<EnvironmentEvent> {
        let EnvironmentEvent::TurnRefused {
            request_id,
            turn_id,
            message,
        } = reply
        else {
            return Ok(reply);
        };
        if turn_id != expected_turn {
            return Err(crate::background_jobs::protocol::invalid_control_frame());
        }
        self.record_native_no_start(id, expected_turn).await?;
        Ok(EnvironmentEvent::Refused {
            request_id,
            message,
        })
    }

    fn was_never_registered(&self, id: &str) -> bool {
        ["run", "active", "exit", "log"]
            .into_iter()
            .all(|kind| matches!(self.file(id, kind).try_exists(), Ok(false)))
    }

    fn require_unstarted(&self, id: &str) -> Result<()> {
        if [
            "run",
            "active",
            "exit",
            "stopped",
            NATIVE_START_REFUSAL_FILE,
        ]
        .into_iter()
        .all(|kind| matches!(self.file(id, kind).try_exists(), Ok(false)))
        {
            return Ok(());
        }
        Err(Error::conflict("Attempt has already stopped."))
    }

    async fn start_observed(&self, id: &str, observation: &mut bootstrap::Scope) -> Result<()> {
        self.allow_exclusive_admission(id).await?;
        if self.active.lock().await.contains_key(id) {
            observation.already_running();
            return Ok(());
        }
        self.require_unstarted(id)?;
        if !self.leased(id).await {
            return Err(Error::coded(
                409,
                crate::runner::START_LEASE_EXPIRED,
                "Native execution lease is missing or expired.",
            ));
        }
        if self.active.lock().await.len() as u64 >= self.budget.lock().await.slots as u64 {
            return Err(Error::unavailable(
                crate::nodes::disk_capacity::NATIVE_SLOT_OCCUPIED,
            ));
        }
        let trace = observation.trace();
        trace.phase(Phase::Plan);
        let plan = self.plan(id).await?;
        super::cleanup::check(&self.state, text(&plan, "runId"))?;
        observation.context(text(&plan, "runId"), plan["runtimeId"].as_str());
        mode::check_plan(&*self.mode.lock().await, &plan)?;
        if cfg!(target_os = "macos") && !mode::administrator(&plan) {
            return Err(Error::conflict(PROTECTED_UNAVAILABLE));
        }
        let resources: crate::nodes::Resources = serde_json::from_value(plan["resources"].clone())?;
        super::validate_launch_resources(&resources)?;
        let budget = self.budget.lock().await.limits.clone();
        if resources.cpu > budget.cpu
            || resources.memory_mi_b > budget.memory_mi_b
            || resources.disk_mi_b > budget.disk_mi_b
        {
            return Err(Error::conflict(
                "Native plan exceeds the node owner's configured resource budget.",
            ));
        }
        trace.phase(Phase::StorageAdmission);
        let disk = self.start_storage(id, &plan).await?;
        trace.phase(Phase::PoolAccounting);
        let space = self.check_preparation_space(&plan, true).await?;
        if let Some(outcome) = space.spare_outcome {
            trace.spare(outcome);
        }
        let pool = workspace::data_root(&self.state);
        let filesystem = if pool.try_exists()? {
            &pool
        } else {
            &self.state
        };
        let preparation =
            disk::Preparation::reserve_on(&self.state, id, space.incoming, filesystem).await?;
        trace.phase(Phase::WorkspaceOwnership);
        let owner = match workspace::execution_ownership(&self.state, text(&plan, "runId")).await {
            Ok(owner) => Arc::new(owner),
            Err(error) => {
                if error.code.as_deref() == Some(crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY)
                {
                    // This proof covers the physical attempt, including a recovered
                    // continuation. Its separate turn receipt retains the original cutoff.
                    atomic_write(
                        &self.file(id, NATIVE_START_REFUSAL_FILE),
                        text(&plan, "runId").as_bytes(),
                    )
                    .await?;
                }
                return Err(error);
            }
        };
        // A new journal starts below any budget offset kept for this id.
        self.log_lock.lock().await.budget_starts.remove(id);
        // Stop uses this same lock to distinguish a staged plan from a
        // registered attempt, even while global admission is busy.
        let mut active = self.active.lock().await;
        if self.file(id, "stopped").exists() {
            return Err(Error::conflict("Attempt stopped during preparation."));
        }
        let stop = self.stop.child_token();
        let live_access = Arc::new(Mutex::new(()));
        atomic_write(&self.file(id, "run"), text(&plan, "runId").as_bytes()).await?;
        atomic_write(&self.file(id, "active"), text(&plan, "runId").as_bytes()).await?;
        atomic_write(&self.file(id, "log"), b"").await?;
        if plan["chat"]["provider"] == "antigravity" {
            tokio::fs::File::open(&self.state).await?.sync_all().await?;
        }
        let control = crate::background_jobs::controller::Control::for_plan(plan.clone());
        // The outer owner survives execution errors and retries of the
        // systemd fence, including a failed first stop inside execute().
        let unstopped_uid = control.unstopped_uid.clone();
        self.environments.lock().await.insert(id.into(), control);
        active.insert(
            id.into(),
            Attempt {
                run: text(&plan, "runId").into(),
                expires: plan["expires"].as_i64(),
                stop: stop.clone(),
                started: false,
                protection: None,
                suspension: Arc::new(super::suspension::Suspension::new(&self.state, id)),
                live_access: live_access.clone(),
            },
        );
        drop(active);
        self.capacity.lock().await.register(
            id,
            text(&plan, "runId"),
            resources.disk_mi_b.saturating_mul(disk::MIB),
        );
        // Keep deletion out until the environment owner and active receipt
        // are both visible. An admitted spare also keeps the gate until its
        // claim is recorded so a peer cannot claim or retire it.
        if let Some(key) = &space.spare {
            self.base_warmer.claimed(key);
        }
        let spare_guard = space.spare.is_some().then_some(disk);
        let (usage, observed) = space.usage_sample;
        let ready_usage = space
            .spare
            .is_some()
            .then_some((usage.total.saturating_add(space.incoming), observed));
        let (controller, id) = (self.clone(), id.to_owned());
        let observation = Arc::new(std::mem::take(observation));
        let (lease_controller, lease_id, lease_stop) =
            (controller.clone(), id.clone(), stop.clone());
        tokio::spawn(async move {
            lease_controller.watch_lease(&lease_id, lease_stop).await;
        });
        super::cleanup::spawn(async move {
            let execution_guard = Arc::new(Mutex::new(()));
            let launch_guard = Arc::new(Mutex::new(()));
            let execution_launch = launch_guard.clone();
            let execution_owner = execution_guard.clone().lock_owned().await;
            let execution_controller = controller.clone();
            let execution_id = id.clone();
            let execution_plan = plan.clone();
            let execution_stop = stop.clone();
            let execution_workspace = owner.clone();
            let execution_observation = observation.clone();
            // The execution runtime may outlive cleanup's deadline. Keep the
            // retirement fence alive without making the cursor wait for it.
            let execution_log = controller.log_changes.subscribe(&id);
            let executing = super::cleanup::spawn(async move {
                let _execution_log = execution_log;
                let _execution_owner = execution_owner;
                execution_controller
                    .execute(
                        &execution_id,
                        &execution_plan,
                        execution_stop,
                        &execution_observation,
                        execution_workspace,
                        preparation,
                        spare_guard,
                        ready_usage,
                        execution_launch,
                    )
                    .await
            });
            let result = match executing {
                Ok(mut result) => {
                    tokio::select! {
                        result = &mut result => result.map_err(Error::internal).and_then(|result| result),
                        () = stop.cancelled() => {
                            match tokio::time::timeout(Duration::from_secs(20), result).await {
                                Ok(result) => result.map_err(Error::internal).and_then(|result| result),
                                Err(_) => Err(Error::unavailable("Native filesystem operation did not settle after cancellation; cleanup retains ownership.")),
                            }
                        }
                    }
                }
                Err(error) => Err(error),
            };
            controller
                .retire_environment(&id, &plan, result.as_ref().err())
                .await;

            if result.is_err() {
                observation.rejected();
            }
            // The observation ends at submission, or at an interrupted bootstrap;
            // it never waits for fencing, filesystem close, or a telemetry sink.
            drop(observation);
            // Reject in-flight file mutations before flushing/unmounting.
            // Already admitted access retains its attempt guard on its worker.
            stop.cancel();
            let launch_fence = launch_guard.lock().await;
            // The physical owner lock and active marker survive any uncertain stop.
            while let Err(error) = systemd::stop(&id).await {
                let _ = controller.abort_disk(&id).await;
                tracing::error!(attempt = id, message = %error.message, "Native workload fencing must be retried");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            drop(launch_fence);
            if let Err(error) =
                remove_environment_sockets(&controller.state.join("roots").join(&id)).await
            {
                tracing::warn!(attempt = id, message = %error.message, "Environment socket cleanup deferred to retirement");
            }
            let protection = controller
                .active
                .lock()
                .await
                .get_mut(&id)
                .and_then(|attempt| attempt.protection.take());
            let reason = controller
                .preserve_process_failure(&id, &unstopped_uid)
                .await;
            let mut code = controller.execution_status(&id, result).await;
            if reason.is_some() && code == 0 {
                code = crate::runner::CONTROLLER_FAILED;
            }
            let finalization_failed;
            let mounted = controller
                .mounted
                .lock()
                .await
                .get(text(&plan, "runId"))
                .cloned();
            let suspension = controller
                .active
                .lock()
                .await
                .get(&id)
                .expect("owned native attempt")
                .suspension
                .clone();
            let completion_lock = Arc::new(Mutex::new(()));
            let work = cleanup::CloseWork {
                protection,
                mounted,
                mounts: controller.mounted.clone(),
                storage_close: StorageClose::new(live_access),
                completion_lock: completion_lock.clone(),
                execution_guard,
                _owner: Some(owner.clone()),
                data: controller.data.clone(),
                exported: false,
                suspension,
                state: controller.state.clone(),
                run: text(&plan, "runId").into(),
                attempt: id.clone(),
                completion: None,
            };
            let closing =
                controller
                    .cleanup
                    .start(&controller.state, text(&plan, "runId"), &id, work);
            let outcome = match closing {
                Ok(mut ticket) => ticket.wait(super::cleanup::WAIT).await,
                Err(error) => super::cleanup::Outcome::Pending(error.message),
            };
            if let super::cleanup::Outcome::Pending(message) = outcome {
                let _completion = completion_lock.lock().await;
                while let Err(error) = controller.record_cleanup_pending(&id, &message).await {
                    tracing::error!(attempt = id, %error, "Native cleanup fence must be persisted before releasing workload accounting");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                let suspension = controller
                    .active
                    .lock()
                    .await
                    .get(&id)
                    .map(|attempt| attempt.suspension.clone());
                if let Some(suspension) = suspension {
                    let _ = tokio::time::timeout(Duration::from_secs(2), suspension.finish()).await;
                }
                if controller
                    .file(&id, "cleanup-result")
                    .try_exists()
                    .unwrap_or(false)
                {
                    let _ = tokio::fs::remove_file(controller.file(&id, "active")).await;
                }
                controller.retire_log(&id).await;
                controller.capacity.lock().await.retire_attempt(&id);
                controller.leases.lock().await.remove(&id);
                return;
            }
            // A worker only completes after the existing close phases and its
            // physical ownership have ended.
            controller.mounted.lock().await.remove(text(&plan, "runId"));
            match tokio::fs::read(controller.file(&id, "cleanup-result"))
                .await
                .ok()
                .and_then(|bytes| serde_json::from_slice::<cleanup::Completed>(&bytes).ok())
            {
                Some(completion) => {
                    (code, finalization_failed) = completion_status(code, completion.completion);
                }
                None => {
                    code = crate::runner::CONTROLLER_FAILED;
                    finalization_failed = true;
                }
            }
            let suspension = controller
                .active
                .lock()
                .await
                .get(&id)
                .map(|attempt| attempt.suspension.clone());
            if let Some(suspension) = suspension {
                while let Err(error) = suspension.finish().await {
                    tracing::error!(%error, "Native suspension accounting must finish before reporting completion");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            // The active marker must survive until suspension accounting is
            // finalized, so recovery can close it after any controller crash.
            let terminal_reason = match reason {
                Some(reason) => Some(reason),
                None => controller.terminal_reason(&id).await,
            };
            let exit = exit_record(code, finalization_failed, terminal_reason);
            let mut retry_delay = Duration::from_secs(1);
            loop {
                match crate::runner::write_final_result(
                    &controller.file(&id, "exit"),
                    exit.as_bytes(),
                    finalization_failed,
                )
                .await
                {
                    Ok(()) => break,
                    Err(error) if finalization_failed => {
                        tracing::error!(attempt = id, %error, "Native completion must be saved before releasing the attempt");
                        tokio::time::sleep(retry_delay).await;
                        retry_delay = (retry_delay * 2).min(Duration::from_secs(30));
                    }
                    Err(_) => break,
                }
            }
            let _ = tokio::fs::remove_file(controller.file(&id, "active")).await;
            controller.retire_log(&id).await;
            controller.capacity.lock().await.retire_attempt(&id);
            controller.leases.lock().await.remove(&id);
        })?;
        Ok(())
    }

    async fn retire_log(&self, id: &str) {
        let mut active = self.active.lock().await;
        self.log_changes.retire(id);
        active.remove(id);
    }

    async fn shutdown_attempts(&self) -> Vec<(String, Option<PendingWrite>)> {
        // Shutdown requests can wait for admission before recording their
        // diagnostic. Reserve it while retirement is still excluded.
        self.active
            .lock()
            .await
            .keys()
            .map(|id| (id.clone(), self.log_changes.begin_write(id)))
            .collect()
    }

    async fn watch_lease(&self, id: &str, stop: CancellationToken) {
        loop {
            tokio::select! {
                () = stop.cancelled() => {},
                () = tokio::time::sleep(Duration::from_millis(100)) => {
                    if self.leased(id).await {
                        continue;
                    }
                    // Cancellation precedes retirement and can race the lease lookup.
                    // Reserve before rechecking so end cannot overtake the diagnostic.
                    let _diagnostic = self.log_changes.begin_write(id);
                    if !stop.is_cancelled() {
                        self.record_stop(id, "lease_expired", Value::Null).await;
                        stop.cancel();
                    }
                }
            }
            let preparation = self
                .active
                .lock()
                .await
                .get(id)
                .is_some_and(|attempt| !attempt.started);
            if preparation {
                let _ = self.abort_disk(id).await;
            }
            break;
        }
    }

    async fn execution_status(&self, id: &str, result: Result<i32>) -> i32 {
        match result {
            Ok(code) => code,
            Err(error) => {
                let message = format!("Native execution failed: {}\n", error.message);
                let _ = self
                    .append(id, true, message.as_bytes(), LogPurpose::Diagnostic)
                    .await;
                crate::runner::CONTROLLER_FAILED
            }
        }
    }

    async fn process_failure(
        &self,
        id: &str,
        control: &crate::background_jobs::controller::Control,
        uid: u32,
    ) -> Error {
        let _ = control.unstopped_uid.set(uid);
        // Persist before the first stop can stall. The outer owner retains
        // the UID and retries after fencing if this bounded write is lost.
        let _ = tokio::time::timeout(
            Duration::from_secs(1),
            self.preserve_process_failure(id, &control.unstopped_uid),
        )
        .await;
        Error::coded(
            502,
            crate::background_jobs::protocol::CONTROL_INTERRUPTED,
            crate::runner::TerminalReason::UnstoppedProcess(uid).message(),
        )
    }

    async fn preserve_process_failure(
        &self,
        id: &str,
        uid: &std::sync::OnceLock<u32>,
    ) -> Option<crate::runner::TerminalReason> {
        let reason = crate::runner::TerminalReason::UnstoppedProcess(*uid.get()?);
        if let Err(error) = self.record_terminal_reason(id, reason).await {
            tracing::warn!(attempt = id, %error, "Could not persist native process diagnostic before cleanup");
        }
        Some(reason)
    }

    /// This file belongs to the root-private controller state, outside the
    /// child's log and filesystem. Never decode an arbitrary error or payload.
    async fn terminal_reason(&self, id: &str) -> Option<crate::runner::TerminalReason> {
        Self::read_terminal_reason(&self.file(id, "terminal")).await
    }

    async fn read_terminal_reason(path: &Path) -> Option<crate::runner::TerminalReason> {
        let file = tokio::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .await
            .ok()?;
        let metadata = file.metadata().await.ok()?;
        if !metadata.is_file() || metadata.len() > MAX_TERMINAL_METADATA {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(MAX_TERMINAL_METADATA + 1)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if bytes.len() as u64 > MAX_TERMINAL_METADATA {
            return None;
        }
        serde_json::from_slice::<TerminalMetadata>(&bytes)
            .ok()
            .map(|value| value.reason)
    }

    async fn record_terminal_reason(
        &self,
        id: &str,
        reason: crate::runner::TerminalReason,
    ) -> Result<()> {
        if self.terminal_reason(id).await == Some(reason) {
            return Ok(());
        }
        let metadata = serde_json::to_vec(&TerminalMetadata { reason })?;
        atomic_write(&self.file(id, "terminal"), &metadata).await
    }

    async fn append(
        &self,
        id: &str,
        stderr: bool,
        bytes: &[u8],
        purpose: LogPurpose,
    ) -> Result<()> {
        // Retirement can race even the wait for the journal lock.
        let pending = self
            .log_changes
            .begin_write(id)
            .ok_or_else(|| Error::conflict("Native log has retired."))?;
        let mut log = self.log_lock.clone().lock_owned().await;
        if purpose == LogPurpose::CapacityNotice {
            // These are independent controller events. Only splice one into
            // provider stdout between complete lines, before the turn seals.
            if log.partial_stdout.contains(id) {
                return Ok(());
            }
            let control = self.environments.lock().await.get(id).cloned();
            let Some(control) = control else {
                return Ok(());
            };
            if !control.has_open_turn().await {
                return Ok(());
            }
        }
        let mut file = tokio::fs::OpenOptions::new()
            .append(true)
            .open(self.file(id, "log"))
            .await?;
        // A retained environment appends every continuation to one journal.
        // Sealed turns were already delivered; budget only the current output.
        // The attempt ceiling keeps one journal from filling the node.
        let budget_start = log.budget_starts.get(id).copied().unwrap_or(0);
        let length = file.metadata().await?.len();
        if length.saturating_sub(budget_start) > MAX_LOG || length > MAX_ATTEMPT_LOG {
            let reason = crate::runner::TerminalReason::NativeOutputLimit;
            // A failed best-effort diagnostic cannot become the initiating cause.
            // One fixed metadata write at an execution guard, never per frame.
            if purpose == LogPurpose::Execution {
                log.epoch = uuid::Uuid::new_v4();
                let controller = self.clone();
                let id = id.to_owned();
                let saved = tokio::spawn(async move {
                    let _log = log;
                    controller.record_terminal_reason(&id, reason).await
                })
                .await
                .map_err(Error::internal)
                .and_then(std::convert::identity);
                if let Err(error) = saved {
                    tracing::warn!(
                        status = error.status,
                        "Native terminal reason could not be saved"
                    );
                }
            }
            // A metadata I/O failure must not replace the original budget error.
            return Err(Error::bad(reason.message()));
        }

        let event = Event::Output {
            stderr,
            data: STANDARD.encode(bytes),
        };
        log.epoch = uuid::Uuid::new_v4();
        let stdout_boundary = if !stderr && purpose == LogPurpose::Execution {
            bytes.last().map(|last| *last == b'\n')
        } else {
            None
        };
        let attempt = id.to_owned();
        let pending = pending.admit()?;
        // Once admitted, keep the observation fence until the buffered write
        // drains, including when a stop aborts the calling output reader.
        tokio::spawn(async move {
            let _pending = pending;
            wire::write(&mut file, &event).await?;
            if let Some(complete) = stdout_boundary {
                if complete {
                    log.partial_stdout.remove(&attempt);
                } else {
                    log.partial_stdout.insert(attempt);
                }
            }
            Ok(())
        })
        .await
        .map_err(Error::internal)?
    }

    fn spawn_output(
        &self,
        id: &str,
        stderr: bool,
        reader: impl AsyncRead + Unpin + Send + 'static,
    ) -> tokio::task::JoinHandle<Result<()>> {
        let controller = self.clone();
        let pending = self.log_changes.begin_write(id);
        let id = id.to_owned();
        tokio::spawn(async move {
            let pending = pending.ok_or_else(|| Error::conflict("Native log has retired."))?;
            let output = controller.output(&id, stderr, reader);
            pending.drain(output, OUTPUT_DRAIN).await.ok_or_else(|| {
                Error::unavailable("Native output closure is unconfirmed after workload stop.")
            })?
        })
    }

    async fn output(
        &self,
        id: &str,
        stderr: bool,
        mut reader: impl AsyncRead + Unpin,
    ) -> Result<()> {
        let mut buffer = vec![0u8; 16384];
        let mut command_output = super::disk_recovery::CommandOutput::default();
        loop {
            let count = reader.read(&mut buffer).await?;
            if count == 0 {
                if !stderr && let Ok(mut log) = self.log_lock.try_lock() {
                    log.partial_stdout.remove(id);
                }
                return Ok(());
            }
            self.workload_output(id, stderr, &buffer[..count], &mut command_output)
                .await?;
        }
    }

    async fn workload_output(
        &self,
        id: &str,
        stderr: bool,
        bytes: &[u8],
        command_output: &mut super::disk_recovery::CommandOutput,
    ) -> Result<()> {
        if !stderr && command_output.observe(bytes) {
            tracing::info!(
                attempt = id,
                "Native execution reported a disk-space or disk-quota error"
            );
            self.capacity
                .lock()
                .await
                .record_disk_failure(id, None, None);
        }
        self.append(id, stderr, bytes, LogPurpose::Execution).await
    }

    /// Busy disk ownership can outlive the previous systemd workload
    /// while a capture finishes. Wait within this attempt rather than consuming
    /// controller recovery attempts. Never hold the node-wide storage lock while
    /// sleeping: the previous owner may need it to complete shutdown.
    #[cfg(test)]
    async fn mount_after_release(
        &self,
        id: &str,
        plan: &Value,
        stop: &CancellationToken,
        wait: Duration,
    ) -> Result<(bool, directory::Mounted)> {
        let (from_base, mounted, _) = self
            .mount_after_release_observed(
                id,
                plan,
                stop,
                wait,
                &bootstrap::Trace::default(),
                None,
                None,
                None,
            )
            .await?;
        Ok((from_base, mounted))
    }

    /// A first start that no base can serve waits for one if another start
    /// prepares the same projects, instead of repeating its work. The result tells
    /// later starts about this one, and keeps that base in the cache.
    async fn share_base(
        &self,
        plan: &Value,
        trace: &bootstrap::Trace,
    ) -> Result<Option<super::bases_warmer::Wanted>> {
        let run = text(plan, "runId");
        let Some(archives) = plan["nativeProjectArchives"].as_array() else {
            return Ok(None);
        };
        if plan["nativeProjectBase"].is_string()
            || directory::exists(&self.state, run).await?
            || workspace::workload(&self.state, run)?.try_exists()?
        {
            return Ok(None);
        }
        let archives: Vec<crate::project_archives::Archive> = archives
            .iter()
            .cloned()
            .map(serde_json::from_value)
            .collect::<std::result::Result<_, _>>()?;
        let disk_mib = plan["resources"]["diskMiB"]
            .as_u64()
            .ok_or_else(|| Error::bad("Missing native disk size."))?;
        let bases = self.bases();
        if !bases.reflink_enabled().await? || bases.lookup(&archives, disk_mib).await?.is_some() {
            return Ok(None);
        }
        // Without idmapped mounts, a protected conversation gets its own IDs on
        // every file. A clone does that through the journal, with a filesystem
        // sync per batch, a private expansion while it is still disposable.
        if !super::mode::administrator(plan)
            && !super::identity::idmapped_mounts_supported(&workspace::data_root(&self.state)).await
        {
            return Ok(None);
        }
        let wanted = self.base_warmer.want(&archives);
        // A base takes longer to build and clone than one private expansion. Its
        // build may run by now, but this start's own staging has just asked for it.
        if wanted.alone {
            return Ok(Some(wanted));
        }
        trace.phase(Phase::FilesystemInitialize);
        // The manager gives up on a preparation that makes no progress.
        let progress = |steps| trace.add(bootstrap::Counter::SeedAllocations, steps);
        let shared = self
            .base_warmer
            .share(
                &bases,
                archives,
                disk_mib,
                &self.budget,
                &self.stop,
                &progress,
            )
            .await;
        // The queue for storage that follows needs as much time as without a wait.
        progress(1);
        shared.map(|()| Some(wanted))
    }

    /// Returns whether the files came from a base. If not, the caller keeps the last
    /// part until it has expanded the archives.
    #[allow(clippy::too_many_arguments)]
    async fn mount_after_release_observed(
        &self,
        id: &str,
        plan: &Value,
        stop: &CancellationToken,
        wait: Duration,
        trace: &bootstrap::Trace,
        workspace_owner: Option<Arc<crate::file_lock::Guard>>,
        reservation: Option<&disk::Preparation>,
        mut spare_guard: Option<disk::StorageGuard>,
    ) -> Result<(
        bool,
        directory::Mounted,
        Option<super::bases_warmer::Wanted>,
    )> {
        let require_spare = spare_guard.is_some();
        let mut wanted = None;
        if !require_spare {
            let time_limit = async {
                match plan["expires"].as_i64() {
                    Some(until) => {
                        let remaining = until.saturating_sub(crate::config::now()).max(0);
                        tokio::time::sleep(Duration::from_millis(remaining as u64)).await;
                    }
                    None => std::future::pending().await,
                }
            };
            // As for a private expansion, only the attempt bounds its duration.
            tokio::select! {
                biased;
                () = stop.cancelled() => {}
                () = time_limit => {}
                shared = self.share_base(plan, trace) => match shared {
                    Ok(base) => wanted = base,
                    Err(error) => {
                        // Expanding the archives privately needs no base.
                        tracing::warn!(attempt = id, status = error.status, message = %error.message, "Native start continues without a shared base");
                    }
                }
            }
        }
        // A shared wait has used the one milestone of the phase that clones.
        let mut milestone_used = trace.reached(Phase::FilesystemInitialize);
        let (deadline, time_limited) = disk_admission_deadline(plan, wait);
        let mut reported = false;
        loop {
            if stop.is_cancelled() || !self.leased(id).await {
                return Err(self.preparation_stopped(id, plan).await);
            }
            if plan["expires"]
                .as_i64()
                .is_some_and(|until| crate::config::now() >= until)
            {
                return Err(self.disk_admission_timeout(id, true).await);
            }
            // Cancel only lock acquisition, never an in-flight mount or clone.
            trace.phase(Phase::StorageAdmission);
            let owner = if let Some(owner) = spare_guard.take() {
                owner
            } else {
                tokio::select! {
                    biased;
                    () = stop.cancelled() => {
                        return Err(self.preparation_stopped(id, plan).await);
                    }
                    result = tokio::time::timeout_at(deadline, disk::observed_lock(&self.state, "native_storage_mount", id)) => {
                        match result {
                            Ok(result) => result?,
                            Err(_) => return Err(self.disk_admission_timeout(id, time_limited).await),
                        }
                    }
                }
            };
            if stop.is_cancelled() || !self.leased(id).await {
                drop(owner);
                return Err(self.preparation_stopped(id, plan).await);
            }
            // The global lock may have become available as the deadline elapsed.
            if plan["expires"]
                .as_i64()
                .is_some_and(|until| crate::config::now() >= until)
            {
                drop(owner);
                return Err(self.disk_admission_timeout(id, true).await);
            }
            let result: Result<(bool, directory::Mounted)> = async {
                trace.phase(Phase::PoolAccounting);
                if workspace_owner.is_none() {
                    self.check_preparation_space(plan, false).await?;
                }
                trace.phase(Phase::FilesystemInitialize);
                if std::mem::take(&mut milestone_used) {
                    trace.add(bootstrap::Counter::SeedAllocations, 1);
                }
                let from_base = self
                    .bases()
                    .initialize_reserved(plan, stop, reservation, Some(owner), require_spare)
                    .await?;
                if from_base {
                    drop(wanted.take());
                }
                trace.phase(Phase::Mount);
                let state = self.state.clone();
                let owned_plan = plan.clone();
                let owned_stop = stop.clone();
                let receive = super::cleanup::prepare(workspace_owner.clone(), move || {
                    Box::pin(async move {
                        directory::mount(
                            &state,
                            text(&owned_plan, "runId"),
                            &owned_plan,
                            &owned_stop,
                        )
                        .await
                    })
                })?;
                let mut receive = receive;
                // A first start may have spent the wait for its disk on a clone.
                let (mount_deadline, _) = disk_admission_deadline(plan, wait);
                let mounted = match tokio::time::timeout_at(mount_deadline, &mut receive).await {
                    Ok(result) => result.map_err(Error::internal)??,
                    Err(_) => {
                        stop.cancel();
                        receive.await.map_err(Error::internal)??
                    }
                };
                Ok((from_base, mounted))
            }
            .await;
            match result {
                Ok((from_base, mounted)) => return Ok((from_base, mounted, wanted)),
                Err(error) if error.is_conflict() && error.message == directory::DISK_BUSY => {
                    trace.phase(Phase::WorkspaceOwnership);
                    if !reported {
                        tracing::info!(
                            attempt = id,
                            run = text(plan, "runId"),
                            "Waiting for previous native disk ownership to be released"
                        );
                        let _ = self
                            .append(
                                id,
                                true,
                                b"Waiting for previous native disk ownership to be released.\n",
                                LogPurpose::Diagnostic,
                            )
                            .await;
                        reported = true;
                    }
                }
                Err(error) => return Err(error),
            }
            tokio::select! {
                biased;
                () = stop.cancelled() => {
                    return Err(self.preparation_stopped(id, plan).await);
                }
                () = tokio::time::sleep_until(deadline) => {
                    return Err(self.disk_admission_timeout(id, time_limited).await);
                }
                () = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
    }

    async fn expired(&self, id: &str, expires: Option<i64>) -> bool {
        if expires.is_none() {
            return false;
        }
        let paused = self.administrative_ms(id).await.unwrap_or(0);
        expires.is_some_and(|until| {
            crate::config::now() >= until.saturating_add(i64::try_from(paused).unwrap_or(i64::MAX))
        })
    }

    async fn cancellation_reason(&self, id: &str, plan: &Value) -> &'static str {
        if self.stop.is_cancelled() {
            return "controller_shutdown";
        }
        if self.expired(id, plan["expires"].as_i64()).await {
            return "time_limit";
        }
        if !self.leased(id).await {
            return "lease_expired";
        }
        "cancelled"
    }

    async fn preparation_stopped(&self, id: &str, plan: &Value) -> Error {
        let reason = self.cancellation_reason(id, plan).await;
        self.record_stop(id, reason, Value::Null).await;
        Error::unavailable("Native disk preparation stopped.")
    }

    async fn disk_admission_timeout(&self, id: &str, time_limit: bool) -> Error {
        if time_limit {
            self.record_stop(id, "time_limit", Value::Null).await;
            return Error::timeout(
                "Native execution exceeded its time limit before disk admission.",
            );
        }
        self.record_stop(id, "disk_ownership_timeout", Value::Null)
            .await;
        Error::unavailable(DISK_WAIT_TIMEOUT)
    }

    /// Diagnostic persistence must never prevent workload fencing.
    async fn record_stop(&self, id: &str, reason: &str, usage: Value) {
        // A lease watcher can still be persisting the reason when the
        // supervisor retires the attempt. Cover that wait as well as append.
        let _diagnostic = self.log_changes.begin_write(id);
        let details = json!({
            "reason": reason,
            "at": crate::config::now(),
            "usage": usage,
        });
        tracing::warn!(attempt = id, diagnostics = %details, "Native controller stopping workload");
        let recorded = tokio::time::timeout(
            Duration::from_secs(1),
            self.write_stop_diagnostics(id, &details),
        )
        .await;
        if recorded.is_err() {
            tracing::warn!(
                attempt = id,
                "Native stop diagnostics timed out; proceeding with workload fencing"
            );
        }
    }

    async fn write_stop_diagnostics(&self, id: &str, details: &Value) {
        if let Err(error) =
            super::record_stop_once(&self.file(id, "stop-reason.json"), details).await
        {
            tracing::warn!(attempt = id, %error, "Could not persist native stop reason");
        }
        let message = format!("Native controller stopping workload: {details}\n");
        let _ = self
            .append(id, true, message.as_bytes(), LogPurpose::Diagnostic)
            .await;
    }

    /// `expanding` tells later starts about this one until its files are written.
    #[allow(clippy::too_many_arguments)]
    async fn prepare_files(
        &self,
        plan: Value,
        identity: super::identity::Identity,
        storage_identity: super::identity::Identity,
        from_base: bool,
        data: PathBuf,
        mounted: Arc<directory::Handle>,
        trace: bootstrap::Trace,
        stop: CancellationToken,
        reservation: disk::Preparation,
        ready_usage: Option<(u64, std::time::Instant)>,
        expanding: Option<super::bases_warmer::Wanted>,
    ) -> Result<Vec<super::home::Binding>> {
        let _expanding = expanding;
        let controller = self.clone();
        trace.phase(Phase::FileAdmission);
        let ingress = mounted.ingress.clone().lock_owned().await;
        let reserved = reservation.bytes;
        let allocation = Arc::new(reservation);
        let reservation = allocation.clone();
        super::ingress::write((mounted.clone(), ingress, reservation), async move {
            let _mounted = mounted.mount.lock().await;
            let policy = storage::policy::for_node(&plan["storage"]["policy"])?;
            let limit = controller.disk_limit().await;
            let admission = super::ingress::Admission::project(
                &controller.data,
                &controller.state,
                workspace::workload(&controller.state, text(&plan, "runId"))?,
                limit,
                &policy,
                ready_usage,
            )?;
            // The admission has just taken a full usage sample; reuse it.
            let growth = disk::available(limit, admission.sampled_usage());
            let check = std::sync::Arc::new(std::sync::Mutex::new(
                admission.with_reservation(&allocation, true)?,
            ));
            let copied = check.clone();
            let seed_stop = stop.clone();
            let allocations = trace.clone();
            let admit = std::sync::Arc::new(std::sync::Mutex::new(move |bytes| {
                if stop.is_cancelled() {
                    return Err(Error::unavailable("Native preparation stopped."));
                }
                copied.lock().map_err(Error::internal)?.admit(bytes)?;
                if bytes > 0 {
                    allocations.add(bootstrap::Counter::SeedAllocations, 1);
                }
                Ok(())
            }));
            trace.phase(Phase::FilesystemInitialize);
            super::directory::initialize_admitted(
                &controller.state,
                text(&plan, "runId"),
                &plan,
                controller
                    .disk_budget(&plan)
                    .min(growth.saturating_add(reserved)),
                Some(directory::SeedOwner {
                    identity: &storage_identity,
                    trace: &trace,
                    stop: &seed_stop,
                }),
                admit,
            )
            .await?;
            trace.phase(Phase::TemporaryPrepare);
            let temporary = directory::temporary(&controller.state, text(&plan, "runId"))?;
            if temporary.exists() {
                tokio::fs::remove_dir_all(&temporary).await?;
            }
            check.lock().map_err(Error::internal)?.admit(5120)?;
            private_dir(&temporary).await?;
            workspace::own_tree(&temporary, identity.uid(), identity.gid())?;
            let stage = controller.data.join("runs").join(text(&plan, "runId"));
            if from_base
                && (storage_identity.uid(), storage_identity.gid())
                    == (controller.identity.uid, controller.identity.gid)
            {
                super::identity::mark_base_owner(&data, &storage_identity).await?;
            }
            let bindings = super::home::prepare_for_identity_admitted(
                &stage.join("home"),
                &data,
                &identity,
                &storage_identity,
                &trace,
                &mut |bytes| check.lock().map_err(Error::internal)?.admit(bytes),
            )
            .await?;
            let view = directory::view(&controller.state, text(&plan, "runId"))?;
            let administrator = mode::administrator(&plan);
            // No node on macOS manages Docker.
            if cfg!(target_os = "macos") {
                return Ok(bindings);
            }

            let docker_data = view.docker_data(administrator);
            check.lock().map_err(Error::internal)?.admit(5120)?;
            tokio::fs::create_dir_all(&docker_data).await?;
            std::os::unix::fs::lchown(
                &docker_data,
                Some(if administrator {
                    0
                } else {
                    storage_identity.root_uid
                }),
                Some(if administrator {
                    0
                } else {
                    storage_identity.root_gid
                }),
            )?;
            tokio::fs::set_permissions(&docker_data, std::fs::Permissions::from_mode(0o700))
                .await?;
            Ok(bindings)
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute(
        &self,
        id: &str,
        plan: &Value,
        stop: CancellationToken,
        observation: &bootstrap::Scope,
        owner: Arc<crate::file_lock::Guard>,
        preparation: disk::Preparation,
        spare_guard: Option<disk::StorageGuard>,
        ready_usage: Option<(u64, std::time::Instant)>,
        launch_guard: Arc<Mutex<()>>,
    ) -> Result<i32> {
        let trace = observation.trace();
        let root = workspace::directory(&self.state, text(plan, "runId"))?;
        if stop.is_cancelled() {
            return Ok(143);
        }
        atomic_write(&root.join("attempt"), id.as_bytes()).await?;
        atomic_write(
            &root.join("resources.json"),
            &serde_json::to_vec(&plan["resources"])?,
        )
        .await?;
        let mut execution_plan = plan.clone();
        execution_plan["guestDataRoot"] = guest_data(plan, &self.data)
            .to_string_lossy()
            .into_owned()
            .into();
        let plan = &execution_plan;
        let runtime = plan["runtimeId"]
            .as_str()
            .ok_or_else(|| Error::bad("Missing pinned native runtime."))?;
        super::systemd::tools(runtime)?;
        let (from_base, mounted, expanding) = self
            .mount_after_release_observed(
                id,
                plan,
                &stop,
                DISK_RELEASE_WAIT,
                &trace,
                Some(owner),
                Some(&preparation),
                spare_guard,
            )
            .await?;
        let mounted = Arc::new(directory::Handle::new(mounted));
        self.mounted
            .lock()
            .await
            .insert(text(plan, "runId").to_owned(), mounted.clone());
        if stop.is_cancelled() {
            return Ok(143);
        }
        let administrator = mode::administrator(plan);
        trace.phase(Phase::IdentityProvision);
        let identity = super::identity::provision(&self.state, text(plan, "runId"), &stop).await;
        if stop.is_cancelled() {
            return Ok(143);
        }
        let mut identity = identity?;
        trace.phase(Phase::IdentityMapping);
        if administrator {
            identity.host_engine = Some((self.identity.uid, self.identity.gid));
        }
        let view = directory::view(&self.state, text(plan, "runId"))?;
        let data = view.data.clone();
        let pool = workspace::data_root(&self.state);
        let mapping_supported = !administrator
            && super::quota::reflink(&std::fs::File::open(&pool)?)?
            && super::identity::idmapped_mounts_supported(&pool).await;
        let previous = if mapping_supported {
            super::identity::stored_owner(&data).await?
        } else {
            None
        };
        // Reassigning existing protected files to a different backing range
        // could map unrelated host IDs. Keep the original map. A previous
        // administrator owner first follows the journaled protected transition.
        let idmapped = mapping_supported
            && previous
                .as_ref()
                .is_none_or(|owner| owner.host_engine.is_none() || owner.is_storage());
        let storage_identity = if idmapped {
            previous.unwrap_or_else(|| {
                super::identity::Identity::storage((self.identity.uid, self.identity.gid))
            })
        } else {
            identity.clone()
        };
        let bindings = match self
            .prepare_files(
                plan.clone(),
                identity.clone(),
                storage_identity.clone(),
                from_base,
                data.clone(),
                mounted,
                trace.clone(),
                stop.clone(),
                preparation,
                ready_usage,
                expanding,
            )
            .await
        {
            Ok(bindings) => bindings,
            Err(error) => {
                if let Some(turn) = plan["turnId"].as_str()
                    && plan["nativeRecoveryBeforeBootMs"].is_u64()
                    && crate::nodes::disk_capacity::native_preparation_refused(
                        error.status,
                        Some(&error.message),
                        error.code.as_deref(),
                    )
                {
                    // This attempt is registered, but no unit or control connection
                    // was submitted. The registration prevents a second start.
                    self.record_native_refusal(
                        id,
                        turn,
                        &crate::nodes::disk_capacity::preparation_detail(
                            &error.message,
                            error.disk_shortfall_bytes,
                        ),
                        true,
                    )
                    .await?;
                }
                return Err(error);
            }
        };
        let stage = self.data.join("runs").join(text(plan, "runId"));
        let temporary = directory::temporary(&self.state, text(plan, "runId"))?;
        // Keep the existing prepared-base admission marker. The authoritative
        // ownership mapping is stored inside the local filesystem.
        atomic_write(
            &root.join("file-owner.json"),
            &serde_json::to_vec(&identity)?,
        )
        .await?;
        trace.phase(Phase::RuntimePrepare);

        let runtime = root.join("docker-runtime");
        if runtime.exists() {
            tokio::fs::remove_dir_all(&runtime).await?;
        }
        let managed_docker = cfg!(target_os = "linux");
        for name in ["runtime", "rootlesskit", "plugins", "containerd"]
            .into_iter()
            .filter(|_| managed_docker)
        {
            let path = runtime.join(name);
            private_dir(&path).await?;
            std::os::unix::fs::lchown(
                &path,
                Some(if administrator { 0 } else { identity.root_uid }),
                Some(if administrator {
                    self.identity.gid
                } else {
                    identity.root_gid
                }),
            )?;
            if administrator {
                tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o710)).await?;
            }
        }
        if administrator && managed_docker {
            let activation = runtime
                .join("runtime")
                .join(super::docker::administrator::ACTIVATION_DIRECTORY);
            private_dir(&activation).await?;
            std::os::unix::fs::lchown(&activation, Some(identity.uid()), Some(identity.gid()))?;
            atomic_write(&runtime.join("runtime/daemon.json"), b"{}").await?;
            #[cfg(target_os = "linux")]
            if plan["chat"]["provider"] == "codex" {
                let bwrap = runtime.join("bwrap");
                atomic_write(&bwrap, systemd::BWRAP).await?;
                tokio::fs::set_permissions(bwrap, std::fs::Permissions::from_mode(0o755)).await?;
            }

            let wrapper = runtime.join("docker");
            atomic_write(&wrapper, super::docker::administrator::WRAPPER.as_bytes()).await?;
            tokio::fs::set_permissions(wrapper, std::fs::Permissions::from_mode(0o755)).await?;
        }
        trace.phase(Phase::BaseRelease);
        {
            let _pool =
                disk::observed_lock(&self.state, "native_storage_release_base", text(plan, "id"))
                    .await?;
            super::bases::release_pin(
                &self.data.join("runs").join(text(plan, "runId")),
                text(plan, "id"),
            )
            .await?;
            if from_base || plan.get("nativeProjectBase").is_some() {
                self.bases()
                    .trim(super::bases::cache_limit(self.disk_limit().await), 0, None)
                    .await?;
            }
        }
        trace.phase(Phase::RuntimePrepare);
        let container = self.state.join("roots").join(id);
        tokio::fs::create_dir_all(&container).await?;
        tokio::fs::set_permissions(&container, std::fs::Permissions::from_mode(0o755)).await?;
        for dir in [
            "etc",
            "dev",
            "proc",
            "sys",
            "run",
            "tmp",
            "var",
            "var/tmp",
            "home",
            "home/node",
        ] {
            let path = container.join(dir);
            tokio::fs::create_dir_all(&path).await?;
            tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).await?;
        }
        let mut plan = plan.clone();
        if administrator {
            plan["nativeDockerGid"] = self.identity.gid.into();
        }
        if !administrator {
            plan["nativeIdentity"] = serde_json::to_value(&identity)?;
        }
        plan["nativeHomeBindings"] = serde_json::to_value(&bindings)?;
        if plan["chat"]["provider"] == "claude" {
            plan["chat"]["claudeCredentialsDirectory"] =
                super::home::claude_auth_directory(&stage.join("home"))
                    .to_string_lossy()
                    .into_owned()
                    .into();
        }
        let mcp_stop = stop.child_token();
        let _mcp_guard = mcp_stop.clone().drop_guard();
        if administrator {
            // Preserve administrator's host execution and existing local relay.
            // Managed rootful Docker uses its own store and the workload cgroup.
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let origin = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
            for field in MCP_FIELDS {
                if let Some(value) = plan["chat"].get_mut(field) {
                    crate::microvm::mcp::replace_origin(value, &origin);
                }
            }
            if let Some(value) = plan.get_mut("args") {
                crate::microvm::mcp::replace_origin(value, &origin);
            }
            plan["mcpEnv"][crate::plugins::cli::ORIGIN_ENV] = origin.into();
            tokio::spawn(relay(
                listener,
                stage.join("home").join(crate::microvm::mcp::SOCKET),
                mcp_stop.clone(),
            ));
        } else {
            plan["mcpEnv"][crate::plugins::cli::ORIGIN_ENV] = crate::microvm::mcp::ORIGIN.into();
        }
        let auth = stage
            .join("home")
            .join(crate::nodes::workspace::provider_home(&plan))
            .join("cairn-auth.sock");
        let channel = stage.join("home").join(crate::microvm::mcp::SOCKET);
        if plan["chat"].is_object() {
            let _ = tokio::time::timeout(Duration::from_secs(3), async {
                while !auth.exists() || !channel.exists() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await;
        }
        if !administrator && channel.exists() {
            use std::os::unix::fs::FileTypeExt;
            if !tokio::fs::symlink_metadata(&channel)
                .await?
                .file_type()
                .is_socket()
            {
                return Err(Error::unavailable(
                    "Native conversation MCP channel is not a socket.",
                ));
            }
            std::os::unix::fs::lchown(&channel, Some(identity.root_uid), Some(identity.root_gid))?;
        } else if !administrator && plan["chat"].is_object() {
            return Err(Error::unavailable(
                "Native conversation MCP channel did not become available.",
            ));
        }
        let auth = if auth.exists() {
            std::os::unix::fs::lchown(&auth, Some(identity.uid()), Some(identity.gid()))?;
            Some(auth)
        } else {
            None
        };
        let auth = {
            let relay_root = container.with_extension("r");
            private_dir(&relay_root).await?;
            tokio::fs::set_permissions(&relay_root, std::fs::Permissions::from_mode(0o711)).await?;
            let auth_proxy = if let Some(destination) = auth {
                let proxy = relay_root.join("auth.sock");
                let listener = tokio::net::UnixListener::bind(&proxy)?;
                std::os::unix::fs::chown(&proxy, Some(identity.uid()), Some(identity.gid()))?;
                tokio::fs::set_permissions(&proxy, std::fs::Permissions::from_mode(0o600)).await?;
                tokio::spawn(relay_unix(listener, destination, mcp_stop.clone()));
                Some(proxy)
            } else {
                None
            };
            if !administrator {
                let proxy = relay_root.join("mcp.sock");
                let listener = tokio::net::UnixListener::bind(&proxy)?;
                std::os::unix::fs::chown(&proxy, Some(identity.root_uid), Some(identity.root_gid))?;
                tokio::fs::set_permissions(&proxy, std::fs::Permissions::from_mode(0o600)).await?;
                tokio::spawn(relay_unix(listener, channel.clone(), mcp_stop.clone()));
            }
            auth_proxy
        };
        let startup_pool = workspace::data_root(&self.state).join(".cairn-provider-capacity");
        super::quota::prepare_startup_pool_view(&startup_pool)?;
        plan["nativeStartupGuard"] = true.into();
        let jobs = build_jobs(&plan, &*self.budget.lock().await);
        plan["nativeBuildJobs"] = jobs.into();
        let plan_file = container.with_extension("plan.json");
        let encoded_plan = serde_json::to_vec(&plan)?;
        trace.phase(Phase::PoolAccounting);
        if encoded_plan.len() as u64 > self.disk_growth().await? {
            return Err(Error::conflict(
                "Insufficient shared native disk budget for the execution plan; local work is retained.",
            ));
        }
        trace.phase(Phase::RuntimePrepare);
        atomic_write(&plan_file, &encoded_plan).await?;
        tokio::fs::set_permissions(&plan_file, std::fs::Permissions::from_mode(0o444)).await?;
        // The staging inbox is readonly in the workload's mount namespace.
        private_dir(&stage.join("chat-input")).await?;
        crate::nodes::workspace::prepare_native_inbox(&stage.join("chat-input")).await?;
        let mapped = if idmapped {
            Some(
                super::identity::Mapped::attach(
                    &self.state,
                    id,
                    &data,
                    &storage_identity,
                    &identity,
                )
                .await?,
            )
        } else {
            None
        };
        let mapped_view = mapped
            .as_ref()
            .map(|mounted| super::directory::View::at(mounted.path()));
        let launch_view = mapped_view.as_ref().unwrap_or(&view);
        #[cfg(target_os = "linux")]
        let docker_data = launch_view.docker_data(administrator);
        #[cfg(target_os = "linux")]
        let launch = systemd::Launch {
            id,
            plan: &plan,
            data: &self.data,
            root: &container,
            home: &launch_view.home,
            workspace: &launch_view.workspace,
            output: &launch_view.output,
            identity: &self.identity,
            conversation: (!administrator).then_some(&identity),
            docker_data: Some(docker_data.as_path()),
            docker_runtime: Some(runtime.as_path()),
            temporary: &temporary,
            auth: auth.as_deref(),
            startup_pool: &startup_pool,
        };
        #[cfg(target_os = "macos")]
        let launch = systemd::Launch {
            id,
            plan: &plan,
            data: &self.data,
            root: &container,
            home: &launch_view.home,
            identity: &self.identity,
            temporary: &temporary,
            auth: auth.as_deref(),
            startup_pool: &startup_pool,
        };
        let (listener, control, uid) = {
            if stop.is_cancelled() {
                return Err(Error::conflict("Environment stopped before admission."));
            }
            let directory = container.with_extension("e");
            private_dir(&directory).await?;
            // Keep the directory controller-owned: another same-UID run must
            // not be able to replace the listener. Only the admitted UID may connect.
            tokio::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o711)).await?;
            // Stop revokes this entry inside the already-mounted read-only directory.
            // Priming it before the durable Stop check also covers registration races.
            tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(directory.join("startup"))
                .await?;
            if self.native_stop_pending(id) {
                return Err(Error::conflict("Environment stopped before admission."));
            }
            let socket = directory.join("control.sock");
            let listener = tokio::net::UnixListener::bind(&socket)?;
            let uid = if administrator {
                self.identity.uid
            } else {
                identity.uid()
            };
            std::os::unix::fs::chown(&socket, Some(uid), None)?;
            tokio::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).await?;
            let control = self
                .environments
                .lock()
                .await
                .get(id)
                .cloned()
                .ok_or_else(|| Error::conflict("Environment stopped before admission."))?;
            control.bind_native_files(&bindings).await?;
            (listener, control, uid)
        };
        let arguments = systemd::arguments(&launch)?;
        let launch_fence = launch_guard.lock().await;
        if !self.leased(id).await || stop.is_cancelled() {
            return Ok(143);
        }
        if let Some(attempt) = self.active.lock().await.get_mut(id) {
            attempt.started = true;
        }
        trace.phase(Phase::WorkloadLaunch);
        systemd::start_guardian(id, &self.file(id, "lease")).await?;
        if stop.is_cancelled() {
            return Ok(143);
        }
        if let Some(mapped) = mapped {
            mapped.retain_for_unit();
        }
        let mut child = systemd::spawn_prepared(arguments)?;
        // Keep launch admission until systemd observed the submitted unit or
        // the submitting process has exited. Cancellation cannot attest an
        // absent unit while systemd-run may still enqueue it later.
        let startup_wait = CancellationToken::new();
        let started = tokio::select! {
            result = systemd::wait_started(id, &startup_wait) => result,
            result = child.wait() => result.map(|_| ()).map_err(Error::from),
        };
        if let Err(error) = started {
            let _ = child.kill().await;
            let _ = child.wait().await;
            drop(launch_fence);
            return Err(error);
        }
        drop(launch_fence);
        let environment_task = {
            let pending = self
                .log_changes
                .begin_write(id)
                .ok_or_else(|| Error::conflict("Native log has retired."))?;
            let controller = self.clone();
            let id = id.to_owned();
            let plan = plan.clone();
            let stop = stop.clone();
            tokio::spawn(async move {
                let events = controller.environment(
                    &id,
                    &plan,
                    uid,
                    listener,
                    control.clone(),
                    stop.clone(),
                );
                if let Some(Err(error)) = pending.drain(events, ENVIRONMENT_DRAIN).await {
                    if error.code.as_deref()
                        == Some(crate::background_jobs::protocol::NATIVE_RECOVERY_ADMISSION_REFUSED)
                        && let Some(turn) = plan["turnId"].as_str()
                    {
                        let error = controller
                            .record_native_refusal(&id, turn, &error.message, false)
                            .await
                            .err()
                            .unwrap_or(error);
                        control.fail_with(error).await;
                        stop.cancel();
                        return;
                    }
                    control.fail_with(error).await;
                    stop.cancel();
                }
            })
        };
        // The submission has settled; coding-engine readiness and first
        // output retain their separate protocol observations.
        observation.submitted();
        if from_base && plan["nativeProjectArchives"].is_array() {
            let _ = self
                .base_warmer
                .enqueue(
                    self.bases(),
                    json!({
                        "archives": plan["nativeProjectArchives"],
                        "diskMiB": plan["resources"]["diskMiB"],
                    }),
                    self.budget.clone(),
                    self.stop.clone(),
                )
                .await;
        }
        let storage_stop = stop.child_token();
        let _storage_guard = storage_stop.clone().drop_guard();
        let mounted = self
            .mounted
            .lock()
            .await
            .get(text(&plan, "runId"))
            .cloned()
            .ok_or_else(|| Error::internal("Native disk ownership missing."))?;
        let suspension = self
            .active
            .lock()
            .await
            .get(id)
            .ok_or_else(|| Error::conflict("Native execution stopped during launch."))?
            .suspension
            .clone();
        let (protection_id, protection_stop) = (id.to_owned(), stop.clone());
        let protection_controller = self.clone();
        // The monitor can outlive execute and report an error after cleanup.
        let protection_log = self.log_changes.subscribe(id);
        let protection = tokio::spawn(async move {
            let _protection_log = protection_log;
            if let Err(error) = super::protection::monitor(
                mounted.volume.clone(),
                &protection_id,
                suspension,
                storage_stop,
            )
            .await
            {
                tracing::error!(attempt = protection_id, %error, "Native storage CPU protection failed; fencing workload");
                protection_controller
                    .record_stop(&protection_id, "storage_protection_failed", Value::Null)
                    .await;
                protection_stop.cancel();
                if systemd::stop(&protection_id).await.is_err() {
                    let _ = mounted.abort_io().await;
                }
            }
        });
        if let Some(attempt) = self.active.lock().await.get_mut(id) {
            attempt.protection = Some(protection);
        }
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::internal("Missing native output."))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| Error::internal("Missing native diagnostics."))?;
        let mut out = self.spawn_output(id, false, stdout);
        let mut err = self.spawn_output(id, true, stderr);
        let mut timer = tokio::time::interval(Duration::from_secs(1));
        let mut readers = 0;
        let code = loop {
            tokio::select! {
                result = child.wait() => break result?.code().unwrap_or(143),
                () = stop.cancelled() => {
                    let reason = self.cancellation_reason(id, &plan).await;
                    self.record_stop(id, reason, Value::Null).await;
                    systemd::stop(id).await?;
                    break 143;
                }
                _ = timer.tick() => {
                    let leased = self.leased(id).await;
                    let expired = self.expired(id, plan["expires"].as_i64()).await;
                    let (workspace_bytes, temporary_bytes, inode_pressure) = directory::usage(&self.state, text(&plan, "runId")).await?;
                    let conversation_bytes = workspace_bytes.saturating_add(temporary_bytes);
                    let conversation_limit = self.monitor_capacity(id, &plan, workspace_bytes, temporary_bytes, inode_pressure).await?;
                    let node_bytes = disk::actual_used(&self.data, &self.state).await?;
                    let node_limit = self.disk_limit().await;
                    let reason = supervision_stop_reason(
                        leased,
                        expired,
                        conversation_bytes,
                        conversation_limit,
                        node_bytes,
                        node_limit,
                    );
                    if let Some(reason) = reason {
                        let usage = json!({
                            "workspaceBytes": workspace_bytes,
                            "temporaryBytes": temporary_bytes,
                            "conversationBytes": conversation_bytes,
                            "conversationLimitBytes": conversation_limit,
                            "nodeBytes": node_bytes,
                            "nodeLimitBytes": node_limit,
                        });
                        self.record_stop(id, reason, usage).await;
                        systemd::stop(id).await?;
                        break 143;
                    }
                }
                result = &mut out, if readers & 1 == 0 => {
                    result.map_err(Error::internal)??;
                    readers |= 1;
                }
                result = &mut err, if readers & 2 == 0 => {
                    result.map_err(Error::internal)??;
                    readers |= 2;
                }
            }
        };
        self.capacity.lock().await.finish_process(id);
        systemd::stop(id).await?;
        drain_environment(environment_task).await;
        stop.cancel();
        self.retire_environment(id, &plan, None).await;
        let mounted = { self.mounted.lock().await.get(text(&plan, "runId")).cloned() };
        let consumer_result = if let Some(mounted) = mounted {
            mounted.fence_consumers().await
        } else {
            Ok(())
        };
        // A timeout never proves termination. Retain this execution's locks
        // while its exact supervisor child settles, even after SIGKILL.
        settle_client(&mut child, id).await;
        let stdout_result = if readers & 1 == 0 {
            settle_output(&mut out, OUTPUT_DRAIN).await
        } else {
            Ok(())
        };
        let stderr_result = if readers & 2 == 0 {
            settle_output(&mut err, OUTPUT_DRAIN).await
        } else {
            Ok(())
        };
        self.diagnose_disk_after_exit(id, text(&plan, "runId"))
            .await;
        consumer_result?;
        stdout_result?;
        stderr_result?;
        let _ = tokio::fs::remove_file(plan_file).await;
        remove_environment_sockets(&container).await?;
        let _ = tokio::fs::remove_dir_all(container).await;
        Ok(code)
    }
}

async fn recover_preparations(data: &Path, state: &Path) -> Result<()> {
    storage::environment::recover(state).await?;
    super::bases::recover_pins(data).await?;
    super::bases::recover_cache(state).await
}

async fn bind_controller(path: &Path) -> Result<tokio::net::UnixListener> {
    if let Ok(metadata) = tokio::fs::symlink_metadata(path).await {
        if !metadata.file_type().is_socket() {
            return Err(Error::bad(
                "Native controller socket path is occupied by another file.",
            ));
        }
        tokio::fs::remove_file(path).await?;
    }
    let listener = tokio::net::UnixListener::bind(path)?;
    tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).await?;
    Ok(listener)
}

fn interrupted_attempt(pending: &mut HashMap<String, String>, run: String, attempt: String) {
    // Published before execute writes any workspace files; it remains valid
    // after a crash before the first mount. An existing quarantine wins.
    pending.entry(run).or_insert(attempt);
}

pub async fn serve(stop: CancellationToken) -> Result<()> {
    super::limits::configure()?;
    let data = crate::nodes::node_data_dir();
    let state = super::state_dir();
    private_dir(&state).await?;
    if !state.is_absolute() || tokio::fs::canonicalize(&state).await? != state {
        return Err(Error::bad(
            "Native state must use a canonical absolute directory.",
        ));
    }
    let _lock = crate::file_lock::exclusive(
        &state.join("controller.lock"),
        "Another native controller owns this storage.",
    )?;
    let pool = super::quota::require(&state)?;
    // Keep the validated mount pinned through restoration, before releasing the lock.
    #[cfg(target_os = "linux")]
    let writeback = systemd::bound_pool_writeback(&pool);
    super::quota::migration::require_settled(&state).await?;
    disk::recover_exports(&state).await?;
    atomic_write(
        &state.join("native-accounting.json"),
        &serde_json::to_vec(&json!({ "data": data }))?,
    )
    .await?;
    super::spares::discard_unclaimed(&state).await?;
    let identity = Arc::new(systemd::identity().await?);
    private_dir(&state.join("roots")).await?;
    let mut interrupted = Vec::new();
    let mut entries = tokio::fs::read_dir(&state).await?;
    while let Some(entry) = entries.next_entry().await? {
        if entry
            .path()
            .extension()
            .is_some_and(|extension| extension == "active")
        {
            let attempt = entry
                .path()
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            uuid(&attempt)?;
            let run = tokio::fs::read_to_string(entry.path()).await?;
            uuid(&run)?;
            interrupted.push((attempt, run));
        }
    }
    // Per-run workers own physical retirement so startup can serve other runs.
    let cleanup = super::cleanup::Registry::default();
    let mut pending = super::cleanup::records(&state)?
        .into_iter()
        .map(|record| (record.run, record.attempt))
        .collect::<HashMap<_, _>>();
    for (attempt, run) in &interrupted {
        interrupted_attempt(&mut pending, run.clone(), attempt.clone());
    }
    disk::recover_preparations(&data, &state, &pending)?;
    for (run, attempt) in &pending {
        super::cleanup::quarantine(&state, run, attempt)?;
    }
    let recovery = cleanup::RecoveryTickets::new(&pending, interrupted);
    let recovery_tickets = recovery.clone();
    let recovery_state = state.clone();
    let recovery_cleanup = cleanup.clone();
    std::thread::Builder::new()
        .name("native-storage-recovery".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    tracing::error!(%error, "Native recovery executor could not start");
                    return;
                }
            };
            runtime.block_on(async move {
                for (run, attempt) in pending {
                    let progress = Arc::new(Mutex::new(cleanup::RecoveryProgress::default()));
                    let recovery = recovery_tickets.worker(&attempt);
                    let work = cleanup::RecoveryWork {
                        recovery: recovery.clone(),
                        state: recovery_state.clone(),
                        run: run.clone(),
                        attempt: attempt.clone(),
                        fenced: None,
                        progress: progress.clone(),
                    };
                    match recovery_cleanup.start(&recovery_state, &run, &attempt, work) {
                        Ok(ticket) => {
                            recovery.register(ticket.clone());
                            if let Err(error) = cleanup::observe_recovery(recovery_state.clone(), attempt, progress, ticket) {
                                tracing::error!(%error, %run, "Native recovery observer could not start");
                            }
                        }
                        Err(error) => tracing::error!(%error, %run, "Native disk recovery remains quarantined"),
                    }
                }
            });
        })
        .map_err(Error::internal)?;
    // Ownership recovery only touches metadata, not native consumers.
    recover_preparations(&data, &state).await?;
    let budget_path = state.join(crate::microvm::budget::FILE);
    let budget = load_budget(&budget_path).await?;
    systemd::apply_startup_budget(&budget, &pool).await?;
    #[cfg(target_os = "linux")]
    let slice =
        Path::new("/sys/fs/cgroup").join(systemd::workload_cgroup()?.trim_start_matches('/'));
    // Do this whether or not sharing can start again.
    #[cfg(target_os = "linux")]
    if let Err(error) = super::io_sharing::release_stale(&slice) {
        tracing::warn!(%error, "Cannot turn off earlier proportional disk sharing");
    }
    #[cfg(target_os = "linux")]
    let _sharing = writeback.as_ref().and_then(|bound| {
        super::io_sharing::start(&pool, slice, bound.ratio())
            .inspect_err(|error| tracing::info!(%error, "Using conservative native IO caps"))
            .ok()
    });
    atomic_write(&budget_path, &serde_json::to_vec(&budget_record(&budget))?).await?;
    let mut mode = mode::load(&state).await?;
    if mode.status == mode::Status::Applied
        && let Err(error) = mode::sudo(
            &identity,
            mode.confirmed.mode == cairn_contracts::NativeMode::Administrator,
        )
        .await
    {
        mode.fail(error.message);
        atomic_write(&state.join(mode::FILE), &serde_json::to_vec(&mode)?).await?;
    }
    let capacity = Arc::new(Mutex::new(
        super::capacity::Capacity::with_reclamation_stop(stop.clone()),
    ));
    let controller = Controller {
        bootstrap: bootstrap::Registry::new(
            crate::nodes::component_runtime(),
            crate::recovery::process_identity(std::process::id())
                .await
                .ok()
                .flatten()
                .map(|identity| identity.boot),
        ),
        storage_policy: crate::storage::policy::Control::default(),
        data,
        state,
        active: Arc::default(),
        capacity: Arc::clone(&capacity),
        mounted: Arc::default(),
        leases: Arc::default(),
        admission: Arc::default(),
        starting: Arc::default(),
        disk_retirements: watch::channel(0).0,
        archives_spent: Arc::default(),
        exclusive: Arc::default(),
        base_warmer: Arc::new(super::bases_warmer::Warmer::new(capacity)),
        budget: Arc::new(Mutex::new(budget)),
        mode: Arc::new(Mutex::new(mode)),
        log_changes: Arc::default(),
        log_lock: Arc::default(),
        telemetry: health::Telemetry::default(),
        stop: stop.clone(),
        identity,
        cleanup,
        recovery,
        environments: Arc::default(),
    };
    controller.recover_exclusive().await?;
    let exclusive_monitor = tokio::spawn(controller.clone().monitor_exclusive());
    let telemetry_monitor = tokio::spawn(controller.clone().sample_health());
    let socket = controller.state.join("controller.sock");
    let listener = bind_controller(&socket).await?;
    let router = Router::new()
        .fallback(any(handler))
        .with_state(controller.clone());
    let server_stop = stop.clone();
    let mut server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(server_stop.cancelled_owned())
            .await
    });
    let result = tokio::select! {
        () = stop.cancelled() => None,
        result = &mut server => { stop.cancel(); Some(result) }
    };
    let mut stopping = tokio::task::JoinSet::new();
    for (id, diagnostic) in controller.shutdown_attempts().await {
        let controller = controller.clone();
        stopping.spawn(async move { controller.stop_attempt_turn(&id, None, diagnostic).await });
    }
    let drained = tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(result) = stopping.join_next().await {
            if !matches!(result, Ok(Ok(()))) {
                tracing::error!("Native shutdown left a retained recovery marker");
            }
        }
    })
    .await;
    if drained.is_err() {
        stopping.abort_all();
    }
    exclusive_monitor.await.map_err(Error::internal)?;
    telemetry_monitor.abort();
    let _ = telemetry_monitor.await;
    controller.base_warmer.finish().await;
    match result {
        Some(result) => result.map_err(Error::internal)??,
        None => {
            if tokio::time::timeout(Duration::from_secs(2), &mut server)
                .await
                .is_err()
            {
                server.abort();
            }
        }
    }
    tokio::fs::remove_file(socket).await?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(all(test, target_os = "linux"))]
mod start_measurements;

#[cfg(test)]
mod mcp_field_tests;
