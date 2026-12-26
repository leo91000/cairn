pub(crate) mod checkpoint;

use cairn_contracts::EventKind;

pub(crate) mod control;
mod disk_wait;

pub(crate) use disk_wait::{disk_wait, disk_wait_detail};

mod execution;
pub(crate) mod held;
pub(crate) mod idle;
pub(crate) mod jobs;
pub(crate) mod keep;
mod launch;
mod output;
pub(crate) mod progress;
mod retry;
mod schedule;

pub(crate) use schedule::{CAPACITY_WAIT_REASON, finish_native_cleanup_before_detach};

use crate::{
    config::now,
    error::{Error, Result},
    run_status::RunStatus,
    service::Service,
    store::{Db, Store},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Weak, atomic::AtomicI64},
    time::Duration,
};
use tokio::sync::{Mutex, Notify, OnceCell, OwnedMutexGuard};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

/// Optional selection evidence that must stay tied to this resume through its commit.
#[derive(Default)]
pub(crate) struct ResumeSelectionContext {
    pub(crate) expected_turn_id: Option<String>,
    pub(crate) selection: Option<cairn_contracts::ResumeExecutionSelection>,
    pub(crate) selected_provider: Option<crate::provider::Provider>,
    pub(crate) saved_auto_catalog: Option<Value>,
}

#[derive(Default)]
pub struct Worker {
    pub active: Arc<Mutex<HashMap<String, CancellationToken>>>,
    codex_receipts: Mutex<HashMap<String, crate::chat_process::Receipts>>,
    held: Mutex<HashMap<String, Arc<idle::Hold>>>,
    /// Signals that the current owner of a run left `active`.
    leaving: Mutex<HashMap<String, CancellationToken>>,
    idle_window: std::sync::OnceLock<Duration>,
    // A held owner can reserve a new provider slot before it hands off the checkpoint.
    resuming: Mutex<std::collections::HashSet<String>>,
    native_turns: Mutex<HashMap<String, tokio::sync::watch::Sender<()>>>,
    deferred_cleanup_observers: Mutex<schedule::DeferredCleanupObservers>,
    pub(crate) job_contexts: Mutex<HashMap<String, jobs::JobContext>>,
    tick_lock: Mutex<()>,
    /// One background run and one person's turn choose a slot at a time.
    preparation: Arc<Mutex<()>>,
    person_preparation: Arc<Mutex<()>>,
    /// The last run to take each of these locks, the background one first.
    preparing: std::sync::Mutex<[String; 2]>,
    run_preparation_locks: Mutex<HashMap<String, Weak<Mutex<()>>>>,
    job_receipt_locks: Mutex<HashMap<String, Weak<Mutex<()>>>>,
    wake: Notify,
    conversation_cleanup: Notify,
    retirement: Notify,
    retirement_admission: Notify,
    pub(crate) retirement_cleanup: Mutex<()>,
    initialized: OnceCell<()>,
    maintenance: AtomicI64,
    tasks: TaskTracker,
    native_deliveries: TaskTracker,
}

/// The account lease and a short guard until VM placement becomes durable.
struct Admission {
    account: Option<crate::accounts::Lease>,
    preparation: Option<OwnedMutexGuard<()>>,
}

impl Worker {
    /// Consume once, even if admission later fails. An unavailable cache or
    /// delivery lookup must leave the normal provider history scan intact.
    async fn take_codex_receipts(
        &self,
        store: &Store,
        id: &str,
        chat: &Value,
        plan: &(impl serde::Serialize + Sync),
    ) -> Option<Value> {
        let prior = self.codex_receipts.lock().await.remove(id)?;
        if chat["provider"] != "codex"
            || chat["codexRequireSavedInput"] == true
            || chat["execution"]["recovery"] != false
            || chat["sessionId"] != prior.thread_id
        {
            return None;
        }

        let run_id = id.to_owned();
        let receipts = store
            .read(move |db| prior.confirm(db, &run_id))
            .await
            .ok()??;

        // Leave room under the 2 MB environment limit for the wire envelope
        // and native admission fields. Count the entire outgoing plan.
        let bytes = crate::validation::encoded_size(plan).ok()?
            + r#","codexReceipts":"#.len()
            + crate::validation::encoded_size(&receipts).ok()?;
        (bytes <= 1_900_000).then_some(receipts)
    }

    /// The relay owner commits the last frames and stop proof before maintenance
    /// deletes the environment. A missing or stalled owner still needs the fence.
    pub(crate) async fn pause_native_turn(
        &self,
        runner: &str,
    ) -> Option<tokio::sync::watch::Sender<()>> {
        let turn = self.native_turns.lock().await.remove(runner)?;
        turn.send(()).ok()?;
        Some(turn)
    }

    pub(crate) async fn has_native_cleanup_handoff(&self, run_id: &str) -> bool {
        self.deferred_cleanup_observers
            .lock()
            .await
            .has_handoff(run_id)
    }

    /// Keep durable conversation recovery alive until graceful shutdown completes.
    pub(crate) fn spawn_recovery(
        &self,
        task: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        self.tasks.spawn(task);
    }

    /// Coordinates admission/recovery filesystem writes with permanent run cleanup.
    pub(crate) async fn run_preparation_lock(&self, run_id: &str) -> Arc<Mutex<()>> {
        let mut locks = self.run_preparation_locks.lock().await;
        Self::lock_for_run(&mut locks, run_id)
    }

