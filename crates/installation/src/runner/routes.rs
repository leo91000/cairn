//! HTTP interface of the VM controller.
use super::broker::{Broker, ProjectImport, erase_attempt_content};
use crate::runner::exclusive::Reservations;
use crate::{
    auth::safe_equal,
    background_jobs::controller::turn_receipt_unavailable,
    error::{Error, Result},
    execution::Backend,
    microvm::host,
    validation::{text, uuid},
};
use axum::{
    Json,
    body::Body,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use futures_util::StreamExt;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::io::AsyncReadExt;

/// Protocol version of the controller API spoken with the manager.
const NODE_PROTOCOL: u32 = 2;
/// Longest node lease a single renewal may grant.
const MAX_LEASE_MS: u64 = 300_000;

async fn body(request: Request, limit: usize, message: &'static str) -> Result<Bytes> {
    axum::body::to_bytes(request.into_body(), limit)
        .await
        .map_err(|_| Error::bad(message))
}

/// Parses a JSON body; a well-formed body of the wrong shape is reported as `message`.
fn decode<T: DeserializeOwned>(bytes: &[u8], message: &'static str) -> Result<T> {
    let value: Value = serde_json::from_slice(bytes)?;
    serde_json::from_value(value).map_err(|_| Error::bad(message))
}

fn require_post(request: &Request) -> Result<()> {
    if request.method() != "POST" {
        return Err(Error::method_not_allowed("Method not allowed."));
    }
    Ok(())
}

fn json_response(value: Value) -> Result<Response> {
    Ok(Json(value).into_response())
}

async fn remove_entry(path: &Path, is_dir: bool) -> Result<()> {
    if is_dir {
        tokio::fs::remove_dir_all(path).await?;
    } else {
        tokio::fs::remove_file(path).await?;
    }
    Ok(())
}

pub(super) async fn handler(State(broker): State<Broker>, request: Request) -> Result<Response> {
    if request.uri().path() == "/health" {
        return health(&broker).await;
    }
    authorize(&broker, request.headers()).await?;
    let path = request.uri().path().trim_start_matches('/').to_owned();
    let segments = path.split('/').collect::<Vec<_>>();
    match segments.as_slice() {
        ["exclusive"] => {
            if request.method() != "GET" {
                return Err(Error::method_not_allowed("Method not allowed."));
            }
            json_response(broker.inspect_exclusive().await?)
        }
        ["exclusive", "acquire"] => exclusive_acquire(&broker, request).await,
        ["exclusive", "release"] => exclusive_release(&broker, request).await,
        ["node-budget"] => node_budget(&broker, request).await,
        ["storage-policy"] => storage_policy(&broker, request).await,
        ["storage-policy", "probe"] => storage_policy_probe(request).await,
        ["disks", run, operation @ "storage-status"] => {
            disk_storage(&broker, request, run, operation).await
        }
        ["disks", run, action] => {
            let (run, action) = ((*run).to_owned(), (*action).to_owned());
            // A disconnected manager must not release deletion ownership while
            // filesystem work or its durable acknowledgement is still executing.
            tokio::spawn(async move { disk_action(&broker, request, &run, &action).await })
                .await
                .map_err(Error::internal)?
        }
        _ => run_route(broker, request, &segments).await,
    }
}

async fn health(broker: &Broker) -> Result<Response> {
    let runtime_id = crate::nodes::component_runtime();
    let active_runs = broker.active.lock().await.len();
    let mut capabilities = crate::nodes::connector::capabilities(&broker.state).ok();
    if let (Some(capabilities), Some(hardware)) = (&mut capabilities, broker.pool.hardware()) {
        capabilities["cpu"] = hardware["cpu"].clone();
        capabilities["memoryMiB"] = hardware["memoryMiB"].clone();
    }
    let (usage, pressure) = broker.pool.usage().await?;
    let pool = broker.pool.health().await;
    json_response(json!({
        "status": if pool.quarantined { "quarantined" } else { "ok" },
        "backend": Backend::Firecracker,
        "runtimeId": runtime_id,
        "nodeProtocol": NODE_PROTOCOL,
        "environmentProtocol": 1,
        "diskRetirementProtocol": crate::storage::retirement::PROTOCOL,
        "sharedResources": broker.pool.budget().await.is_some(),
        "exclusiveReservations": true,
        "dataRoot": broker.data,
        "activeRuns": active_runs,
        "capabilities": capabilities,
        "pool": pool,
        "budget": broker.pool.budget().await,
        "usage": usage,
        "pressure": pressure,
        "storagePolicy": broker.storage_policy.current().await,
    }))
}

async fn exclusive_acquire(broker: &Broker, request: Request) -> Result<Response> {
    require_post(&request)?;
    let bytes = body(request, 16384, "Invalid exclusive reservation.").await?;
    let acquisition = decode(&bytes, "Invalid exclusive reservation.")?;
    let broker = broker.clone();
    // Disconnecting an HTTP caller cannot abandon an in-flight CPU suspension.
    let operation = tokio::spawn(async move { broker.acquire_exclusive(acquisition).await });
    json_response(operation.await.map_err(Error::internal)??)
}

async fn exclusive_release(broker: &Broker, request: Request) -> Result<Response> {
    require_post(&request)?;
    let bytes = body(request, 1024, "Invalid exclusive release.").await?;
    let release = decode(&bytes, "Invalid exclusive release.")?;
    let broker = broker.clone();
    let operation = tokio::spawn(async move { broker.release_exclusive(release).await });
    json_response(operation.await.map_err(Error::internal)??)
}

async fn authorize(broker: &Broker, headers: &axum::http::HeaderMap) -> Result<()> {
    let credential = tokio::fs::read_to_string(broker.data.join("runner-secret")).await?;
    let authorization = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !safe_equal(authorization, &format!("Bearer {}", credential.trim())) {
        return Err(Error::unauthorized("Invalid runner credential."));
    }
    Ok(())
}

async fn node_budget(broker: &Broker, request: Request) -> Result<Response> {
    require_post(&request)?;
    let bytes = body(request, 16384, "Invalid node budget.").await?;
    let budget = decode(&bytes, "Invalid node budget.")?;
    broker.pool.configure(budget).await?;
    json_response(json!({ "ready": true }))
}

async fn storage_policy_probe(request: Request) -> Result<Response> {
    require_post(&request)?;
    let bytes = body(request, 16384, "Invalid storage policy.").await?;
    let policy: crate::storage::policy::Policy = serde_json::from_slice(&bytes)?;
    policy.validate().map_err(Error::bad)?;
    json_response(json!({ "ready": true }))
}

async fn storage_policy(broker: &Broker, request: Request) -> Result<Response> {
    require_post(&request)?;
    let bytes = body(request, 16384, "Invalid storage policy.").await?;
    let configuration: crate::storage::policy::Configuration = serde_json::from_slice(&bytes)?;
    let control = broker.storage_policy.clone();
    let state = broker.state.clone();
    let operation = tokio::spawn(async move { control.apply(&state, configuration).await });
    operation.await.map_err(Error::internal)??;
    json_response(json!({ "ready": true }))
}

async fn disk_storage(
    broker: &Broker,
    request: Request,
    run: &str,
    _operation: &str,
) -> Result<Response> {
    uuid(run)?;
    require_post(&request)?;
    let directory = crate::storage::environment::directory(&broker.state, run)?;
    if crate::storage::image::exists(&directory) {
        let mut status = crate::storage::image::status(&directory).await?;
        let attempt = broker
            .active
            .lock()
            .await
            .iter()
            .find(|(_, active)| active.plan.run_id() == run)
            .map(|(id, _)| id.clone());
        if let Some(attempt) = attempt {
            let cpu = crate::microvm::suspension::inspect(&broker.state, &attempt).await?;
            status["paused"] = cpu.paused.into();
            status["waitingFor"] = if cpu
                .reasons
                .contains(&crate::microvm::suspension::Reason::Storage)
            {
                "disk-space".into()
            } else {
                Value::Null
            };
        }
        return Ok(Json(status).into_response());
    }
    if !crate::storage::runtime::exists(&directory) {
        return Err(Error::conflict("Conversation has no local journal."));
    }
    let volume = crate::storage::runtime::load_for_inspection(&directory).await?;
    Ok(Json(volume.inspect().await?).into_response())
}

/// `prune` drops stale disk copies; `delete` erases a conversation's disk and attempt data.
async fn disk_action(
    broker: &Broker,
    request: Request,
    run: &str,
    action: &str,
) -> Result<Response> {
    if request.method() != "POST" || !["delete", "prune"].contains(&action) {
        return Err(Error::method_not_allowed("Invalid workspace operation."));
    }
    uuid(run)?;
    let bytes = body(request, 4096, "Invalid workspace request.").await?;
    let value: Value = serde_json::from_slice(&bytes)?;
    let retirement = if action == "delete" {
        crate::storage::retirement::Retirement::begin(&broker.state, run, &value).await?
    } else {
        None
    };
    if let Some(retirement) = &retirement
        && retirement.completed().await?
    {
        let active = broker.active.lock().await;
        if retirement
            .attempts()
            .iter()
            .any(|id| active.contains_key(id))
        {
            return Err(Error::conflict("A retired attempt is still active."));
        }
        erase_attempt_content(broker, run, false, retirement.attempts(), true).await?;
        return json_response(json!({ "deleted": true, "retirementId": retirement.id() }));
    }
    if retirement.is_some() {
        broker.pool.retire_conversation(run).await?;
    } else {
        broker.pool.evict_conversation(run).await?;
    }
    let active = broker.active.lock().await;
    if active.values().any(|a| a.plan.run_id() == run) {
        return Err(Error::conflict("The workspace still has an active agent."));
    }
    let lease =
        crate::storage::environment::lock(&broker.state, run, "The workspace is still in use.")
            .await?;
    let directory = &lease.directory;
    let _replacement = crate::storage::runtime::replacement(directory).await?;
    if action == "prune" {
        let retired_grants = prune_stale_disks(directory).await?;
        return json_response(json!({ "pruned": true, "retiredGrants": retired_grants }));
    }
    match tokio::fs::remove_file(directory.join("data.ext4")).await {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    erase_attempt_content(
        broker,
        run,
        retirement.is_none(),
        retirement.as_ref().map_or(&[], |value| value.attempts()),
        false,
    )
    .await?;
    // Preserve the lock inode: an overlapping boot must contend on it.
    let mut leftovers = tokio::fs::read_dir(&directory).await?;
    while let Some(entry) = leftovers.next_entry().await? {
        if crate::storage::environment::retained(&entry.file_name()) {
            continue;
        }
        remove_entry(&entry.path(), entry.file_type().await?.is_dir()).await?;
    }
    if let Some(retirement) = &retirement {
        retirement.commit(directory).await?;
    }
    json_response(json!({
        "deleted": true,
        "retirementId": retirement.as_ref().map(crate::storage::retirement::Retirement::id),
    }))
}

/// Removes older copies set aside when a recovery point replaced this disk and
/// returns the digests of their storage grants.
async fn prune_stale_disks(directory: &Path) -> Result<Vec<String>> {
    let mut retired_grants = Vec::new();
    let mut entries = tokio::fs::read_dir(directory).await?;
    while let Some(entry) = entries.next_entry().await? {
        if !entry.file_name().to_string_lossy().starts_with("stale-") {
            continue;
        }
        let is_dir = entry.file_type().await?.is_dir();
        if is_dir && entry.path().join("journal-v2.sqlite").exists() {
            let context = crate::storage::LazyDisk::context(&entry.path())?;
            retired_grants.push(crate::auth::digest(text(&context, "grant")));
        }
        remove_entry(&entry.path(), is_dir).await?;
    }
    Ok(retired_grants)
}

async fn run_route(broker: Broker, request: Request, segments: &[&str]) -> Result<Response> {
    let id = segments
        .get(1)
        .filter(|_| segments.first() == Some(&"runs"))
        .ok_or_else(|| Error::not_found("Not found"))?;
    uuid(id)?;
    match (request.method().as_str(), segments) {
        ("GET", ["runs", id, "administrative-pause"]) => {
            json_response(broker.administrative_pause(id).await?)
        }
        ("POST", ["runs", id, "lease"]) => renew_lease(&broker, request, id).await,
        ("POST", ["runs", id, "artifact"]) => export_artifact(&broker, request, id).await,
        ("POST", ["runs", id]) => {
            broker.start(id).await?;
            json_response(json!({}))
        }
        ("POST", ["runs", id, "environment"]) => {
            let bytes = body(request, 2_000_000, "Invalid environment request.").await?;
            let request = decode(&bytes, "Invalid environment request.")?;
            let environment = broker
                .active
                .lock()
                .await
                .get(*id)
                .map(|a| a.environment.clone())
                .ok_or_else(|| Error::unavailable("Environment is not active."))?;
            Ok(Json(environment.request(request).await?).into_response())
        }
        ("GET", ["runs", id, "turn", turn]) | ("GET", ["runs", id, "turn", turn, "start"]) => {
            use crate::background_jobs::controller::{
                STOPPED_TURN_RECEIPT_FILE, UNSTARTED_TURN_FILE, check_unstarted_turn,
                stopped_turn_receipt,
            };

            crate::validation::uuid(turn)?;
            let starting = segments.last() == Some(&"start");
            let environment = broker
                .active
                .lock()
                .await
                .get(*id)
                .map(|a| a.environment.clone());
            let Some(environment) = environment else {
                if starting {
                    check_unstarted_turn(&broker.state_file(id, UNSTARTED_TURN_FILE), turn).await?;
                }
                if let Some(receipt) = stopped_turn_receipt(
                    &broker.state_file(id, STOPPED_TURN_RECEIPT_FILE),
                    id,
                    turn,
                )
                .await
                {
                    return if starting {
                        json_response(json!({ "offset": receipt.log_start }))
                    } else {
                        Ok(Json(receipt).into_response())
                    };
                }
                return Err(turn_receipt_unavailable("Environment is not active."));
            };
            if starting {
                match tokio::time::timeout(Duration::from_secs(20), environment.start_offset(turn))
                    .await
                {
                    Ok(offset) => json_response(json!({ "offset": offset? })),
                    Err(_) => Ok((
                        axum::http::StatusCode::ACCEPTED,
                        Json(json!({"pending":true})),
                    )
                        .into_response()),
                }
            } else if request.uri().query() == Some(super::CODEX_RECEIPT_QUERY) {
                match environment.read_turn_receipt(turn).await? {
                    Some(receipt) => Ok(Json(receipt).into_response()),
                    None => Ok(StatusCode::ACCEPTED.into_response()),
                }
            } else {
                let result =
                    tokio::time::timeout(Duration::from_secs(20), environment.wait(turn)).await;
                match result {
                    Ok(receipt) => Ok(Json(receipt?).into_response()),
                    Err(_) => Ok((
                        axum::http::StatusCode::ACCEPTED,
                        Json(json!({"pending":true})),
                    )
                        .into_response()),
                }
            }
        }
        ("POST", ["runs", id, "projects", project_id]) => {
            let bytes = body(request, 16384, "Invalid project request.").await?;
            let import: ProjectImport =
                decode(&bytes, "Project import is outside its private workspace.")?;
            Ok(Json(broker.open_project(id, project_id, import).await?).into_response())
        }
        ("DELETE", ["runs", id]) => {
            let turn = crate::background_jobs::controller::stop_turn_query(request.uri().query())?;
            broker.stop_turn(id, turn).await?;
            // A confirmed flush failure belongs to this stop receipt. The
            // manager can settle it even if the relay drops before another read.
            let exit = match tokio::fs::read_to_string(broker.state_file(id, "exit")).await {
                Ok(exit) => serde_json::from_str::<Value>(&exit).ok(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    tracing::warn!(attempt = *id, %error, "Could not read the stopped VM receipt");
                    None
                }
            };
            json_response(
                exit.filter(|result| {
                    result["StatusCode"] == super::CONTROLLER_FAILED
                        && result["FinalizationFailed"] == true
                })
                .unwrap_or_else(|| json!({})),
            )
        }
        ("GET", ["runs", id, "logs"]) => {
            if let Some(offset) = super::logs::offset(request.uri().query())? {
                let path = broker.state_file(id, "log");
                let id = (*id).to_owned();
                return super::logs::response(path, offset, move || {
                    let (broker, id) = (broker.clone(), id.clone());
                    async move {
                        broker.state_file(&id, "exit").exists()
                            && broker
                                .active
                                .try_lock()
                                .is_ok_and(|active| !active.contains_key(&id))
                    }
                })
                .await;
            }
            Ok(logs(broker, (*id).to_owned()))
        }
        ("POST", ["runs", id, "wait"])
            if request.uri().query() == Some(crate::runner::CODEX_CLOSE_WAIT_QUERY) =>
        {
            match released_wait_status(&broker, id).await {
                Some(status) => json_response(status),
                None => Ok(StatusCode::ACCEPTED.into_response()),
            }
        }
        ("POST", ["runs", id, "wait"]) => Ok(wait(broker, (*id).to_owned())),
        _ => Err(Error::method_not_allowed("Method not allowed.")),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Lease {
    remaining_ms: Option<u64>,
    #[serde(default)]
    preserve_existing: bool,
}

async fn renew_lease(broker: &Broker, request: Request, id: &str) -> Result<Response> {
    let bytes = body(request, 1024, "Invalid lease.").await?;
    let lease: Lease = decode(&bytes, "Invalid lease duration.")?;
    let remaining = lease
        .remaining_ms
        .filter(|v| *v > 0 && *v <= MAX_LEASE_MS)
        .ok_or_else(|| Error::bad("Invalid lease duration."))?;
    if broker.has_stopped(id) {
        return Err(Error::conflict("Attempt stopped."));
    }
    let until = crate::nodes::boot_ms() + remaining;
    let mut leases = broker.leases.lock().await;
    if lease.preserve_existing {
        // A Codex recovery cap can use the run budget before pause credit is
        // refreshed. It must never revoke time previously granted to this guest.
        leases
            .entry(id.to_owned())
            .and_modify(|previous| *previous = (*previous).max(until))
            .or_insert(until);
    } else {
        leases.insert(id.to_owned(), until);
    }
    json_response(json!({ "ok": true }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArtifactRequest {
    #[serde(default)]
    run_id: Value,
    #[serde(default)]
    path: String,
}

async fn export_artifact(broker: &Broker, request: Request, id: &str) -> Result<Response> {
    let bytes = body(request, 16384, "Invalid artifact request.").await?;
    let artifact: ArtifactRequest = decode(&bytes, "Invalid artifact request.")?;
    let (socket, run, stop) = {
        let active = broker.active.lock().await;
        let attempt = active
            .get(id)
            .ok_or_else(|| Error::conflict("VM is not active."))?;
        if artifact.run_id != attempt.plan.run_id() {
            return Err(Error::forbidden("Wrong artifact scope."));
        }
        let socket = attempt
            .socket
            .get()
            .cloned()
            .ok_or_else(|| Error::conflict("VM is not ready."))?;
        (
            socket,
            attempt.plan.run_id().to_owned(),
            attempt.stop.clone(),
        )
    };
    let root = broker.data.join("runs").join(run);
    let export = host::export_artifact(&socket, &artifact.path, &root);
    let (stream, size) = tokio::select! {
        () = stop.cancelled() => return Err(Error::conflict("VM stopped.")),
        result = tokio::time::timeout(Duration::from_secs(10), export) => {
            result.map_err(|_| Error::timeout("Artifact export timed out."))??
        }
    };
    let stream = tokio_util::io::ReaderStream::new(stream.take(size))
        .take_until(async move { stop.cancelled().await });
    Ok((
        [(axum::http::header::CONTENT_LENGTH, size.to_string())],
        Body::from_stream(stream),
    )
        .into_response())
}

/// Reads newly appended complete log lines from `offset`, waiting for output.
async fn next_log_lines(
    broker: &Broker,
    id: &str,
    offset: &mut u64,
    pending: &mut Vec<u8>,
) -> std::io::Result<Option<Bytes>> {
    use tokio::io::AsyncSeekExt;
    loop {
        if let Ok(mut file) = tokio::fs::File::open(broker.state_file(id, "log")).await {
            file.seek(std::io::SeekFrom::Start(*offset)).await?;
            let mut chunk = vec![0; 65536];
            let count = file.read(&mut chunk).await?;
            pending.extend_from_slice(&chunk[..count]);
            *offset += count as u64;
        }
        if let Some(end) = pending.iter().rposition(|b| *b == b'\n') {
            let rest = pending.split_off(end + 1);
            return Ok(Some(Bytes::from(std::mem::replace(pending, rest))));
        }
        if broker.state_file(id, "exit").exists() || broker.stop.is_cancelled() {
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        if pending.is_empty() {
            return Ok(Some(Bytes::from_static(b"{\"type\":\"heartbeat\"}\n")));
        }
    }
}

/// NDJSON attempt output until its exit is recorded, with heartbeats while idle.
fn logs(broker: Broker, id: String) -> Response {
    let stream = futures_util::stream::try_unfold(
        (broker, id, 0_u64, Vec::new()),
        |(broker, id, mut offset, mut pending)| async move {
            let lines = next_log_lines(&broker, &id, &mut offset, &mut pending).await?;
            Ok::<_, std::io::Error>(lines.map(|lines| (lines, (broker, id, offset, pending))))
        },
    );
    (
        [("content-type", "application/x-ndjson")],
        Body::from_stream(stream),
    )
        .into_response()
}

/// Docker-compatible wait body; spaces keep the connection alive until exit.
fn wait(broker: Broker, id: String) -> Response {
    let stream =
        futures_util::stream::unfold((broker, id, false), |(broker, id, done)| async move {
            if done {
                return None;
            }
            if let Some(status) = released_wait_status(&broker, &id).await {
                return Some((
                    Ok::<_, std::io::Error>(Bytes::from(status.to_string())),
                    (broker, id, true),
                ));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            let stop = broker.stop.is_cancelled();
            Some((Ok(Bytes::from_static(b" ")), (broker, id, stop)))
        });
    (
        [("content-type", "application/json")],
        Body::from_stream(stream),
    )
        .into_response()
}

/// The exit marker alone cannot authorize a resume while the old attempt still owns the disk.
async fn released_wait_status(broker: &Broker, id: &str) -> Option<Value> {
    if !broker
        .active
        .try_lock()
        .is_ok_and(|active| !active.contains_key(id))
    {
        return None;
    }
    let code = tokio::fs::read_to_string(broker.state_file(id, "exit"))
        .await
        .ok()?;
    Some(match code.parse::<i32>() {
        Ok(code) => json!({ "StatusCode": code }),
        Err(_) => serde_json::from_str(&code).unwrap_or_else(|_| json!({ "StatusCode": 1 })),
    })
}
