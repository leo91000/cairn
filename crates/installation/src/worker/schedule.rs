use super::{
    Admission, Worker, audit,
    checkpoint::{RunCheckpoint, Settled},
};
use crate::{
    accounts::Lease,
    admission_priority::{Before, Owed},
    chats::fallback::{self, Cause, Outcome},
    config::now,
    error::{Error, Result},
    execution,
    provider::Provider,
    recovery,
    run_status::RunStatus,
    runs::QueuedRun,
    service::{Service, run_projects},
    store::{Db, Store},
    validation::text,
};
use cairn_contracts::EventKind;
use cairn_contracts::ExecutionState;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const MAINTENANCE_INTERVAL_MS: i64 = 3_600_000;
const DAY_MS: i64 = 86_400_000;
const RECOVERY_WAIT_REASON: &str = "Waiting for the previous execution to stop before recovery.";

pub(super) const RETRY_AFTER_STOP: &str = "Execution interrupted. Once the previous process stops, Cairn will retry automatically if time remains and it is safe to resume.";
const EXPIRED_RECOVERY_WAIT: &str = "Time limit reached. Waiting for the previous process to stop.";

pub(super) fn preserve_recovery_notice(reason: &str) -> bool {
    reason.starts_with(CAPACITY_WAIT_REASON)
        || matches!(reason, RETRY_AFTER_STOP | EXPIRED_RECOVERY_WAIT)
}

/// Starts the reason of a run that stays queued until a node has room for it.
pub(crate) const CAPACITY_WAIT_REASON: &str = "Waiting for capacity.";

/// A query-only Store reader owns one connection on its own thread. SQLite's
/// data_version is comparable only on that same connection and changes on
/// commits from other connections, even before Store subscribers are notified.
#[derive(Default)]
struct HostCapacity {
    readers: HashMap<std::thread::ThreadId, HostCount>,
}

struct HostCount {
    version: i64,
    active: HashSet<String>,
    hosts: usize,
}

impl HostCapacity {
    fn count(&mut self, db: &Db<'_>, s: &Service, active: HashSet<String>) -> Result<usize> {
        let reader = std::thread::current().id();
        let version =
            db.0.prepare_cached("PRAGMA data_version")?
                .query_row([], |row| row.get::<_, i64>(0))?;
        if let Some(previous) = self.readers.get(&reader)
            && previous.version == version
            && previous.active == active
        {
            return Ok(previous.hosts);
        }

        let mut hosts = 0;
        for id in &active {
            if !execution::uses_vm(&db.active_scheduling_run(id)?, &s.config) {
                hosts += 1;
            }
        }
        self.readers.insert(
            reader,
            HostCount {
                version,
                active,
                hosts,
            },
        );
        Ok(hosts)
    }

    async fn full(&mut self, worker: &Worker, s: &Arc<Service>) -> Result<bool> {
        let active = worker
            .active
            .lock()
            .await
            .keys()
            .cloned()
            .collect::<HashSet<_>>();
        if active.len() < s.config.concurrency {
            return Ok(false);
        }

        let mut cache = std::mem::take(self);
        let service = s.clone();
        let (updated, hosts) = s
            .store
            .read_snapshot(move |db| {
                let hosts = cache.count(db, &service, active)?;
                Ok((cache, hosts))
            })
            .await?;
        *self = updated;
        Ok(hosts >= s.config.concurrency)
    }
}

/// What a scheduling pass learned from the turns it already tried.
#[derive(Default)]
struct Pass {
    projects: HashSet<String>,
    /// People whose turn found no capacity.
    refused: Vec<String>,
    /// People who prepare next: another person's turn prepares, or a slot was just freed.
    next: Vec<String>,
    /// Background turns that found their lane busy. A person who comes later in the pass
    /// is behind them.
    deferred: Vec<String>,
    /// Those that could start, with the node that each would take.
    ahead: Vec<(String, String)>,
}

impl Worker {
    pub async fn tick(self: &Arc<Self>, s: &Arc<Service>) -> Result<()> {
        let Ok(_tick) = self.tick_lock.try_lock() else {
            return Ok(());
        };
        if s.shutdown.is_cancelled() {
            return Ok(());
        }
        self.initialize(s).await?;
        self.maintain(s).await?;
        let active = self
            .active
            .lock()
            .await
            .keys()
            .cloned()
            .collect::<HashSet<_>>();
        let provider_active = self.provider_active(&active).await;
        crate::chats::coding_agent::tick(s, &active).await?;
        // Parked turns must release any pre-crash execution independently
        // of their wakeup and of admission capacity for new processes.
        for state in s.store.read(|db| db.active_run_states()).await? {
            let run_id = state.chat_id.as_str();
            if state.status == RunStatus::Waiting
                && state.recovery_pending
                && !active.contains(run_id)
            {
                let key = run_id.to_owned();
                if s.store
                    .read(move |db| crate::environment_expiration::pending(db, &key))
                    .await?
                {
                    continue;
                }
                let preparation = self.run_preparation_lock(run_id).await;
                let _preparation = preparation.lock().await;
                recover_or_wait(s, &s.store.run(run_id).await?).await?;
            }
        }
        crate::waits::tick_groups(s, &provider_active).await?;
        s.chat_tick(&provider_active).await?;
        if s.shutdown.is_cancelled() || s.store.kv("deployment-lease").await?.is_some() {
            return Ok(());
        }
        let service = s.clone();
        let (queued, projects) = s
            .store
            .read_snapshot(move |db| {
                let mut queued = db.queued_run_candidates()?;
                order_queue(db, &service, &mut queued, &active)?;
                let mut projects = HashSet::new();
                if queued
                    .iter()
                    .any(|queued| !execution::uses_vm(&queued.run, &service.config))
                {
                    for id in active {
                        projects.extend(locked_projects(&service, &db.active_scheduling_run(&id)?));
                    }
                }
                Ok((queued, projects))
            })
            .await?;

        let mut pass = Pass {
            projects,
            ..Default::default()
        };
        let mut capacity = HostCapacity::default();
        for queued in queued {
            if !execution::uses_vm(&queued.run, &s.config) && capacity.full(self, s).await? {
                continue;
            }
            self.try_launch(s, queued, &mut pass).await?;
        }
        Ok(())
    }

    /// Hourly pruning of expired keys and old audit entries.
    async fn maintain(&self, s: &Service) -> Result<()> {
        if now() - self.maintenance.load(Ordering::Relaxed) <= MAINTENANCE_INTERVAL_MS {
            return Ok(());
        }
        s.store
            .write(|db| {
                db.0.execute("DELETE FROM kv WHERE expires IS NOT NULL AND expires<=?", [now()])?;
                db.0.execute("DELETE FROM audit WHERE created_at<?", [now() - 90 * DAY_MS])?;
                db.0.execute("DELETE FROM exclusive_reservations WHERE state IN ('released','failed','expired') AND created_at<?", [now() - 30 * DAY_MS])?;
                Ok(())
            })
            .await?;
        self.maintenance.store(now(), Ordering::Relaxed);
        Ok(())
    }

