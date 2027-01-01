//! The node controller protocol on Windows.
//!
//! It shares its routes and records with the Linux controller. One process runs
//! the connector and this controller, and it owns every workload through a job
//! object that ends with it. A restart therefore never finds a workload running.
mod health;
mod routes;

use super::{
    super::{
        atomic_write, layout,
        mode::{self, Status},
        node_budget::{budget_record, load_budget},
        record_stop_once,
    },
    disk,
    paths::Paths,
};
use crate::{
    background_jobs::controller::Control,
    error::{Error, Result},
    microvm::{budget::Budget, plan::Plan, protocol::Event, wire},
    nodes::native_mode::Mode,
    runner::{CONTROLLER_FAILED, CONTROLLER_INTERRUPTED, TerminalReason},
    skills::private_dir,
    validation::{text, uuid},
};
use axum::{Router, routing::any};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    sync::{Mutex, Notify},
};
use tokio_util::sync::CancellationToken;

const MAX_PLAN: u64 = 8_000_000;
/// Output of one turn, and of a retained environment across all its turns.
const MAX_LOG: u64 = 64 * disk::MIB;
const MAX_ATTEMPT_LOG: u64 = 1024 * disk::MIB;
const START_REFUSAL: &str = "startup-refusal";
/// Longer than an environment needs to end its jobs and its provider.
const STOP_WAIT: Duration = Duration::from_secs(120);

const ADMINISTRATOR_ONLY: &str =
    "Windows nodes only offer administrator execution. Protected execution needs a Linux node.";

pub(super) struct Attempt {
    pub run: String,
    pub expires: Option<i64>,
    pub stop: CancellationToken,
    /// Set once the workload can read its plan.
    pub paths: Option<Arc<Paths>>,
}

#[derive(Default)]
struct Logs {
    /// Where the output budget of the current turn starts.
    starts: HashMap<String, u64>,
}

#[derive(Clone)]
pub(super) struct Controller {
    pub data: PathBuf,
    pub state: PathBuf,
    pub budget: Arc<Mutex<Budget>>,
    pub active: Arc<Mutex<HashMap<String, Attempt>>>,
    pub environments: Arc<Mutex<HashMap<String, Control>>>,
    pub stop: CancellationToken,
    leases: Arc<Mutex<HashMap<String, u64>>>,
    admission: Arc<Mutex<()>>,
    starting: Arc<crate::nodes::coordination::Coordination>,
    storage_policy: crate::storage::policy::Control,
    mode: Arc<Mutex<mode::State>>,
    logs: Arc<Mutex<Logs>>,
    /// Woken whenever a log grows or an attempt ends.
    changed: Arc<Notify>,
    usage: Arc<Mutex<Option<health::Usage>>>,
}

/// The mode a node reports. Protected execution is refused, not approximated.
fn offered(confirmed: mode::Request) -> mode::State {
    let mut state = mode::State::applied(confirmed);
    if state.confirmed.mode != Mode::Administrator {
        state.fail(ADMINISTRATOR_ONLY.into());
    }
    state
}

impl Controller {
    pub fn file(&self, id: &str, extension: &str) -> PathBuf {
        self.state.join(format!("{id}.{extension}"))
    }

    fn recorded(&self, id: &str, kind: &str) -> bool {
        // An unreadable record must never pass for an absent one.
        !matches!(self.file(id, kind).try_exists(), Ok(false))
    }

    fn never_registered(&self, id: &str) -> bool {
        ["run", "active", "exit", "log"]
            .into_iter()
            .all(|kind| !self.recorded(id, kind))
    }

    fn require_unstarted(&self, id: &str) -> Result<()> {
        if ["run", "active", "exit", "stopped", START_REFUSAL]
            .into_iter()
            .any(|kind| self.recorded(id, kind))
        {
            return Err(Error::conflict("Attempt has already stopped."));
        }
        Ok(())
    }

