//! Outbound node registration and presence. Credentials never enter process arguments.
use super::{Capabilities, disk_capacity::AllowanceReleaseAck};
use crate::{
    error::{Error, Result},
    skills::private_dir,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    os::{fd::AsRawFd, unix::ffi::OsStrExt},
    path::Path,
    time::Duration,
};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

const HEARTBEAT_PERIOD: Duration = Duration::from_secs(3);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Identity {
    master: String,
    node_id: String,
    token: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EnrollRequest<'a> {
    code: &'a str,
    name: &'static str,
    capabilities: Value,
    runtime_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HeartbeatRequest<'a> {
    image_digest: Option<String>,
    runtime_id: String,
    execution_ready: bool,
    data_root: &'a Value,
    capabilities: &'a Value,
    pool: &'a Value,
    usage: &'a Value,
    pressure: &'a Value,
    shared_resources: bool,
    budget: &'a Value,
    budget_error: &'a Value,
    backend: &'a Value,
    native_mode: &'a Value,
    disk_growth: &'a Value,
}

pub(crate) fn master(input: &str) -> Result<url::Url> {
    let value = url::Url::parse(input).map_err(|_| Error::bad("Invalid master URL."))?;
    let loopback = value.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if !(value.scheme() == "https" || value.scheme() == "http" && loopback)
        || !value.username().is_empty()
        || value.password().is_some()
        || value.path() != "/"
        || value.query().is_some()
        || value.fragment().is_some()
    {
        return Err(Error::bad(
            "Use an HTTPS master origin (HTTP is allowed only on loopback for tests).",
        ));
    }
    Ok(value)
}

fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(Error::internal)
}

fn mi_b(blocks: libc::fsblkcnt_t, block_size: libc::c_ulong) -> u64 {
    (u128::from(blocks) * u128::from(block_size) / 1_048_576).min(u128::from(u64::MAX)) as u64
}

/// Memory in MiB, bounded by the cgroup limit when one applies.
fn memory_mi_b() -> Result<u64> {
    let mut memory = std::fs::read_to_string("/proc/meminfo")?
        .lines()
        .find_map(|line| {
            line.strip_prefix("MemTotal:")
                .and_then(|v| v.split_whitespace().next())
                .and_then(|v| v.parse::<u64>().ok())
        })
        .ok_or_else(|| Error::bad("Cannot detect node memory."))?
        / 1024;
    for limit in [
        "/sys/fs/cgroup/memory.max",
        "/sys/fs/cgroup/memory/memory.limit_in_bytes",
    ] {
        if let Ok(value) = std::fs::read_to_string(limit)
            && let Ok(bytes) = value.trim().parse::<u64>()
        {
            memory = memory.min(bytes / 1_048_576);
        }
    }
    Ok(memory)
}

/// Read the namespace root quota, rather than the controller's configured leaf.
fn cpu_capacity(affinity: usize, quota: &str) -> Result<usize> {
    let mut fields = quota.split_whitespace();
    let quota = fields
        .next()
        .ok_or_else(|| Error::bad("Invalid node CPU quota."))?;
    let period = fields
        .next()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|period| *period > 0)
        .ok_or_else(|| Error::bad("Invalid node CPU period."))?;
    if quota == "max" {
        return Ok(affinity);
    }
    let quota = quota.parse::<u64>().map_err(Error::internal)?;
    Ok(affinity.min((quota / period).max(1) as usize))
}