    /// Starts `run` when it is queued, its projects are free and an account is available.
    async fn try_launch(
        self: &Arc<Self>,
        s: &Arc<Service>,
        queued: QueuedRun,
        pass: &mut Pass,
    ) -> Result<()> {
        let QueuedRun { state, run, turn } = queued;
        let run_id = state.chat_id.clone();
        if locked_projects(s, &run).any(|project| pass.projects.contains(&project)) {
            return Ok(());
        }

        // Preparation can leave the durable status queued until the launch completes.
        // Its existing reservation must keep owning the execution and its stop token.
        if self.active.lock().await.contains_key(&run_id) {
            // A held environment can take this turn now instead of at its next poll.
            self.wake_held(&run_id).await;
            return Ok(());
        }

        if state.cancel_requested_at.is_some() {
            let pending_id = run_id.clone();
            if s.store
                .read(move |db| {
                    Ok(
                        crate::chats::coding_agent::pending_for_run(db, &pending_id)?
                            || crate::environment_expiration::pending(db, &pending_id)?,
                    )
                })
                .await?
            {
                return Ok(());
            }
        }
        let run_preparation = self.run_preparation_lock(&run_id).await;
        let _run_preparation = run_preparation.lock_owned().await;
        let current_id = run_id.clone();
        let Some(record) = s.store.read(move |db| db.run_record(&current_id)).await? else {
            return Ok(());
        };

        let state = record.state.clone();
        let run = record.wire()?;
        let state = &state;
        let recovering = state.recovery_pending;
        let checkpoint = RunCheckpoint::load(&s.store, &run_id).await?;
        let launched = checkpoint.as_ref().is_some_and(RunCheckpoint::launched);
        // A recovering run may still own its workspace, so keep it reserved even
        // when it cannot start in this pass.
        if recovering || launched {
            pass.projects.extend(locked_projects(s, &run));
        }
        if recovering
            && state.cancel_requested_at.is_none()
            && checkpoint
                .as_ref()
                .is_some_and(RunCheckpoint::needs_codex_close_recovery)
        {
            // Closing a managed environment can wait for host sync. Own this
            // run and its workspace while other scheduler ticks can proceed.
            let mut active = self.active.lock().await;
            if s.shutdown.is_cancelled() || active.contains_key(&run_id) {
                return Ok(());
            }
            active.insert(run_id.clone(), CancellationToken::new());
            drop(active);
            let service = s.clone();
            self.spawn_recovery(async move {
                let recovery = recover_codex_close(&service, &run).await;
                drop(_run_preparation);
                service.worker.active.lock().await.remove(&run_id);
                match recovery {
                    Ok(true) => service.worker.notify(),
                    // A pending fence is retried by the regular scheduler tick.
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(run_id, message = %error.message, "Codex close recovery failed");
                    }
                }
            });
            return Ok(());
        }
        if recovering && !recover_or_wait(s, &run).await? {
            return Ok(());
        }
        if !recovering
            && checkpoint
                .as_ref()
                .and_then(|saved| saved.native_resume)
                .is_some_and(super::checkpoint::NativeResume::preparation_expired)
        {
            let id = run_id.clone();
            s.store
                .transaction(move |db| expire_native_preparation(db, &id))
                .await?;
            return Ok(());
        }
        let eligibility_id = run_id.clone();
        if !s
            .store
            .read(move |db| eligible_run(db, &eligibility_id))
            .await?
        {
            return Ok(());
        }
        let current = s.store.run_state(&run_id).await?;
        if current.status != RunStatus::Queued
            || crate::run_retry::Retry::waiting(current.retry.as_ref(), now())
        {
            return Ok(());
        }
        if super::retry::expire(s, &run_id).await? {
            return Ok(());
        }
        // Avoid reserving a node or leasing an account for a blocked successor.
        // Registration checks again under the lock after preparation.
        {
            let active = self.active.lock().await;
            if !self
                .has_capacity(s, &run_id, active.keys().cloned().collect())
                .await?
            {
                drop(active);
                return report_capacity_wait(
                    s,
                    &current,
                    "The concurrent task limit for this delegation tree has been reached.",
                    Vec::new(),
                )
                .await;
            }
        }
        // Serialize only the preparation window, until placement has reserved
        // the node slot. Running VMs use node slots without a global ceiling.
        // A background run that prepares its workspace does not hold up a person's
        // admission, unless both could need the same last slot.
        let mut before = Before::default();
        let preparation = if execution::uses_vm(&run, &s.config) {
            let (lane, other) = if turn.person() {
                (&self.person_preparation, &self.preparation)
            } else {
                (&self.preparation, &self.person_preparation)
            };
            let Ok(guard) = lane.clone().try_lock_owned() else {
                tracing::info!(
                    target: "cairn_performance",
                    operation = "manager_admission",
                    id = crate::performance::identity(&run_id),
                    phase = "preparation_lock",
                    event = "deferred"
                );
                if turn.person() {
                    pass.next.push(run_id);
                } else {
                    pass.deferred.push(run_id);
                }
                return Ok(());
            };
            if turn.person() {
                if !pass.deferred.is_empty() {
                    let deferred = std::mem::take(&mut pass.deferred);
                    let ahead = crate::nodes::placement::destinations(s, deferred).await?;
                    pass.ahead.extend(ahead);
                }
                before.deferred.clone_from(&pass.ahead);
            }
            // Only this pass starts preparations, so the other can only end from here.
            let mut preparing = self.preparing.lock().unwrap();
            preparing[usize::from(turn.person())].clone_from(&run_id);
            if other.try_lock().is_err() {
                before
                    .preparing
                    .push(preparing[usize::from(!turn.person())].clone());
            }
            drop(preparing);
            if !turn.person() {
                before.preparing.extend(pass.next.iter().cloned());
            }
            Some(guard)
        } else {
            None
        };
        let mut timing =
            crate::performance::Operation::new("manager_admission", &run_id, "capacity_check");
        // Waiting here keeps the account free and retries on every tick.
        if execution::uses_vm(&run, &s.config) {
            let current = s.store.run(&run_id).await?;
            let promised = !before.is_empty();
            let mut checked = crate::nodes::placement::check_after(s, &current, before).await;
            if promised && checked.as_ref().is_err_and(Error::is_unavailable) {
                let alone = crate::nodes::placement::check(s, &current).await;
                if alone.is_ok() && turn.person() {
                    // Without the slot promised to a background turn, this run could start.
                    // The preparation in the other lane wakes the scheduler when it ends,
                    // and so does an idle environment that gives way.
                    if let Err(error) = checked {
                        let nodes = error.capacity_nodes.map(Vec::from).unwrap_or_default();
                        self.release_idle_nodes(&nodes).await;
                    }
                    pass.refused.push(run_id);
                    return Ok(());
                }
                // Background work reports the slots kept for the people before it.
                if alone.is_err() {
                    checked = alone;
                }
            }
            if let Err(error) = checked
                && error.is_unavailable()
            {
                if turn.person() {
                    pass.refused.push(run_id.clone());
                }
                // A full, offline or maintained node keeps its environment: it waits.
                // One kept only for a possible next message on it gives way.
                let nodes = error.capacity_nodes.map(Vec::from).unwrap_or_default();
                self.release_idle_nodes(&nodes).await;
                return report_capacity_wait(
                    s,
                    &s.store.run_state(&run_id).await?,
                    &error.message,
                    nodes,
                )
                .await;
            }
            // A slot freed since this pass refused it to a person is theirs.
            if !turn.person()
                && !pass.refused.is_empty()
                && let Some(person) =
                    crate::nodes::placement::first_ready(s, pass.refused.clone()).await?
            {
                pass.refused.retain(|refused| *refused != person);
                pass.next.push(person);
                self.notify();
                return Ok(());
            }
        }
        let provider = Provider::of_run(&run)?;
        timing.next("account_acquire");
        let model = text(&run["snapshot"]["agent"], "model");
        let speed = text(&run["snapshot"]["agent"], "speed");
        let previous = checkpoint.as_ref().and_then(|saved| {
            (saved.turn_pending == Some(true) && saved.codex_quota == Some(true))
                .then_some(state.account_id.as_deref())
                .flatten()
        });
        let account = match s
            .accounts
            .acquire_for_resume(s, &run_id, provider, model, speed, previous)
            .await
        {
            // Without managed accounts the turn relies on the login of the host, if any.
            Ok(None) => {
                match fallback::start(s, &run_id, Cause::Waiting).await? {
                    Outcome::Started => return Ok(()),
                    Outcome::Unavailable(reason) => {
                        // It ends with its coding agent's own error, which clients recognize.
                        let id = run_id.clone();
                        s.store
                            .transaction(move |db| db.event(&id, &EventKind::Status, &reason, None))
                            .await?;
                    }
                    Outcome::Unchanged => {}
                }
                None
            }
            Ok(account) => account,
            Err(error) if error.is_conflict() => {
                let error = match fallback::start(s, &run_id, Cause::Waiting).await? {
                    Outcome::Started => return Ok(()),
                    Outcome::Unavailable(reason) => {
                        Error::conflict(format!("{} {reason}", error.message))
                    }
                    Outcome::Unchanged => error,
                };
                return report_account_wait(s, state, provider, &error).await;
            }
            Err(error) => return report_account_wait(s, state, provider, &error).await,
        };
        let cancel = CancellationToken::new();
        match self.register(s, &run, cancel.clone()).await {
            Ok(true) => {}
            result => {
                if let Some(account) = account {
                    s.accounts.release(s, &account).await?;
                }
                return result.map(|_| ());
            }
        }
        pass.projects.extend(locked_projects(s, &run));
        timing.next("launch");
        let worker = self.clone();
        let s = s.clone();
        self.tasks.spawn(async move {
            run_to_completion(
                &s,
                run,
                Admission {
                    account,
                    preparation,
                },
                cancel,
            )
            .await;
            {
                let mut active = worker.active.lock().await;
                worker
                    .deferred_cleanup_observers
                    .lock()
                    .await
                    .live_handoffs
                    .remove(&run_id);
                worker.resuming.lock().await.remove(&run_id);
                worker.owner_left(&mut active, &run_id).await;
            }
            worker.job_contexts.lock().await.remove(&run_id);
            worker.notify();
            worker.notify_retirement();
        });
        timing.finish();
        Ok(())
    }

    // Called with active locked, serializing both fresh launches and retained resumes.
    async fn reserved_providers(&self, active: HashSet<String>) -> HashSet<String> {
        let mut providers = self.provider_active(&active).await;
        providers.extend(self.resuming.lock().await.iter().cloned());
        providers
    }

    async fn has_capacity(&self, s: &Service, id: &str, active: HashSet<String>) -> Result<bool> {
        let providers = self.reserved_providers(active).await;
        let chat = id.to_owned();
        s.store
            .read(move |db| crate::delegation::tree::can_launch(db, &chat, &providers))
            .await
    }

    pub(super) async fn reserve_resume(&self, s: &Service, id: &str) -> Result<bool> {
        let active = self.active.lock().await;
        if !self
            .has_capacity(s, id, active.keys().cloned().collect())
            .await?
        {
            return Ok(false);
        }
        self.resuming.lock().await.insert(id.to_owned());
        Ok(true)
    }

    /// Rechecks persisted eligibility under the cancellation/cleanup lock before admission.
    async fn register(
        &self,
        s: &Service,
        prepared: &Value,
        cancel: CancellationToken,
    ) -> Result<bool> {
        let run_id = text(prepared, "chatId");
        let mut active = self.active.lock().await;
        if s.shutdown.is_cancelled() || active.contains_key(run_id) {
            return Ok(false);
        }
        let id = run_id.to_owned();
        let providers = self
            .reserved_providers(active.keys().cloned().collect())
            .await;
        let expected_agent = prepared["snapshot"]["agent"].clone();
        let expected_message = crate::waits::execution_id(prepared).clone();
        let eligible = s
            .store
            .transaction(move |db| {
                if !eligible_run(db, &id)? || super::retry::expire_in(db, &id)? {
                    return Ok(false);
                }
                let current = db
                    .run(&id)?
                    .ok_or_else(|| Error::not_found("Run not found"))?;
                // Account preparation can outlive cancellation, merge and resume.
                // Its account and captured execution belong to this exact selection.
                Ok(crate::delegation::tree::can_launch(db, &id, &providers)?
                    && current["snapshot"]["agent"] == expected_agent
                    && *crate::waits::execution_id(&current) == expected_message)
            })
            .await?;
        if !eligible {
            return Ok(false);
        }
        active.insert(run_id.to_owned(), cancel);
        Ok(true)
    }
}

/// Puts people's turns first, without starving background work.
fn order_queue(
    db: &Db<'_>,
    s: &Service,
    queue: &mut [QueuedRun],
    active: &HashSet<String>,
) -> Result<()> {
    let hosted = |run: &Value| !execution::uses_vm(run, &s.config);
    crate::admission_priority::order(
        queue,
        |queued| queued.turn,
        || {
            let mut host = Vec::new();
            for id in active {
                if hosted(&db.active_scheduling_run(id)?) {
                    host.push(id.clone());
                }
            }
            Owed::load(
                db,
                &host,
                s.config.concurrency,
                !s.config.runner_url.is_empty(),
            )
        },
        |owed, queued| owed.covers(db, &queued.state.chat_id, hosted(&queued.run)),
    )
}

