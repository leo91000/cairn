//! The HTTP operations that the connector uses.
use super::*;
use crate::{
    background_jobs::{
        controller::{
            NATIVE_RECOVERY_REFUSAL_FILE, STOPPED_TURN_RECEIPT_FILE, TurnReceipt,
            UNSTARTED_TURN_FILE, check_unstarted_turn, native_recovery_refusal, stop_turn_query,
            stopped_turn_receipt, turn_receipt_unavailable,
        },
        protocol::{
            Event as Reply, NATIVE_DISK_RECEIPTS_PATH, NATIVE_RECOVERY_ADMISSION_REFUSED,
            NATIVE_RECOVERY_REFUSAL_PATH, NATIVE_RESUME_CLOCK_PATH, NATIVE_RESUME_READINESS_PATH,
            RESUME_DEADLINE_ELAPSED, RESUME_PAUSED_BY_STORAGE, RESUME_WAITING_FOR_QUOTA,
            Request as Operation, resume_deadline_elapsed,
        },
        {DiskRecovery, Outcome},
    },
    native::{
        node_budget::budget_request,
        windows::{directory, execution, ingress::Admission, seed},
    },
    nodes::disk_capacity::PoolStamp,
    runner::logs,
};
use axum::{
    Json,
    body::Body,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use bytes::Bytes;

async fn input(request: Request, limit: usize) -> Result<Value> {
    let bytes = axum::body::to_bytes(request.into_body(), limit)
        .await
        .map_err(|_| Error::bad("Native request exceeds limit."))?;
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&bytes).map_err(Error::from)
}

pub(super) async fn handler(
    State(controller): State<Controller>,
    request: Request,
) -> Result<Response> {
    if request.method() == "GET" {
        return controller.route(request).await;
    }
    // A disconnected caller must not interrupt a stop or a file change.
    tokio::spawn(async move { controller.route(request).await })
        .await
        .map_err(Error::internal)?
}

/// Text sent before the result keeps a long wait alive.
fn json_stream(
    stream: impl futures_util::Stream<Item = std::io::Result<Bytes>> + Send + 'static,
) -> Response {
    (
        [("content-type", "application/json")],
        Body::from_stream(stream),
    )
        .into_response()
}

/// The continuation that an environment operation asks for.
struct Resume {
    request_id: String,
    turn: String,
    boot: String,
    before_boot_ms: u64,
}

impl Resume {
    fn parse(operation: &Operation) -> Result<Option<Self>> {
        let Operation::ResumeTurn {
            request_id,
            turn_id,
            plan,
        } = operation
        else {
            return Ok(None);
        };
        uuid(turn_id)?;
        Ok(Some(Self {
            request_id: request_id.clone(),
            turn: turn_id.clone(),
            boot: text(plan, "resumeBootId").to_owned(),
            before_boot_ms: plan["resumeBeforeBootMs"]
                .as_u64()
                .ok_or_else(|| Error::bad("Missing native continuation deadline."))?,
        }))
    }
}

