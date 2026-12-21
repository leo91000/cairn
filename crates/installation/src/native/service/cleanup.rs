//! Bridge the isolated physical worker to the authenticated attempt result.
use super::super::cleanup::read_attempt_evidence;
use super::*;

// The manager can miss the underlying failure if this optional probe stalls.
const WAIT_RETIREMENT_PROBE: Duration = Duration::from_millis(250);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Completed {
    pub completion: directory::Completion,
}

pub(super) struct CloseWork {
    pub protection: Option<tokio::task::JoinHandle<()>>,
    pub mounted: Option<Arc<directory::Handle>>,
    pub mounts: Arc<Mutex<HashMap<String, Arc<directory::Handle>>>>,
    pub storage_close: StorageClose,
    pub completion_lock: Arc<Mutex<()>>,
    pub execution_guard: Arc<Mutex<()>>,
    pub _owner: Option<Arc<crate::file_lock::Guard>>,
    pub data: PathBuf,
    pub exported: bool,
    pub suspension: Arc<super::super::suspension::Suspension>,
    pub state: PathBuf,
    pub run: String,
    pub attempt: String,
    pub completion: Option<directory::Completion>,
}

#[async_trait::async_trait]
impl super::super::cleanup::Work for CloseWork {
    async fn run(&mut self) -> Result<()> {
        // A late freeze/thaw must settle before releasing disk ownership, but
        // its runtime can itself be blocked by the execution's filesystem I/O.
        if let Some(protection) = self.protection.take() {
            let _ = protection.await;
        }
        let _execution = self.execution_guard.lock().await;
        if self.mounted.is_none() {
            self.mounted = self.mounts.lock().await.get(&self.run).cloned();
        }
        self.storage_close.drain().await?;
        super::super::identity::Mapped::recover(&self.state, &self.attempt, &self.run)?;
        if !self.exported {
            let root = workspace::directory(&self.state, &self.run)?;
            let output = directory::view(&self.state, &self.run)
                .map_or_else(|_| root.join("data/output"), |view| view.output);
            let result = output.join("result.md");
            if let Ok(file) = crate::artifacts::file::open_export(&result, &output).await {
                let file = tokio::fs::File::from_std(file);
                let mut bytes = Vec::new();
                if file.take(1_000_001).read_to_end(&mut bytes).await.is_ok()
                    && bytes.len() <= 1_000_000
                {
                    let target = self
                        .data
                        .join("runs")
                        .join(&self.run)
                        .join("output/result.md");
                    let _ = atomic_write(&target, &bytes).await;
                }
            }
            self.exported = true;
        }
        if self.completion.is_none() {
            self.completion = Some(if let Some(mounted) = &self.mounted {
                self.storage_close
                    .finish(async {
                        let _ingress = mounted.ingress.lock().await;
                        mounted.mount.lock().await.close().await
                    })
                    .await?
            } else {
                directory::recover_completed(&self.state, &self.run, &self.attempt).await?;
                directory::Completion::Aborted
            });
        }
        let mut mounts = self.mounts.lock().await;
        if self.mounted.as_ref().is_some_and(|owned| {
            mounts
                .get(&self.run)
                .is_some_and(|current| Arc::ptr_eq(owned, current))
        }) {
            mounts.remove(&self.run);
        }
        drop(mounts);
        let _completion = self.completion_lock.lock().await;
        atomic_write(
            &self.state.join(format!("{}.cleanup-result", self.attempt)),
            &serde_json::to_vec(&Completed {
                completion: self.completion.unwrap(),
            })?,
        )
        .await?;
        // Late completion must retire this exact attempt before its quarantine
        // can disappear. Otherwise restart may select an obsolete active file.
        self.suspension.finish().await?;
        if self
            .state
            .join(format!("{}.exit", self.attempt))
            .try_exists()?
        {
            match tokio::fs::remove_file(self.state.join(format!("{}.active", self.attempt))).await
            {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    async fn pending(&mut self, message: &str) -> Result<()> {
        let _completion = self.completion_lock.lock().await;
        let path = self.state.join(format!("{}.exit", self.attempt));
        let Ok(bytes) = tokio::fs::read(path).await else {
            return Ok(());
        };
        let previous: Value = serde_json::from_slice(&bytes)?;
        if crate::runner::native_cleanup_failure(&previous, &self.attempt).is_some() {
            record_pending(&self.state, &self.attempt, message).await?;
        }
        Ok(())
    }
}

fn interrupted_exit(result: &Value) -> bool {
    result["StatusCode"] == crate::runner::CONTROLLER_INTERRUPTED
        && result["PhysicalFinalized"] != true
        && result["FinalizationFailed"] != true
        && result["NativeCleanup"].is_null()
        && result["NativeStartupRefusal"].is_null()
}

fn pending_result(id: &str, message: &str, reason: Option<crate::runner::TerminalReason>) -> Value {
    let diagnostic: String = message
        .chars()
        .filter(|c| !c.is_control())
        .take(2048)
        .collect();
    let mut result = json!({
        "NativeCleanup": { "attemptId": id, "workloadFenced": true, "message": diagnostic },
    });
    if let Some(reason @ crate::runner::TerminalReason::UnstoppedProcess(_)) = reason {
        result["TerminalReason"] = json!(reason);
    }
    result
}

async fn record_pending(state: &Path, id: &str, message: &str) -> Result<()> {
    let reason = Controller::read_terminal_reason(&state.join(format!("{id}.terminal"))).await;
    let result = pending_result(id, message, reason);
    let path = state.join(format!("{id}.exit"));
    let bytes = serde_json::to_vec(&result).unwrap();
    tokio::time::timeout(Duration::from_secs(2), atomic_write(&path, &bytes))
        .await
        .map_err(|_| Error::unavailable("Persisting native cleanup result timed out."))??;
    Ok(())
}

impl Controller {
    pub(super) async fn record_cleanup_pending(&self, id: &str, message: &str) -> Result<()> {
        record_pending(&self.state, id, message).await
    }

    pub(super) async fn native_start_refusal_owner(&self, id: &str) -> Result<Option<String>> {
        let Some(bytes) =
            read_attempt_evidence(&self.file(id, NATIVE_START_REFUSAL_FILE), 36, false).await?
        else {
            return Ok(None);
        };
        let owner = String::from_utf8(bytes).map_err(Error::internal)?;
        uuid(&owner)?;
        Ok(Some(owner))
    }

    pub(super) async fn native_start_refusal(&self, id: &str) -> Option<Value> {
        self.native_start_refusal_owner(id).await.ok().flatten()?;
        Some(json!({
            "StatusCode": crate::runner::CONTROLLER_INTERRUPTED,
            "NativeStartupRefusal": {
                "attemptId": id,
                "reason": crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
            },
        }))
    }

    pub(super) async fn stopped_result(&self, id: &str) -> Value {
        let Ok(bytes) = tokio::fs::read(self.file(id, "exit")).await else {
            return self
                .native_start_refusal(id)
                .await
                .unwrap_or_else(|| json!({}));
        };
        let Ok(result) = serde_json::from_slice::<Value>(&bytes) else {
            return json!({});
        };
        // DELETE can be the manager's only observation of a settled turn.
        // Preserve the saved result unless recovery now has a fenced failure.
        if result == crate::runner::CONTROLLER_INTERRUPTED || interrupted_exit(&result) {
            let code = if result.is_number() {
                json!({ "StatusCode": result })
            } else {
                result.clone()
            };
            if let Ok(Some(observed)) = self.recovery.wait_result(&self.state, id, code).await
                && crate::runner::native_cleanup_failure(&observed, id).is_some()
            {
                return observed;
            }
        }
        if let Some(cleanup) = crate::runner::native_cleanup_failure(&result, id)
            && self.cleanup_receipt_superseded(id, None).await
        {
            // Successful disk retirement cannot repair failed supervision.
            if let Some(reason) = cleanup.terminal_reason {
                return json!({
                    "StatusCode": crate::runner::CONTROLLER_FAILED,
                    "PhysicalFinalized": true,
                    "TerminalReason": reason,
                });
            }
            // A new fence must not report that the verified close is still pending.
            tracing::debug!(attempt = id, "Ignoring superseded native cleanup receipt");
            return json!({});
        }
        result
    }

    pub(super) async fn reconcile_wait_result(&self, id: &str, mut result: Value) -> Value {
        let interrupted = interrupted_exit(&result);
        if interrupted || crate::runner::native_cleanup_failure(&result, id).is_some() {
            let retired = tokio::time::timeout(WAIT_RETIREMENT_PROBE, async {
                self.cleanup_flushed(id).await && self.cleanup_reusable(id, Some(id)).await
            })
            .await
            .unwrap_or(false);
            // A post-exit timeout leaves 75 on disk. A follow-up retirement
            // query can still prove closure from the durable flush and owner
            // receipts, even across a second restart. Ordinary waits keep 75.
            if interrupted {
                if !retired {
                    return result;
                }
                let reason = serde_json::from_value(result["TerminalReason"].clone()).ok();
                result = pending_result(id, "Native disk cleanup completed.", reason);
            }
            let cleanup = result["NativeCleanup"].as_object_mut().unwrap();
            cleanup.remove("retired");
            if retired {
                cleanup.insert("retired".into(), true.into());
            }
        }
        result
    }

    async fn cleanup_receipt_superseded(&self, id: &str, attempt: Option<&str>) -> bool {
        self.cleanup_flushed(id).await && self.cleanup_reusable(id, attempt).await
    }

    pub(super) async fn cleanup_status(&self, id: &str) -> Result<Value> {
        uuid(id)?;
        let check = async {
            let flushed = self.cleanup_flushed(id).await;
            let reusable = self.cleanup_reusable(id, None).await;
            (flushed && reusable, reusable)
        };
        let (flushed, reusable) = tokio::time::timeout(WAIT_RETIREMENT_PROBE, check)
            .await
            .unwrap_or_default();
        Ok(json!({ "attemptId": id, "flushed": flushed, "reusable": reusable }))
    }

    async fn cleanup_flushed(&self, id: &str) -> bool {
        let Ok(Some(bytes)) =
            read_attempt_evidence(&self.file(id, "cleanup-result"), 1024, false).await
        else {
            return false;
        };
        bytes.trim_ascii_start().starts_with(b"{")
            && matches!(
                serde_json::from_slice::<Completed>(&bytes),
                Ok(Completed {
                    completion: directory::Completion::Flushed,
                })
            )
    }

    async fn cleanup_reusable(&self, id: &str, attempt: Option<&str>) -> bool {
        // Several interrupted attempts can share a startup worker. Its
        // quarantine owner can differ from this attempt without being newer.
        let Ok(Some(owner)) = read_attempt_evidence(&self.file(id, "run"), 36, false).await else {
            return false;
        };
        let Ok(run) = std::str::from_utf8(&owner) else {
            return false;
        };
        // The completion file is written before final suspension accounting
        // and quarantine retirement. Require both durable markers to be gone.
        uuid(run).is_ok()
            && self.recovery.retired(&self.state, id).await
            && matches!(
                tokio::fs::symlink_metadata(self.file(id, "active")).await,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            )
            && self.cleanup.retired(&self.state, run, attempt).await
    }
}

// A restarted controller has no in-memory Attempt. Index its startup inventory
// before serving waits, including the interval before the worker gets a ticket.
#[derive(Default)]
pub(super) struct RecoveryTicket {
    registered: std::sync::OnceLock<(super::super::cleanup::Ticket, tokio::time::Instant)>,
    fenced: std::sync::atomic::AtomicBool,
}

impl RecoveryTicket {
    pub fn register(&self, ticket: super::super::cleanup::Ticket) {
        self.registered
            .get_or_init(|| (ticket, tokio::time::Instant::now()));
    }

    pub fn confirm_fence(&self) {
        self.fenced
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

#[derive(Clone, Default)]
pub(super) struct RecoveryTickets {
    attempts: Arc<HashMap<String, Arc<RecoveryTicket>>>,
}

impl RecoveryTickets {
    pub fn new(pending: &HashMap<String, String>, interrupted: Vec<(String, String)>) -> Self {
        let mut tickets: HashMap<String, Arc<RecoveryTicket>> = pending
            .values()
            .map(|attempt| (attempt.clone(), Arc::default()))
            .collect();

        // One worker retires every interrupted attempt for the same run.
        for (attempt, run) in interrupted {
            let ticket = tickets[&pending[&run]].clone();
            tickets.insert(attempt, ticket);
        }
        Self {
            attempts: Arc::new(tickets),
        }
    }

    pub fn worker(&self, attempt: &str) -> Arc<RecoveryTicket> {
        self.attempts[attempt].clone()
    }

    async fn lookup(&self, state: &Path, id: &str) -> std::io::Result<Option<&RecoveryTicket>> {
        if self.attempts.is_empty() || self.attempts.contains_key(id) {
            return Ok(self.attempts.get(id).map(Arc::as_ref));
        }

        // After another crash only the quarantine owner may still be in the
        // startup inventory. A later recovery of the same run is unrelated.
        let path = state.join(format!("{id}.recovery-owner"));
        let Some(owner) = tokio::time::timeout(
            WAIT_RETIREMENT_PROBE,
            read_attempt_evidence(&path, 36, false),
        )
        .await
        .map_err(std::io::Error::other)??
        else {
            return Ok(None);
        };
        let owner = std::str::from_utf8(&owner).map_err(std::io::Error::other)?;
        if uuid(owner).is_err() {
            return Err(std::io::Error::other("Invalid native recovery owner."));
        }
        Ok(self.attempts.get(owner).map(Arc::as_ref))
    }

    async fn retired(&self, state: &Path, id: &str) -> bool {
        match self.lookup(state, id).await {
            Ok(None) => true,
            Ok(Some(recovery)) => recovery.registered.get().is_some_and(|(ticket, _)| {
                matches!(ticket.current(), super::super::cleanup::Outcome::Complete)
            }),
            Err(_) => false,
        }
    }

    pub async fn wait_result(
        &self,
        state: &Path,
        id: &str,
        result: Value,
    ) -> std::io::Result<Option<Value>> {
        // A crash between a final write and unlink must not hide that verdict.
        if !interrupted_exit(&result) {
            return Ok(Some(result));
        }
        let Some(recovery) = self.lookup(state, id).await? else {
            return Ok(Some(result));
        };
        let Some((ticket, started)) = recovery.registered.get() else {
            return Ok(None);
        };
        // A failure requires a pending observation *after* the deadline and fence.
        let can_report = started.elapsed() >= super::super::cleanup::WAIT
            && recovery.fenced.load(std::sync::atomic::Ordering::Acquire);
        let super::super::cleanup::Outcome::Pending(message) = ticket.current() else {
            return Ok(Some(result));
        };

        // Retirement can stall after the ordinary exit is committed, even
        // while clearing quarantine. Preserve that exit on disk and report a
        // bounded failure without taking the worker's completion lock.
        if !can_report {
            return Ok(None);
        }
        let reason = serde_json::from_value(result["TerminalReason"].clone()).ok();
        Ok(Some(pending_result(id, &message, reason)))
    }
}

pub(super) async fn record_recovery_owner(path: &Path, attempt: &str, owner: &str) -> Result<()> {
    // The association must survive removal of this sibling's active marker.
    // It only selects an existing wait ticket, never a workload to stop.
    if attempt != owner {
        atomic_write(&path.with_extension("recovery-owner"), owner.as_bytes()).await?;
    }
    Ok(())
}

pub(super) struct RecoveryWork {
    pub recovery: Arc<RecoveryTicket>,
    pub state: PathBuf,
    pub run: String,
    pub attempt: String,
    pub fenced: Option<Vec<(String, PathBuf)>>,
    pub progress: Arc<Mutex<RecoveryProgress>>,
}

#[derive(Default)]
pub(super) struct RecoveryProgress {
    attempts: Option<Vec<(String, PathBuf)>>,
    complete: bool,
    report: bool,
}

pub(super) fn observe_recovery(
    state: PathBuf,
    attempt: String,
    progress: Arc<Mutex<RecoveryProgress>>,
    mut ticket: super::super::cleanup::Ticket,
) -> Result<()> {
    super::super::cleanup::spawn(async move {
        if matches!(
            ticket.wait(super::super::cleanup::WAIT).await,
            super::super::cleanup::Outcome::Complete
        ) {
            return;
        }
        loop {
            let mut current = progress.lock().await;
            if current.complete {
                return;
            }
            current.report = true;
            if let Some(attempts) = &current.attempts {
                let message = match ticket.current() {
                    super::super::cleanup::Outcome::Complete => return,
                    super::super::cleanup::Outcome::Pending(message) => message,
                };
                if let Err(error) =
                    record_recovery_pending(&state, &attempt, attempts, &message).await
                {
                    tracing::error!(%error, "Could not persist pending native recovery result");
                }
            }
            drop(current);
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    })?;
    Ok(())
}

async fn record_recovery_pending(
    state: &Path,
    attempt: &str,
    attempts: &[(String, PathBuf)],
    message: &str,
) -> Result<()> {
    let mut ids = vec![attempt];
    ids.extend(attempts.iter().map(|(id, _)| id.as_str()));
    ids.sort_unstable();
    ids.dedup();
    for id in ids {
        let path = state.join(format!("{id}.exit"));
        match tokio::fs::read(&path).await {
            Ok(bytes) => {
                let previous = serde_json::from_slice::<Value>(&bytes)?;
                if crate::runner::native_cleanup_failure(&previous, id).is_none() {
                    continue;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        record_pending(state, id, message).await?;
    }
    Ok(())
}

#[async_trait::async_trait]
impl super::super::cleanup::Work for RecoveryWork {
    async fn run(&mut self) -> Result<()> {
        if self.fenced.is_none() {
            let mut attempts = Vec::new();
            let mut entries = tokio::fs::read_dir(&self.state).await?;
            while let Some(entry) = entries.next_entry().await? {
                let path = entry.path();
                if path
                    .extension()
                    .is_none_or(|extension| extension != "active")
                {
                    continue;
                }
                if tokio::fs::read_to_string(&path).await? != self.run {
                    continue;
                }
                let attempt = path
                    .file_stem()
                    .and_then(|value| value.to_str())
                    .ok_or_else(|| Error::conflict("Invalid native attempt marker."))?
                    .to_owned();
                uuid(&attempt)?;
                attempts.push((attempt, path));
            }
            systemd::stop(&self.attempt).await?;
            for (attempt, _) in &attempts {
                systemd::stop(attempt).await?;
            }
            super::super::identity::Mapped::recover(&self.state, &self.attempt, &self.run)?;
            for (attempt, _) in &attempts {
                super::super::identity::Mapped::recover(&self.state, attempt, &self.run)?;
            }
            self.fenced = Some(attempts);
        }
        // The independent observer publishes a failure only once this recovery
        // exceeds its observation budget and the workload fence is confirmed.
        self.recovery.confirm_fence();
        self.progress.lock().await.attempts = self.fenced.clone();

        // Leave the fence observable if an owner write stalls before any
        // exit exists. No active marker is removed until every write settles.
        for (attempt, path) in self.fenced.as_ref().unwrap() {
            record_recovery_owner(path, attempt, &self.attempt).await?;
        }
        directory::recover_completed(&self.state, &self.run, &self.attempt).await?;
        super::super::suspension::recover(&self.state, &self.attempt).await?;
        match tokio::fs::remove_file(self.state.join("native-preparations").join(&self.attempt))
            .await
        {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        // Settle receipts only after directory recovery succeeds. The observer
        // cannot publish a delayed failure once completion wins this lock.
        let mut progress = self.progress.lock().await;
        for (attempt, path) in self.fenced.as_ref().unwrap() {
            super::super::suspension::recover(&self.state, attempt).await?;
            preserve_interrupted_exit(path).await?;
            match tokio::fs::remove_file(self.state.join("native-preparations").join(attempt)).await
            {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            match tokio::fs::remove_file(path).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        progress.complete = true;
        Ok(())
    }

    async fn pending(&mut self, message: &str) -> Result<()> {
        let current = self.progress.lock().await;
        if current.report
            && let Some(attempts) = &current.attempts
        {
            record_recovery_pending(&self.state, &self.attempt, attempts, message).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::cleanup::Work;
    use super::*;

    #[tokio::test]
    async fn quick_recovery_observer_keeps_the_normal_interrupted_result() {
        struct Complete;
        #[async_trait::async_trait]
        impl Work for Complete {
            async fn run(&mut self) -> Result<()> {
                Ok(())
            }
        }
        let root = tempfile::tempdir().unwrap();
        let run = crate::config::id();
        let attempt = crate::config::id();
        let active = root.path().join(format!("{attempt}.active"));
        std::fs::write(&active, &run).unwrap();
        preserve_interrupted_exit(&active).await.unwrap();
        let progress = Arc::new(Mutex::new(RecoveryProgress {
            attempts: Some(vec![(attempt.clone(), active)]),
            complete: false,
            report: false,
        }));
        let mut ticket = super::super::super::cleanup::Registry::default()
            .start(root.path(), &run, &attempt, Complete)
            .unwrap();
        observe_recovery(
            root.path().into(),
            attempt.clone(),
            progress.clone(),
            ticket.clone(),
        )
        .unwrap();
        assert!(matches!(
            ticket.wait(Duration::from_secs(2)).await,
            super::super::super::cleanup::Outcome::Complete
        ));
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!progress.lock().await.report);
        assert_eq!(
            std::fs::read_to_string(root.path().join(format!("{attempt}.exit"))).unwrap(),
            crate::runner::CONTROLLER_INTERRUPTED.to_string()
        );
    }

    #[tokio::test]
    async fn completed_recovery_keeps_interrupted_exit_without_reporting_failure() {
        let root = tempfile::tempdir().unwrap();
        let attempt = crate::config::id();
        let marker = root.path().join(format!("{attempt}.active"));
        std::fs::write(&marker, b"run").unwrap();
        let progress = Arc::new(Mutex::new(RecoveryProgress::default()));
        let mut work = RecoveryWork {
            recovery: Arc::default(),
            state: root.path().into(),
            run: crate::config::id(),
            attempt: attempt.clone(),
            fenced: Some(vec![(attempt.clone(), marker.clone())]),
            progress: progress.clone(),
        };
        work.progress.lock().await.attempts = work.fenced.clone();
        work.pending("ordinary recovery").await.unwrap();
        assert!(!root.path().join(format!("{attempt}.exit")).exists());
        preserve_interrupted_exit(&marker).await.unwrap();
        progress.lock().await.complete = true;
        assert_eq!(
            std::fs::read_to_string(root.path().join(format!("{attempt}.exit"))).unwrap(),
            crate::runner::CONTROLLER_INTERRUPTED.to_string()
        );
    }

    #[tokio::test]
    async fn recovered_cleanup_result_requires_workload_fence_and_keeps_its_cause() {
        let root = tempfile::tempdir().unwrap();
        let attempt = crate::config::id();
        let mut work = RecoveryWork {
            recovery: Arc::default(),
            state: root.path().into(),
            run: crate::config::id(),
            attempt: attempt.clone(),
            fenced: None,
            progress: Arc::default(),
        };
        work.pending("unsafe before fence").await.unwrap();
        let path = root.path().join(format!("{attempt}.exit"));
        assert!(!path.exists());
        work.fenced = Some(Vec::new());
        work.progress.lock().await.attempts = Some(Vec::new());
        work.pending("still within observation budget")
            .await
            .unwrap();
        assert!(!path.exists());
        work.progress.lock().await.report = true;
        work.pending("Held by valkey pid 42").await.unwrap();
        let result: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let result = crate::runner::native_cleanup_failure(&result, &attempt).unwrap();
        assert_eq!(
            result.native_cleanup.as_deref(),
            Some("Held by valkey pid 42")
        );
        assert!(!result.physical_finalized);
        work.pending("Updated holder diagnosis").await.unwrap();
        let result: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            crate::runner::native_cleanup_failure(&result, &attempt)
                .unwrap()
                .native_cleanup
                .as_deref(),
            Some("Updated holder diagnosis")
        );
        std::fs::write(&path, b"0").unwrap();
        work.pending("Do not replace successful exit")
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"0");
    }

    #[tokio::test]
    async fn blocked_protection_remains_owned_without_blocking_the_cleanup_observer() {
        let (_root, controller) = super::super::tests::fixture().await;
        let run = crate::config::id();
        let attempt = crate::config::id();
        private_dir(&workspace::directory(&controller.state, &run).unwrap())
            .await
            .unwrap();
        let (release, blocked) = tokio::sync::oneshot::channel::<()>();
        let protection = tokio::spawn(async move {
            let _ = blocked.await;
        });
        let work = CloseWork {
            protection: Some(protection),
            mounted: None,
            mounts: controller.mounted.clone(),
            storage_close: StorageClose::default(),
            completion_lock: Arc::default(),
            execution_guard: Arc::default(),
            _owner: None,
            data: controller.data.clone(),
            exported: true,
            suspension: Arc::new(super::super::super::suspension::Suspension::new(
                &controller.state,
                &attempt,
            )),
            state: controller.state.clone(),
            run: run.clone(),
            attempt,
            completion: Some(directory::Completion::Aborted),
        };
        let mut ticket = controller
            .cleanup
            .start(&controller.state, &run, &work.attempt.clone(), work)
            .unwrap();
        assert!(matches!(
            ticket.wait(Duration::from_millis(20)).await,
            super::super::super::cleanup::Outcome::Pending(_)
        ));
        assert!(super::super::super::cleanup::check(&controller.state, &run).is_err());
        assert_eq!(controller.health().await["backend"], "native");
        release.send(()).unwrap();
        assert!(matches!(
            ticket.wait(Duration::from_secs(2)).await,
            super::super::super::cleanup::Outcome::Complete
        ));
    }

    #[tokio::test]
    async fn late_execution_fence_keeps_disk_quarantine_before_completion() {
        let (_root, controller) = super::super::tests::fixture().await;
        let run = crate::config::id();
        let attempt = crate::config::id();
        private_dir(&workspace::directory(&controller.state, &run).unwrap())
            .await
            .unwrap();
        atomic_write(&controller.file(&attempt, "active"), run.as_bytes())
            .await
            .unwrap();
        atomic_write(&controller.file(&attempt, "run"), run.as_bytes())
            .await
            .unwrap();
        controller
            .record_cleanup_pending(&attempt, "pending disk operation")
            .await
            .unwrap();
        let execution_guard = Arc::new(Mutex::new(()));
        let running = execution_guard.clone().lock_owned().await;
        let mut work = CloseWork {
            protection: None,
            mounted: None,
            mounts: controller.mounted.clone(),
            storage_close: StorageClose::default(),
            completion_lock: Arc::default(),
            execution_guard,
            _owner: None,
            data: controller.data.clone(),
            exported: true,
            suspension: Arc::new(super::super::super::suspension::Suspension::new(
                &controller.state,
                &attempt,
            )),
            state: controller.state.clone(),
            run: run.clone(),
            attempt: attempt.clone(),
            completion: Some(directory::Completion::Flushed),
        };
        assert!(
            tokio::time::timeout(Duration::from_millis(20), work.run())
                .await
                .is_err()
        );
        assert!(controller.file(&attempt, "active").exists());
        work.pending("disk held by valkey pid 42").await.unwrap();
        let value = controller.stopped_result(&attempt).await;
        assert_eq!(
            crate::runner::native_cleanup_failure(&value, &attempt)
                .unwrap()
                .native_cleanup
                .as_deref(),
            Some("disk held by valkey pid 42")
        );
        super::super::super::cleanup::quarantine(&controller.state, &run, &attempt).unwrap();
        let mut ticket = controller
            .cleanup
            .start(&controller.state, &run, &attempt, work)
            .unwrap();
        drop(running);
        assert!(matches!(
            ticket.wait(Duration::from_secs(2)).await,
            super::super::super::cleanup::Outcome::Complete
        ));
        assert!(!controller.file(&attempt, "active").exists());
        assert!(controller.file(&attempt, "cleanup-result").exists());
        assert_eq!(controller.stopped_result(&attempt).await, json!({}));
        let response = controller.wait(&attempt, true);
        let history = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let history = serde_json::from_slice::<Value>(&history).unwrap();
        let mut retired = value.clone();
        retired["NativeCleanup"]["retired"] = true.into();
        assert_eq!(history, retired);
        assert_eq!(
            serde_json::from_slice::<Value>(
                &std::fs::read(controller.file(&attempt, "exit")).unwrap()
            )
            .unwrap(),
            value
        );

        let later_attempt = crate::config::id();
        super::super::super::cleanup::quarantine(&controller.state, &run, &later_attempt).unwrap();
        let mut controller = controller;
        controller.recovery = RecoveryTickets::new(
            &HashMap::from([(run.clone(), later_attempt.clone())]),
            Vec::new(),
        );
        let historical_result =
            axum::body::to_bytes(controller.wait(&attempt, true).into_body(), 4096)
                .await
                .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&historical_result).unwrap(),
            history
        );
        // Stop still fences the whole conversation.
        assert_eq!(controller.stopped_result(&attempt).await, value);
    }

    #[test]
    fn stalled_sibling_owner_write_leaves_fence_observable_before_exit() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let (_root, controller) = super::super::tests::fixture().await;
            let owner = crate::config::id();
            let sibling = crate::config::id();
            let marker = controller.file(&sibling, "active");
            let run = crate::config::id();
            std::fs::write(&marker, &run).unwrap();
            let progress = Arc::new(Mutex::new(RecoveryProgress::default()));
            let mut work = RecoveryWork {
                recovery: Arc::default(),
                state: controller.state.clone(),
                run,
                attempt: owner.clone(),
                fenced: Some(vec![(sibling.clone(), marker.clone())]),
                progress: progress.clone(),
            };

            // Hold the only blocking thread at the first metadata operation.
            let (release, blocked) = tokio::sync::oneshot::channel::<()>();
            let blocker = tokio::task::spawn_blocking(move || {
                let _ = blocked.blocking_recv();
            });
            let mut recovery = std::pin::pin!(work.run());
            assert!(futures_util::poll!(&mut recovery).is_pending());
            let current = progress.try_lock().expect("observer must see the fence");
            assert!(!controller.file(&sibling, "exit").exists());
            assert!(!marker.with_extension("recovery-owner").exists());

            // Keep the worker suspended while the deadline observer publishes.
            release.send(()).unwrap();
            blocker.await.unwrap();
            record_recovery_pending(
                &controller.state,
                &owner,
                current.attempts.as_ref().unwrap(),
                "stalled",
            )
            .await
            .unwrap();
            let result = controller.stopped_result(&sibling).await;
            assert!(crate::runner::native_cleanup_failure(&result, &sibling).is_some());
            assert!(marker.exists());
        });
    }

    #[test]
    fn wait_preserves_a_fenced_failure_when_retirement_io_stalls() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let (_root, controller) = super::super::tests::fixture().await;
            let attempt = crate::config::id();
            let pending = json!({
                "StatusCode": crate::runner::CONTROLLER_FAILED,
                "FinalizationFailed": true,
                "NativeCleanup": {
                    "attemptId": attempt,
                    "workloadFenced": true,
                    "message": "Native disk cleanup is pending."
                }
            });
            let (ready, started) = tokio::sync::oneshot::channel();
            let (release, blocked) = tokio::sync::oneshot::channel::<()>();
            let blocker = tokio::task::spawn_blocking(move || {
                let _ = ready.send(());
                let _ = blocked.blocking_recv();
            });
            started.await.unwrap();

            let result = tokio::time::timeout(
                Duration::from_secs(2),
                controller.reconcile_wait_result(&attempt, pending.clone()),
            )
            .await;
            let _ = release.send(());
            blocker.await.unwrap();

            assert_eq!(result.unwrap(), pending);
        });
    }

    #[tokio::test]
    async fn cleanup_status_distinguishes_reusable_workspace_from_clean_flush() {
        let (_root, controller) = super::super::tests::fixture().await;
        private_dir(&controller.state.join("native-cleanup"))
            .await
            .unwrap();
        let run = crate::config::id();
        let attempt = crate::config::id();
        atomic_write(&controller.file(&attempt, "run"), run.as_bytes())
            .await
            .unwrap();
        atomic_write(&controller.file(&attempt, "active"), run.as_bytes())
            .await
            .unwrap();
        controller
            .record_cleanup_pending(&attempt, "cleanup pending")
            .await
            .unwrap();
        let exit = controller.stopped_result(&attempt).await;
        super::super::super::cleanup::quarantine(&controller.state, &run, &attempt).unwrap();

        let status = |flushed, reusable| json!({ "attemptId": attempt, "flushed": flushed, "reusable": reusable });
        assert_eq!(
            controller.cleanup_status(&attempt).await.unwrap(),
            status(false, false)
        );
        assert_eq!(
            controller
                .reconcile_wait_result(&attempt, exit.clone())
                .await,
            exit
        );
        tokio::fs::remove_file(controller.file(&attempt, "active"))
            .await
            .unwrap();
        assert_eq!(
            controller.cleanup_status(&attempt).await.unwrap(),
            status(false, false)
        );
        tokio::fs::remove_file(
            controller
                .state
                .join("native-cleanup")
                .join(format!("{run}.json")),
        )
        .await
        .unwrap();

        // On restart, orphan recovery can release the workspace without a
        // receipt from the controller that attempted the original flush.
        assert_eq!(
            controller.cleanup_status(&attempt).await.unwrap(),
            status(false, true)
        );
        for (completion, flushed) in [
            (directory::Completion::FailedFlush, false),
            (directory::Completion::Aborted, false),
            (directory::Completion::Flushed, true),
        ] {
            atomic_write(
                &controller.file(&attempt, "cleanup-result"),
                &serde_json::to_vec(&Completed { completion }).unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(
                controller.cleanup_status(&attempt).await.unwrap(),
                status(flushed, true)
            );
            let observation = controller
                .reconcile_wait_result(&attempt, exit.clone())
                .await;
            assert_eq!(observation["NativeCleanup"]["retired"] == true, flushed);
        }
        let other = crate::config::id();
        super::super::super::cleanup::quarantine(&controller.state, &run, &other).unwrap();
        assert_eq!(
            controller.cleanup_status(&attempt).await.unwrap(),
            status(false, false)
        );
    }

    #[tokio::test]
    async fn late_flush_preserves_the_unstopped_process_on_wait_and_delete() {
        let (_root, controller) = super::super::tests::fixture().await;
        private_dir(&controller.state.join("native-cleanup"))
            .await
            .unwrap();
        let attempt = crate::config::id();
        let run = crate::config::id();
        atomic_write(&controller.file(&attempt, "run"), run.as_bytes())
            .await
            .unwrap();
        let reason = crate::runner::TerminalReason::UnstoppedProcess(113);
        controller
            .record_terminal_reason(&attempt, reason)
            .await
            .unwrap();
        controller
            .record_cleanup_pending(&attempt, "disk pending")
            .await
            .unwrap();
        let pending = controller.stopped_result(&attempt).await;
        let failure = crate::runner::native_cleanup_failure(&pending, &attempt).unwrap();
        assert_eq!(failure.terminal_reason, Some(reason));
        assert!(!failure.physical_finalized);
        assert!(failure.native_cleanup.unwrap().contains("UID 113"));

        atomic_write(
            &controller.file(&attempt, "cleanup-result"),
            br#"{"completion":"Flushed"}"#,
        )
        .await
        .unwrap();
        let retired = controller.reconcile_wait_result(&attempt, pending).await;
        assert_eq!(retired["NativeCleanup"]["retired"], true);
        assert_eq!(retired["TerminalReason"], json!(reason));
        let stopped = controller.stopped_result(&attempt).await;
        let observed = crate::runner::fence_failure(&stopped).unwrap();
        assert!(observed.physical_finalized);
        assert_eq!(observed.terminal_reason, Some(reason));
    }

    #[tokio::test]
    async fn stop_reconciles_only_retired_cleanup_for_the_same_attempt() {
        let (_root, controller) = super::super::tests::fixture().await;
        private_dir(&controller.state.join("native-cleanup"))
            .await
            .unwrap();
        let run = crate::config::id();
        let attempt = crate::config::id();
        let other_attempt = crate::config::id();
        tokio::fs::write(controller.file(&attempt, "run"), &run)
            .await
            .unwrap();
        controller
            .record_cleanup_pending(&attempt, "cleanup is still pending")
            .await
            .unwrap();
        let pending = controller.stopped_result(&attempt).await;
        assert!(crate::runner::native_cleanup_failure(&pending, &attempt).is_some());
        let waiting = async || {
            let body = axum::body::to_bytes(controller.wait(&attempt, true).into_body(), 4096)
                .await
                .unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        };
        assert_eq!(waiting().await, pending);

        let completion = controller.file(&attempt, "cleanup-result");
        let flushed = br#"{"completion":"Flushed"}"#;
        let other_completion = controller.file(&other_attempt, "cleanup-result");
        tokio::fs::write(&other_completion, flushed).await.unwrap();
        assert_eq!(controller.stopped_result(&attempt).await, pending);
        assert_eq!(waiting().await, pending);
        tokio::fs::hard_link(&other_completion, &completion)
            .await
            .unwrap();
        assert_eq!(controller.stopped_result(&attempt).await, pending);
        assert_eq!(waiting().await, pending);
        tokio::fs::remove_file(&completion).await.unwrap();
        tokio::fs::symlink(&other_completion, &completion)
            .await
            .unwrap();
        assert_eq!(controller.stopped_result(&attempt).await, pending);
        assert_eq!(waiting().await, pending);
        tokio::fs::remove_file(&completion).await.unwrap();
        for bytes in [
            b"malformed".as_slice(),
            br#"{"completion":"FailedFlush"}"#,
            br#"{"completion":"Aborted"}"#,
            br#"["Flushed"]"#,
            br#"{"completion":"Flushed","attemptId":"another-attempt"}"#,
            br#"{"completion":"FailedFlush","completion":"Flushed"}"#,
        ] {
            tokio::fs::write(&completion, bytes).await.unwrap();
            assert_eq!(controller.stopped_result(&attempt).await, pending);
            assert_eq!(waiting().await, pending);
        }

        tokio::fs::write(&completion, flushed).await.unwrap();
        let active = controller.file(&attempt, "active");
        tokio::fs::write(&active, &run).await.unwrap();
        assert_eq!(controller.stopped_result(&attempt).await, pending);
        assert_eq!(waiting().await, pending);
        tokio::fs::remove_file(active).await.unwrap();
        super::super::super::cleanup::quarantine(&controller.state, &run, &attempt).unwrap();
        assert_eq!(controller.stopped_result(&attempt).await, pending);
        assert_eq!(waiting().await, pending);
        tokio::fs::remove_file(
            controller
                .state
                .join("native-cleanup")
                .join(format!("{run}.json")),
        )
        .await
        .unwrap();
        assert_eq!(controller.stopped_result(&attempt).await, json!({}));

        let failure = json!({ "StatusCode": 70, "FinalizationFailed": true });
        tokio::fs::write(controller.file(&attempt, "exit"), failure.to_string())
            .await
            .unwrap();
        assert_eq!(controller.stopped_result(&attempt).await, failure);
        assert_eq!(waiting().await, failure);
    }
}