fn eligible_run(db: &Db<'_>, id: &str) -> Result<bool> {
    let Some(record) = db.run_record(id)? else {
        return Ok(false);
    };
    // The next environment waits until the previous one is fenced and its local files retired.
    if record.state.status != RunStatus::Queued
        || record.state.cancel_requested_at.is_some()
        || crate::environment_expiration::admission_blocked(db, id)?
    {
        return Ok(false);
    }
    let checkpoint = RunCheckpoint::load_in(db, id)?;
    if checkpoint
        .as_ref()
        .is_some_and(|saved| saved.native_history.is_some())
        && crate::chats::conversation(db, id)?.paused
    {
        return Ok(false);
    }
    let at = now();
    if let Some(saved) = checkpoint
        && let Some(deadline) = saved.capacity_retry_at.filter(|deadline| *deadline > at)
    {
        // Only the longer controller delay can be shortened. Never spend the
        // same report again if a second preparation fails before runner binding.
        if deadline - at <= super::execution::MEASUREMENT_RETRY_MS {
            return Ok(false);
        }
        let wait_started = deadline - super::execution::CONTROLLER_CAPACITY_RETRY_MS;
        let Some(reason) = record
            .state
            .account_wait_reason
            .as_deref()
            .filter(|s| super::disk_wait(s).is_some())
        else {
            return Ok(false);
        };
        let observed_after = saved
            .native_preparation_refused_at
            .unwrap_or(wait_started)
            .max(wait_started);
        let mut nodes = record.capacity_nodes();
        if nodes.is_empty() && saved.native_preparation_refused_at.is_some() {
            nodes.extend(saved.node_id.clone().flatten());
        }
        let mut refreshed = false;
        for id in super::disk_wait::disk_candidates(reason, nodes) {
            if let Some(node) = db.node(&id)? {
                let captured_at =
                    if node.capabilities.backend == cairn_contracts::NodeBackend::Native {
                        node.disk_capacity.map(|sample| sample.captured_at)
                    } else {
                        node.last_seen
                    };
                if captured_at.is_some_and(|sample| sample > observed_after && sample <= at) {
                    refreshed = true;
                    break;
                }
            }
        }
        if !refreshed {
            return Ok(false);
        }
    }
    match crate::conversation_lifecycle::require_active_run(db, id) {
        Ok(()) => Ok(true),
        Err(error) if error.is_conflict() => Ok(false),
        Err(error) => Err(error),
    }
}