    /// Register the acceptance time and place in line before waiting for a previous receipt.
    pub(crate) async fn lock_job_receipts(&self, run_id: &str) -> (OwnedMutexGuard<()>, i64) {
        let mut locks = self.job_receipt_locks.lock().await;
        let lock = Self::lock_for_run(&mut locks, run_id);
        let accepted_at = now();
        let mut acquiring = std::pin::pin!(lock.lock_owned());
        // Both readers and writers enroll under the same short registry
        // lock. A busy SQLite writer cannot move their observed timestamps.
        let registered = futures_util::poll!(&mut acquiring);
        drop(locks);
        let guard = match registered {
            std::task::Poll::Ready(guard) => guard,
            std::task::Poll::Pending => acquiring.await,
        };
        (guard, accepted_at)
    }

    fn lock_for_run(locks: &mut HashMap<String, Weak<Mutex<()>>>, run_id: &str) -> Arc<Mutex<()>> {
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = locks
            .get(run_id)
            .and_then(Weak::upgrade)
            .unwrap_or_default();
        locks.insert(run_id.to_owned(), Arc::downgrade(&lock));
        lock
    }

    pub async fn initialize(&self, s: &Service) -> Result<()> {
        self.initialized
            .get_or_try_init(|| async {
                jobs::harvest_held_jobs_after_restart(s).await?;
                s.store.transaction(restore_after_restart).await
            })
            .await?;
        Ok(())
    }

    pub async fn start(self: &Arc<Self>, s: Arc<Service>) -> Result<()> {
        self.initialize(&s).await?;
        self.tasks.spawn(crate::chat_titles::run(s.clone()));
        self.tasks
            .spawn(crate::project_archives::maintain(s.clone()));
        self.tasks
            .spawn(crate::plugins::conditions::maintain(s.clone()));
        self.tasks
            .spawn(crate::plugins::provider_webhooks::maintain(s.clone()));
        // Disks are local to their node: no publication, eviction or remote
        // object collection runs. Storage status is still observed.
        self.tasks.spawn(crate::nodes::storage::monitor(s.clone()));
        self.tasks
            .spawn(crate::nodes::exclusive::maintain(s.clone()));
        self.tasks.spawn(clean_conversations(s.clone()));
        self.tasks.spawn(detach_environments(s.clone()));
        self.tasks.spawn(retire_environments(s.clone()));
        self.tasks.spawn(observe_native_cleanup(s.clone()));
        self.tasks.spawn(observe_background_jobs(s.clone()));
        self.tasks.spawn(self.clone().run_forever(s));
        Ok(())
    }

    async fn run_forever(self: Arc<Self>, s: Arc<Service>) {
        let mut timer = tokio::time::interval(Duration::from_secs(1));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = s.shutdown.cancelled() => break,
                _ = timer.tick() => {},
                () = self.wake.notified() => {},
            }
            if let Err(error) = self.tick(&s).await {
                audit(
                    &s.store,
                    "worker.error",
                    json!({ "message": error.message }),
                )
                .await;
            }
        }
    }

    pub fn notify_conversation_cleanup(&self) {
        self.conversation_cleanup.notify_one();
    }

    /// Wakes the retirement of expired environments, after an expiration or a stopped run.
    pub fn notify_retirement(&self) {
        self.retirement.notify_one();
        self.retirement_admission.notify_one();
    }

    /// Coalesce wakeups without losing work queued during an active scheduling pass.
    pub fn notify(&self) {
        self.wake.notify_one();
    }

    pub async fn deployment_lease(
        &self,
        s: &Service,
        owner: String,
        release: bool,
    ) -> Result<Value> {
        // Finish an in-flight scheduling pass before reporting the worker idle.
        // Otherwise account selection could launch a run after the lease returns.
        let tick = self.tick_lock.lock().await;
        s.store
            .transaction(move |db| {
                if db
                    .kv("deployment-lease")?
                    .is_some_and(|value| value != owner)
                {
                    return Err(Error::conflict(
                        "Another deployment holds the worker lease.",
                    ));
                }
                if release {
                    db.delete("deployment-lease")?;
                } else {
                    db.set("deployment-lease", &owner.into(), Some(now() + 20 * 60000))?;
                }
                Ok(())
            })
            .await?;
        let active_runs = self.active.lock().await.len();
        drop(tick);
        if release {
            self.notify();
        }
        Ok(json!({ "paused": !release, "activeRuns": active_runs }))
    }

    // Acquire before publishing Dispatched. Closing first prevents a new
    // delivery from slipping between the empty observation and cancellation.
    async fn native_delivery(
        &self,
        shutdown: &CancellationToken,
    ) -> Result<tokio_util::task::task_tracker::TaskTrackerToken> {
        let delivery = self.native_deliveries.token();
        if self.native_deliveries.is_closed() {
            drop(delivery);
            shutdown.cancelled().await;
            return Err(Error::conflict("Execution stopped before launch."));
        }
        Ok(delivery)
    }

    pub async fn drain_native_deliveries(&self) {
        self.native_deliveries.close();
        // Leave time for the existing bounded pause and fence while the
        // authenticated relay is still serving.
        let _ = tokio::time::timeout(Duration::from_secs(2), self.native_deliveries.wait()).await;
    }

    pub async fn close(&self) {
        let _guard = self.tick_lock.lock().await;
        self.tasks.close();
        self.tasks.wait().await;
    }
}

