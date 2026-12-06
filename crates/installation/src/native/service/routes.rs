use super::*;

fn job_status_for_reader(
    request_id: &str,
    mut outcome: crate::background_jobs::Outcome,
) -> crate::background_jobs::Outcome {
    use crate::background_jobs::{Outcome, protocol::JOB_STATUS_WITH_RECOVERY};

    if request_id.starts_with(JOB_STATUS_WITH_RECOVERY) {
        return outcome;
    }
    if let Outcome::Finished { disk_recovery, .. } = &mut outcome {
        *disk_recovery = None;
    }
    outcome
}

pub(super) async fn input(request: Request, limit: usize) -> Result<Value> {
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
    if request.method() == "GET"
        || request.uri().path().rsplit('/').next()
            == Some(crate::background_jobs::protocol::NATIVE_DISK_RECEIPTS_PATH)
    {
        return route(controller, request).await;
    }
    // A disconnected caller must not release physical ownership while a restore,
    // stop or filesystem mutation is still executing.
    tokio::spawn(route(controller, request))
        .await
        .map_err(Error::internal)?
}

pub(super) async fn route(controller: Controller, request: Request) -> Result<Response> {
    let path = request.uri().path().to_owned();
    let method = request.method().as_str().to_owned();
    if path == "/health" && method == "GET" {
        let health = if request.uri().query() == Some("nativeCapacity=1") {
            controller.heartbeat_health().await
        } else {
            controller.health().await
        };
        return Ok(Json(health).into_response());
    }

    // This read-only endpoint is local to the root-private controller socket.
    // Its caller retains storage ownership through the bounded staging write;
    // taking that same lock here would deadlock the caller.
    if path == "/staging-budget" && method == "GET" {
        let started = std::time::Instant::now();
        let sample = controller.staging_sample().await;
        let elapsed = started.elapsed();
        if elapsed >= Duration::from_secs(1) || sample.is_err() {
            tracing::info!(
                target: "cairn_performance",
                operation = "native_staging_budget",
                elapsed_ms = elapsed.as_millis() as u64,
                status = sample.as_ref().map_or_else(|error| error.status, |_| 200),
                "Authoritative native staging budget observation finished"
            );
        }
        return Ok(Json(sample?).into_response());
    }

    let secret = tokio::fs::read_to_string(controller.data.join("runner-secret")).await?;
    let bearer = crate::nodes::bearer(request.headers()).unwrap_or("");
    if !crate::auth::safe_equal(bearer, secret.trim()) {
        return Err(Error::unauthorized("Invalid native controller credential."));
    }
    let parts = path.trim_start_matches('/').split('/').collect::<Vec<_>>();
    let value = match (method.as_str(), parts.as_slice()) {
        ("POST", ["disk-growth"]) => {
            let value = input(request, 1_000_000).await?;
            controller.apply_growth(&value).await?;
            json!({ "ready": true })
        }
        ("POST", ["native-bases", "lookup"]) => {
            let value = input(request, 8_000_000).await?;
            let archives: Vec<crate::project_archives::Archive> =
                serde_json::from_value(value["archives"].clone())?;
            let size = value["diskMiB"]
                .as_u64()
                .ok_or_else(|| Error::bad("Missing native base size."))?;
            json!({ "base": controller.bases().lookup(&archives, size).await? })
        }
        ("POST", ["native-bases", "warm"]) => {
            let value = input(request, 8_000_000).await?;
            controller
                .base_warmer
                .enqueue(
                    controller.bases(),
                    value,
                    controller.budget.clone(),
                    controller.stop.clone(),
                )
                .await?;
            json!({ "queued": true })
        }
        ("POST", ["native-mode"]) => controller.change_mode(input(request, 16384).await?).await?,
        ("POST", ["node-budget"]) => {
            let value = input(request, 16384).await?;
            let budget = budget_request(&value)?;
            let _admission = controller.admission.lock().await;
            let previous = controller.budget.lock().await.clone();
            if value != previous {
                // Do not hold the budget mutex while waiting for storage:
                // foreground transfers query health with their disk lease held.
                let _disk =
                    disk::observed_lock(&controller.state, "native_storage_node_budget", "")
                        .await?;
                super::super::spares::discard_unclaimed(&controller.state, None).await?;
                let limit = budget.limits.disk_mi_b.saturating_mul(disk::MIB);
                let used = disk::used(&controller.data, &controller.state).await?;
                if let Err(error) = controller
                    .bases()
                    .trim(
                        super::super::bases::cache_limit(limit),
                        used.saturating_sub(limit),
                        None,
                    )
                    .await
                {
                    tracing::debug!(
                        status = error.status,
                        "Native cache reclamation deferred during budget update"
                    );
                }
                if value["limits"] != previous["limits"] {
                    systemd::apply_budget(&budget).await?;
                }
                atomic_write(
                    &controller.state.join(crate::microvm::budget::FILE),
                    &serde_json::to_vec(&budget_record(&value))?,
                )
                .await?;
                *controller.budget.lock().await = value;
            }
            json!({ "ready": true })
        }
        ("POST", ["storage-policy", "probe"]) => {
            let policy: crate::storage::policy::Policy =
                serde_json::from_value(input(request, 16384).await?)?;
            policy.validate().map_err(Error::bad)?;
            json!({ "ready": true })
        }
        ("POST", ["storage-policy"]) => {
            let configuration: crate::storage::policy::Configuration =
                serde_json::from_value(input(request, 16384).await?)?;
            if !controller
                .storage_policy
                .apply_relief(&controller.state, &configuration)
                .await?
            {
                let _disk =
                    disk::observed_lock(&controller.state, "native_storage_policy", "").await?;
                controller
                    .storage_policy
                    .apply(&controller.state, configuration)
                    .await?;
            }
            json!({ "ready": true })
        }
        ("POST", ["runs", id, "lease"]) => {
            uuid(id)?;
            let lease = input(request, 1024).await?;
            let ms = lease["remainingMs"]
                .as_u64()
                .filter(|ms| (1..=300_000).contains(ms))
                .ok_or_else(|| Error::bad("Invalid native lease."))?;
            if controller.file(id, "exit").exists() || controller.file(id, "stopped").exists() {
                return Err(Error::conflict("Attempt stopped."));
            }
            let until = crate::nodes::boot_ms().saturating_add(ms);
            super::super::watchdog::grant(&controller.file(id, "lease"), until).await?;
            controller.leases.lock().await.insert((*id).into(), until);
            json!({ "ok": true })
        }
        ("POST", ["runs", id]) => {
            controller.start(id).await?;
            json!({})
        }
        ("GET", ["runs", id, "bootstrap"]) => {
            uuid(id)?;
            let report = controller.bootstrap.get(id).ok_or_else(|| {
                Error::not_found(
                    "Bootstrap observation is unavailable; inspect retained technical logs.",
                )
            })?;
            json!({ "source": "memory", "bootstrap": report })
        }
        ("DELETE", ["runs", id]) => {
            let turn = crate::background_jobs::controller::stop_turn_query(request.uri().query())?;
            controller.stop_attempt_turn(id, turn).await?;
            let mut result = controller.stopped_result(id).await;
            if crate::runner::client_cleanup_result(&result, id).is_some() {
                result["NativeCleanup"]["cleanupStatusProtocol"] =
                    crate::runner::NATIVE_CLEANUP_STATUS_PROTOCOL.into();
            }
            result
        }
        ("GET", ["runs", id, "cleanup-status"]) => controller.cleanup_status(id).await?,
        ("POST", ["runs", id, "wait"]) => {
            uuid(id)?;
            let observe_retirement =
                request.uri().query() == Some(crate::runner::NATIVE_CLEANUP_RETIREMENT_QUERY);
            return Ok(controller.wait(id, observe_retirement));
        }
        ("GET", ["exclusive"]) => controller.inspect_exclusive().await?,
        ("POST", ["exclusive", "acquire"]) => {
            controller
                .acquire_exclusive(serde_json::from_value(input(request, 16384).await?)?)
                .await?
        }
        ("POST", ["exclusive", "release"]) => {
            controller
                .release_exclusive(serde_json::from_value(input(request, 16384).await?)?)
                .await?
        }
        ("GET", ["runs", id, "administrative-pause"]) => {
            controller.administrative_pause(id).await?
        }
        ("GET", ["runs", id, "logs"]) => {
            uuid(id)?;
            if let Some(offset) = crate::runner::logs::offset(request.uri().query())? {
                let path = controller.file(id, "log");
                let (controller, id) = (controller.clone(), (*id).to_owned());
                return crate::runner::logs::response(path, offset, move || {
                    let (controller, id) = (controller.clone(), id.clone());
                    async move {
                        controller
                            .active
                            .try_lock()
                            .is_ok_and(|active| !active.contains_key(&id))
                    }
                })
                .await;
            }
            let (mut writer, reader) = tokio::io::duplex(65536);
            let (controller, id) = (controller.clone(), (*id).to_owned());
            tokio::spawn(async move {
                let Ok(mut file) = tokio::fs::File::open(controller.file(&id, "log")).await else {
                    return;
                };
                let mut offset = 0;
                let mut buffer = vec![0u8; 65536];
                let mut at_line_boundary = true;
                let mut attempt_finished = false;
                let mut last_progress = tokio::time::Instant::now();
                loop {
                    if file.seek(std::io::SeekFrom::Start(offset)).await.is_err() {
                        break;
                    }
                    match file.read(&mut buffer).await {
                        Ok(0) => {
                            if attempt_finished {
                                break;
                            }
                            if controller
                                .active
                                .try_lock()
                                .is_ok_and(|active| !active.contains_key(&id))
                            {
                                // The final append can land between the EOF read and
                                // retirement observation. Drain again after retirement.
                                attempt_finished = true;
                                continue;
                            }
                            // Idle transport frames must not split a log record
                            // whose remaining bytes have not been appended yet.
                            if at_line_boundary && last_progress.elapsed() >= Duration::from_secs(1)
                            {
                                if writer
                                    .write_all(b"{\"type\":\"heartbeat\"}\n")
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                                last_progress = tokio::time::Instant::now();
                            }
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                        Ok(count) => {
                            if writer.write_all(&buffer[..count]).await.is_err() {
                                break;
                            }
                            at_line_boundary = buffer[count - 1] == b'\n';
                            last_progress = tokio::time::Instant::now();
                            offset += count as u64;
                        }
                        Err(_) => break,
                    }
                }
            });
            return Ok((
                [("content-type", "application/x-ndjson")],
                Body::from_stream(tokio_util::io::ReaderStream::new(reader)),
            )
                .into_response());
        }
        ("POST", ["disks", run, "storage-status"]) => {
            uuid(run)?;
            let mut status = block::status(&controller.state, run).await?;
            if let Some(mounted) = controller.mounted.lock().await.get(*run) {
                status["paused"] = mounted.volume.paused().into();
                status["waitingFor"] = mounted.volume.cpu_pause_reason()?.into();
            }
            status
        }
        ("POST", ["disks", run, action @ ("delete" | "prune")]) => {
            uuid(run)?;
            let operation = if *action == "delete" {
                "native_storage_delete"
            } else {
                "native_storage_prune"
            };
            let _retirement = (*action == "delete")
                .then(|| PendingDiskRetirement::begin(&controller.disk_retirements));
            let _disk = disk::observed_lock(&controller.state, operation, run).await?;
            let _staging = if *action == "delete" {
                Some(disk::lock_staging(&controller.state, run).await?)
            } else {
                None
            };
            super::super::cleanup::check(&controller.state, run)?;
            let value = input(request, 4096).await?;
            let retirement = if *action == "delete" {
                crate::storage::retirement::Retirement::begin(&controller.state, run, &value)
                    .await?
            } else {
                None
            };
            if let Some(retirement) = &retirement
                && retirement.completed().await?
            {
                erase_native_attempts(&controller, run, retirement.attempts(), true).await?;
                return Ok(Json(json!({
                    "deleted": true,
                    "retirementId": retirement.id(),
                    "poolStamp": crate::nodes::disk_capacity::PoolStamp::capture(),
                }))
                .into_response());
            }
            let root = workspace::directory(&controller.state, run)?;
            private_dir(&root).await?;
            let _owner = crate::file_lock::exclusive(
                &root.join("owner.lock"),
                "Native workspace is active.",
            )?;
            let retired_grants = block::action(&controller.state, run, *action == "delete").await?;
            let mut entries = tokio::fs::read_dir(&root).await?;
            while let Some(entry) = entries.next_entry().await? {
                if entry.file_name().to_string_lossy().starts_with("stale-")
                    && entry.file_type().await?.is_dir()
                {
                    tokio::fs::remove_dir_all(entry.path()).await?;
                }
            }
            if *action == "delete" {
                for entry in [
                    "data",
                    "workload",
                    "docker-runtime",
                    "initialized",
                    "resources.json",
                    "attempt",
                    "runtime.json",
                    "block-initialized",
                    "file-owner.json",
                    "block-seeding",
                    "block-restore.pending.json",
                    "tmp",
                    "directory.json",
                    "directory-conversion",
                    "directory-conversion-verified",
                    "base.partial",
                    "view.json",
                ] {
                    let path = root.join(entry);
                    match tokio::fs::symlink_metadata(&path).await {
                        Ok(meta) if meta.is_dir() => tokio::fs::remove_dir_all(path).await?,
                        Ok(_) => tokio::fs::remove_file(path).await?,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error.into()),
                    }
                }
            }
            if *action == "delete" {
                controller.bootstrap.forget(run);
                let staging = controller.data.join("runs");
                let stage = staging.join(run);
                if tokio::fs::try_exists(&stage).await?
                    && !tokio::fs::try_exists(
                        stage.join(crate::conversation_deletion::retired::MANAGER_NAMESPACE),
                    )
                    .await?
                {
                    tokio::fs::remove_dir_all(&stage).await?;
                }
                // A previous delete may have removed the entry before its
                // directory sync failed. A successful retry must sync it too.
                if tokio::fs::try_exists(&staging).await? {
                    tokio::fs::File::open(&staging).await?.sync_all().await?;
                }
                erase_native_attempts(
                    &controller,
                    run,
                    retirement.as_ref().map_or(&[], |value| value.attempts()),
                    false,
                )
                .await?;
            }
            for directory in [
                controller.state.join("roots"),
                controller.data.join("runner-plans"),
            ] {
                if directory.is_dir() {
                    tokio::fs::File::open(directory).await?.sync_all().await?;
                }
            }
            if let Some(retirement) = &retirement {
                retirement.commit(&root).await?;
            } else if *action == "delete" {
                // A permanent purge also returns a physical-capacity receipt.
                tokio::fs::File::open(&root).await?.sync_all().await?;
            }
            json!({
                "deleted": *action == "delete",
                "pruned": *action == "prune",
                "retiredGrants": retired_grants,
                "retirementId": retirement.as_ref().map(crate::storage::retirement::Retirement::id),
                "poolStamp": (*action == "delete").then(crate::nodes::disk_capacity::PoolStamp::capture).flatten(),
            })
        }
        ("POST", ["runs", id, "artifact"]) => {
            let value = input(request, 16384).await?;
            let (snapshot, size) = controller.artifact_snapshot(id, value).await?;
            let file = tokio::fs::File::from_std(snapshot.reopen()?);
            let stream = futures_util::stream::try_unfold(
                (file, snapshot),
                |(mut file, snapshot)| async move {
                    let mut bytes = vec![0; 65536];
                    let count = file.read(&mut bytes).await?;
                    bytes.truncate(count);
                    Ok::<_, std::io::Error>((count > 0).then_some((bytes, (file, snapshot))))
                },
            );
            return Ok((
                [("content-length", size.to_string())],
                Body::from_stream(stream),
            )
                .into_response());
        }
        (
            "POST",
            [
                "runs",
                id,
                crate::background_jobs::protocol::NATIVE_DISK_RECEIPTS_PATH,
            ],
        ) => {
            use crate::background_jobs::{
                Outcome,
                protocol::{Event, Request as Operation},
            };

            // A distinct route keeps the read entirely outside the guest
            // control channel, including with an older installed controller.
            let operation: Operation = serde_json::from_value(input(request, 16384).await?)?;
            let mut capacity = controller.capacity.lock().await;
            let response = match operation {
                Operation::JobStatus { request_id, job_id } => Event::JobStatus {
                    request_id,
                    outcome: capacity
                        .disk_failure_job(id, &job_id)
                        .unwrap_or(Outcome::Running),
                    job_id,
                },
                Operation::Activity { request_id } => Event::Activity {
                    request_id,
                    jobs: false,
                    containers: false,
                    disk: capacity.disk_activity(id),
                },
                _ => return Err(Error::bad("Unsupported disk receipt query.")),
            };
            return Ok(Json(response).into_response());
        }
        (
            "POST",
            [
                "runs",
                id,
                crate::background_jobs::protocol::NATIVE_RESUME_READINESS_PATH,
            ],
        ) => {
            use crate::background_jobs::protocol::{
                Event, RESUME_WAITING_FOR_QUOTA, RESUME_WITH_STORAGE_GATE, Request,
            };
            uuid(id)?;
            let Request::ResumeTurn {
                request_id,
                turn_id,
                plan,
            } = serde_json::from_value(input(request, 4096).await?)?
            else {
                return Err(Error::bad(
                    "Expected a native continuation readiness query.",
                ));
            };
            uuid(&turn_id)?;
            if request_id != format!("{RESUME_WITH_STORAGE_GATE}{turn_id}") {
                return Err(Error::bad("Invalid native continuation request identity."));
            }
            let cutoff = plan["resumeBeforeBootMs"]
                .as_u64()
                .ok_or_else(|| Error::bad("Missing native continuation deadline."))?;
            let storage = controller.attempt_storage(id).await;
            let mut observed = None;
            let result = controller
                .verify_resume_quota(
                    id,
                    text(&plan, "resumeBootId"),
                    cutoff,
                    plan["nativeResumeQuotaRequired"] == true,
                    || {
                        storage
                            .as_ref()
                            .is_some_and(|storage| storage.blocks_control())
                    },
                    &mut observed,
                )
                .await;
            // A readiness query cannot reach the workload and creates no
            // dispatch identity or durable refusal.
            let reply = match result {
                Ok(_) => Event::Accepted { request_id },
                Err(error) if error.code.as_deref() == Some(RESUME_WAITING_FOR_QUOTA) => {
                    let retry_before_boot_ms = observed.ok_or(error)?;
                    Event::ResumeQuotaPending {
                        request_id,
                        retry_before_boot_ms,
                    }
                }
                Err(error) => return Err(error),
            };
            serde_json::to_value(reply)?
        }
        ("POST", ["runs", id, "environment"]) => {
            use super::super::disk_recovery::failed_job;
            use crate::background_jobs::{
                DiskRecovery, Outcome,
                controller::{NATIVE_RECOVERY_REFUSAL_FILE, native_recovery_refusal},
                protocol::{
                    ACTIVITY_WITH_DISK_RECOVERY, Event, RESUME_DEADLINE_ELAPSED,
                    RESUME_PAUSED_BY_STORAGE, RESUME_WAITING_FOR_QUOTA, RESUME_WITH_STORAGE_GATE,
                    Request as Operation, resume_deadline_elapsed, resume_paused_by_storage,
                },
            };

            let value = input(request, 2_000_000).await?;
            let operation: Operation = serde_json::from_value(value)?;
            if let Operation::JobStatus { request_id, job_id } = &operation
                && let Some(outcome) = controller
                    .capacity
                    .lock()
                    .await
                    .disk_failure_job(id, job_id)
            {
                return Ok(Json(Event::JobStatus {
                    request_id: request_id.clone(),
                    job_id: job_id.clone(),
                    outcome: job_status_for_reader(request_id, outcome),
                })
                .into_response());
            }
            let recovery_activity = matches!(&operation, Operation::Activity { request_id }
                if request_id.starts_with(ACTIVITY_WITH_DISK_RECOVERY));
            let disk_activity = if recovery_activity {
                controller.capacity.lock().await.disk_activity(id)
            } else {
                None
            };
            let control = controller.environments.lock().await.get(*id).cloned();
            // Storage-gated continuations carry the node clock and exact wire identity.
            let resume = match &operation {
                Operation::ResumeTurn {
                    request_id,
                    turn_id,
                    plan,
                } if request_id.starts_with(RESUME_WITH_STORAGE_GATE) => Some((
                    text(plan, "resumeBootId").to_owned(),
                    plan["resumeBeforeBootMs"]
                        .as_u64()
                        .ok_or_else(|| Error::bad("Missing native continuation deadline."))?,
                    plan["nativeResumeQuotaRequired"] == true,
                    turn_id.clone(),
                    request_id.clone(),
                )),
                _ => None,
            };
            let _turn_dispatch = if let Some((boot, deadline, _, turn, _)) = &resume {
                uuid(id)?;
                uuid(turn)?;
                let gate = controller.starting.lock(&format!("{id}/{turn}")).await;
                let control = control
                    .as_ref()
                    .ok_or_else(|| Error::unavailable("Execution environment is not active."))?;
                if control.native_turn_was_forwarded(turn).await
                    || native_recovery_refusal(
                        &controller.file(id, NATIVE_RECOVERY_REFUSAL_FILE),
                        id,
                        turn,
                    )
                    .await?
                    .is_some()
                {
                    return Err(Error::conflict("This native dispatch was already decided."));
                }
                if controller
                    .continuation_deadline(id, boot, *deadline)
                    .await
                    .is_none()
                {
                    controller.record_native_no_start(id, turn).await?;
                    return Err(resume_deadline_elapsed());
                }
                Some(gate)
            } else {
                None
            };
            let gated_resume = resume.is_some();
            let storage = if gated_resume
                || matches!(
                    operation,
                    Operation::JobStatus { .. }
                        | Operation::LookupJob { .. }
                        | Operation::Activity { .. }
                ) {
                controller.attempt_storage(id).await
            } else {
                None
            };
            let storage_paused = || {
                storage
                    .as_ref()
                    .is_some_and(|storage| storage.blocks_control())
            };
            let frozen = storage_paused();
            let known_frozen = frozen && control.is_some();
            if let Operation::Activity { request_id } = &operation
                && recovery_activity
                && (known_frozen
                    || disk_activity
                        .as_ref()
                        .is_some_and(|disk| disk.pending || control.is_none()))
            {
                // A pending probe is a hold reason in its own right. While
                // frozen, leave ownership intact until we can see guest jobs.
                return Ok(Json(Event::Activity {
                    request_id: request_id.clone(),
                    jobs: known_frozen,
                    containers: false,
                    disk: disk_activity,
                })
                .into_response());
            }
            let control = control
                .ok_or_else(|| Error::unavailable("Execution environment is not active."))?;
            if frozen {
                // A frozen guest cannot confirm new completions or admissions.
                // Keep both pending until the existing owner can observe them.
                return match operation {
                    Operation::JobStatus { request_id, job_id } => Ok(Json(Event::JobStatus {
                        request_id,
                        job_id,
                        outcome: Outcome::Running,
                    })
                    .into_response()),
                    Operation::LookupJob { request_id, .. } => Ok(Json(Event::JobLookup {
                        request_id,
                        job_id: None,
                    })
                    .into_response()),
                    Operation::ResumeTurn { .. } => {
                        if let Some((_, _, _, turn, _)) = &resume {
                            controller.record_native_no_start(id, turn).await?;
                        }
                        Err(resume_paused_by_storage())
                    }
                    _ => Err(Error::coded(
                        504,
                        "environment_observation_delayed",
                        "Native storage protection has paused this workspace.",
                    )),
                };
            }
            let mut response =
                if let Some((boot, resume_before, quota_required, turn, request_id)) = resume {
                    let mut quota_cutoff = None;
                    let reply = control
                        .resume_with_storage_gate(
                            operation,
                            &storage_paused,
                            controller.verify_resume_quota(
                                id,
                                &boot,
                                resume_before,
                                quota_required,
                                storage_paused,
                                &mut quota_cutoff,
                            ),
                        )
                        .await;
                    if reply.as_ref().is_err_and(|error| {
                        matches!(
                            error.code.as_deref(),
                            Some(
                                RESUME_PAUSED_BY_STORAGE
                                    | RESUME_WAITING_FOR_QUOTA
                                    | RESUME_DEADLINE_ELAPSED
                            )
                        )
                    }) {
                        controller.record_native_no_start(id, &turn).await?;
                        if let Some(retry_before_boot_ms) = quota_cutoff {
                            return Ok(Json(Event::ResumeQuotaPending {
                                request_id,
                                retry_before_boot_ms,
                            })
                            .into_response());
                        }
                    }
                    controller
                        .retain_native_resume_refusal(id, &turn, reply?)
                        .await?
                } else {
                    control.request(operation).await?
                };
            if let Event::JobStatus {
                request_id,
                job_id,
                outcome,
            } = &mut response
            {
                let failed = failed_job(outcome);
                let status = failed.is_some().then_some(DiskRecovery::Unconfirmed);
                if let Some(receipt) = failed
                    && let Some(observed) = controller
                        .observe_disk_failure(id, Some((job_id, receipt)))
                        .await
                {
                    *outcome = job_status_for_reader(request_id, observed);
                    return Ok(Json(response).into_response());
                }
                if let Outcome::Finished {
                    disk_recovery,
                    disk_error,
                    ..
                } = outcome
                {
                    *disk_error = None;
                    *disk_recovery = status;
                }
                *outcome = job_status_for_reader(request_id, outcome.clone());
            }
            if let Event::Activity { disk, .. } = &mut response {
                *disk = disk_activity;
            }
            serde_json::to_value(response)?
        }
        (
            "GET",
            [
                "runs",
                id,
                crate::background_jobs::protocol::NATIVE_RESUME_CLOCK_PATH,
            ],
        ) => {
            uuid(id)?;
            let sample = crate::nodes::disk_capacity::PoolStamp::capture()
                .ok_or_else(|| Error::unavailable("Native monotonic clock is unavailable."))?;
            serde_json::to_value(sample)?
        }
        (
            "GET",
            [
                "runs",
                id,
                "turn",
                turn,
                crate::background_jobs::protocol::NATIVE_RECOVERY_REFUSAL_PATH,
            ],
        ) => {
            use crate::background_jobs::controller::{
                NATIVE_RECOVERY_REFUSAL_FILE, native_recovery_refusal,
            };
            uuid(id)?;
            uuid(turn)?;
            let refusal = native_recovery_refusal(
                &controller.file(id, NATIVE_RECOVERY_REFUSAL_FILE),
                id,
                turn,
            )
            .await?
            .ok_or_else(|| Error::not_found("No native recovery refusal for this turn."))?;
            serde_json::to_value(refusal)?
        }
        ("GET", ["runs", id, "turn", turn]) | ("GET", ["runs", id, "turn", turn, "start"]) => {
            use crate::background_jobs::controller::{
                NATIVE_RECOVERY_REFUSAL_FILE, STOPPED_TURN_RECEIPT_FILE, UNSTARTED_TURN_FILE,
                check_unstarted_turn, native_recovery_refusal, stopped_turn_receipt,
            };

            uuid(id)?;
            crate::validation::uuid(turn)?;
            let starting = parts.last() == Some(&"start");
            let control = controller.environments.lock().await.get(*id).cloned();
            let Some(control) = control else {
                if starting {
                    if let Some(refusal) = native_recovery_refusal(
                        &controller.file(id, NATIVE_RECOVERY_REFUSAL_FILE),
                        id,
                        turn,
                    )
                    .await?
                    {
                        return Err(Error::coded(
                            409,
                            crate::background_jobs::protocol::NATIVE_RECOVERY_ADMISSION_REFUSED,
                            refusal.message,
                        ));
                    }
                    check_unstarted_turn(&controller.file(id, UNSTARTED_TURN_FILE), turn).await?;
                }
                if let Some(receipt) =
                    stopped_turn_receipt(&controller.file(id, STOPPED_TURN_RECEIPT_FILE), id, turn)
                        .await
                {
                    return Ok(if starting {
                        Json(json!({ "offset": receipt.log_start })).into_response()
                    } else {
                        Json(receipt).into_response()
                    });
                }
                return Err(
                    crate::background_jobs::controller::turn_receipt_unavailable(
                        "Execution environment is not active.",
                    ),
                );
            };
            if starting {
                match tokio::time::timeout(Duration::from_secs(20), control.start_offset(turn))
                    .await
                {
                    Ok(offset) => json!({ "offset": offset? }),
                    Err(_) => {
                        return Ok((
                            axum::http::StatusCode::ACCEPTED,
                            Json(json!({"pending":true})),
                        )
                            .into_response());
                    }
                }
            } else {
                match tokio::time::timeout(Duration::from_secs(20), control.wait(turn)).await {
                    Ok(receipt) => serde_json::to_value(receipt?)?,
                    Err(_) => {
                        return Ok((
                            axum::http::StatusCode::ACCEPTED,
                            Json(json!({"pending":true})),
                        )
                            .into_response());
                    }
                }
            }
        }
        ("POST", ["runs", id, "projects", project]) => {
            let value = input(request, 16384).await?;
            controller.import_project(id, project, value).await?
        }
        _ => {
            return Err(Error::not_found(
                "Native controller operation is not supported.",
            ));
        }
    };
    Ok(Json(value).into_response())
}

// Called only after old workloads and block devices are fenced. Temporary
// anonymous bases/clones have no authority; conventional committed disks remain.
// Base cache cleanup follows pin recovery so link counts show only durable intents.