async fn run_to_completion(
    s: &Arc<Service>,
    run: Value,
    admission: Admission,
    cancel: CancellationToken,
) {
    let run_id = text(&run, "chatId").to_owned();
    let Err(error) = super::execution::execute(s, run, admission, cancel).await else {
        return;
    };
    // Keep the slot occupied until recovery is durable. A transient
    // disk/database failure must not strand a running record or
    // launch a second process before the previous one is fenced.
    loop {
        if s.worker
            .deferred_cleanup_observers
            .lock()
            .await
            .has_handoff(&run_id)
        {
            // The exact fenced checkpoint is already owned by deferred
            // recovery. A later housekeeping error does not requeue it.
            break;
        }
        let result = match s.accounts.lease(s, &run_id).await {
            Ok(lease) => requeue_after_error(&s.store, &run_id, lease).await,
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => break,
            Err(error) => {
                tracing::warn!(run_id = %run_id, error = %error, "Could not requeue run after a worker error");
            }
        }
        tokio::select! {
            () = s.shutdown.cancelled() => break,
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
    let detail = json!({ "runId": run_id, "message": error.message });
    audit(&s.store, "worker.execution_failed", detail).await;
}

/// Projects whose checkouts a run holds on this host; VM runs work on their own disk.
fn locked_projects(s: &Service, run: &Value) -> impl Iterator<Item = String> {
    let projects = if execution::uses_vm(run, &s.config) {
        Vec::new()
    } else {
        run_projects(run)
    };
    projects
        .into_iter()
        .map(|project| text(&project, "id").to_owned())
}

pub(super) async fn report_account_wait(
    s: &Service,
    run: &ExecutionState,
    provider: Provider,
    error: &Error,
) -> Result<()> {
    let run_id = run.chat_id.clone();
    if run.account_wait_reason.as_deref() == Some(error.message.as_str()) {
        return s
            .store
            .transaction(move |db| {
                crate::nodes::disk_capacity::pause_reclamation_measurement_for_account(db, &run_id)
            })
            .await;
    }
    // Clients offer Connections when the wait needs the user.
    let required = s
        .accounts
        .needs_attention(s, provider)
        .await?
        .then_some(provider);
    let patch = crate::runs::RunChanges {
        account_wait_reason: Some(Some((error.message).to_owned())),
        account_required: Some(required.map(Into::into)),
        ..Default::default()
    };
    let message = error.message.clone();
    s.store
        .transaction(move |db| {
            crate::nodes::disk_capacity::pause_reclamation_measurement_for_account(db, &run_id)?;
            db.change_run(&run_id, patch)?;
            db.event(&run_id, &EventKind::Status, &message, None)
        })
        .await
}

/// A controller can refuse an already placed start between heartbeats.
/// Keep its canonical reason and identify the selected node for the reader.
pub(super) fn controller_wait_detail(
    db: &Db<'_>,
    saved: &RunCheckpoint,
    detail: &str,
) -> Result<String> {
    let Some(node) = saved.node_id.as_ref().and_then(Option::as_deref) else {
        return Ok(detail.to_owned());
    };
    let name = db
        .node(node)?
        .map_or_else(|| node.to_owned(), |record| record.name);
    Ok(format!("{detail} Selected node: {name}."))
}

/// Shows why `run` waits for a node. Updated figures replace the reason
/// without adding another status event.
pub(super) async fn report_capacity_wait(
    s: &Service,
    run: &ExecutionState,
    detail: &str,
    nodes: Vec<String>,
) -> Result<()> {
    let run_id = run.chat_id.clone();
    let detail = detail.to_owned();
    s.store
        .transaction(move |db| report_capacity_wait_in(db, &run_id, &detail, nodes))
        .await
}

pub(super) fn report_capacity_wait_in(
    db: &Db<'_>,
    run_id: &str,
    detail: &str,
    nodes: Vec<String>,
) -> Result<()> {
    let current = db
        .run_record(run_id)?
        .ok_or_else(|| Error::not_found("Run not found"))?;
    if current.state.cancel_requested_at.is_some() || current.state.status != RunStatus::Queued {
        return Ok(());
    }
    let previous = current.state.account_wait_reason.as_deref();
    let old = current.capacity_nodes();
    let (reason, nodes) = super::disk_wait::capacity_update(previous, &old, detail, nodes);
    if previous == Some(&reason) && old == nodes {
        return Ok(());
    }
    let changed_figures = previous.is_some_and(|s| s.starts_with(CAPACITY_WAIT_REASON));
    db.change_run(
        run_id,
        crate::runs::RunChanges {
            account_wait_reason: Some(Some(reason.clone())),
            account_required: Some(None),
            boundary: Some(json!({ "capacityNodes": nodes })),
            ..Default::default()
        },
    )?;
    if !changed_figures {
        db.event(run_id, &EventKind::Status, &reason, None)?;
    }
    Ok(())
}

/// Returns whether a recovering run may launch again now.
async fn recover_or_wait(s: &Service, run: &Value) -> Result<bool> {
    if let Ok(ready) = recover(s, run).await {
        return Ok(ready);
    }
    // A failed fence can consume the last of the budget. Re-read it with
    // the current run so a late observation cannot undo Stop or a new turn.
    let id = text(run, "chatId").to_owned();
    s.store
        .transaction(move |db| {
            let Some(current) = db.run_state(&id)? else {
                return Ok(false);
            };
            if current.status != RunStatus::Queued || current.cancel_requested_at.is_some() {
                return Ok(false);
            }

            let reason = current.account_wait_reason.as_deref().unwrap_or_default();
            let notice = if reason == RETRY_AFTER_STOP
                && RunCheckpoint::load_in(db, &id)?.is_some_and(|saved| saved.budget_spent())
            {
                EXPIRED_RECOVERY_WAIT
            } else if reason == RECOVERY_WAIT_REASON || preserve_recovery_notice(reason) {
                return Ok(false);
            } else {
                RECOVERY_WAIT_REASON
            };
            db.change_run(
                &id,
                crate::runs::RunChanges {
                    account_wait_reason: Some(Some(notice.into())),
                    ..Default::default()
                },
            )?;
            Ok(false)
        })
        .await
}

async fn recover_codex_close(s: &Service, run: &Value) -> Result<bool> {
    let run_id = text(run, "chatId");
    let id = run_id.to_owned();
    s.store
        .transaction(move |db| {
            let Some(state) = db.run_state(&id)? else {
                return Ok(());
            };
            if state.status != RunStatus::Queued
                || !state.recovery_pending
                || state.cancel_requested_at.is_some()
            {
                return Ok(());
            }
            let Some(mut saved) = RunCheckpoint::load_in(db, &id)? else {
                return Ok(());
            };
            if saved.codex_close_lease_until.is_some() || !saved.needs_codex_close_recovery() {
                return Ok(());
            }
            // Leave time for the provider receipt before observing the guest close.
            let window =
                super::execution::CODEX_CLOSE_TIMEOUT + super::execution::CODEX_RECEIPT_TIMEOUT;
            saved.codex_close_lease_until = Some(now().saturating_add(window.as_millis() as i64));
            saved.store_in(db, &id)
        })
        .await?;

    let renew_local = async {
        let mut timer = tokio::time::interval(Duration::from_secs(5));
        loop {
            timer.tick().await;
            let _ = crate::nodes::placement::renew_local(s, run_id).await;
        }
    };
    tokio::select! {
        result = recover_or_wait(s, run) => result,
        () = renew_local => unreachable!(),
    }
}

async fn watch_recovery_cancellation(
    s: &Service,
    run_id: &str,
    stop_request: &CancellationToken,
) -> Result<()> {
    loop {
        if stop_request.is_cancelled()
            || s.store
                .run_state(run_id)
                .await?
                .cancel_requested_at
                .is_some()
        {
            return Ok(());
        }
        tokio::select! {
            () = stop_request.cancelled() => return Ok(()),
            () = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
    }
}

const MAX_DEFERRED_CLEANUP_OBSERVERS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CleanupObservation {
    run_id: String,
    attempt: String,
}

#[derive(Default)]
pub(super) struct DeferredCleanupObservers {
    in_flight: HashSet<CleanupObservation>,
    waiting: VecDeque<CleanupObservation>,
    live_handoffs: HashMap<String, String>,
}

impl DeferredCleanupObservers {
    pub(super) fn accept_handoff(&mut self, run_id: &str, attempt: &str) {
        self.live_handoffs
            .insert(run_id.to_owned(), attempt.to_owned());
    }

    pub(super) fn has_handoff(&self, run_id: &str) -> bool {
        self.live_handoffs.contains_key(run_id)
    }

    fn admit(
        &mut self,
        candidates: Vec<(CleanupObservation, RunCheckpoint)>,
    ) -> Vec<(CleanupObservation, RunCheckpoint)> {
        let eligible: HashSet<_> = candidates.iter().map(|(key, _)| key).collect();
        self.waiting
            .retain(|key| eligible.contains(key) && !self.in_flight.contains(key));

        let mut waiting: HashSet<_> = self.waiting.iter().cloned().collect();
        for (key, _) in &candidates {
            if !self.in_flight.contains(key) && waiting.insert(key.clone()) {
                self.waiting.push_back(key.clone());
            }
        }

        let slots = MAX_DEFERRED_CLEANUP_OBSERVERS.saturating_sub(self.in_flight.len());
        let mut candidates: HashMap<_, _> = candidates.into_iter().collect();
        let mut admitted = Vec::new();
        for key in self.waiting.drain(..self.waiting.len().min(slots)) {
            if let Some(saved) = candidates.remove(&key) {
                self.in_flight.insert(key.clone());
                admitted.push((key, saved));
            }
        }
        admitted
    }

    #[cfg(test)]
    pub(super) fn is_observing(&self) -> bool {
        !self.in_flight.is_empty()
    }
}

/// Observe and settle durable fences independently of ordinary recovery RPCs.
pub(super) async fn observe_native_cleanup(s: &Arc<Service>) -> Result<()> {
    let (mut ready, mut completed) = s
        .store
        .read(|db| {
            let mut ready = Vec::new();
            let mut completed = Vec::new();
            for run_id in db.native_cleanup_recovery_ids()? {
                let Some(saved) = RunCheckpoint::load_in(db, &run_id)? else {
                    continue;
                };
                let Some(pending) = saved.pending_native_cleanup() else {
                    continue;
                };
                let expiring = crate::environment_expiration::pending(db, &run_id)?;
                let Some(state) = db.run_state(&run_id)? else {
                    continue;
                };
                if pending.awaiting_retirement() && state.status != RunStatus::Queued {
                    let Some(chat) = db.conversation(&run_id)? else {
                        continue;
                    };
                    if !db.has_pending_messages(&chat.id)? {
                        continue;
                    }
                }
                let key = CleanupObservation {
                    run_id,
                    attempt: pending.attempt.clone(),
                };
                if state.status == RunStatus::Succeeded
                    && (expiring
                        || state.cancel_requested_at.is_some()
                        || !pending.needs_observation())
                {
                    completed.push((key, saved));
                } else if !expiring
                    && (pending.needs_observation() || pending.awaiting_retirement())
                {
                    ready.push((key, saved));
                }
            }
            Ok((ready, completed))
        })
        .await?;
    let admitted = {
        // A live worker owns the checkpoint until its last write. Admission
        // still sees the worker as active while it clears its local resources.
        let active = s.worker.active.lock().await;
        let mut observers = s.worker.deferred_cleanup_observers.lock().await;
        let eligible = |key: &CleanupObservation| {
            !active.contains_key(&key.run_id)
                || observers.live_handoffs.get(&key.run_id) == Some(&key.attempt)
        };
        ready.retain(|(key, _)| eligible(key));
        completed.retain(|(key, _)| eligible(key));
        observers.admit(ready)
    };
    for (key, saved) in admitted {
        let service = s.clone();
        s.worker.spawn_recovery(async move {
            let result = recovery::observe_pending_native_cleanup(&service, &key.run_id, saved).await;
            service.worker.deferred_cleanup_observers.lock().await.in_flight.remove(&key);
            if let Err(error) = result {
                tracing::warn!(run_id = key.run_id, message = %error.message, "Native cleanup observation failed");
            }
        });
    }
    for (key, expected) in completed {
        if let Err(error) = settle_native_cleanup(s, key.run_id.clone(), expected).await {
            tracing::warn!(run_id = key.run_id, message = %error.message, "Native cleanup settlement failed");
        }
    }
    Ok(())
}

/// Publish the outcome and revoke access without waiting for account I/O.
/// Ordinary launch recovery clears old provider homes before they are reused.
async fn settle_native_cleanup(s: &Service, id: String, expected: RunCheckpoint) -> Result<()> {
    use crate::recovery::DeferredCleanupState;

    let settled = s
        .store
        .transaction(move |db| {
            let Some(mut current) = RunCheckpoint::load_in(db, &id)? else {
                return Ok(false);
            };
            if !recovery::same_execution(Some(&current), Some(&expected))
                || current.pending_native_cleanup() != expected.pending_native_cleanup()
            {
                return Ok(false);
            }
            if !db
                .run_state(&id)?
                .is_some_and(|run| run.recovery_pending && run.status == RunStatus::Succeeded)
            {
                return Ok(false);
            }
            if let Some(pending) = current.pending_native_cleanup()
                && pending.state == DeferredCleanupState::Observing
                && !pending.needs_observation()
            {
                let mut pending = pending.clone();
                pending.state = DeferredCleanupState::Unconfirmed;
                current.pending_native_cleanup = Some(pending);
            }
            db.revoke_mcp_run(&id)?;
            db.remove_account_lease(&id)?;
            finish_recovery(db, &id, Some(&current))?;
            Ok(true)
        })
        .await?;
    if settled {
        s.worker.notify();
    }
    Ok(())
}

/// A lost controller must not delay unrelated sends while completed chats fence.
pub(super) async fn recover_completed_environments(s: &Arc<Service>) -> Result<()> {
    for id in s.store.read(|db| db.completed_recovery_ids()).await? {
        if s.shutdown.is_cancelled() {
            break;
        }
        let preparation = s.worker.run_preparation_lock(&id).await;
        let _preparation = preparation.lock().await;
        if s.worker.active.lock().await.contains_key(&id) {
            continue;
        }
        let key = id.clone();
        if s.store
            .read(move |db| crate::environment_expiration::pending(db, &key))
            .await?
        {
            continue;
        }
        let run = s.store.run(&id).await?;
        if run["recoveryPending"] != true || RunStatus::of(&run) != Some(RunStatus::Succeeded) {
            continue;
        }
        if RunCheckpoint::load(&s.store, &id)
            .await?
            .is_some_and(|saved| saved.pending_native_cleanup().is_some())
        {
            continue;
        }
        recover_or_wait(s, &run).await?;
        s.worker.notify();
    }
    Ok(())
}

// Neither account rotation nor a paid provider retry consumes controller
// recoveries. Both require evidence bound to this exact execution.
fn provider_recovery_authorized(saved: &RunCheckpoint, state: &ExecutionState) -> bool {
    if state.session_id.is_some() && saved.confirmed_codex_quota() {
        return true;
    }
    state.retry.as_ref().is_some_and(|retry| {
        retry.next_attempt_at.is_some()
            && (saved.turn_pending != Some(true) || (!saved.managed() && retry.cause.startup))
            && (!saved.managed() || saved.has_provider_retry_reservation())
            && saved.retry_cause.as_ref().and_then(Option::as_ref) == Some(&retry.cause)
    })
}

fn controller_budget_exhausted(
    saved: &RunCheckpoint,
    state: &ExecutionState,
    native_mode_interruption: bool,
    boundary: &Value,
) -> bool {
    if !saved.managed()
        || saved.preparing_paused_native_input(boundary)
        || saved.native_admission_deferred()
        || saved.terminal_code() == Some(0)
        || provider_recovery_authorized(saved, state)
    {
        return false;
    }
    // A confirmed provider ending has its own retry budget. This only permits
    // fencing and settlement; finish_recovery still reserves the retry before admission.
    if saved.finalization_error().is_none()
        && let Some(cause) = saved.confirmed_provider_failure()
        && (state.session_id.is_some() || cause.startup)
        && crate::run_retry::Retry::next(state.retry.as_ref(), cause.clone(), now()).is_some()
    {
        return false;
    }
    let count = saved.controller_recoveries();
    if count < super::execution::MAX_CONTROLLER_RECOVERIES {
        return false;
    }
    let refunded_capacity = saved.start_rejected == Some(true)
        && saved.has_controller_recovery_reservation()
        && saved.pending_paid_admission.as_ref().is_some_and(|paid| {
            paid.controller
                && paid.capacity_refused
                && saved.runner_id() == Some(paid.attempt.as_str())
        });
    if refunded_capacity {
        return false;
    }
    let exception = saved
        .prepared()
        .is_some_and(|prepared| prepared["backend"] == "native")
        && native_mode_interruption;
    if exception && saved.has_controller_recovery_reservation() {
        return false;
    }
    !(count == super::execution::MAX_CONTROLLER_RECOVERIES
        && saved.has_controller_recovery_reservation())
}

fn expire_native_preparation(db: &crate::store::Db<'_>, id: &str) -> Result<()> {
    let Some(run) = db.run_state(id)? else {
        return Ok(());
    };
    let expired = RunCheckpoint::load_in(db, id)?.filter(|saved| {
        saved
            .native_resume
            .is_some_and(super::checkpoint::NativeResume::preparation_expired)
    });
    if let Some(saved) = expired
        && run.status == RunStatus::Queued
        && !run.recovery_pending
        && run.cancel_requested_at.is_none()
    {
        let settled = Settled::failure(
            RunStatus::Failed,
            saved.native_start_failure(super::checkpoint::NativeResume::PREPARATION_EXPIRED),
        );
        db.change_run(id, settled.run_changes())?;
    }
    Ok(())
}

fn recovery_cannot_replay(
    checkpoint: Option<&RunCheckpoint>,
    recovery_deadline: Option<i64>,
    state: &ExecutionState,
    run: &Value,
) -> bool {
    checkpoint.is_some_and(|saved| {
        let can_check_history = saved.preparing_native_history()
            || (!saved.codex_wakeup_expired(run)
                && saved.native_resume_uncertain()
                && saved.native_history_for(run).is_some());
        recovery_deadline.is_some_and(|deadline| now() >= deadline)
            || (saved.wait_launch_claimed(run) && !can_check_history)
            || saved
                .native_resume
                .is_some_and(super::checkpoint::NativeResume::preparation_expired)
            || saved.budget_spent()
            || saved.finalization_error().is_some()
            || saved.output_error().is_some()
            || (saved.provider_failed()
                && !provider_recovery_authorized(saved, state)
                && saved.confirmed_provider_failure().is_none())
            || (saved.managed() && saved.completed() && saved.terminal_code() == Some(0))
            || saved.settled().is_some()
            || (!can_check_history
                && saved
                    .native_resume
                    .and_then(super::checkpoint::NativeResume::failure)
                    .is_some()
                && saved.confirmed_provider_failure().is_none()
                && !provider_recovery_authorized(saved, state))
            || controller_budget_exhausted(
                saved,
                state,
                run["nativeModeInterruption"].is_string(),
                run,
            )
    })
}

// Persist the controller's cumulative pause counter with the deadline it
// extends. Both writes are atomic, so a restart cannot credit the same pause
// twice. Never apply a response to a replacement execution.
async fn refresh_recovery_pause(
    s: &Service,
    run_id: &str,
    expected: Option<&RunCheckpoint>,
) -> Result<Option<i64>> {
    let Some(saved) = expected.filter(|saved| saved.managed()) else {
        return Ok(None);
    };
    let Some(attempt) = saved.runner_id() else {
        return Ok(None);
    };
    let total = crate::nodes::exclusive::administrative_pause_for_node(
        s,
        saved.node_id.as_ref().and_then(|node| node.as_deref()),
        attempt,
    )
    .await;
    let id = run_id.to_owned();
    let expected = expected.cloned();
    let attempt = attempt.to_owned();
    s.store
        .transaction(move |db| {
            let Some(mut current) = RunCheckpoint::load_in(db, &id)? else {
                return Ok(None);
            };
            if !recovery::same_execution(Some(&current), expected.as_ref()) {
                return Ok(None);
            }
            if let (Ok(total), Some(deadline)) = (total, current.recovery_deadline_ms) {
                let previous = current
                    .administrative_pause_observation
                    .as_ref()
                    .filter(|observation| observation.attempt == attempt)
                    .map_or(0, |observation| observation.total_ms);
                if total > previous {
                    let credit = total.saturating_sub(previous).min(i64::MAX as u64) as i64;
                    current.recovery_deadline_ms = Some(deadline.saturating_add(credit));
                    current.administrative_pause_observation =
                        Some(super::checkpoint::AdministrativePauseObservation {
                            attempt,
                            total_ms: total,
                        });
                }
            }
            if let Some(deadline) = current.recovery_deadline_ms {
                current.remaining_ms = Some(Some(deadline.saturating_sub(now()).max(0)));
                current.store_in(db, &id)?;
            }
            Ok(current.recovery_deadline_ms)
        })
        .await
}

/// Applies `change` in one transaction while the checkpoint still belongs to the
/// `expected` execution, and saves it when `change` answers `true`. A replacement
/// execution is left untouched.
async fn update_if_same_execution(
    s: &Service,
    run_id: &str,
    expected: Option<&RunCheckpoint>,
    change: impl FnOnce(&Db<'_>, &str, &mut RunCheckpoint) -> Result<bool> + Send + 'static,
) -> Result<()> {
    let id = run_id.to_owned();
    let expected = expected.cloned();
    s.store
        .transaction(move |db| {
            let Some(mut current) = RunCheckpoint::load_in(db, &id)? else {
                return Ok(());
            };
            if recovery::same_execution(Some(&current), expected.as_ref())
                && change(db, &id, &mut current)?
            {
                current.store_in(db, &id)?;
            }
            Ok(())
        })
        .await
}

/// Fences the previous execution, then either settles the run from its
/// checkpoint or clears it for relaunch (`true`).
async fn recover(s: &Service, run: &Value) -> Result<bool> {
    let run_id = text(run, "chatId");
    let mut checkpoint = RunCheckpoint::load(&s.store, run_id).await?;
    let initial_state = s.store.run_state(run_id).await?;
    if initial_state.cancel_requested_at.is_none()
        && checkpoint
            .as_ref()
            .and_then(RunCheckpoint::pending_native_cleanup)
            .is_some_and(recovery::PendingNativeCleanup::awaiting_retirement)
    {
        return Err(Error::unavailable(
            "Waiting for the previous native environment to finish cleanup.",
        ));
    }
    let parked = matches!(
        initial_state.status,
        RunStatus::Waiting | RunStatus::Succeeded
    );
    // A newly queued turn has not spent any of its active execution budget yet.
    let new_turn = checkpoint
        .as_ref()
        .is_some_and(|saved| saved.turn_pending == Some(true));
    let expected_checkpoint = checkpoint.clone();
    let mut recovery_deadline = if !parked && !new_turn {
        let id = run_id.to_owned();
        let expected = expected_checkpoint.clone();
        s.store
            .transaction(move |db| {
                let Some(mut saved) = RunCheckpoint::load_in(db, &id)? else {
                    return Ok(None);
                };
                if !recovery::same_execution(Some(&saved), expected.as_ref()) {
                    return Ok(None);
                }
                let deadline = saved.recovery_deadline_at(now());
                if saved.recovery_deadline_ms != deadline {
                    saved.recovery_deadline_ms = deadline;
                    saved.store_in(db, &id)?;
                }
                Ok(deadline)
            })
            .await?
    } else {
        None
    };
    if recovery_deadline.is_some() {
        recovery_deadline = refresh_recovery_pause(s, run_id, expected_checkpoint.as_ref()).await?;
        checkpoint = RunCheckpoint::load(&s.store, run_id).await?;
    }
    let state = s.store.run_state(run_id).await?;
    let stop_request = s
        .worker
        .active
        .lock()
        .await
        .get(run_id)
        .cloned()
        .unwrap_or_default();
    let close_lease_until = checkpoint
        .as_ref()
        .and_then(|saved| saved.codex_close_lease_until);
    let close_deadline = [recovery_deadline, close_lease_until]
        .into_iter()
        .flatten()
        .min();
    if !s.shutdown.is_cancelled()
        && state.cancel_requested_at.is_none()
        && let Some(saved) = checkpoint.as_ref()
        && let Some(receipt) = tokio::select! {
            biased;
            () = s.shutdown.cancelled(), if saved.needs_codex_close_recovery() => None,
            cancelled = watch_recovery_cancellation(s, run_id, &stop_request) => {
                cancelled?;
                None
            }
            receipt = super::execution::read_provider_failure_receipt(
                s, run_id, saved, close_deadline
            ) => receipt,
        }
    {
        update_if_same_execution(
            s,
            run_id,
            expected_checkpoint.as_ref(),
            move |db, id, current| {
                Ok(db
                    .run_state(id)?
                    .is_some_and(|state| state.cancel_requested_at.is_none())
                    && current.record_provider_retry_receipt(&receipt))
            },
        )
        .await?;
        checkpoint = RunCheckpoint::load(&s.store, run_id).await?;
    }
    let state = s.store.run_state(run_id).await?;
    if !s.shutdown.is_cancelled()
        && state.cancel_requested_at.is_none()
        && let Some(saved) = checkpoint.as_ref()
        && let Some((attempt, result)) = tokio::select! {
            biased;
            cancelled = watch_recovery_cancellation(s, run_id, &stop_request) => {
                cancelled?;
                None
            }
            result = super::execution::observe_codex_failure_close(s, run_id, saved, recovery_deadline) => result,
        }
    {
        update_if_same_execution(
            s,
            run_id,
            expected_checkpoint.as_ref(),
            move |db, id, current| {
                if current.codex_failure_close_attempt() != Some(attempt.as_str()) {
                    return Ok(false);
                }
                current.record_controller_observation(db, id, &attempt, Some(result))?;
                Ok(true)
            },
        )
        .await?;
        checkpoint = RunCheckpoint::load(&s.store, run_id).await?;
    }
    let state = s.store.run_state(run_id).await?;
    if state.cancel_requested_at.is_none()
        && let Some(saved) = checkpoint.as_mut()
        && saved.managed()
        && saved.start_rejected != Some(true)
        && saved.settled().is_none()
        && (saved.cleanup_observation_pending()
            || (saved.terminal_code.is_none()
                && saved.confirmed_provider_failure().is_none()
                && !saved.budget_spent()))
        && let Some(attempt) = saved.runner_id().map(str::to_owned)
    {
        let cancel = CancellationToken::new();
        let node = saved.node_id.clone().flatten();
        let observation = recovery::terminal_code(
            s,
            &attempt,
            node.as_deref(),
            &cancel,
            recovery_observation_limit(recovery_deadline),
            saved.cleanup_observation_pending(),
            |action| {
                let id = run_id.to_owned();
                let attempt = attempt.clone();
                let expected = expected_checkpoint.clone();
                let shutdown = s.shutdown.clone();
                async move {
                    s.store
                        .transaction(move |db| {
                            let state = db
                                .run_state(&id)?
                                .ok_or_else(|| Error::not_found("Run not found"))?;
                            if state.cancel_requested_at.is_some()
                                && matches!(action, recovery::ObservationAction::Reserve)
                            {
                                return Ok(false);
                            }
                            let Some(mut current) = RunCheckpoint::load_in(db, &id)? else {
                                return Ok(false);
                            };
                            if !recovery::same_execution(Some(&current), expected.as_ref()) {
                                return Ok(false);
                            }
                            let mut reserved = false;
                            match action {
                                recovery::ObservationAction::Reserve => {
                                    if recovery_deadline.is_none_or(|deadline| now() < deadline) {
                                        reserved = current.reserve_observation(&attempt);
                                    }
                                }
                                recovery::ObservationAction::Release => {
                                    current.release_observation(&attempt);
                                }
                                recovery::ObservationAction::Exhausted => {
                                    if !shutdown.is_cancelled()
                                        && current.runner_id() == Some(attempt.as_str())
                                        && current.settled().is_none()
                                        && current.terminal_code.is_none()
                                    {
                                        current.release_observation(&attempt);
                                        current.terminal_code = Some(None);
                                    }
                                }
                                recovery::ObservationAction::Record(code) => {
                                    current.release_observation(&attempt);
                                    if current.runner_id() == Some(attempt.as_str())
                                        && current.settled().is_none()
                                        && current.terminal_code.is_none()
                                        && (!shutdown.is_cancelled() || code.is_some())
                                    {
                                        current.record_controller_observation(
                                            db, &id, &attempt, code,
                                        )?;
                                    }
                                }
                                recovery::ObservationAction::PublishCleanup(result) => {
                                    if state.cancel_requested_at.is_none()
                                        && !shutdown.is_cancelled()
                                    {
                                        current.publish_cleanup_observation(
                                            db, &id, &attempt, result,
                                        )?;
                                    }
                                }
                            }
                            if let Some(deadline) = recovery_deadline {
                                current.remaining_ms =
                                    Some(Some(deadline.saturating_sub(now()).max(0)));
                            }
                            current.store_in(db, &id)?;
                            Ok(reserved)
                        })
                        .await
                }
            },
        );
        tokio::pin!(observation);
        tokio::select! {
            result = &mut observation => result?,
            result = watch_recovery_cancellation(s, run_id, &stop_request) => {
                cancel.cancel();
                observation.await?;
                result?;
            }
        }
        if s.shutdown.is_cancelled() {
            return Err(Error::unavailable("Worker is restarting."));
        }
        checkpoint = RunCheckpoint::load(&s.store, run_id).await?;
    }
    if recovery_deadline.is_some() {
        recovery_deadline = refresh_recovery_pause(s, run_id, expected_checkpoint.as_ref()).await?;
        checkpoint = RunCheckpoint::load(&s.store, run_id).await?;
    }
    if !recovery::same_execution(checkpoint.as_ref(), expected_checkpoint.as_ref()) {
        return Ok(false);
    }
    let state = s.store.run_state(run_id).await?;
    let parked = state.status == RunStatus::Waiting;
    // A parked turn only needs fencing/release, including a completed turn
    // requeued because its first fencing attempt failed. Placement and possible
    // disk relocation belong to admission after its wakeup.
    let cannot_replay = recovery_cannot_replay(checkpoint.as_ref(), recovery_deadline, &state, run);
    if state.cancel_requested_at.is_none()
        && !parked
        && !cannot_replay
        && !crate::nodes::moves::node_ready_for_attempt(s, run, expected_checkpoint.as_ref())
            .await?
    {
        return Ok(false);
    }
    if s.shutdown.is_cancelled()
        && state.cancel_requested_at.is_none()
        && checkpoint
            .as_ref()
            .is_some_and(RunCheckpoint::needs_codex_close_recovery)
    {
        return Ok(false);
    }
    let fenced = recovery::fence_attempt(s, run, expected_checkpoint.as_ref()).await;
    if matches!(
        fenced,
        Ok(recovery::FenceDisposition::DeferredNativeCleanup)
    ) {
        // The durable observer owns settlement. Ordinary recovery must not
        // clear credentials or publish a wait reason after that handoff.
        return Ok(false);
    }
    let mut expected_fenced = expected_checkpoint.clone();
    if fenced.is_ok()
        && let Some(saved) = &mut expected_fenced
    {
        saved.process = None;
    }
    if recovery_deadline.is_some() {
        recovery_deadline = refresh_recovery_pause(s, run_id, expected_fenced.as_ref()).await?;
    }
    if let Some(deadline) = recovery_deadline {
        update_if_same_execution(s, run_id, expected_fenced.as_ref(), move |_, _, current| {
            current.remaining_ms = Some(Some(deadline.saturating_sub(now()).max(0)));
            Ok(true)
        })
        .await?;
    }
    fenced?;
    let current = RunCheckpoint::load(&s.store, run_id).await?;
    if !recovery::same_execution(current.as_ref(), expected_fenced.as_ref()) {
        return Ok(false);
    }
    let current_state = s.store.run_state(run_id).await?;
    let current_run = s.store.run(run_id).await?;
    let cannot_replay_after_fence = recovery_cannot_replay(
        current.as_ref(),
        recovery_deadline,
        &current_state,
        &current_run,
    );
    if cannot_replay
        && !cannot_replay_after_fence
        && !parked
        && !crate::nodes::moves::node_ready_for_attempt(s, run, expected_fenced.as_ref()).await?
    {
        return Ok(false);
    }
    let id = run_id.to_owned();
    let expected = expected_fenced.clone();
    let revoked = s
        .store
        .transaction(move |db| {
            let current = RunCheckpoint::load_in(db, &id)?;
            if !recovery::same_execution(current.as_ref(), expected.as_ref()) {
                return Ok(false);
            }
            db.revoke_mcp_run(&id)?;
            Ok(true)
        })
        .await?;
    if !revoked {
        return Ok(false);
    }
    let current = RunCheckpoint::load(&s.store, run_id).await?;
    if !recovery::same_execution(current.as_ref(), expected_fenced.as_ref()) {
        return Ok(false);
    }
    s.accounts.recover_run(s, run).await?;
    // The node can still be writing a refusal while recovery is stopping the
    // old attempt. Only the successful fence makes the final read conclusive.
    let refusal = if let Some(saved) = &current {
        super::held::read_native_recovery_refusal(s, saved).await
    } else {
        None
    };
    let id = run_id.to_owned();
    let ready = s
        .store
        .transaction(move |db| {
            let mut checkpoint = RunCheckpoint::load_in(db, &id)?;
            if !recovery::same_execution(checkpoint.as_ref(), expected_fenced.as_ref()) {
                return Ok(false);
            }
            if let Some(saved) = &mut checkpoint {
                let refused = if let Some(receipt) = &refusal {
                    saved.settle_native_recovery_refusal_in(db, &id, receipt)?
                } else {
                    false
                };
                if let Some(deadline) = recovery_deadline {
                    saved.remaining_ms = Some(Some(deadline.saturating_sub(now()).max(0)));
                }
                if refused || recovery_deadline.is_some() {
                    saved.store_in(db, &id)?;
                }
            }
            finish_recovery(db, &id, checkpoint.as_ref())
        })
        .await?;

    // Only after the fence clears recoveryPending may the monitor redeem a
    // reset. An available backup must not wait for the exhausted account's RPC.
    if ready
        && current
            .as_ref()
            .is_some_and(RunCheckpoint::confirmed_codex_quota)
        && let Some(account) = current_state.account_id
    {
        let service = s.clone();
        s.worker.spawn_recovery(async move {
            if let Err(error) = service.accounts.refresh(&service, &account).await {
                tracing::warn!(message = %error.message, "Codex quota refresh failed");
            }
            service.worker.notify();
        });
    }
    Ok(ready)
}

fn settle_capacity_refusal(
    db: &crate::store::Db<'_>,
    id: &str,
    saved: &RunCheckpoint,
) -> Result<bool> {
    let Some(state) = db.run_state(id)? else {
        return Ok(false);
    };
    let at = now();
    let mut saved = saved.clone();
    saved.consume_startup_capacity_refusal();
    if !(state.status == RunStatus::Queued
        || (state.status == RunStatus::Failed && state.recovery_pending))
        || state.cancel_requested_at.is_some()
        || saved
            .settled()
            .is_some_and(|outcome| outcome.status != RunStatus::Failed)
    {
        saved.store_in(db, id)?;
        return Ok(false);
    }
    let active_deadline_elapsed = saved.budget_spent()
        || saved
            .recovery_deadline_ms
            .is_some_and(|deadline| at >= deadline);
    if active_deadline_elapsed
        || saved
            .native_resume
            .is_some_and(super::checkpoint::NativeResume::preparation_expired)
    {
        let message = if active_deadline_elapsed {
            crate::run_limits::EXCEEDED_MESSAGE
        } else {
            saved.native_start_failure(super::checkpoint::NativeResume::PREPARATION_EXPIRED)
        };
        let timeout = Settled::failure(RunStatus::Failed, message);
        let mut patch = timeout.run_changes();
        if let Some(mut retry) = state.retry
            && retry.next_attempt_at.take().is_some()
        {
            patch.retry = Some(Some(retry));
        }
        db.change_run(id, patch)?;
        timeout.publish_status(db, id)?;
        saved.settled = Some(Some(timeout));
        saved.capacity_retry_at = None;
        saved.provider_retry_reservation = None;
        if let Some(paid) = &mut saved.pending_paid_admission {
            paid.provider_cause = None;
        }
        saved.store_in(db, id)?;
        return Ok(true);
    }
    saved.pause_recovery_budget(at);
    saved.settled = Some(None);
    let retry = saved.restore_capacity_rejection(&state);
    saved.capacity_retry_at = Some(
        saved
            .capacity_retry_at
            .filter(|retry| *retry > at)
            .unwrap_or(at + super::execution::CONTROLLER_CAPACITY_RETRY_MS),
    );
    let detail = controller_wait_detail(db, &saved, &saved.startup_capacity_error().message)?;
    let nodes = saved.node_id.clone().flatten().into_iter().collect();
    db.change_run(
        id,
        crate::runs::RunChanges {
            status: Some(RunStatus::Queued),
            recovery_pending: Some(false),
            finished_at: Some(None),
            error: Some(None),
            summary: Some(String::new()),
            account_required: Some(None),
            retry: retry.map(Some),
            ..Default::default()
        },
    )?;
    report_capacity_wait_in(db, id, &detail, nodes)?;
    saved.store_in(db, id)?;
    Ok(true)
}

fn recovery_observation_limit(deadline: Option<i64>) -> Duration {
    deadline.map_or(Duration::from_secs(5), |deadline| {
        Duration::from_millis(deadline.saturating_sub(now()).clamp(0, 5000) as u64)
    })
}

/// Settle the retiring native turn before detachment replaces its checkpoint.
pub(crate) fn finish_native_cleanup_before_detach(
    db: &Db<'_>,
    run_id: &str,
    saved: &RunCheckpoint,
) -> Result<bool> {
    let Some(run) = db.run_state(run_id)? else {
        return Ok(false);
    };
    if !super::control::native_cleanup_pending_in(db, &run)?
        || saved
            .pending_native_cleanup()
            .is_some_and(crate::recovery::PendingNativeCleanup::awaiting_retirement)
    {
        return Ok(false);
    }
    finish_recovery_in(db, run_id, Some(saved), true)?;
    Ok(true)
}

/// Cancellation and the final recovery state commit together. In particular,
/// a completed provider turn must never restore a wait cancellation removed.
pub(super) fn finish_recovery(
    db: &Db<'_>,
    id: &str,
    checkpoint: Option<&RunCheckpoint>,
) -> Result<bool> {
    finish_recovery_in(db, id, checkpoint, false)
}

fn finish_recovery_in(
    db: &Db<'_>,
    id: &str,
    checkpoint: Option<&RunCheckpoint>,
    detaching: bool,
) -> Result<bool> {
    let record = db
        .run_record(id)?
        .ok_or_else(|| Error::not_found("Run not found"))?;
    let current = &record.state;
    let turn = super::checkpoint::antigravity_execution_id(&record.boundary).or(Some(id));
    if current.resume_available
        && checkpoint.is_some_and(|saved| saved.antigravity_replay_refused(turn))
    {
        db.change_run(
            id,
            crate::runs::RunChanges {
                resume_available: Some(false),
                ..Default::default()
            },
        )?;
    }
    let expiring_native = super::control::native_cleanup_pending_in(db, current)?
        && (detaching || crate::environment_expiration::pending(db, id)?);
    let has_native_fence = checkpoint.is_some_and(|saved| saved.pending_native_cleanup().is_some());
    // Expiration discards the files of an idle environment with it. Whether its
    // disk was flushed first says nothing about the turn that finished before.
    let discards_idle = expiring_native
        && match checkpoint {
            Some(saved) => super::idle::resting(db, id, saved)?,
            None => false,
        };
    let observed_control_failure = if let Some(saved) = checkpoint {
        super::held::take_observed_control_failure(db, id, saved)?
    } else {
        None
    };
    let cleanup_finished_at = checkpoint
        .filter(|saved| expiring_native || has_native_fence || saved.native_cleanup_failure())
        .and_then(RunCheckpoint::settled)
        .filter(|settled| settled.status == RunStatus::Succeeded)
        .and_then(|settled| settled.finished_at)
        .or_else(|| current.finished_at.filter(|_| expiring_native));
    let settlement_changes = |outcome: &Settled| {
        let mut patch = outcome.run_changes();
        if outcome.status.is_resumable()
            && checkpoint.is_some_and(|saved| {
                saved.native_replay_refused() || saved.wait_launch_claimed(&record.boundary)
            })
        {
            patch.resume_available = Some(false);
        }
        if matches!(outcome.status, RunStatus::Failed | RunStatus::Interrupted)
            && let Some(mut retry) = current.retry.clone()
            && retry.next_attempt_at.take().is_some()
        {
            patch.retry = Some(Some(retry));
        }
        patch
    };
    let cleanup_failure = |message| {
        let mut failure = Settled::failure(RunStatus::Failed, message);
        // Messages queued after the completed turn still belong to the next turn.
        failure.finished_at = cleanup_finished_at.or(failure.finished_at);
        settlement_changes(&failure)
    };

    let mut published = None;
    if let Some(saved) = checkpoint
        && let Some(pending) = saved.pending_native_cleanup()
    {
        use crate::recovery::DeferredCleanupState;

        if pending.awaiting_retirement() && current.cancel_requested_at.is_none() {
            return Ok(false);
        }
        let mut saved = saved.clone();
        if current.cancel_requested_at.is_none()
            && observed_control_failure.is_none()
            && current.status == RunStatus::Succeeded
            && current.recovery_pending
        {
            match pending.state {
                DeferredCleanupState::Observing if !expiring_native => return Ok(false),
                _ if discards_idle => {}
                DeferredCleanupState::Observing | DeferredCleanupState::Unconfirmed => saved
                    .record_controller_result(
                        db,
                        id,
                        &pending.attempt,
                        Some(pending.clone().failure()),
                    )?,
                DeferredCleanupState::Retired | DeferredCleanupState::AwaitingRetirement => {}
            }
        }
        // Retain the fence across turn boundaries while this disk still needs
        // retirement. A later turn can wait for proof without replaying this one.
        saved.pending_native_cleanup =
            (pending.state != DeferredCleanupState::Retired).then(|| {
                let mut pending = pending.clone();
                pending.state = DeferredCleanupState::AwaitingRetirement;
                pending
            });
        saved.store_in(db, id)?;
        published = Some(saved);
    }
    let mut event_checkpoint = published
        .as_ref()
        .or(checkpoint)
        .filter(|saved| saved.pending_native_start_error.is_some())
        .cloned();
    if let Some(saved) = &mut event_checkpoint
        && let Some(message) = saved.pending_native_start_error.take()
    {
        saved.store_in(db, id)?;
        if current.cancel_requested_at.is_none()
            && !saved.startup_capacity_rejected()
            && !saved.native_recovery_capacity_refused()
            && saved.terminal_code() != Some(0)
            && saved.finalization_error().is_none()
        {
            // The controller can report a lost connection after the worker
            // has already reserved a recovery. Apply the same distinction
            // here as for failures observed before the stop fence.
            let retrying = saved.has_controller_recovery_reservation()
                && !saved.budget_spent()
                && saved.supervision_error().is_none()
                && !saved.antigravity_replay_refused(turn)
                && saved.settled().is_none()
                && !saved.provider_failed()
                && !saved.native_replay_refused()
                && !saved.wait_launch_claimed(&record.boundary)
                && !controller_budget_exhausted(
                    saved,
                    current,
                    record.placement.native_mode_interruption.is_some(),
                    &record.boundary,
                );
            let kind = if retrying {
                EventKind::Status
            } else {
                EventKind::Error
            };
            db.event(id, &kind, &message, None)?;
        }
    }
    let checkpoint = event_checkpoint
        .as_ref()
        .or(published.as_ref())
        .or(checkpoint);
    if current.cancel_requested_at.is_some() {
        let mut requires_fresh_input = false;
        if let Some(mut saved) = checkpoint.cloned() {
            // Stop can survive a manager restart while its relay disposition
            // does not. Settle that uncertainty before exposing Resume.
            let resolved_refusal = saved.startup_capacity_rejected();
            if resolved_refusal {
                saved.consume_startup_capacity_refusal();
            }
            if saved.fence_unobserved_antigravity_stop(turn) || resolved_refusal {
                saved.store_in(db, id)?;
            }
            requires_fresh_input = saved.antigravity_replay_refused(turn)
                || saved.native_replay_refused()
                || saved.wait_launch_claimed(&record.boundary);
        }
        let completed_at = (current.status == RunStatus::Succeeded && current.recovery_pending)
            .then_some(current.finished_at)
            .flatten();
        cancel_recovery(
            db,
            id,
            current,
            cleanup_finished_at.or(completed_at),
            requires_fresh_input,
            current.recovery_pending
                && checkpoint
                    .and_then(RunCheckpoint::settled)
                    .is_some_and(|outcome| outcome.pending_failure_event),
        )?;
        return Ok(false);
    }
    // A restart may race the retained relay even before it marks the input
    // as recovery. Only a fenced, still queued claim may consult its session.
    let mut prepared = None;
    if current.status == RunStatus::Queued
        && current.recovery_pending
        && !detaching
        && let Some(saved) = checkpoint.filter(|c| {
            c.native_resume_uncertain()
                && c.held_environment.is_none()
                && c.settled().is_none()
                && c.terminal_code() != Some(0)
                && c.output_error().is_none()
                && c.finalization_error().is_none()
                && c.supervision_error().is_none()
                && c.pending_native_cleanup().is_none()
        })
        && let Some(run) = db.run(id)?
    {
        let mut next = saved.clone();
        if next.prepare_native_history(&run) {
            next.store_in(db, id)?;
            prepared = Some(next);
        }
    }
    let checkpoint = prepared.as_ref().or(checkpoint);
    if let Some(checkpoint) = checkpoint {
        // A controller can report a failed physical close only during DELETE,
        // after the provider outcome was tentatively settled. Preserve explicit
        // user cancellation above, but never let that older outcome hide it.
        if checkpoint.runner_id().is_some()
            && checkpoint.runner_id() == checkpoint.finalization_failure_attempt.as_deref()
            && let Some(error) = checkpoint.finalization_error()
        {
            crate::chats::continuation::cancel_for_run(db, id)?;
            db.change_run(id, cleanup_failure(error))?;
            return Ok(false);
        }
        // A held wait can already have a generic interruption recorded when
        // the outer fence delivers the specific process diagnostic.
        if let Some(message) = checkpoint.supervision_error() {
            crate::chats::continuation::cancel_for_run(db, id)?;
            db.change_run(id, cleanup_failure(message))?;
            return Ok(false);
        }
        if let Some(message) = observed_control_failure
            && checkpoint.settled().is_none_or(|outcome| {
                outcome.status == RunStatus::Succeeded
                    || outcome.error.as_deref() == Some(super::held::DEADLINE_MESSAGE)
            })
        {
            crate::chats::continuation::cancel_for_run(db, id)?;
            db.event(id, &EventKind::Error, &message, None)?;
            db.change_run(id, cleanup_failure(&message))?;
            return Ok(false);
        }
        if expiring_native
            && !discards_idle
            && !has_native_fence
            && !checkpoint.native_flush_confirmed()
        {
            crate::chats::continuation::cancel_for_run(db, id)?;
            db.change_run(
                id,
                cleanup_failure(
                    "Native disk cleanup could not be confirmed before the environment expired.",
                ),
            )?;
            return Ok(false);
        }
        if checkpoint.startup_capacity_rejected()
            && (settle_capacity_refusal(db, id, checkpoint)?
                || (current.status == RunStatus::Failed && !current.recovery_pending))
        {
            return Ok(false);
        }
        if let Some(settled) = checkpoint.settled() {
            let mut patch = settlement_changes(settled);
            if settled.status == RunStatus::Waiting {
                patch.resume_available = Some(true);
                patch.boundary = Some(json!({"outcome": null}));
            }
            db.change_run(id, patch)?;
            if settled.pending_failure_event && current.recovery_pending {
                settled.publish_status(db, id)?;
                let mut saved = checkpoint.clone();
                let mut published = settled.clone();
                published.pending_failure_event = false;
                saved.settled = Some(Some(published));
                saved.store_in(db, id)?;
            }
            return Ok(false);
        }
        let disk_failure_before_expiry = checkpoint.confirmed_disk_failure_before_expiry();
        if checkpoint.budget_spent() && !disk_failure_before_expiry {
            let settled = Settled::failure(RunStatus::Failed, crate::run_limits::EXCEEDED_MESSAGE);
            db.change_run(id, settlement_changes(&settled))?;
            return Ok(false);
        }
        if let Some(error) = checkpoint
            .finalization_error()
            .or_else(|| checkpoint.output_error())
        {
            let settled = Settled::failure(RunStatus::Failed, error);
            db.change_run(id, settlement_changes(&settled))?;
            return Ok(false);
        }
        if checkpoint.provider_failed()
            && !disk_failure_before_expiry
            && super::retry::expire_in(db, id)?
        {
            return Ok(false);
        }
        let provider_paid = provider_recovery_authorized(checkpoint, current)
            || RunCheckpoint::load_in(db, id)?
                .as_ref()
                .is_some_and(|persisted| {
                    recovery::same_execution(Some(persisted), Some(checkpoint))
                        && provider_recovery_authorized(persisted, current)
                });
        if let Some(cause) = checkpoint.confirmed_provider_failure()
            && !provider_paid
        {
            let mut paid = checkpoint.clone();
            if (current.session_id.is_some() || cause.startup)
                && super::retry::schedule_in(
                    db,
                    id,
                    &mut paid,
                    current,
                    &record.boundary,
                    cause.clone(),
                )?
            {
                paid.store_in(db, id)?;
            } else {
                let settled = Settled::failure(RunStatus::Failed, &cause.message);
                db.change_run(id, settlement_changes(&settled))?;
            }
            return Ok(false);
        }
        if checkpoint.provider_failed() && !provider_paid {
            let message = if checkpoint.last_error().is_empty() {
                "Agent turn failed."
            } else {
                checkpoint.last_error()
            };
            let settled = Settled::failure(RunStatus::Failed, message);
            db.change_run(id, settlement_changes(&settled))?;
            return Ok(false);
        }
        if (checkpoint.terminal_code() == Some(0) && !checkpoint.provider_failed())
            || checkpoint.completed()
        {
            let summary = match checkpoint.last_message() {
                // A manager notice would look like a malformed model report.
                "" if crate::delegation::comparison::trial(db, id)? => "",
                "" => {
                    "Conversation completed before worker restart. See Activity for the recorded result."
                }
                message => message,
            };
            let mut patch = crate::runs::RunChanges {
                status: Some(RunStatus::Succeeded),
                finished_at: Some(Some(now())),
                resume_available: Some(false),
                account_wait_reason: Some(None),
                recovery_pending: Some(false),
                error: Some(None),
                retry: Some(None),
                summary: Some((summary).to_owned()),
                ..Default::default()
            };
            // A compaction completed during restart preserves the preceding reply.
            crate::chats::keep_reply_after_compaction(&record.boundary, &mut patch)?;
            db.change_run(id, patch)?;
            return Ok(false);
        }
        if checkpoint
            .native_resume
            .is_some_and(super::checkpoint::NativeResume::preparation_expired)
        {
            let settled = Settled::failure(
                RunStatus::Failed,
                checkpoint
                    .native_start_failure(super::checkpoint::NativeResume::PREPARATION_EXPIRED),
            );
            db.change_run(id, settlement_changes(&settled))?;
            return Ok(false);
        }
        if !provider_paid
            && let Some(message) = checkpoint
                .native_resume
                .and_then(super::checkpoint::NativeResume::failure)
        {
            let settled = Settled::failure(RunStatus::Failed, message);
            db.change_run(id, settlement_changes(&settled))?;
            return Ok(false);
        }
        if checkpoint.wait_launch_claimed(&record.boundary)
            && !checkpoint.preparing_native_history()
        {
            let settled = Settled::failure(
                RunStatus::Interrupted,
                "The wait continuation was interrupted before completion was confirmed. Check its effects before repeating any work.",
            );
            db.change_run(id, settlement_changes(&settled))?;
            settled.publish_status(db, id)?;
            return Ok(false);
        }
        if checkpoint.native_recovery_capacity_refused() && current.recovery_pending {
            let mut saved = checkpoint.clone();
            let at = now();
            saved.pause_recovery_budget(at);
            saved
                .capacity_retry_at
                .get_or_insert(at + super::execution::CONTROLLER_CAPACITY_RETRY_MS);
            // record_failure commits the latest placement report together with
            // its deadline. A fenced checkpoint can still carry an earlier
            // controller error until a new attempt binds.
            let reported = checkpoint.capacity_retry_at.is_some()
                && current
                    .account_wait_reason
                    .as_deref()
                    .is_some_and(|s| s.starts_with(CAPACITY_WAIT_REASON));
            saved.store_in(db, id)?;
            db.change_run(
                id,
                crate::runs::RunChanges {
                    status: Some(RunStatus::Queued),
                    recovery_pending: Some(false),
                    finished_at: Some(None),
                    error: Some(None),
                    summary: Some(String::new()),
                    ..Default::default()
                },
            )?;
            if !reported {
                let detail = controller_wait_detail(db, &saved, saved.last_error())?;
                let nodes = saved.node_id.clone().flatten().into_iter().collect();
                report_capacity_wait_in(db, id, &detail, nodes)?;
            }
            return Ok(false);
        }
        if !provider_paid
            && controller_budget_exhausted(
                checkpoint,
                current,
                record.placement.native_mode_interruption.is_some(),
                &record.boundary,
            )
        {
            let expired = checkpoint.remaining_ms.is_none() || checkpoint.budget_spent();
            let message = if expired {
                crate::run_limits::EXCEEDED_MESSAGE
            } else {
                checkpoint.native_start_failure(
                    "Execution recovery budget exhausted. Working files were preserved.",
                )
            };
            let settled = Settled::failure(RunStatus::Failed, message);
            db.change_run(id, settlement_changes(&settled))?;
            return Ok(false);
        }

        if checkpoint.confirmed_codex_quota() {
            // The fence has retired the old attempt. Its successful Close must
            // never look like the replacement provider exited without a result.
            let mut next = checkpoint.clone();
            next.turn_pending = Some(true);
            next.terminal_code = Some(None);
            next.provider_failed = None;
            next.provider_failure_attempt = None;
            next.controller_turn_id = None;
            next.turn_failure_confirmed = None;
            next.held_environment = None;
            if next.native_history.is_some() {
                if let Some(super::checkpoint::NativeResume::Dispatched { deadline }) =
                    next.native_resume
                {
                    if next.native_steering_ready == Some(true) {
                        next.acknowledge_native_input();
                    }
                    next.native_resume = deadline
                        .map(|deadline| super::checkpoint::NativeResume::Preparing { deadline });
                }
            } else {
                next.native_resume = None;
                next.native_resume_quota_required = None;
            }
            next.native_recovery_turn = None;
            next.native_steering_ready = None;
            next.last_error = None;
            next.store_in(db, id)?;
        } else if checkpoint.managed()
            && checkpoint.start_rejected != Some(true)
            && checkpoint.runner_id().is_some()
            && checkpoint.turn_pending != Some(true)
            && !checkpoint.preparing_paused_native_input(&record.boundary)
            && !checkpoint.has_controller_recovery_reservation()
            && !provider_paid
        {
            let mut paid = checkpoint.clone();
            paid.controller_recoveries = Some(checkpoint.controller_recoveries() + 1);
            paid.controller_recovery_reservation = checkpoint.runner_id().map(str::to_owned);
            paid.store_in(db, id)?;
        }
    }
    db.change_run(
        id,
        crate::runs::RunChanges {
            recovery_pending: Some(false),
            resume_available: checkpoint
                .is_some_and(|saved| saved.native_history.is_some())
                .then_some(false),
            ..Default::default()
        },
    )?;
    Ok(true)
}

/// Settles a recovering run whose cancellation was requested. One waiting for an automatic
/// retry shows the stop in its conversation; a wait's own card already shows its cancellation.
fn cancel_recovery(
    db: &Db<'_>,
    id: &str,
    run: &ExecutionState,
    finished_at: Option<i64>,
    requires_fresh_input: bool,
    pending_status: bool,
) -> Result<()> {
    db.change_run(
        id,
        crate::runs::RunChanges {
            status: Some(RunStatus::Cancelled),
            resume_available: requires_fresh_input.then_some(false),
            summary: if requires_fresh_input {
                Some("Run stopped. Send a new message to continue.".into())
            } else {
                pending_status.then(|| "Run stopped.".into())
            },
            finished_at: Some(Some(finished_at.unwrap_or_else(now))),
            account_wait_reason: Some(None),
            recovery_pending: Some(false),
            retry: Some(None),
            ..Default::default()
        },
    )?;
    let payload = db
        .run(id)?
        .as_ref()
        .map(|run| crate::chats::continuation::stop_event_payload(db, run))
        .transpose()?
        .flatten();
    if pending_status
        || payload.is_some()
        || crate::chats::continuation::launched_wakeup(db, id)?
        || run
            .retry
            .as_ref()
            .and_then(|retry| retry.next_attempt_at)
            .is_some()
    {
        db.event(
            id,
            &EventKind::Status,
            RunStatus::Cancelled.as_str(),
            payload.as_ref(),
        )?;
    }
    Ok(())
}

/// Hands a run whose execution failed unexpectedly back to recovery.
async fn requeue_after_error(store: &Store, run_id: &str, lease: Option<Lease>) -> Result<()> {
    let id = run_id.to_owned();
    store
        .transaction(move |db| {
            let Some(current) = db.run_state(&id)? else {
                return Ok(());
            };
            let mut checkpoint =
                RunCheckpoint::load_in(db, &id)?.unwrap_or_else(RunCheckpoint::exhausted);
            if !current.status.is_active() {
                checkpoint.settled = Some(Some(Settled::from_state(&current)));
            }
            checkpoint.store_in(db, &id)?;
            let preserves_success =
                current.status == RunStatus::Succeeded && current.recovery_pending;
            let mut patch = crate::runs::RunChanges {
                status: (!preserves_success).then_some(RunStatus::Queued),
                recovery_pending: Some(true),
                finished_at: (!preserves_success).then_some(None),
                account_wait_reason: Some(Some("Recovering after a worker error.".into())),
                ..Default::default()
            };
            if let Some(lease) = lease {
                patch.account_id = Some(Some((lease.account_id).to_owned()));
            }
            db.change_run(&id, patch)?;
            Ok(())
        })
        .await
}

#[cfg(test)]
use crate::attempt_fixture::*;

#[cfg(test)]
use crate::run_fixture::DbRunFixture;

#[cfg(test)]
#[path = "schedule_tests.rs"]
mod tests;