const RECOVERING: &str = "Recovering after worker restart";

/// Recovers executions and unfinished cleanup from the previous worker process.
fn restore_after_restart(db: &mut Db<'_>) -> Result<()> {
    db.restore_chat_summaries(None)?;
    crate::nodes::placement::release_unclaimed(db, None)?;
    // A controller may still own jobs after manager loss. Fence its existing
    // environment before settling native receipts that did not arrive on startup.
    let held = db.0.prepare("SELECT chat_id,state FROM conversation_checkpoints WHERE json_type(state,'$.heldEnvironment')='object'")?
        .query_map([], |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, state) in held {
        let mut saved: checkpoint::RunCheckpoint = serde_json::from_str(&state)?;
        idle::undo_hand_over(db, &id, &saved)?;
        if let Some(held) = saved.held_environment.take() {
            // The restarted manager fences this environment: its keep ends with it,
            // recorded as run out if its time passed meanwhile.
            keep::expire(db, &id, &held.attempt, crate::config::now())?;
            keep::forget(db, &id)?;
            let closing =
                saved.closing_held_generation.take().as_deref() == Some(held.generation.as_str());
            saved.retired_environment_deadline = Some(held.expires_at);
            let can_harvest_at_fence = saved.runner_id() == Some(held.attempt.as_str())
                && db.run(&id)?.is_some_and(|run| saved.native_execution(&run));
            if !can_harvest_at_fence {
                jobs::unknown(
                    db,
                    &id,
                    &held.attempt,
                    "The manager restarted while background work was active; completion is unknown.",
                )?;
            }
            let current = db
                .run_state(&id)?
                .ok_or_else(|| Error::not_found("Run not found"))?;
            let resting = idle::resting(db, &id, &saved)?;
            let queued_turn =
                current.status == RunStatus::Queued && saved.turn_pending == Some(true);
            // The marker goes before dispatch, so no engine received this message.
            let returned = resting
                && saved.turn_pending == Some(true)
                && matches!(current.status, RunStatus::Queued | RunStatus::Running);
            let running = current.status == RunStatus::Running;
            // The unfinished turn took an idle environment. Nothing else ran there.
            let turn = db.run(&id)?.unwrap_or_default();
            let took_idle =
                (running || current.status == RunStatus::Queued) && idle::took(db, &id, &turn)?;
            let received_after_idle = took_idle && idle::left_no_hold(db, &id, &turn, &saved)?;
            if (closing && queued_turn) || returned || received_after_idle {
                // The accepted fresh turn already owns its own input boundary.
                saved.retired_environment_deadline = None;
            }
            let chat_run = if matches!(current.status, RunStatus::Running | RunStatus::Succeeded) {
                db.run(&id)?
            } else {
                None
            };
            let message = chat_run
                .as_ref()
                .and_then(|run| run["chatExecution"]["messageId"].as_str());
            // The retained controller can start before the client process
            // is recorded. A launch claim keeps its normal reconciliation.
            let awaiting_launch = current.status == RunStatus::Running
                && saved.turn_pending == Some(true)
                && message.is_some()
                && saved.launched_turn.as_deref() != message;
            let received = saved
                .confirmed_retained_completion(&held.attempt, message)
                .filter(|_| current.cancel_requested_at.is_none() && saved.settled().is_none());
            let received_completion = received.is_some();
            let expired = !closing && now() >= held.expires_at;
            let held_between_turns =
                matches!(current.status, RunStatus::Waiting | RunStatus::Succeeded) || queued_turn;
            if let (Some(receipt), Some(run)) = (received, chat_run.as_ref()) {
                let completed = if current.status == RunStatus::Running {
                    let mut patch = crate::runs::RunChanges {
                        status: Some(RunStatus::Succeeded),
                        summary: Some(
                            receipt
                                .output_summary
                                .as_deref()
                                .unwrap_or(saved.last_message())
                                .to_owned(),
                        ),
                        finished_at: Some(Some(receipt.finished_at)),
                        error: Some(None),
                        retry: Some(None),
                        resume_available: Some(run["sessionId"].is_string()),
                        ..Default::default()
                    };
                    crate::chats::keep_reply_after_compaction(run, &mut patch)?;
                    db.change_run(&id, patch)?
                } else {
                    current.clone()
                };
                if !expired {
                    saved.settled = Some(Some(checkpoint::Settled::from_state(&completed)));
                }
            }
            if can_harvest_at_fence && !closing && !expired && !returned {
                saved.remember_native_wake(db, &id, &held.attempt, held.expires_at)?;
            }
            if can_harvest_at_fence
                && !closing
                && !expired
                && current.cancel_requested_at.is_none()
                && current.session_id.is_some()
                && saved.native_resume.is_none()
                && !returned
                && (awaiting_launch || queued_turn)
            {
                saved.native_resume = Some(checkpoint::NativeResume::Preparing {
                    deadline: held.expires_at,
                });
            }
            if returned {
                idle::return_to_queue(db, &id, &mut saved)?;
            } else if expired
                && saved.settled().is_none()
                && (held_between_turns || awaiting_launch || received_completion)
            {
                held::settle_retirement(
                    db,
                    &id,
                    &mut saved,
                    held::Retirement::Deadline,
                    held.expires_at,
                    Some(held.expires_at),
                )?;
                saved.store_in(db, &id)?;
                continue;
            }
            if resting && current.status == RunStatus::Succeeded && saved.settled().is_none() {
                saved.settled = Some(Some(checkpoint::Settled::from_state(&current)));
            }
            saved.store_in(db, &id)?;
            let status = if saved
                .settled()
                .is_some_and(|outcome| outcome.status == RunStatus::Succeeded)
            {
                RunStatus::Succeeded
            } else if matches!(current.status, RunStatus::Queued | RunStatus::Running) {
                RunStatus::Queued
            } else {
                RunStatus::Waiting
            };
            let recovering = running && (took_idle || returned);
            if recovering {
                db.event(&id, &EventKind::Status, RECOVERING, None)?;
            } else if !took_idle && !resting {
                db.event(&id, &EventKind::Status,
                    "Background work was interrupted by a manager restart; the old environment will be stopped before resuming.", None)?;
            }
            db.change_run(
                &id,
                crate::runs::RunChanges {
                    status: Some(status),
                    recovery_pending: Some(true),
                    account_wait_reason: (recovering && status == RunStatus::Queued)
                        .then(|| Some(format!("{RECOVERING}."))),
                    ..Default::default()
                },
            )?;
        }
    }
    for run in db.active_run_states()? {
        let id = &run.chat_id;
        if run.status != RunStatus::Running {
            let unbound_retry = run.status == RunStatus::Queued
                && !run.recovery_pending
                && run
                    .retry
                    .as_ref()
                    .is_some_and(|retry| retry.next_attempt_at.is_some())
                && checkpoint::RunCheckpoint::load_in(db, id)?.is_some_and(|saved| {
                    saved.managed()
                        && saved.provider_failed()
                        && !saved.has_provider_retry_reservation()
                        && saved.pending_paid_admission.is_none()
                });
            // Waiting was committed before fencing and release. A restart must
            // finish that cleanup even when the wakeup is still far away.
            // Recovery also settles a managed provider failure before an
            // unbound retry can reach admission.
            if run.status == RunStatus::Waiting
                || run.cancel_requested_at.is_some()
                || unbound_retry
            {
                db.change_run(
                    id,
                    crate::runs::RunChanges {
                        recovery_pending: Some(true),
                        ..Default::default()
                    },
                )?;
            }
            continue;
        }
        if checkpoint::RunCheckpoint::load_in(db, id)?.is_none() && run.started_at.is_some() {
            let patch = crate::runs::RunChanges {
                status : Some(RunStatus::Interrupted),
                finished_at : Some(Some(now())),
                summary : Some(("This run has no restart checkpoint. Review its working files before retrying.").to_owned()),
                ..Default::default()
            };
            db.change_run(id, patch)?;
            continue;
        }
        let patch = crate::runs::RunChanges {
            status: Some(RunStatus::Queued),
            recovery_pending: Some(true),
            finished_at: Some(None),
            capacity_wait_until: Some(None),
            // The controller clears a pending disk wait only after startup.
            account_wait_reason: (!disk_wait::pending_admission(&run))
                .then(|| Some(format!("{RECOVERING}."))),
            ..Default::default()
        };
        db.change_run(id, patch)?;
        db.event(id, &EventKind::Status, RECOVERING, None)?;
    }
    Ok(())
}