impl Controller {
    async fn route(self, request: Request) -> Result<Response> {
        let path = request.uri().path().to_owned();
        let query = request.uri().query().map(str::to_owned);
        let method = request.method().as_str().to_owned();
        // The pipe only admits this account, so these two need no credential.
        if method == "GET" && path == "/health" {
            return Ok(Json(self.health().await).into_response());
        }
        if method == "GET" && path == "/staging-budget" {
            return Ok(Json(self.staging().await?).into_response());
        }

        let secret = tokio::fs::read_to_string(self.data.join("runner-secret")).await?;
        let bearer = crate::nodes::bearer(request.headers()).unwrap_or("");
        if !crate::auth::safe_equal(bearer, secret.trim()) {
            return Err(Error::unauthorized("Invalid native controller credential."));
        }
        let parts: Vec<_> = path.trim_start_matches('/').split('/').collect();
        if let ["runs", id, ..] | ["disks", id, ..] = parts.as_slice() {
            uuid(id)?;
        }
        let value = match (method.as_str(), parts.as_slice()) {
            // Allowances and a base cache need a filesystem that Windows lacks.
            ("POST", ["disk-growth"]) => json!({ "ready": true }),
            ("POST", ["native-bases", "lookup"]) => json!({ "base": null }),
            ("POST", ["native-bases", "warm"]) => json!({ "queued": false }),
            ("POST", ["native-mode"]) => {
                json!(self.change_mode(input(request, 16384).await?).await?)
            }
            ("POST", ["node-budget"]) => self.change_budget(&input(request, 16384).await?).await?,
            ("POST", ["storage-policy"]) => {
                let configuration = serde_json::from_value(input(request, 16384).await?)?;
                let _disk = disk::observed_lock(&self.state, "native_storage_policy", "").await?;
                self.storage_policy
                    .apply(&self.state, configuration)
                    .await?;
                json!({ "ready": true })
            }
            ("POST", ["disks", run, "storage-status"]) => self.storage_status(run).await?,
            ("POST", ["disks", run, "delete"]) => {
                self.delete_disk(run, &input(request, 4096).await?).await?
            }

            // Windows cannot freeze a process tree, so nothing is ever paused.
            ("GET", ["exclusive"]) => json!({
                "reservation": null,
                "highestEpoch": 0,
                "administrativePausedMs": {},
            }),
            ("POST", ["exclusive", "acquire"]) => {
                return Err(Error::unavailable(
                    "Windows nodes cannot pause other work, so exclusive reservations need a Linux node.",
                ));
            }
            ("POST", ["exclusive", "release"]) => json!({ "ok": true }),
            ("GET", ["runs", _, "administrative-pause"]) => json!({ "administrativePausedMs": 0 }),

            ("POST", ["runs", id]) => {
                self.start(id).await?;
                json!({})
            }
            ("DELETE", ["runs", id]) => {
                let turn = stop_turn_query(query.as_deref())?;
                self.stop_attempt(id, turn, "cancelled").await?;
                self.stopped_result(id).await
            }
            ("POST", ["runs", id, "lease"]) => {
                self.grant_lease(id, &input(request, 1024).await?).await?
            }
            ("POST", ["runs", id, "wait"]) => return Ok(self.wait(id)),
            ("GET", ["runs", id, "cleanup-status"]) => {
                let done = self.recorded(id, "exit") && !self.recorded(id, "active");
                json!({ "attemptId": id, "flushed": done, "reusable": done })
            }
            ("GET", ["runs", id, "logs"]) => {
                // Every connector of this release asks for a cursor.
                let offset = logs::offset(query.as_deref())?
                    .ok_or_else(|| Error::bad("Missing log cursor protocol."))?;
                let compress = crate::runner::prefix::requested(request.headers());
                return self.logs(id, offset, compress).await;
            }
            ("GET", ["runs", _, "bootstrap"]) => {
                return Err(Error::not_found(
                    "Bootstrap observation is unavailable; inspect retained technical logs.",
                ));
            }
            ("POST", ["runs", id, "artifact"]) => {
                return self.artifact(id, &input(request, 16384).await?).await;
            }
            ("POST", ["runs", id, "projects", project]) => {
                let value = input(request, 16384).await?;
                self.import_project(id, project, &value).await?
            }

            ("POST", ["runs", id, operation]) if *operation == NATIVE_DISK_RECEIPTS_PATH => {
                disk_receipt(id, serde_json::from_value(input(request, 16384).await?)?)?
            }
            ("POST", ["runs", id, operation]) if *operation == NATIVE_RESUME_READINESS_PATH => {
                let operation = serde_json::from_value(input(request, 4096).await?)?;
                let resume = Resume::parse(&operation)?
                    .filter(|resume| resume.request_id == resume.turn)
                    .ok_or_else(|| Error::bad("Invalid native continuation readiness query."))?;
                self.continuation_deadline(id, &resume.boot, resume.before_boot_ms)
                    .await
                    .ok_or_else(resume_deadline_elapsed)?;
                json!(Reply::Accepted {
                    request_id: resume.request_id,
                })
            }
            ("GET", ["runs", _, operation]) if *operation == NATIVE_RESUME_CLOCK_PATH => {
                json!(
                    PoolStamp::capture().ok_or_else(|| Error::unavailable(
                        "Native monotonic clock is unavailable."
                    ))?
                )
            }
            ("POST", ["runs", id, "environment"]) => {
                let operation = serde_json::from_value(input(request, 2_000_000).await?)?;
                json!(self.request_environment(id, operation).await?)
            }
            ("GET", ["runs", id, "turn", turn, "start"]) => {
                let cursor = query.as_deref() == Some(crate::runner::NATIVE_CURSOR_QUERY);
                return self.turn_start(id, turn, cursor).await;
            }
            ("GET", ["runs", id, "turn", turn, operation])
                if *operation == NATIVE_RECOVERY_REFUSAL_PATH =>
            {
                uuid(turn)?;
                let refusals = self.file(id, NATIVE_RECOVERY_REFUSAL_FILE);
                json!(
                    native_recovery_refusal(&refusals, id, turn)
                        .await?
                        .ok_or_else(|| Error::not_found(
                            "No native recovery refusal for this turn."
                        ))?
                )
            }
            ("GET", ["runs", id, "turn", turn]) => return self.turn_result(id, turn).await,
            _ => {
                return Err(Error::not_found(
                    "Native controller operation is not supported.",
                ));
            }
        };
        Ok(Json(value).into_response())
    }