fn cpu_count() -> Result<usize> {
    let mut affinity = std::mem::MaybeUninit::<libc::cpu_set_t>::zeroed();
    if unsafe {
        libc::sched_getaffinity(
            0,
            std::mem::size_of::<libc::cpu_set_t>(),
            affinity.as_mut_ptr(),
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    let count = unsafe { libc::CPU_COUNT(&affinity.assume_init()) } as usize;
    match std::fs::read_to_string("/sys/fs/cgroup/cpu.max") {
        Ok(quota) => cpu_capacity(count, &quota),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(std::thread::available_parallelism()?.get())
        }
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn filesystem(path: &Path) -> Result<libc::statvfs> {
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| Error::bad("Invalid node directory."))?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(name.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { stat.assume_init() })
}

fn device_opens(path: &str) -> Option<std::fs::File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .ok()
}

pub fn capabilities(path: &Path) -> Result<Value> {
    if std::env::consts::OS != "linux" || std::env::consts::ARCH != "x86_64" {
        return Err(Error::bad("Nodes require Linux x86-64."));
    }
    // KVM_GET_API_VERSION must report the stable API version 12.
    let kvm = device_opens("/dev/kvm")
        .is_some_and(|file| unsafe { libc::ioctl(file.as_raw_fd(), 0xae00) } == 12);
    let memory = memory_mi_b()?;
    // Enrollment passes its identity directory, while health passes state.
    // Native capacity always comes from the configured pool, never either
    // caller's controller filesystem or a nonexistent derived enrollment path.
    let native_data = crate::native::data_path(&crate::native::state_dir());
    let stat = filesystem(if crate::native::enabled() {
        &native_data
    } else {
        path
    })?;
    let cpu = cpu_count()?;
    let detected = Capabilities {
        os: "linux".into(),
        arch: "x86_64".into(),
        backend: if crate::native::enabled() {
            cairn_contracts::NodeBackend::Native
        } else {
            cairn_contracts::NodeBackend::Firecracker
        },
        kvm,
        cpu: u32::try_from(cpu).unwrap_or(u32::MAX),
        memory_mi_b: memory,
        disk_mi_b: mi_b(stat.f_bavail, stat.f_frsize),
        disk_total_mi_b: mi_b(stat.f_blocks, stat.f_frsize),
    };
    Ok(serde_json::to_value(detected)?)
}

pub async fn enroll(origin: &str, directory: &Path) -> Result<()> {
    let origin = master(origin)?;
    private_dir(directory).await?;
    let identity_path = directory.join("identity.json");
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&identity_path)
        .await
        .map_err(|_| {
            Error::conflict("Node identity already exists or its directory is not writable.")
        })?;
    let result = register(&origin, directory, &mut file).await;
    if result.is_err() {
        // The identity file is incomplete; the enrollment error is what matters.
        let _ = tokio::fs::remove_file(identity_path).await;
    }
    result?;
    println!("Node enrolled. Identity stored privately; no execution has been started.");
    Ok(())
}

async fn register(origin: &url::Url, directory: &Path, file: &mut tokio::fs::File) -> Result<()> {
    let code = crate::process::read_bounded(tokio::io::stdin(), 256).await?;
    let code = std::str::from_utf8(&code)
        .map_err(|_| Error::bad("Invalid enrollment code."))?
        .trim();
    let request = EnrollRequest {
        code,
        name: "Linux node",
        capabilities: capabilities(directory)?,
        runtime_id: super::component_runtime(),
    };
    let response = client()?
        .post(
            origin
                .join("internal/nodes/enroll")
                .map_err(Error::internal)?,
        )
        .json(&request)
        .send()
        .await
        .map_err(|_| Error::unavailable("Cannot reach the master."))?;
    if !response.status().is_success() {
        return Err(Error::new(
            response.status().as_u16(),
            "Node enrollment was rejected. Check the code and master version.",
        ));
    }
    let value: Value = response
        .json()
        .await
        .map_err(|_| Error::bad("Invalid enrollment response."))?;
    let node_id = value["nodeId"]
        .as_str()
        .ok_or_else(|| Error::bad("Missing node identity."))?;
    crate::validation::uuid(node_id)?;
    let token = value["token"]
        .as_str()
        .filter(|v| v.len() == 43)
        .ok_or_else(|| Error::bad("Missing node credential."))?;
    let identity = Identity {
        master: origin.to_string(),
        node_id: node_id.into(),
        token: token.into(),
    };
    file.write_all(&serde_json::to_vec(&identity)?).await?;
    file.sync_all().await?;
    Ok(())
}