async fn clean_conversations(s: Arc<Service>) {
    let mut timer = tokio::time::interval(Duration::from_secs(15));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut reserve_first = false;
    loop {
        tokio::select! {
            () = s.shutdown.cancelled() => break,
            _ = timer.tick() => {}
            () = s.worker.conversation_cleanup.notified() => {}
        }
        tokio::select! {
            () = s.shutdown.cancelled() => break,
            result = s.cleanup_conversation_pass(reserve_first) => {
                if let Err(error) = result {
                    let detail = json!({ "message": error.message });
                    audit(&s.store, "conversation.cleanup_failed", detail).await;
                }
            }
        }
        reserve_first = !reserve_first;
    }
}

/// Admission owns only execution fencing and logical namespace detachment.
/// Slow physical erasure has a separate loop and never delays this one.
async fn detach_environments(s: Arc<Service>) {
    let mut timer = tokio::time::interval(Duration::from_secs(5));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = s.shutdown.cancelled() => break,
            _ = timer.tick() => {},
            () = s.worker.retirement_admission.notified() => {},
        }
        let work = async {
            s.detach_stopped_environments().await?;
            s.detach_retired_environments().await?;
            schedule::recover_completed_environments(&s).await
        };
        tokio::select! {
            () = s.shutdown.cancelled() => break,
            result = work => {
                if let Err(error) = result {
                    audit(&s.store, "environment.detachment_failed", json!({ "message": error.message })).await;
                }
            },
        }
    }
}

async fn observe_native_cleanup(s: Arc<Service>) {
    let mut timer = tokio::time::interval(Duration::from_secs(5));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = s.shutdown.cancelled() => return,
            _ = timer.tick() => {},
        }
        tokio::select! {
            () = s.shutdown.cancelled() => return,
            result = schedule::observe_native_cleanup(&s) => {
                if let Err(error) = result {
                    tracing::warn!(error = %error, "Could not schedule native cleanup observations");
                }
            }
        }
    }
}