    async fn grant_lease(&self, id: &str, lease: &Value) -> Result<Value> {
        let remaining = lease["remainingMs"]
            .as_u64()
            .filter(|ms| (1..=300_000).contains(ms))
            .ok_or_else(|| Error::bad("Invalid native lease."))?;
        if self.recorded(id, "exit") || self.recorded(id, "stopped") {
            return Err(Error::conflict("Attempt stopped."));
        }
        let until = crate::nodes::boot_ms().saturating_add(remaining);
        let mut leases = self.leases.lock().await;
        // An attempt that never started leaves only its lease behind.
        leases.retain(|_, until| *until > crate::nodes::boot_ms());
        leases.insert(id.into(), until);
        Ok(json!({ "ok": true }))
    }

    async fn change_budget(&self, value: &Value) -> Result<Value> {
        let budget = budget_request(value)?;
        let _admission = self.admission.lock().await;
        if budget != *self.budget.lock().await {
            atomic_write(
                &self.state.join(crate::microvm::budget::FILE),
                &serde_json::to_vec(&budget_record(&budget))?,
            )
            .await?;
            *self.budget.lock().await = budget;
        }
        Ok(json!({ "ready": true }))
    }

    async fn storage_status(&self, run: &str) -> Result<Value> {
        use crate::storage::status::{DiskStatus, StorageMode};

        let status = if layout::workload(&self.state, run)?.try_exists()? {
            let workload = layout::workload(&self.state, run)?;
            let bytes = match self.measured(run).await {
                (_, Some(bytes)) => bytes,
                _ => tokio::task::spawn_blocking(move || disk::tree_bytes(&workload))
                    .await
                    .map_err(Error::internal)??,
            };
            DiskStatus::available(StorageMode::Native, bytes)
        } else {
            DiskStatus::missing_native_directory()
        };
        Ok(serde_json::to_value(status)?)
    }

    async fn stopped_result(&self, id: &str) -> Value {
        match self.exit_record(id).await {
            Some(result) => result,
            None => self.start_refusal(id).await.unwrap_or_else(|| json!({})),
        }
    }

    async fn exit_record(&self, id: &str) -> Option<Value> {
        let bytes = tokio::fs::read(self.file(id, "exit")).await.ok()?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        Some(if value.is_number() {
            json!({ "StatusCode": value })
        } else {
            value
        })
    }

    async fn start_refusal(&self, id: &str) -> Option<Value> {
        let owner = tokio::fs::read_to_string(self.file(id, START_REFUSAL))
            .await
            .ok()?;
        uuid(&owner).ok()?;
        Some(json!({
            "StatusCode": CONTROLLER_INTERRUPTED,
            "NativeStartupRefusal": {
                "attemptId": id,
                "reason": crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
            },
        }))
    }

    fn wait(&self, id: &str) -> Response {
        json_stream(futures_util::stream::unfold(
            (self.clone(), id.to_owned(), false),
            |(controller, id, done)| async move {
                if done {
                    return None;
                }
                let changed = controller.changed.clone();
                let changed = changed.notified();
                if !controller.active.lock().await.contains_key(&id) {
                    let result = match controller.exit_record(&id).await {
                        Some(result) => Some(result),
                        None => controller.start_refusal(&id).await,
                    };
                    if let Some(result) = result {
                        return Some((Ok(result.to_string().into()), (controller, id, true)));
                    }
                }
                let _ = tokio::time::timeout(Duration::from_secs(1), changed).await;
                let stopped = controller.stop.is_cancelled();
                Some((Ok(Bytes::from_static(b" ")), (controller, id, stopped)))
            },
        ))
    }