async fn runner_credential() -> Result<String> {
    crate::execution::secret(&super::node_data_dir(), "runner-secret").await
}

pub async fn connect(directory: &Path, stop: CancellationToken) -> Result<()> {
    let identity: Identity =
        serde_json::from_slice(&tokio::fs::read(directory.join("identity.json")).await?)?;
    let origin = master(&identity.master)?;
    let client = client()?;
    let Ok(runner) = std::env::var("RUNNER_URL") else {
        return heartbeat(&client, &origin, &identity, &stop).await;
    };
    let relay_stop = stop.child_token();
    let mut relay = tokio::spawn(super::relay::run(
        origin.clone(),
        identity.token.clone(),
        runner,
        runner_credential().await?,
        relay_stop.clone(),
    ));
    let result = tokio::select! {
        result = heartbeat(&client, &origin, &identity, &stop) => result,
        result = &mut relay => {
            return match result {
                Ok(Ok(())) => Err(Error::unavailable("Execution relay stopped.")),
                Ok(Err(error)) => Err(error),
                Err(_) => Err(Error::unavailable("Execution relay failed.")),
            };
        }
    };
    relay_stop.cancel();
    // The heartbeat result is reported; the relay only has to wind down.
    let _ = relay.await;
    result
}

/// Binds this node's loopback origin when it reaches the manager through the
/// host's gateway to Beacon. A Firecracker container has its own loopback, so
/// [`serve_gateway`] forwards it to the gateway's socket mounted from the host.
/// Returns `None` for a node with a direct manager address.
pub async fn bind_gateway(directory: &Path) -> Result<Option<tokio::net::TcpListener>> {
    let identity: Identity =
        serde_json::from_slice(&tokio::fs::read(directory.join("identity.json")).await?)?;
    let origin = master(&identity.master)?;
    let loopback = origin.host_str().is_some_and(|host| {
        host.parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    });
    if origin.scheme() != "http" || !loopback {
        return Ok(None);
    }
    let address = origin
        .socket_addrs(|| None)
        .map_err(Error::internal)?
        .into_iter()
        .next()
        .ok_or_else(|| Error::bad("Invalid gateway origin."))?;
    Ok(Some(tokio::net::TcpListener::bind(address).await?))
}

pub async fn serve_gateway(
    listener: tokio::net::TcpListener,
    socket: std::path::PathBuf,
    stop: CancellationToken,
) -> Result<()> {
    loop {
        let (mut connection, _) = tokio::select! {
            () = stop.cancelled() => return Ok(()),
            accepted = listener.accept() => accepted?,
        };
        let socket = socket.clone();
        tokio::spawn(async move {
            if let Ok(mut gateway) = tokio::net::UnixStream::connect(&socket).await {
                let _ = tokio::io::copy_bidirectional(&mut connection, &mut gateway).await;
            }
        });
    }
}

/// The local controller's health report, or `null` when it is unreachable.
async fn local_health(client: &reqwest::Client, runner: &str) -> Value {
    if runner.is_empty() {
        return Value::Null;
    }
    let path = if crate::native::enabled() {
        "/health?nativeCapacity=1"
    } else {
        "/health"
    };
    let request = client
        .get(format!("{}{path}", runner.trim_end_matches('/')))
        .timeout(Duration::from_secs(3));
    match request.send().await {
        Ok(r) if r.status().is_success() => r.json::<Value>().await.unwrap_or_default(),
        _ => Value::Null,
    }
}