/// Detaches stopped expired environments and retires their old disks and files.
async fn retire_environments(s: Arc<Service>) {
    let mut timer = tokio::time::interval(Duration::from_secs(5));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = s.shutdown.cancelled() => break,
            _ = timer.tick() => {}
            () = s.worker.retirement.notified() => {}
        }
        tokio::select! {
            () = s.shutdown.cancelled() => break,
            result = s.cleanup_retired_environments() => {
                if let Err(error) = result {
                    let detail = json!({ "message": error.message });
                    audit(&s.store, "environment.retirement_failed", detail).await;
                }
            }
        }
    }
}

/// Records an audit entry for a failure the worker already handled.
async fn audit(store: &Store, action: &str, detail: Value) {
    if let Err(error) = store.audit(action, detail).await {
        tracing::warn!(action, error = %error, "Could not record worker audit entry");
    }
}

/// Controller observations run independently from admission and heartbeat.
async fn observe_background_jobs(s: Arc<Service>) {
    let mut timer = tokio::time::interval(Duration::from_secs(1));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = s.shutdown.cancelled() => return,
            _ = timer.tick() => {}
        }
        tokio::select! {
            () = s.shutdown.cancelled() => return,
            observed = jobs::refresh_all(&s) => {
                if let Err(error) = observed {
                    tracing::warn!(error = %error, "Background job observation failed");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validation::text;

    #[tokio::test]
    async fn graceful_shutdown_waits_for_each_delivery_and_closes_admission() {
        let worker = Worker::default();
        let shutdown = CancellationToken::new();
        let first = worker.native_delivery(&shutdown).await.unwrap();
        let second = worker.native_delivery(&shutdown).await.unwrap();
        let drain = worker.drain_native_deliveries();
        tokio::pin!(drain);
        assert!(futures_util::poll!(&mut drain).is_pending());
        drop(first);
        assert!(futures_util::poll!(&mut drain).is_pending());
        let late = worker.native_delivery(&shutdown);
        tokio::pin!(late);
        assert!(futures_util::poll!(&mut late).is_pending());
        drop(second);
        drain.await;
        shutdown.cancel();
        assert!(late.await.is_err());
    }

    #[tokio::test]
    async fn graceful_shutdown_bounds_a_lost_acknowledgement() {
        let worker = Worker::default();
        let shutdown = CancellationToken::new();
        let _lost = worker.native_delivery(&shutdown).await.unwrap();
        tokio::time::timeout(Duration::from_secs(4), worker.drain_native_deliveries())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn restart_recovers_unbound_managed_retries_before_admission() {
        use crate::run_fixture::DbRunFixture;

        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let cause = crate::run_retry::Cause::classify(&json!({
                    "code": "server_error", "message": "Provider unavailable",
                }))
                .unwrap();
                let retry = crate::run_retry::Retry::next(None, cause.clone(), now()).unwrap();
                for (id, recovery_pending, owns_retry) in [
                    ("fenced", false, false),
                    ("pending-fence", true, false),
                    ("attempt-bound", false, true),
                ] {
                    db.add_run_fixture(&json!({
                        "id": id, "taskId": id, "status": "queued", "sessionId": "session",
                        "retry": retry, "recoveryPending": recovery_pending,
                    }))?;
                    let mut saved = checkpoint::RunCheckpoint::from_value(json!({
                        "prepared": { "backend": "native", "isolated": true },
                        "runnerId": "old-attempt", "remainingMs": null,
                        "completed": false, "providerFailed": true, "lastError": cause.message,
                        "retryCause": cause,
                    }))?;
                    if owns_retry {
                        saved.provider_retry_reservation = Some("old-attempt".into());
                    }
                    saved.store_in(db, id)?;
                }

                restore_after_restart(db)?;
                let bound = db.run_state("attempt-bound")?.unwrap();
                assert!(!bound.recovery_pending);
                assert_eq!(bound.retry, Some(retry));

                for id in ["fenced", "pending-fence"] {
                    assert!(db.run_state(id)?.unwrap().recovery_pending);
                    let saved = checkpoint::RunCheckpoint::load_in(db, id)?.unwrap();
                    assert!(!schedule::finish_recovery(db, id, Some(&saved))?);
                    let failed = db.run_state(id)?.unwrap();
                    assert_eq!(failed.status, RunStatus::Failed);
                    assert!(!failed.recovery_pending);
                    assert_eq!(failed.retry.unwrap().next_attempt_at, None);
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn retirement_and_restart_keep_the_parked_native_wakeup_cutoff() {
        use crate::run_fixture::DbRunFixture;

        for (restarting, paused, deferred, expired, goal) in [
            (false, false, false, false, false),
            (true, false, false, false, false),
            (true, true, false, false, false),
            (false, true, true, false, false),
            (true, false, true, true, false),
            (true, true, true, true, false),
            // A goal's next turn has its own time.
            (false, false, false, false, true),
            (true, false, false, false, true),
        ] {
            let root = tempfile::tempdir().unwrap();
            let store = Store::open(root.path()).unwrap();
            store
            .transaction(move |db| {
                let at = now();
                let deadline = at + if expired { -1_000 } else { 60_000 };
                let agent = crate::agents::new_agent(serde_json::from_value(json!({
                    "name": "Wait fixture",
                    "access": cairn_contracts::AccessPolicy { installation: true, delegation: true, ..Default::default() },
                    "exclusiveNodes": [], "plugins": [],
                }))?, None);
                db.save_agent(&agent)?;
                let agent_snapshot = db.agent_snapshot(&agent.id.to_string())?.unwrap();
                let wake = if goal { "goal:next" } else { "wake" };
                let mut wakeup = json!({
                    "id": wake, "messageId": "previous-turn", "reason": "Wait for the build",
                    "createdAt": at, "wakeAt": if deferred { deadline + 60_000 } else { at + 100 }, "seconds": 1,
                });
                let target = if expired {
                    let target = crate::config::id();
                    db.add_run_fixture(&json!({
                        "chatId": target, "status": "succeeded", "finishedAt": at,
                    }))?;
                    wakeup["condition"] = json!({"type": "task_finished", "chatId": target});
                    wakeup["createdAt"] = (deadline - 100).into();
                    Some(target)
                } else {
                    None
                };
                db.save_conversation_boundary(&json!({
                    "id": "chat", "paused": paused, "wakeup": wakeup,
                }))?;
                if let Some(target) = &target {
                    db.save_lineage(
                        target,
                        Some(&cairn_contracts::ConversationRequester {
                            chat_id: "chat".into(),
                            request_id: None,
                        }),
                    )?;
                }
                let run = db.add_run_fixture(&json!({
                    "chatId": "chat", "status": "succeeded",
                    "sessionId": "saved-session", "snapshot": {"agent": agent_snapshot},
                    "chatExecution": {"messageId": "previous-turn", "text": "Wait", "attachments": []},
                }))?;
                if expired {
                    let observed = crate::waits::observation(db, "chat", &run, at)?.unwrap();
                    assert_eq!(observed["finishedAt"], at, "The target resolved after hold expiry");
                }
                db.save_checkpoint_boundary("chat", &json!({
                    "prepared": { "backend": "native", "isolated": true },
                    "runnerId": "attempt", "completed": true,
                    "heldEnvironment": { "attempt": "attempt", "generation": "generation", "expiresAt": deadline },
                }))?;
                db.set(
                    &keep::key("chat"),
                    &json!({ "attempt": "attempt", "until": deadline, "reason": "Postgres", "keptAt": at }),
                    None,
                )?;

                if restarting {
                    restore_after_restart(db)?;
                } else {
                    let mut saved = checkpoint::RunCheckpoint::load_in(db, "chat")?.unwrap();
                    saved.held_environment = None;
                    held::settle_retirement(db, "chat", &mut saved, held::Retirement::Close, deadline, None)?;
                    saved.store_in(db, "chat")?;
                }
                let saved = checkpoint::RunCheckpoint::load_in(db, "chat")?.unwrap();
                assert!(saved.held_environment.is_none());
                assert!(db.kv(&keep::key("chat"))?.is_none(), "the retired environment keeps nothing");
                let ran_out: i64 = db.0.query_row(
                    "SELECT count(*) FROM events WHERE chat_id='chat'
                     AND json_extract(payload,'$.environmentKeep.ended')='expired'",
                    [],
                    |row| row.get(0),
                )?;
                assert_eq!(ran_out, i64::from(restarting && expired), "a keep that ran out meanwhile is recorded");
                assert_eq!(
                    saved.retired_native_wake,
                    Some(checkpoint::RetiredNativeWake { id: wake.into(), deadline: (!deferred && !goal).then_some(deadline) }),
                );
                assert!(db.conversation("chat")?.unwrap().wakeup.is_some());
                Ok(())
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn restart_preserves_queued_turn_while_fencing_held_background_work() {
        use crate::run_fixture::DbRunFixture;
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let deadline = now() + 60_000;
                for (id, session) in [("held", Some("saved-session")), ("fresh", None)] {
                    db.add_run_fixture(
                        &json!({"id":id, "taskId":id, "status":"queued", "sessionId":session}),
                    )?;
                    let mut saved = checkpoint::RunCheckpoint::fresh(None);
                    saved.runner_id = Some(Some(format!("{id}-attempt")));
                    saved.completed = Some(false);
                    saved.turn_pending = Some(true);
                    saved.prepared = Some(Some(json!({ "backend": "native", "isolated": true })));
                    saved.held_environment = Some(checkpoint::HeldEnvironment {
                        attempt: format!("{id}-attempt"),
                        generation: "generation".into(),
                        expires_at: deadline,
                    });
                    saved.store_in(db, id)?;
                }
                restore_after_restart(db)?;
                for (id, native_resume) in [
                    (
                        "held",
                        Some(checkpoint::NativeResume::Preparing { deadline }),
                    ),
                    ("fresh", None),
                ] {
                    let run = db.run_state(id)?.unwrap();
                    assert_eq!(run.status, RunStatus::Queued);
                    assert!(run.recovery_pending);
                    let saved = checkpoint::RunCheckpoint::load_in(db, id)?.unwrap();
                    assert_eq!(saved.turn_pending, Some(true));
                    assert!(!saved.completed());
                    assert!(saved.held_environment.is_none());
                    assert_eq!(saved.native_resume, native_resume);
                    assert!(saved.settled().is_none());
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn restart_recovers_a_receipt_committed_before_run_success() {
        use crate::run_fixture::DbRunFixture;
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let finished_at = now() - 2_000;
                for (id, receipt, expires_at) in [
                    ("matched-expired", "current", finished_at + 1_000),
                    ("matched-goal", "current", finished_at + 1_000),
                    ("matched-live", "current", finished_at + 60_000),
                    ("stale-expired", "previous", finished_at + 1_000),
                    ("stale-live", "previous", finished_at + 60_000),
                ] {
                    let chat_id = format!("chat-{id}");
                    db.add_run_fixture(&json!({
                    "id": id, "taskId": chat_id, "status": "running",
                    "chatExecution": {"messageId": "current", "text": "Work", "attachments": []},
                }))?;
                    db.save_conversation_boundary(&json!({"id": chat_id, "runId": id}))?;
                    if id == "matched-goal" {
                        crate::chats::goals::set(db, id, "current", "Ship it")?;
                    }
                    let mut saved = checkpoint::RunCheckpoint::fresh(None);
                    saved.runner_id = Some(Some("attempt".into()));
                    saved.completed = Some(true);
                    saved.last_message = Some("The delivered answer".to_owned());
                    saved.held_environment = Some(checkpoint::HeldEnvironment {
                        attempt: "attempt".into(),
                        generation: "generation".into(),
                        expires_at,
                    });
                    saved.retained_completion = Some(checkpoint::RetainedCompletion {
                        message_id: receipt.into(),
                        finished_at,
                        output_summary: None,
                    });
                    saved.store_in(db, id)?;
                }
                restore_after_restart(db)?;
                for id in ["matched-expired", "matched-goal", "matched-live"] {
                    let saved = checkpoint::RunCheckpoint::load_in(db, id)?.unwrap();
                    let settled = saved.settled().unwrap();
                    assert_eq!(settled.status, RunStatus::Succeeded);
                    assert_eq!(settled.finished_at, Some(finished_at));
                    assert_eq!(settled.summary.as_deref(), Some("The delivered answer"));
                    let run = db.run_state(id)?.unwrap();
                    assert!(run.recovery_pending);
                    assert_eq!(run.status, RunStatus::Succeeded);
                    assert_eq!(run.finished_at, Some(finished_at));
                }
                let pursued = db.conversation("matched-goal")?.unwrap();
                assert!(crate::chats::goals::owns(&pursued.wakeup.unwrap().id));
                for id in ["stale-expired", "stale-live"] {
                    let saved = checkpoint::RunCheckpoint::load_in(db, id)?.unwrap();
                    assert!(saved.settled().is_none());
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn restart_after_expiry_keeps_the_result_already_waiting_for_a_fence() {
        use crate::run_fixture::DbRunFixture;
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.add_run_fixture(
                &json!({"id":"held", "taskId":"task", "status":"queued", "recoveryPending":true}),
            )?;
                let mut saved = checkpoint::RunCheckpoint::fresh(None);
                saved.runner_id = Some(Some("attempt".into()));
                saved.held_environment = Some(checkpoint::HeldEnvironment {
                    attempt: "attempt".into(),
                    generation: "generation".into(),
                    expires_at: now() - 1,
                });
                saved.settled = Some(Some(checkpoint::Settled::failure(
                    RunStatus::Failed,
                    "The previous provider turn failed.",
                )));
                saved.store_in(db, "held")?;
                restore_after_restart(db)?;
                let saved = checkpoint::RunCheckpoint::load_in(db, "held")?.unwrap();
                assert_eq!(
                    saved.settled().unwrap().error.as_deref(),
                    Some("The previous provider turn failed.")
                );
                assert!(saved.held_environment.is_none());
                assert!(db.run_state("held")?.unwrap().recovery_pending);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn restart_preserves_a_wait_when_ordinary_close_started_before_the_cutoff() {
        use crate::run_fixture::DbRunFixture;
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let finished_at = now() - 2_000;
                db.add_run_fixture(&json!({
                "id": "closing", "taskId": "chat", "status": "succeeded", "finishedAt": finished_at,
                "chatExecution": {"messageId": "previous", "text": "Work", "attachments": []},
            }))?;
                db.save_conversation_boundary(&json!({"id": "chat", "runId": "closing"}))?;
                let mut chat = db.conversation("chat")?.unwrap();
                chat.wakeup = Some(serde_json::from_value(json!({
                    "id": "wait", "messageId": "previous", "reason": "Waiting for a delay",
                    "seconds": 60, "createdAt": finished_at, "wakeAt": finished_at + 60_000,
                }))?);
                db.save_conversation(&chat)?;
                let mut saved = checkpoint::RunCheckpoint::fresh(None);
                saved.runner_id = Some(Some("attempt".into()));
                saved.completed = Some(true);
                saved.retained_completion = Some(checkpoint::RetainedCompletion {
                    message_id: "previous".into(),
                    finished_at,
                    output_summary: None,
                });
                saved.closing_held_generation = Some("generation".into());
                saved.held_environment = Some(checkpoint::HeldEnvironment {
                    attempt: "attempt".into(),
                    generation: "generation".into(),
                    expires_at: finished_at + 1_000,
                });
                saved.store_in(db, "closing")?;
                restore_after_restart(db)?;
                let saved = checkpoint::RunCheckpoint::load_in(db, "closing")?.unwrap();
                assert!(saved.closing_held_generation.is_none());
                assert!(saved.held_environment.is_none());
                assert_eq!(saved.settled().unwrap().status, RunStatus::Succeeded);
                let run = db.run_state("closing")?.unwrap();
                assert!(run.recovery_pending);
                assert_eq!(run.status, RunStatus::Succeeded);
                assert_eq!(run.finished_at, Some(finished_at));
                assert!(db.conversation("chat")?.unwrap().wakeup.is_some());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn restart_releases_an_unclaimed_fresh_environment_reservation_but_keeps_execution_proofs()
     {
        use crate::{attempt_fixture::DbAttemptFixture, run_fixture::DbRunFixture};
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store.transaction(|db| {
            db.add_run_fixture(&json!({ "id": "run", "taskId": "task", "status": "succeeded", "createdAt": 0, "environmentExpiredAt": 1 }))?;
            checkpoint::RunCheckpoint { runner_id: Some(Some("bound".into())), ..Default::default() }.store_in(db, "run")?;
            for (attempt, leased) in [("unclaimed", false), ("bound", false), ("leased", true)] {
                db.put_attempt_fixture(&json!({ "id": attempt, "runId": "run", "released": false, "leaseRequired": leased, "diskMaterialized": false }))?;
            }
            restore_after_restart(db)?;
            assert_eq!(db.attempt_fixture("unclaimed")?.unwrap()["released"], true);
            assert_eq!(db.attempt_fixture("bound")?.unwrap()["released"], false);
            assert_eq!(db.attempt_fixture("leased")?.unwrap()["released"], false);
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn local_storage_observation_never_schedules_a_publication() {
        use crate::{node_fixture::StoreNodeFixture, run_fixture::DbRunFixture};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let root = tempfile::tempdir().unwrap();
        let observed = Arc::new(AtomicUsize::new(0));
        let calls = observed.clone();
        let controller = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let calls = calls.clone();
            async move {
                if request.uri().path().ends_with("/storage-status") {
                    calls.fetch_add(1, Ordering::SeqCst);
                }
                axum::Json(json!({
                    "mode": "vm-image", "availability": "available", "localBytes": 4096,
                    "paused": false, "waitingFor": null,
                }))
            }
        });
        let (listener, address) = crate::common::bind().await;
        let server = crate::common::serve(listener, controller);
        let mut config = crate::common::config(root.path());
        config.runner_url = format!("http://{address}");
        let service = Service::new(config).await.unwrap();
        let run = crate::config::id();
        service
            .store
            .put_node_fixture(json!({
                "id": crate::nodes::LOCAL_NODE_ID,
                "revoked": false,
                "retainedRuns": [run],
            }))
            .await
            .unwrap();
        service
            .store
            .transaction({
                let run = run.clone();
                move |db| {
                    db.add_run_fixture(&json!({
                        "id": run, "taskId": run, "status": "succeeded", "createdAt": now(),
                        "isolated": true, "nodeId": crate::nodes::LOCAL_NODE_ID,
                        "storage": { "mode": "vm-image" }
                    }))?;
                    Ok(())
                }
            })
            .await
            .unwrap();
        service.worker.start(service.clone()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while observed.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(service.store.run(&run).await.unwrap()["backup"].is_null());
        service.shutdown.cancel();
        server.abort();
    }

    #[tokio::test]
    async fn committed_work_and_deployment_release_wake_the_scheduler() {
        let root = tempfile::TempDir::new().unwrap();
        std::fs::create_dir(root.path().join("home")).unwrap();
        let config = crate::config::Config {
            claude_bin: "claude".into(),
            opencode_bin: "opencode".into(),
            ..crate::config::Config::for_test(root.path())
        };
        let s = Service::new(config).await.unwrap();
        let chat = s
            .chat_create(json!({"agentId":crate::config::MAIN_AGENT_ID}))
            .await
            .unwrap();
        let chat_id = text(&chat, "id");
        s.chat_send(chat_id, json!({"id":crate::config::id(),"text":"Hello"}))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_millis(100), s.worker.wake.notified())
            .await
            .unwrap();
        assert_eq!(
            s.chat_detail(chat_id).await.unwrap()["messages"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(s.chat_send(chat_id, json!({"text":""})).await.is_err());
        assert!(
            tokio::time::timeout(Duration::from_millis(10), s.worker.wake.notified())
                .await
                .is_err()
        );
        s.chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        let run = s.store.run(chat_id).await.unwrap();
        s.worker
            .deployment_lease(&s, "test".into(), false)
            .await
            .unwrap();
        s.worker.tick(&s).await.unwrap();
        assert!(s.worker.active.lock().await.is_empty());
        assert_eq!(
            s.store.run(text(&run, "chatId")).await.unwrap()["status"],
            "queued"
        );
        s.worker
            .deployment_lease(&s, "test".into(), true)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_millis(100), s.worker.wake.notified())
            .await
            .unwrap();
        assert!(s.store.kv("deployment-lease").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn scheduling_wakeups_survive_a_busy_worker_and_coalesce() {
        let worker = Worker::default();
        let busy = worker.tick_lock.lock().await;
        worker.notify();
        worker.notify();
        drop(busy);
        tokio::time::timeout(Duration::from_millis(100), worker.wake.notified())
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(10), worker.wake.notified())
                .await
                .is_err()
        );
        worker.notify();
        tokio::time::timeout(Duration::from_millis(100), worker.wake.notified())
            .await
            .unwrap();
    }
}