    async fn plan(&self, id: &str) -> Result<Value> {
        uuid(id)?;
        let path = self.data.join("runner-plans").join(format!("{id}.json"));
        let mut bytes = Vec::new();
        tokio::fs::File::open(path)
            .await?
            .take(MAX_PLAN + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() as u64 > MAX_PLAN {
            return Err(Error::bad("Native plan exceeds limit."));
        }
        let plan: Value = serde_json::from_slice(&bytes)?;
        check_plan(&plan, id, &self.data)?;
        for import in Plan::new(plan.clone()).imports() {
            let resolved = tokio::fs::canonicalize(import.source).await?;
            if !crate::platform::fs::same_path(&resolved, import.source) {
                return Err(Error::bad("Native import changed location."));
            }
        }
        Ok(plan)
    }

    pub async fn lease(&self, id: &str) -> Option<u64> {
        self.leases
            .lock()
            .await
            .get(id)
            .copied()
            .filter(|until| *until > crate::nodes::boot_ms())
    }

    /// The deadline of a continuation, unless its clock or its lease has ended.
    pub async fn continuation_deadline(&self, id: &str, boot: &str, cutoff: u64) -> Option<u64> {
        let now = crate::nodes::disk_capacity::PoolStamp::capture()?;
        if now.boot_id != boot {
            return None;
        }
        let until = self.lease(id).await?.min(cutoff);
        (until > now.boot_ms).then_some(until)
    }

    pub async fn disk_limit(&self) -> u64 {
        let limit = self.budget.lock().await.limits.disk_mi_b;
        limit.saturating_mul(disk::MIB)
    }

    async fn start(&self, id: &str) -> Result<()> {
        uuid(id)?;
        let _attempt = self.starting.lock(id).await;
        let _admission = self.admission.lock().await;
        if self.active.lock().await.contains_key(id) {
            return Ok(());
        }
        self.require_unstarted(id)?;
        if self.stop.is_cancelled() {
            return Err(Error::unavailable("Native controller is stopping."));
        }
        if self.lease(id).await.is_none() {
            return Err(Error::coded(
                409,
                crate::runner::START_LEASE_EXPIRED,
                "Native execution lease is missing or expired.",
            ));
        }
        let budget = self.budget.lock().await.clone();
        if self.active.lock().await.len() >= budget.slots {
            return Err(Error::unavailable(
                crate::nodes::disk_capacity::NATIVE_SLOT_OCCUPIED,
            ));
        }

        let plan = self.plan(id).await?;
        let run = text(&plan, "runId").to_owned();
        mode::check_plan(&*self.mode.lock().await, &plan)?;
        if !mode::administrator(&plan) {
            return Err(Error::conflict(ADMINISTRATOR_ONLY));
        }
        let resources: crate::nodes::Resources = serde_json::from_value(plan["resources"].clone())?;
        super::super::validate_launch_resources(&resources)?;
        if resources.cpu > budget.limits.cpu
            || resources.memory_mi_b > budget.limits.memory_mi_b
            || resources.disk_mi_b > budget.limits.disk_mi_b
        {
            return Err(Error::conflict(
                "Native plan exceeds the node owner's configured resource budget.",
            ));
        }
        let owner = match self.own(&run).await {
            Err(error) if error.is_conflict() => {
                // The manager may start the same conversation again elsewhere
                // only with this durable proof that nothing ran here.
                atomic_write(&self.file(id, START_REFUSAL), run.as_bytes()).await?;
                return Err(Error::coded(
                    503,
                    crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
                    error.message,
                ));
            }
            result => result?,
        };

        let mut active = self.active.lock().await;
        if self.recorded(id, "stopped") {
            return Err(Error::conflict("Attempt stopped during preparation."));
        }
        atomic_write(&self.file(id, "run"), run.as_bytes()).await?;
        atomic_write(&self.file(id, "active"), run.as_bytes()).await?;
        atomic_write(&self.file(id, "log"), b"").await?;
        let stop = self.stop.child_token();
        let control = Control::for_plan(plan.clone());
        self.environments
            .lock()
            .await
            .insert(id.into(), control.clone());
        active.insert(
            id.into(),
            Attempt {
                run,
                expires: plan["expires"].as_i64(),
                stop: stop.clone(),
                paths: None,
            },
        );
        drop(active);

        let (controller, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            let _owner = owner;
            controller.supervise(&id, plan, stop, control).await;
        });
        Ok(())
    }