/// A refused desired budget must not hide a healthy controller's heartbeat.
pub(super) async fn budget_error(
    result: std::result::Result<reqwest::Response, reqwest::Error>,
) -> Value {
    match result {
        Ok(response) if response.status().is_success() => Value::Null,
        Ok(response) => {
            let status = response.status();
            let body = response.json::<Value>().await.unwrap_or_default();
            body["error"]
                .as_str()
                .map_or_else(
                    || format!("Controller rejected shared budget ({status}); retrying."),
                    str::to_owned,
                )
                .into()
        }
        Err(_) => "Controller could not apply shared budget; retrying.".into(),
    }
}

fn controller_ready(health: &Value) -> bool {
    health["status"] == "ok"
        && health["pool"]["quarantined"] != true
        && health["runtimeId"] == super::component_runtime()
        && health["dataRoot"] == super::node_data_dir().to_string_lossy().as_ref()
}

async fn heartbeat(
    client: &reqwest::Client,
    origin: &url::Url,
    identity: &Identity,
    stop: &CancellationToken,
) -> Result<()> {
    let controller = super::local_client()?;
    let budget_error_value = std::sync::Arc::new(tokio::sync::Mutex::new(Value::Null));
    let (configuration, desired) = tokio::sync::watch::channel(None);
    let catalog_changed = std::sync::Arc::new(tokio::sync::Notify::new());
    let mut background = tokio::task::JoinSet::new();
    background.spawn(configure_controller(
        controller.clone(),
        desired,
        budget_error_value.clone(),
        stop.clone(),
    ));
    background.spawn(warm_archives(
        client.clone(),
        origin.clone(),
        identity.token.clone(),
        catalog_changed.clone(),
        stop.clone(),
    ));
    let mut catalog_generation = Value::Null;
    let mut last_report = 0;
    let mut supervisor_warning = false;
    let mut allowance_release_ack: Option<AllowanceReleaseAck> = None;
    loop {
        let started = super::boot_ms();
        let runner = std::env::var("RUNNER_URL").unwrap_or_default();
        let health = local_health(&controller, &runner).await;
        let health_ms = super::boot_ms().saturating_sub(started);
        if !health.is_null() && health["runtimeId"] != super::component_runtime() {
            return Err(Error::conflict(
                "Controller version mismatch; deploy all components at the same version.",
            ));
        }
        let ready = controller_ready(&health);
        let budget_error = budget_error_value.lock().await.clone();
        let mut disk_growth = health["diskGrowth"].clone();
        if let (Some(report), Some(ack)) = (disk_growth.as_object_mut(), &allowance_release_ack) {
            report.insert("allowanceReleaseAck".into(), serde_json::to_value(ack)?);
        }
        let report = HeartbeatRequest {
            image_digest: std::env::var("CAIRN_NODE_IMAGE").ok(),
            runtime_id: super::component_runtime(),
            execution_ready: ready,
            data_root: &health["dataRoot"],
            capabilities: &health["capabilities"],
            pool: &health["pool"],
            usage: &health["usage"],
            pressure: &health["pressure"],
            shared_resources: health["sharedResources"] == true,
            budget: &health["budget"],
            budget_error: &budget_error,
            backend: &health["backend"],
            native_mode: &health["nativeMode"],
            disk_growth: &disk_growth,
        };
        let request = client
            .post(
                origin
                    .join("internal/nodes/heartbeat")
                    .map_err(Error::internal)?,
            )
            .bearer_auth(&identity.token)
            .json(&report)
            .send();
        let result = tokio::select! {
            () = stop.cancelled() => return Ok(()),
            value = request => value,
        };
        match result {
            Ok(response) if response.status() == reqwest::StatusCode::UNAUTHORIZED => {
                return Err(Error::unauthorized(
                    "Node identity revoked. Register the node again.",
                ));
            }
            Ok(response) if response.status().is_success() => {
                supervisor_warning = false;
                let value: Value = response
                    .json()
                    .await
                    .map_err(|_| Error::bad("Invalid master heartbeat."))?;
                let generation = &value["projectCatalogGeneration"];
                if !generation.is_null() && *generation != catalog_generation {
                    catalog_generation = generation.clone();
                    catalog_changed.notify_one();
                }
                let epoch = value["allowanceReleaseEpoch"].as_str();
                if allowance_release_ack.as_ref().map(|ack| ack.epoch.as_str()) != epoch {
                    // A controller report may already be cached. The manager
                    // compares its start with this point on the same boot clock.
                    allowance_release_ack = epoch.and_then(AllowanceReleaseAck::observe);
                }
                let master_ms = super::boot_ms()
                    .saturating_sub(started)
                    .saturating_sub(health_ms);
                let leases_started = super::boot_ms();
                let lease_count = value["leases"].as_array().map_or(0, Vec::len);
                let telemetry_age_ms = health["telemetryAgeMs"].as_u64();
                // Existing grants remain authoritative when telemetry is unavailable.
                // Controller admission still checks version, plan and lease identity.
                forward_leases(&controller, &runner, &value, started).await?;
                configuration.send_replace(Some((runner, health, value)));
                let finished = super::boot_ms();
                if finished.saturating_sub(last_report) >= 30_000
                    || finished.saturating_sub(started) >= 1_000
                {
                    tracing::info!(
                        target: "cairn_performance",
                        operation = "node_heartbeat",
                        elapsed_ms = finished.saturating_sub(started),
                        health_ms,
                        master_ms,
                        lease_ms = finished.saturating_sub(leases_started),
                        lease_count,
                        telemetry_age_ms,
                        ready,
                        "Node heartbeat and lease forwarding completed"
                    );
                    last_report = finished;
                }
            }
            Ok(response) if response.status() == reqwest::StatusCode::UNPROCESSABLE_ENTITY => {
                if !supervisor_warning {
                    tracing::warn!(
                        status = response.status().as_u16(),
                        "Node heartbeat rejected. {}",
                        crate::native::releases::OUTDATED_SUPERVISOR
                    );
                    supervisor_warning = true;
                }
            }
            Ok(response) => {
                supervisor_warning = false;
                tracing::warn!(
                    status = response.status().as_u16(),
                    elapsed_ms = super::boot_ms().saturating_sub(started),
                    "Node heartbeat rejected"
                );
            }
            Err(error) => {
                tracing::warn!(
                    timeout = error.is_timeout(),
                    connect = error.is_connect(),
                    elapsed_ms = super::boot_ms().saturating_sub(started),
                    "Node heartbeat transport failed"
                );
            }
        }
        tokio::select! {
            () = stop.cancelled() => return Ok(()),
            () = tokio::time::sleep(HEARTBEAT_PERIOD) => {}
        }
    }
}