    async fn logs(&self, id: &str, offset: u64, compress: bool) -> Result<Response> {
        let (active, id) = (self.active.clone(), id.to_owned());
        logs::response(
            self.file(&id, "log"),
            offset,
            compress,
            Some(self.changed.clone()),
            move || match active.try_lock() {
                Ok(attempts) if attempts.contains_key(&id) => logs::Status::Active,
                Ok(_) => logs::Status::Finished,
                Err(_) => logs::Status::Poll,
            },
        )
        .await
    }

    /// A running attempt whose files are ready, checked against its caller's run.
    async fn live(&self, id: &str, run: &Value) -> Result<(String, Arc<Paths>, CancellationToken)> {
        let active = self.active.lock().await;
        let attempt = active
            .get(id)
            .ok_or_else(|| Error::conflict("Native attempt is not active."))?;
        if *run != attempt.run || attempt.stop.is_cancelled() {
            return Err(Error::forbidden("Wrong native attempt scope."));
        }
        let paths = attempt
            .paths
            .clone()
            .ok_or_else(|| Error::conflict("Native attempt is still preparing its filesystem."))?;
        Ok((attempt.run.clone(), paths, attempt.stop.clone()))
    }

    async fn admission(&self, plan: &Value, target: &Path) -> Result<(Admission, u64)> {
        let policy = crate::storage::policy::for_node(&plan["storage"]["policy"])?;
        let limit = self.disk_limit().await;
        let admission =
            Admission::new(&self.data, &self.state, target, &self.state, limit, &policy)?;
        let budget = disk::available(limit, admission.sampled_usage());
        Ok((admission, budget))
    }

    async fn artifact(&self, id: &str, value: &Value) -> Result<Response> {
        let (run, paths, stop) = self.live(id, &value["runId"]).await?;
        let at = execution::locations(self, &run)?;
        let (source, root) = paths.exported(text(value, "path"), &at)?;
        let plan = self.plan(id).await?;
        let exports = self.state.join("exports");
        private_dir(&exports).await?;
        let (mut admission, budget) = self.admission(&plan, &exports).await?;
        let (snapshot, size) =
            crate::artifacts::file::snapshot_in(&source, &root, &exports, budget, |bytes| {
                if stop.is_cancelled() {
                    return Err(Error::forbidden("Native artifact export stopped."));
                }
                admission.admit(bytes)
            })
            .await?;
        let file = tokio::fs::File::from_std(snapshot.reopen()?);
        let stream =
            futures_util::stream::try_unfold((file, snapshot), |(mut file, snapshot)| async move {
                let mut bytes = vec![0; 65536];
                let count = file.read(&mut bytes).await?;
                bytes.truncate(count);
                Ok::<_, std::io::Error>((count > 0).then_some((bytes, (file, snapshot))))
            });
        Ok((
            [("content-length", size.to_string())],
            Body::from_stream(stream),
        )
            .into_response())
    }

    async fn import_project(&self, id: &str, project: &str, value: &Value) -> Result<Value> {
        uuid(project)?;
        let (run, _, stop) = self.live(id, &value["runId"]).await?;
        let plan = self.plan(id).await?;
        let guest = Path::new(text(&plan, "guestDataRoot"));
        let expected =
            crate::execution::project_seed_path(&guest.join("runs").join(&run), &plan, project)?;
        if Path::new(text(value, "source")) != expected
            || Path::new(text(value, "target")) != expected
        {
            return Err(Error::forbidden("Invalid native project path."));
        }
        let source = self
            .data
            .join(expected.strip_prefix(guest).map_err(Error::internal)?);
        let resolved = tokio::fs::canonicalize(&source).await?;
        if !crate::platform::fs::same_path(&resolved, &source) {
            return Err(Error::bad("Native project seed changed location."));
        }

        let _import = self.starting.lock(&format!("projects/{run}")).await;
        let view = directory::view(&self.state, &run)?;
        let target = view.workspace.join(project);
        if !target.try_exists()? {
            // A rename publishes the project only once it is complete.
            let staged = tempfile::tempdir_in(&view.data)?;
            let received = staged.path().join("project");
            let (admission, budget) = self.admission(&plan, staged.path()).await?;
            let credit = seed::Credit::new(admission, stop.clone());
            let credit = Arc::new(std::sync::Mutex::new(credit));
            seed::copy(&source, &received, budget, &credit).await?;
            if stop.is_cancelled() {
                return Err(Error::conflict("Native project import stopped."));
            }
            crate::platform::fs::rename_fresh_async(&received, &target).await?;
        }
        Ok(json!({ "ok": true }))
    }