    /// One attempt, copy or deletion at a time owns a conversation's files.
    pub async fn own(&self, run: &str) -> Result<crate::file_lock::Guard> {
        let root = layout::directory(&self.state, run)?;
        private_dir(&root).await?;
        crate::file_lock::exclusive(
            &root.join("owner.lock"),
            crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY_MESSAGE,
        )
    }

    async fn supervise(&self, id: &str, plan: Value, stop: CancellationToken, control: Control) {
        let result = tokio::select! {
            result = self.execute(id, &plan, stop.clone(), control.clone()) => result,
            () = self.watch_lease(id, &stop) => unreachable!("the lease watch never returns"),
        };
        // From here on no mutation of this attempt's files is admitted.
        stop.cancel();
        self.retire_environment(id, &plan, result.as_ref().err())
            .await;
        let mut reason = control
            .unstopped_uid
            .get()
            .copied()
            .map(TerminalReason::UnstoppedProcess);
        let mut code = match result {
            Ok(code) => code,
            Err(error) => {
                if error.message == TerminalReason::NativeOutputLimit.message() {
                    reason.get_or_insert(TerminalReason::NativeOutputLimit);
                }
                let message = format!("Native execution failed: {}\n", error.message);
                let _ = self.append(id, true, message.as_bytes(), false).await;
                CONTROLLER_FAILED
            }
        };
        if reason.is_some() && code == 0 {
            code = CONTROLLER_FAILED;
        }

        let mut record = json!({ "StatusCode": code, "PhysicalFinalized": true });
        if let Some(reason) = reason {
            record["TerminalReason"] = json!(reason);
        }
        let mut delay = Duration::from_secs(1);
        while let Err(error) =
            atomic_write(&self.file(id, "exit"), record.to_string().as_bytes()).await
        {
            tracing::error!(attempt = id, %error, "Native completion must be saved before releasing the attempt");
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(30));
        }
        let _ = tokio::fs::remove_file(self.file(id, "active")).await;
        self.logs.lock().await.starts.remove(id);
        self.leases.lock().await.remove(id);
        self.active.lock().await.remove(id);
        self.changed.notify_waiters();
    }

    /// Cancels the attempt when its lease or its time ends. Never returns, so
    /// that the caller always waits for the workload itself.
    async fn watch_lease(&self, id: &str, stop: &CancellationToken) {
        let expires = {
            let active = self.active.lock().await;
            active.get(id).and_then(|attempt| attempt.expires)
        };
        while !stop.is_cancelled() {
            let reason = if self.lease(id).await.is_none() {
                Some("lease_expired")
            } else if expires.is_some_and(|until| crate::config::now() >= until) {
                Some("time_limit")
            } else {
                None
            };
            if let Some(reason) = reason {
                self.record_stop(id, reason, Value::Null).await;
                stop.cancel();
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        std::future::pending().await
    }

    /// Diagnostic persistence must never prevent the workload's termination.
    pub async fn record_stop(&self, id: &str, reason: &str, usage: Value) {
        let details = json!({
            "reason": reason,
            "at": crate::config::now(),
            "usage": usage,
        });
        tracing::warn!(attempt = id, diagnostics = %details, "Native controller stopping workload");
        let record = async {
            let path = self.file(id, "stop-reason.json");
            if path.exists() {
                return;
            }
            if let Err(error) = record_stop_once(&path, &details).await {
                tracing::warn!(attempt = id, %error, "Could not persist native stop reason");
            }
            let message = format!("Native controller stopping workload: {details}\n");
            let _ = self.append(id, true, message.as_bytes(), false).await;
        };
        let _ = tokio::time::timeout(Duration::from_secs(1), record).await;
    }

    async fn retire_environment(&self, id: &str, plan: &Value, failure: Option<&Error>) {
        let Some(control) = self.environments.lock().await.remove(id) else {
            return;
        };
        // Seals the control under the same lock as a dispatch.
        if plan["nativeRecoveryBeforeBootMs"].is_null()
            && let Some(turn) = plan["turnId"].as_str()
            && control.seal_native_admission(Some(turn)).await
        {
            let reason = control.no_start_reason(failure).await;
            let _ = self.record_refusal(id, turn, &reason).await;
        }
        let message = failure.map_or_else(
            || "Execution environment stopped.".to_owned(),
            |error| error.message.clone(),
        );
        control.fail(message).await;
    }

    /// Durable proof that a turn never reached the agent.
    pub async fn record_no_start(&self, id: &str, turn: &str) -> Result<()> {
        use crate::background_jobs::controller::NATIVE_NO_START;

        self.record_refusal(id, turn, NATIVE_NO_START).await
    }

    async fn record_refusal(&self, id: &str, turn: &str, reason: &str) -> Result<()> {
        use crate::background_jobs::controller::{
            NATIVE_RECOVERY_REFUSAL_FILE, record_native_recovery_refusal,
        };

        let _ledger = self.starting.lock(&format!("refusals/{id}")).await;
        record_native_recovery_refusal(
            &self.file(id, NATIVE_RECOVERY_REFUSAL_FILE),
            id,
            turn,
            reason,
            false,
        )
        .await
    }

    /// Appends one record to the attempt's log. Only workload output counts
    /// against the budget; a diagnostic still explains why it was exceeded.
    pub async fn append(&self, id: &str, stderr: bool, bytes: &[u8], workload: bool) -> Result<()> {
        let logs = self.logs.lock().await;
        let mut file = tokio::fs::OpenOptions::new()
            .append(true)
            .open(self.file(id, "log"))
            .await?;
        let start = logs.starts.get(id).copied().unwrap_or(0);
        let length = file.metadata().await?.len();
        if workload && (length.saturating_sub(start) > MAX_LOG || length > MAX_ATTEMPT_LOG) {
            return Err(Error::bad(TerminalReason::NativeOutputLimit.message()));
        }
        let event = Event::Output {
            stderr,
            data: STANDARD.encode(bytes),
        };
        wire::write(&mut file, &event).await?;
        drop(logs);
        self.changed.notify_waiters();
        Ok(())
    }

    pub async fn turn_started(
        &self,
        id: &str,
        control: &Control,
        turn: &str,
        observed: tokio::time::Instant,
    ) -> Result<()> {
        let mut logs = self.logs.lock().await;
        let length = tokio::fs::metadata(self.file(id, "log")).await?.len();
        control.begin_observed(turn, length, observed).await?;
        logs.starts.insert(id.into(), length);
        Ok(())
    }

    pub async fn turn_finished(
        &self,
        id: &str,
        control: &Control,
        turn: &str,
        code: i32,
    ) -> Result<()> {
        let mut logs = self.logs.lock().await;
        let length = tokio::fs::metadata(self.file(id, "log")).await?.len();
        control.finished(id, turn, code, length).await?;
        logs.starts.insert(id.into(), length);
        Ok(())
    }

    /// Stops an attempt, or prevents one that has not started, and waits until
    /// its processes are gone.
    async fn stop_attempt(&self, id: &str, turn: Option<&str>, reason: &str) -> Result<()> {
        use crate::background_jobs::controller::{
            STOPPED_TURN_RECEIPT_FILE, UNSTARTED_TURN_FILE, record_unregistered_turn,
        };

        uuid(id)?;
        let written = tokio::time::timeout(
            Duration::from_secs(1),
            atomic_write(&self.file(id, "stopped"), b"1"),
        )
        .await;
        // Registration publishes the control while it holds the active lock.
        let (attempt, control) = {
            let active = self.active.lock().await;
            let attempt = active.get(id).map(|attempt| attempt.stop.clone());
            (attempt, self.environments.lock().await.get(id).cloned())
        };
        // A dropped request must still stop the workload.
        let _stop_on_drop = attempt.clone().map(CancellationToken::drop_guard);
        if !matches!(written, Ok(Ok(()))) {
            return Err(Error::unavailable(
                "Could not persist the native stop marker.",
            ));
        }

        let unregistered = attempt.is_none() && self.never_registered(id);
        let unstarted = match &control {
            Some(control) => control.seal_native_admission(turn).await,
            None => unregistered,
        };
        if let Some(turn) = turn
            && unstarted
        {
            // The stop can precede the retirement of a failed environment.
            let _ = match &control {
                Some(control) => {
                    let reason = control.no_start_reason(None).await;
                    self.record_refusal(id, turn, &reason).await
                }
                None => self.record_no_start(id, turn).await,
            };
        }
        if !self.stop.is_cancelled() {
            let path = self.file(id, UNSTARTED_TURN_FILE);
            if let Some(control) = control {
                let finished = self.file(id, STOPPED_TURN_RECEIPT_FILE);
                control
                    .drain_antigravity_stop_to(&path, &finished, turn)
                    .await;
            } else if unregistered && let Ok(plan) = self.plan(id).await {
                record_unregistered_turn(&path, &plan, turn).await;
            }
        }
        if let Some(stop) = attempt {
            if !stop.is_cancelled() {
                self.record_stop(id, reason, Value::Null).await;
            }
            stop.cancel();
        }
        self.wait_stopped(id).await
    }

    async fn wait_stopped(&self, id: &str) -> Result<()> {
        let stopped = async {
            loop {
                let changed = self.changed.notified();
                if !self.active.lock().await.contains_key(id) {
                    return;
                }
                let _ = tokio::time::timeout(Duration::from_millis(250), changed).await;
            }
        };
        tokio::time::timeout(STOP_WAIT, stopped)
            .await
            .map_err(|_| Error::unavailable("Native execution has not finished stopping."))
    }

    async fn stop_all(&self, reason: &'static str) -> Result<()> {
        let active: Vec<_> = self.active.lock().await.keys().cloned().collect();
        let mut stopping = tokio::task::JoinSet::new();
        for id in active {
            let controller = self.clone();
            stopping.spawn(async move { controller.stop_attempt(&id, None, reason).await });
        }
        let mut result = Ok(());
        while let Some(stopped) = stopping.join_next().await {
            result = result.and(stopped.map_err(Error::internal)?);
        }
        result
    }

    async fn change_mode(&self, value: Value) -> Result<mode::State> {
        let request = mode::request(value)?;
        let _admission = self.admission.lock().await;
        let previous = self.mode.lock().await.clone();
        if previous.confirmed == request && previous.status != Status::Pending {
            return Ok(previous);
        }
        // Plans of the previous generation are refused from here on.
        let mut pending = previous.pending(request.clone());
        *self.mode.lock().await = pending.clone();
        self.save_mode(&pending).await?;
        let state = match self.stop_all("mode_changed").await {
            Ok(()) => offered(request),
            Err(error) => {
                pending.fail(error.message);
                pending
            }
        };
        self.save_mode(&state).await?;
        *self.mode.lock().await = state.clone();
        Ok(state)
    }

    async fn save_mode(&self, state: &mode::State) -> Result<()> {
        let bytes = serde_json::to_vec(state)?;
        let saved = atomic_write(&self.state.join(mode::FILE), &bytes).await;
        if let Err(error) = &saved {
            self.mode.lock().await.fail(error.message.clone());
        }
        saved
    }
}

/// Everything a plan must satisfy before any of its paths is used.
fn check_plan(plan: &Value, id: &str, data: &Path) -> Result<()> {
    let guest = Path::new(text(plan, "guestDataRoot"));
    let mut checked = plan.clone();
    for import in checked["imports"]
        .as_array_mut()
        .ok_or_else(|| Error::bad("Missing native imports."))?
    {
        let relative = Path::new(text(import, "source"))
            .strip_prefix(data)
            .map_err(|_| Error::bad("Native seed outside node storage."))?;
        import["source"] = super::paths::spelled(&guest.join(relative)).into();
    }
    crate::runner::validate_plan(&Plan::new(checked), id, guest)?;
    let typed = Plan::new(plan.clone());
    if plan["backend"] != "native"
        || !typed.node_lease_required()
        || (!plan["nativeRecoveryBeforeBootMs"].is_null()
            && uuid(text(plan, "nativeRecoveryBootId")).is_err())
        || plan.get("command").is_some()
    {
        return Err(Error::bad(
            "Native execution requires an explicit managed plan and lease.",
        ));
    }
    let root = Path::new(text(plan, "projectRoot"));
    let run = guest.join("runs").join(typed.run_id());
    if !root.starts_with(&run) || root == run || !typed.cwd().starts_with(root) {
        return Err(Error::bad("Invalid native project root."));
    }
    Ok(())
}

/// The previous process ended every workload it owned. Nothing proves that an
/// interrupted turn succeeded or that its last output was saved.
async fn recover_attempts(state: &Path) -> Result<()> {
    let mut entries = tokio::fs::read_dir(state).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if path
            .extension()
            .is_none_or(|extension| extension != "active")
        {
            continue;
        }
        let exit = path.with_extension("exit");
        if !exit.try_exists()? {
            atomic_write(&exit, CONTROLLER_INTERRUPTED.to_string().as_bytes()).await?;
        }
        tokio::fs::remove_file(path).await?;
    }
    Ok(())
}