/// Configuration is serialized and observed independently of lease delivery.
/// Requests remain ordered even if application outlasts an HTTP caller's patience.
async fn configure_controller(
    controller: reqwest::Client,
    mut desired: tokio::sync::watch::Receiver<Option<(String, Value, Value)>>,
    error: std::sync::Arc<tokio::sync::Mutex<Value>>,
    stop: CancellationToken,
) {
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            changed = desired.changed() => if changed.is_err() { return; }
        }
        let Some((runner, health, value)) = desired.borrow_and_update().clone() else {
            continue;
        };
        let apply = apply_configuration(&controller, &runner, &health, &value, &error);
        tokio::pin!(apply);
        tokio::select! {
            () = stop.cancelled() => return,
            result = &mut apply => {
                if let Err(error) = result { tracing::warn!(status = error.status, "Controller configuration deferred"); }
                continue;
            },
            () = tokio::time::sleep(Duration::from_secs(10)) => {
                tracing::warn!(target: "cairn_performance", "Controller configuration has taken over ten seconds; lease delivery remains independent");
            }
        }
        tokio::select! {
            () = stop.cancelled() => return,
            result = &mut apply => if let Err(error) = result {
                tracing::warn!(status = error.status, "Controller configuration deferred");
            }
        }
    }
}