    async fn request_environment(&self, id: &str, mut operation: Operation) -> Result<Reply> {
        let resume = Resume::parse(&operation)?;
        let _dispatch = match &resume {
            Some(resume) => Some(self.starting.lock(&format!("{id}/{}", resume.turn)).await),
            None => None,
        };
        let control = self
            .environments
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| Error::unavailable("Execution environment is not active."))?;
        let Some(resume) = resume else {
            let mut reply = control.request(operation).await?;
            // Without quotas, a failed job never waits for a larger allowance.
            if let Reply::JobStatus {
                outcome:
                    Outcome::Finished {
                        disk_recovery,
                        disk_error,
                        ..
                    },
                ..
            } = &mut reply
            {
                *disk_recovery = None::<DiskRecovery>;
                *disk_error = None;
            }
            return Ok(reply);
        };

        let turn = &resume.turn;
        let refusals = self.file(id, NATIVE_RECOVERY_REFUSAL_FILE);
        if control.native_turn_was_forwarded(turn).await
            || native_recovery_refusal(&refusals, id, turn)
                .await?
                .is_some()
        {
            return Err(Error::conflict("This native dispatch was already decided."));
        }
        if self
            .continuation_deadline(id, &resume.boot, resume.before_boot_ms)
            .await
            .is_none()
        {
            self.record_no_start(id, turn).await?;
            return Err(resume_deadline_elapsed());
        }
        let (paths, stop) = {
            let active = self.active.lock().await;
            let attempt = active
                .get(id)
                .ok_or_else(|| Error::unavailable("Execution environment is not active."))?;
            (attempt.paths.clone(), attempt.stop.clone())
        };
        let paths =
            paths.ok_or_else(|| Error::unavailable("Execution environment is not active."))?;
        if let Operation::ResumeTurn { plan, .. } = &mut operation {
            paths.localize(plan);
        }
        let stopped = || stop.is_cancelled();
        let reply = control
            .resume_with_storage_gate(operation, &stopped, std::future::ready(Ok(None)))
            .await;
        if reply.as_ref().is_err_and(|error| {
            matches!(
                error.code.as_deref(),
                Some(RESUME_PAUSED_BY_STORAGE | RESUME_WAITING_FOR_QUOTA | RESUME_DEADLINE_ELAPSED)
            )
        }) {
            self.record_no_start(id, turn).await?;
        }
        self.retain_refusal(id, turn, reply?).await
    }

    /// Where a turn's output starts in the log.
    async fn turn_start(&self, id: &str, turn: &str, wait_for_cursor: bool) -> Result<Response> {
        uuid(turn)?;
        let control = self.environments.lock().await.get(id).cloned();
        let Some(control) = control else {
            let refusals = self.file(id, NATIVE_RECOVERY_REFUSAL_FILE);
            if let Some(refusal) = native_recovery_refusal(&refusals, id, turn).await? {
                return Err(Error::coded(
                    409,
                    NATIVE_RECOVERY_ADMISSION_REFUSED,
                    refusal.message,
                ));
            }
            check_unstarted_turn(&self.file(id, UNSTARTED_TURN_FILE), turn).await?;
            let receipt = self.stopped_turn(id, turn).await?;
            return Ok(Json(json!({ "offset": receipt.log_start })).into_response());
        };
        let (offset, elapsed) = control.native_start(turn, wait_for_cursor).await?;
        let elapsed = elapsed.map(|elapsed| elapsed.as_millis() as u64);
        Ok(match offset {
            Some(offset) => Json(json!({
                "offset": offset,
                "nativeProviderElapsedMs": elapsed,
            }))
            .into_response(),
            None => (
                StatusCode::ACCEPTED,
                Json(json!({
                    "pending": true,
                    "nativePreparationProgress": null,
                    "nativePreparationPressure": false,
                    "nativeProviderElapsedMs": elapsed,
                })),
            )
                .into_response(),
        })
    }

    async fn turn_result(&self, id: &str, turn: &str) -> Result<Response> {
        uuid(turn)?;
        let control = self.environments.lock().await.get(id).cloned();
        let Some(control) = control else {
            return Ok(Json(self.stopped_turn(id, turn).await?).into_response());
        };
        match tokio::time::timeout(Duration::from_secs(20), control.wait(turn)).await {
            Ok(receipt) => Ok(Json(receipt?).into_response()),
            Err(_) => Ok((StatusCode::ACCEPTED, Json(json!({ "pending": true }))).into_response()),
        }
    }

    /// The receipt left by a turn whose environment is gone.
    async fn stopped_turn(&self, id: &str, turn: &str) -> Result<TurnReceipt> {
        stopped_turn_receipt(&self.file(id, STOPPED_TURN_RECEIPT_FILE), id, turn)
            .await
            .ok_or_else(|| turn_receipt_unavailable("Execution environment is not active."))
    }

    async fn delete_disk(&self, run: &str, value: &Value) -> Result<Value> {
        let _staging = disk::lock_staging(&self.state, run).await?;
        let retirement =
            crate::storage::retirement::Retirement::begin(&self.state, run, value).await?;
        let deleted = |id: Option<&str>| {
            json!({
                "deleted": true,
                "retirementId": id,
                "poolStamp": PoolStamp::capture(),
            })
        };
        if let Some(retirement) = &retirement
            && retirement.completed().await?
        {
            return Ok(deleted(Some(retirement.id())));
        }

        let owner = self.own(run).await?;
        let root = layout::directory(&self.state, run)?;
        // The marker goes first: a partial deletion must not look like a
        // complete workspace.
        for name in ["block-initialized", "runtime.json"] {
            remove_file(&root.join(name)).await?;
        }
        seed::remove(&layout::workload(&self.state, run)?).await?;
        let staging = self.data.join("runs");
        let stage = staging.join(run);
        let namespace = stage.join(crate::conversation_deletion::retired::MANAGER_NAMESPACE);
        if !namespace.try_exists()? {
            seed::remove(&stage).await?;
        }
        if staging.try_exists()? {
            directory::sync(&staging).await?;
        }
        self.erase_attempts(run).await?;
        match &retirement {
            Some(retirement) => retirement.commit(&root).await?,
            None => directory::sync(&root).await?,
        }
        drop(owner);
        disk::forget_usage(&self.state);
        if let Some(usage) = self.usage.lock().await.as_mut() {
            usage.forget(run);
        }
        Ok(deleted(
            retirement.as_ref().map(|retirement| retirement.id()),
        ))
    }

    /// Removes the plans, logs and results of a conversation's attempts.
    async fn erase_attempts(&self, run: &str) -> Result<()> {
        let mut identities = Vec::new();
        let mut entries = tokio::fs::read_dir(&self.state).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            let kind = path.extension().and_then(|extension| extension.to_str());
            if !matches!(kind, Some("run" | START_REFUSAL)) {
                continue;
            }
            let owner = match tokio::fs::read_to_string(&path).await {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                owner => owner?,
            };
            if owner != run {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|name| name.to_str()) else {
                continue;
            };
            uuid(id)?;
            if self.active.lock().await.contains_key(id) {
                return Err(Error::conflict("A native attempt is still active."));
            }
            atomic_write(&self.file(id, "stopped"), b"1").await?;
            for extension in [
                "active",
                "log",
                "plan.json",
                "control.sock",
                "stop-reason.json",
                UNSTARTED_TURN_FILE,
                STOPPED_TURN_RECEIPT_FILE,
                NATIVE_RECOVERY_REFUSAL_FILE,
            ] {
                remove_file(&self.file(id, extension)).await?;
            }
            let plans = self.data.join("runner-plans");
            remove_file(&plans.join(format!("{id}.json"))).await?;
            identities.push(path);
        }
        directory::sync(&self.state).await?;
        // A failed deletion must stay discoverable, so these names go last.
        for identity in identities {
            remove_file(&identity).await?;
        }
        directory::sync(&self.state).await
    }
}

async fn remove_file(path: &Path) -> Result<()> {
    match tokio::fs::remove_file(path).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Nothing on Windows grows an allowance, so no job is waiting for one.
fn disk_receipt(_attempt: &str, operation: Operation) -> Result<Value> {
    let reply = match operation {
        Operation::JobStatus { request_id, job_id } => Reply::JobStatus {
            request_id,
            job_id,
            outcome: Outcome::Running,
        },
        Operation::Activity { request_id } => Reply::Activity {
            request_id,
            jobs: false,
            containers: false,
            disk: None,
        },
        _ => return Err(Error::bad("Unsupported disk receipt query.")),
    };
    Ok(serde_json::to_value(reply)?)
}