pub async fn serve(stop: CancellationToken) -> Result<()> {
    let data = crate::nodes::node_data_dir();
    let state = super::super::state_dir();
    for directory in [&data, &state, &layout::data_root(&state)] {
        private_dir(directory).await?;
        let resolved = tokio::fs::canonicalize(directory).await?;
        if !directory.is_absolute() || !crate::platform::fs::same_path(&resolved, directory) {
            return Err(Error::bad(
                "Native storage must use a canonical absolute directory.",
            ));
        }
    }
    let _lock = crate::file_lock::exclusive(
        &state.join("controller.lock"),
        "Another native controller owns this storage.",
    )?;
    disk::recover_exports(&state).await?;
    recover_attempts(&state).await?;
    disk::recover_preparations(&data, &state)?;
    let budget_path = state.join(crate::microvm::budget::FILE);
    let budget = load_budget(&budget_path).await?;
    atomic_write(&budget_path, &serde_json::to_vec(&budget_record(&budget))?).await?;
    let loaded = mode::load(&state).await?;
    let mode = offered(loaded.confirmed);

    let controller = Controller {
        data,
        state,
        budget: Arc::new(Mutex::new(budget)),
        active: Arc::default(),
        environments: Arc::default(),
        stop: stop.clone(),
        leases: Arc::default(),
        admission: Arc::default(),
        starting: Arc::default(),
        storage_policy: crate::storage::policy::Control::default(),
        mode: Arc::new(Mutex::new(mode)),
        logs: Arc::default(),
        changed: Arc::default(),
        usage: Arc::default(),
    };
    let sampler = tokio::spawn(controller.clone().sample_usage());
    // A marker without a pipe belongs to a process that ended abruptly.
    let socket = controller.state.join("controller.sock");
    match tokio::fs::remove_file(&socket).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let listener = crate::platform::net::UnixListener::bind(&socket)?;
    let router = Router::new()
        .fallback(any(routes::handler))
        .with_state(controller.clone());
    // Requests can still observe results while the workloads stop.
    let served = CancellationToken::new();
    let closing = served.clone();
    let mut server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(closing.cancelled_owned())
            .await
    });
    let result = tokio::select! {
        () = stop.cancelled() => None,
        result = &mut server => {
            stop.cancel();
            Some(result)
        }
    };
    let drained = controller.stop_all("controller_shutdown");
    if !matches!(
        tokio::time::timeout(Duration::from_secs(30), drained).await,
        Ok(Ok(()))
    ) {
        tracing::error!("Native shutdown left a retained recovery marker");
    }
    sampler.abort();
    served.cancel();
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
    Ok(())
}

#[cfg(test)]
mod tests;