async fn apply_configuration(
    controller: &reqwest::Client,
    runner: &str,
    health: &Value,
    value: &Value,
    error: &tokio::sync::Mutex<Value>,
) -> Result<()> {
    let credential = runner_credential().await?;
    if health["backend"] == "native"
        && value["nativeMode"].is_object()
        && !crate::native::mode_matches(&health["nativeMode"], &value["nativeMode"])
    {
        controller
            .post(format!("{}/native-mode", runner.trim_end_matches('/')))
            .bearer_auth(&credential)
            .json(&value["nativeMode"])
            .send()
            .await
            .map_err(|_| Error::unavailable("Controller configuration transport failed."))?
            .error_for_status()
            .map_err(|_| Error::unavailable("Controller configuration was rejected."))?;
    }
    if !controller_ready(health) {
        return Ok(());
    }
    let storage: crate::storage::policy::Configuration =
        serde_json::from_value(value["storagePolicy"].clone())?;
    if health["storagePolicy"] != value["storagePolicy"] {
        controller
            .post(format!("{}/storage-policy", runner.trim_end_matches('/')))
            .bearer_auth(&credential)
            .json(&storage)
            .send()
            .await
            .map_err(|_| Error::unavailable("Controller configuration transport failed."))?
            .error_for_status()
            .map_err(|_| Error::unavailable("Controller configuration was rejected."))?;
    }
    // Only native controllers measure disk growth, and only for native nodes
    // does the manager reply with grants.
    if health["diskGrowth"].is_object() && value["diskGrowth"].is_object() {
        controller
            .post(format!("{}/disk-growth", runner.trim_end_matches('/')))
            .bearer_auth(&credential)
            .json(&value["diskGrowth"])
            .send()
            .await
            .map_err(|_| Error::unavailable("Controller configuration transport failed."))?
            .error_for_status()
            .map_err(|_| Error::unavailable("Controller configuration was rejected."))?;
    }
    let budget = json!({ "slots": value["slots"], "limits": value["limits"] });
    if health["budget"].is_object() && health["budget"] != budget {
        let response = controller
            .post(format!("{}/node-budget", runner.trim_end_matches('/')))
            .bearer_auth(&credential)
            .json(&budget)
            .send()
            .await;
        *error.lock().await = budget_error(response).await;
    } else {
        *error.lock().await = Value::Null;
    }
    Ok(())
}

/// Measuring the pool takes its storage lock: every five minutes is enough beside
/// the space that starts reclaim on demand.
const ARCHIVE_PRESSURE_ROUNDS: u64 = 10;

async fn warm_archives(
    client: reqwest::Client,
    origin: url::Url,
    token: String,
    catalog_changed: std::sync::Arc<tokio::sync::Notify>,
    stop: CancellationToken,
) {
    for round in 0u64.. {
        let warm = async {
            let catalog = client
                .post(
                    origin
                        .join("internal/nodes/project-catalog")
                        .map_err(Error::internal)?,
                )
                .bearer_auth(&token)
                .json(&json!({ crate::project_archives::ADAPTIVE_CACHE: true }))
                .send()
                .await
                .map_err(|_| Error::unavailable("Controller configuration transport failed."))?
                .error_for_status()
                .map_err(|_| Error::unavailable("Controller configuration was rejected."))?
                .json::<Vec<crate::project_archives::Offer>>()
                .await
                .map_err(|_| Error::bad("Invalid project archive catalogue."))?;
            let warming = catalog
                .iter()
                .map(|offer| offer.archive.clone())
                .collect::<Vec<_>>();
            crate::project_archives::prefetch(
                client.clone(),
                origin.clone(),
                token.clone(),
                catalog,
                round.is_multiple_of(ARCHIVE_PRESSURE_ROUNDS),
                stop.clone(),
            )
            .await?;
            if std::env::var("CAIRN_NODE_BACKEND").is_ok_and(|backend| backend == "native") {
                crate::native::bases::request(
                    "warm",
                    &json!({ "archives": warming, "diskMiB": 32768, "individual": true }),
                )
                .await?;
            }
            Ok::<_, Error>(())
        };
        tokio::select! {
            () = stop.cancelled() => return,
            result = warm => if let Err(error) = result { tracing::debug!(status = error.status, "Project archive preload deferred"); }
        }
        tokio::select! {
            () = stop.cancelled() => return,
            () = catalog_changed.notified() => {},
            () = tokio::time::sleep(Duration::from_secs(30)) => {}
        }
    }
}

/// Passes the master's lease grants to the local controller, minus the time already spent.
async fn forward_leases(
    client: &reqwest::Client,
    runner: &str,
    heartbeat: &Value,
    started: u64,
) -> Result<()> {
    let credential = runner_credential().await?;
    let mut requests =
        futures_util::stream::iter(heartbeat["leases"].as_array().cloned().unwrap_or_default())
            .map(|lease| {
                let credential = credential.clone();
                let client = client.clone();
                let runner = runner.to_owned();
                async move {
                    let elapsed = super::boot_ms().saturating_sub(started);
                    let remaining = lease["remainingMs"]
                        .as_u64()
                        .unwrap_or(0)
                        .saturating_sub(elapsed);
                    let attempt = crate::validation::text(&lease, "id");
                    if remaining == 0 || crate::validation::uuid(attempt).is_err() {
                        tracing::warn!(
                            remaining_ms = remaining,
                            "Expired or invalid lease grant was not forwarded"
                        );
                        return;
                    }
                    let result = client
                        .post(format!(
                            "{}/runs/{attempt}/lease",
                            runner.trim_end_matches('/')
                        ))
                        .bearer_auth(credential)
                        .json(&super::LeaseGrant {
                            remaining_ms: remaining,
                            preserve_existing: lease["preserveExisting"] == true,
                        })
                        .timeout(Duration::from_secs(3))
                        .send()
                        .await;
                    match result {
                        Ok(response) if response.status().is_success() => {}
                        Ok(response) => tracing::warn!(
                            attempt,
                            status = response.status().as_u16(),
                            "Controller rejected lease renewal"
                        ),
                        Err(error) => tracing::warn!(
                            attempt,
                            timeout = error.is_timeout(),
                            connect = error.is_connect(),
                            "Controller lease renewal transport failed"
                        ),
                    }
                }
            })
            .buffer_unordered(16);
    while requests.next().await.is_some() {}
    Ok(())
}

#[cfg(test)]
mod capacity_tests {
    use super::*;

    #[test]
    fn a_quarantined_controller_never_advertises_remote_execution_readiness() {
        let mut health = json!({
            "status": "ok",
            "runtimeId": super::super::component_runtime(),
            "dataRoot": super::super::node_data_dir(),
            "pool": { "quarantined": false },
        });
        assert!(controller_ready(&health));
        health["status"] = "quarantined".into();
        assert!(!controller_ready(&health));
        health["status"] = "ok".into();
        health["pool"]["quarantined"] = true.into();
        assert!(!controller_ready(&health));
    }

    #[test]
    fn parent_cpu_capacity_tracks_resize_and_affinity_independently_of_leaf_budget() {
        assert_eq!(cpu_capacity(32, "800000 100000").unwrap(), 8);
        assert_eq!(cpu_capacity(32, "1600000 100000").unwrap(), 16);
        assert_eq!(cpu_capacity(32, "400000 100000").unwrap(), 4);
        assert_eq!(cpu_capacity(2, "800000 100000").unwrap(), 2);
        assert_eq!(cpu_capacity(32, "max 100000").unwrap(), 32);
        assert!(cpu_capacity(32, "800000 0").is_err());
    }
}

#[cfg(test)]
mod origin_tests {}
