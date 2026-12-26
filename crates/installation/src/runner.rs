//! Authenticated execution interface shared by chats, scheduled tasks and recovery.
#[cfg(unix)]
use crate::platform::{
    libc,
    os::{fd::AsRawFd, unix::fs::MetadataExt},
};
#[cfg(unix)]
use crate::runner::exclusive::Reservations;

#[cfg(unix)]
mod broker;
mod client;
#[cfg(unix)]
pub(crate) mod exclusive;
pub(crate) mod logs;
pub(crate) mod prefix;
#[cfg(unix)]
mod routes;
mod validation;

pub(crate) use client::{
    ANTIGRAVITY_STOP_DRAIN, CODEX_CLOSE_WAIT_QUERY, ControllerResult, DISK_WAIT_ENV,
    MANAGED_ANTIGRAVITY_STOP_DRAIN_ENV, MANAGED_CODEX_RECOVERY_DIR_ENV, MANAGED_CODEX_RUN_ENV,
    NATIVE_CLEANUP_RETIREMENT_QUERY, NATIVE_START_OBSERVE_UNTIL_ENV, RETAINED_TURN_RELAY_ENV,
    fence_failure, observe_cleanup_retirement, observe_fence_outcome, read_codex_close,
    wait_for_exit,
};
pub use client::{TerminalReason, client};
pub(crate) use client::{native_cleanup_failure, start_refusal};
pub(crate) use validation::validate as validate_plan;
#[cfg(unix)]
pub(crate) use validation::{normalized, validate};

pub(crate) const NATIVE_CURSOR_QUERY: &str = "waitForCursor=1";

pub(crate) const CODEX_RECEIPT_QUERY: &str = "observe=codex-receipt";

pub(crate) const CODEX_RECEIPT_REQUEST_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(5);

use crate::{
    error::{Error, Result},
    skills::atomic_write,
};
#[cfg(unix)]
use crate::{
    microvm::{host, pool::Pool},
    skills::private_dir,
};
#[cfg(unix)]
use axum::{Router, routing::any};
#[cfg(unix)]
use broker::Broker;
#[cfg(unix)]
use std::path::PathBuf;
use tokio::io::AsyncReadExt;
#[cfg(unix)]
use tokio_util::sync::CancellationToken;

pub const CONTROLLER_INTERRUPTED: i32 = 75;

pub(crate) const VM_DISK_REFUSED: &str = "vm_disk_not_admitted";

pub(crate) fn vm_disk_refusal(error: Error) -> Error {
    if error.status == 507 {
        Error::coded(
            507,
            VM_DISK_REFUSED,
            "Insufficient disk space to start the VM.",
        )
    } else {
        error
    }
}

pub(crate) const VM_DISK_SHORTAGE: &str = " has enough disk space to start the VM.";

pub(crate) fn vm_disk_wait_error() -> Error {
    Error::unavailable(format!(
        "{}{VM_DISK_SHORTAGE} The existing environment is preserved.",
        crate::nodes::placement::NO_CAPACITY
    ))
}

fn vm_capacity_event() -> serde_json::Value {
    serde_json::json!({
        "type": "runner.start_rejected",
        "message": vm_disk_wait_error().message,
        "capacityRejection": true,
        "inputNotDispatched": true,
    })
}

/// Shared by the native environment's initial dispatch and the runner's cursor observation.
pub(crate) const TURN_START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

pub(crate) const START_LEASE_EXPIRED: &str = "execution_start_lease_expired";
/// The controller itself failed while running the attempt (EX_SOFTWARE). The
/// disk is kept; the manager retries a bounded number of times, even on remote
/// nodes, because such a failure may be deterministic.
pub const CONTROLLER_FAILED: i32 = 70;
/// Internal guest result outside the valid provider exit-code range.
pub(crate) const FINALIZATION_FAILED_SENTINEL: i32 = -1;

/// A disk failure still blocks replay when process supervision also failed.
pub(crate) fn flush_failure(code: i32, reason: Option<TerminalReason>) -> serde_json::Value {
    let mut record = serde_json::json!({
        "StatusCode": code,
        "FinalizationFailed": true,
    });
    if let Some(reason @ TerminalReason::UnstoppedProcess(_)) = reason {
        record["TerminalReason"] = serde_json::json!(reason);
    }
    record
}

/// Publish the final controller result after physical cleanup.
#[cfg(unix)]
pub(crate) async fn write_final_result(
    path: &std::path::Path,
    outcome: &[u8],
    failed: bool,
) -> Result<()> {
    if failed
        && let Ok(record) = serde_json::from_slice::<serde_json::Value>(outcome)
        && record
            == flush_failure(
                CONTROLLER_FAILED,
                serde_json::from_value(record["TerminalReason"].clone()).ok(),
            )
        && let Ok(file) = tokio::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .await
        && file.metadata().await.is_ok_and(|metadata| {
            metadata.is_file() && metadata.nlink() == 1 && metadata.len() <= 1024
        })
        && let Ok(existing) = async {
            let mut bytes = Vec::new();
            file.take(1025).read_to_end(&mut bytes).await.map(|_| bytes)
        }
        .await
        && serde_json::from_slice::<serde_json::Value>(&existing).ok() == Some(record)
    {
        return Ok(());
    }
    atomic_write(path, outcome).await
}

#[cfg(unix)]
fn router(broker: Broker) -> Router {
    Router::new()
        .fallback(any(routes::handler))
        .with_state(broker)
}

#[cfg(unix)]
fn env_path(name: &str, default: &str) -> PathBuf {
    PathBuf::from(std::env::var(name).unwrap_or_else(|_| default.into()))
}

/// A controller container restart fences its entire PID namespace. Mark interrupted attempts
/// exited, but retain all guest disks so the manager can launch replacement attempts.
#[cfg(unix)]
async fn fence_interrupted_attempts(state: &std::path::Path) -> Result<()> {
    let mut files = tokio::fs::read_dir(state).await?;
    while let Some(file) = files.next_entry().await? {
        if file.path().extension().is_some_and(|s| s == "active") {
            let exit = file.path().with_extension("exit");
            if !exit.exists() {
                atomic_write(&exit, b"143").await?;
            }
            tokio::fs::remove_file(file.path()).await?;
        }
    }
    Ok(())
}

#[cfg(unix)]
pub async fn serve(stop: CancellationToken) -> Result<()> {
    let concurrency = crate::config::concurrency()?;
    let data = env_path("DATA_DIR", "/data");
    let state = env_path("RUNNER_STATE_DIR", "/runner-state");
    private_dir(&state).await?;
    let controller = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(state.join("controller.lock"))?;
    if unsafe { libc::flock(controller.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(Error::unavailable(
            "Another VM controller owns this storage.",
        ));
    }
    let image = host::assets(&state).await?;
    fence_interrupted_attempts(&state).await?;
    let pool = Pool::new(state.clone(), image, stop.clone(), concurrency).await?;
    pool.initialize(crate::microvm::budget::cgroup().await?)
        .await?;
    let memory_monitor = tokio::spawn(pool.clone().monitor());
    let broker = Broker::new(data, state, pool, stop.clone());
    broker.recover_exclusive().await?;
    let exclusive_monitor = tokio::spawn(broker.clone().monitor_exclusive());
    let draining = broker.clone();
    let address = std::env::var("RUNNER_BIND").unwrap_or_else(|_| "0.0.0.0:4311".into());
    let listener = tokio::net::TcpListener::bind(address).await?;
    axum::serve(listener, router(broker))
        .with_graceful_shutdown(stop.cancelled_owned())
        .await?;
    let attempts = draining
        .active
        .lock()
        .await
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    for id in attempts {
        draining.stop(&id).await?;
    }
    draining.pool.drain().await;
    memory_monitor.await.map_err(Error::internal)?;
    exclusive_monitor.await.map_err(Error::internal)?;
    drop(controller);
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    #[tokio::test]
    async fn interrupted_restart_preserves_committed_finalization_failure() {
        let root = tempfile::tempdir().unwrap();
        let active = root.path().join("attempt.active");
        let exit = root.path().join("attempt.exit");
        tokio::fs::write(&active, b"run").await.unwrap();
        let failure = br#"{"StatusCode":70,"FinalizationFailed":true}"#;
        tokio::fs::write(&exit, failure).await.unwrap();
        super::fence_interrupted_attempts(root.path())
            .await
            .unwrap();
        assert!(!active.exists());
        assert_eq!(tokio::fs::read(exit).await.unwrap(), failure);
    }

    use super::*;
    use crate::microvm::plan::Plan;
    use crate::platform::os::unix::fs::MetadataExt;
    use axum::body::Body;
    use broker::Attempt;
    use futures_util::StreamExt;
    use serde_json::{Value, json};
    use std::{
        io::{Seek, SeekFrom, Write},
        path::Path,
        sync::Arc,
        time::Duration,
    };
    use tokio::sync::watch;
    use tower::ServiceExt;

    const SECRET: &str = "synthetic-runner-secret";

    /// Broker over private `data` and `state` directories under `root`.
    async fn fixture_broker(root: &Path) -> Broker {
        let data = root.join("data");
        let state = root.join("state");
        private_dir(&data).await.unwrap();
        private_dir(&state).await.unwrap();
        std::fs::write(data.join("runner-secret"), SECRET).unwrap();
        let stop = CancellationToken::new();
        let pool = Pool::new(state.clone(), root.into(), stop.clone(), 1)
            .await
            .unwrap();
        Broker::new(data, state, pool, stop)
    }

    /// An attempt that is still starting: it has no guest socket yet.
    fn starting_attempt(run: &str) -> (watch::Sender<bool>, Attempt) {
        let (done, receiver) = watch::channel(false);
        let attempt = Attempt {
            stop: CancellationToken::new(),
            done: receiver,
            physical_teardown: None,
            socket: Arc::default(),
            plan: Plan::new(json!({
                "runId": run
            })),
            imports: Arc::default(),
            control: Arc::default(),
            paging: Arc::default(),
            environment: crate::background_jobs::controller::Control::default(),
        };
        (done, attempt)
    }

    #[tokio::test]
    async fn direct_image_status_preserves_storage_pause_reason_and_clear_null() {
        use crate::microvm::suspension::{self, Reason};
        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        let run = crate::config::id();
        let attempt = crate::config::id();
        let disk = broker.state.join("disks").join(&run);
        private_dir(&disk).await.unwrap();
        atomic_write(
            &disk.join("image.json"),
            &serde_json::to_vec(&json!({
                "format": "local-ext4-v1", "size": 64 * 1024 * 1024, "context": { "owner": run }
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        std::fs::write(disk.join("data.ext4"), b"status fixture").unwrap();
        let (_done, active) = starting_attempt(&run);
        broker.active.lock().await.insert(attempt.clone(), active);
        let app = router(broker.clone());
        for enabled in [true, false] {
            suspension::set_reason(&broker.state, &attempt, &Reason::Storage, enabled)
                .await
                .unwrap();
            let response = app
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri(format!("/disks/{run}/storage-status"))
                        .header("authorization", format!("Bearer {SECRET}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let value: Value = serde_json::from_slice(
                &axum::body::to_bytes(response.into_body(), 65536)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(
                value["imageBytes"],
                crate::storage::reservation::raw_bytes(&disk).unwrap()
            );
            assert_eq!(value["paused"], enabled);
            assert_eq!(
                value.get("waitingFor"),
                Some(&if enabled {
                    json!("disk-space")
                } else {
                    Value::Null
                })
            );
        }
        broker.active.lock().await.remove(&attempt);
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri(format!("/disks/{run}/storage-status"))
                    .header("authorization", format!("Bearer {SECRET}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(value.get("waitingFor"), Some(&Value::Null));
    }

    #[tokio::test]
    async fn vm_stop_cancels_workload_when_stop_marker_cannot_be_written() {
        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        let id = crate::config::id();
        let (_done, attempt) = starting_attempt(&id);
        let stop = attempt.stop.clone();
        broker.active.lock().await.insert(id.clone(), attempt);
        tokio::fs::create_dir(broker.state.join(format!("{id}.stopped")))
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(1), broker.stop(&id))
                .await
                .unwrap()
                .is_err()
        );
        assert!(stop.is_cancelled());
        assert!(broker.active.lock().await.contains_key(&id));
    }

    fn authorized_post(uri: String, body: Body) -> axum::http::Request<Body> {
        axum::http::Request::builder()
            .method("POST")
            .uri(uri)
            .header("authorization", format!("Bearer {SECRET}"))
            .body(body)
            .unwrap()
    }

    #[tokio::test]
    async fn a_codex_recovery_grant_can_extend_an_existing_controller_lease() {
        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        let id = crate::config::id();
        let app = router(broker.clone());
        let renew = async |grant: Value| {
            let response = app
                .clone()
                .oneshot(authorized_post(
                    format!("/runs/{id}/lease"),
                    Body::from(grant.to_string()),
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            broker.leases.lock().await[&id]
        };
        let original = renew(json!({ "remainingMs": 60_000 })).await;
        let capped = renew(json!({ "remainingMs": 1_000, "preserveExisting": true })).await;
        assert_eq!(capped, original);
        let extended = renew(json!({ "remainingMs": 90_000, "preserveExisting": true })).await;
        assert!(extended > original);
        let replaced = renew(json!({ "remainingMs": 1_000 })).await;
        assert!(replaced < original);
    }

    #[tokio::test]
    async fn quarantined_pool_preserves_liveness_without_advertising_execution_readiness() {
        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        broker.pool.quarantine();
        let request = axum::http::Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap();
        let response = router(broker).oneshot(request).await.unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 16_384)
            .await
            .unwrap();
        let health: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(health["status"], "quarantined");
        assert_eq!(health["pool"]["quarantined"], true);
    }

    #[tokio::test]
    async fn pending_codex_close_observations_release_their_response_slots() {
        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        let id = crate::config::id();
        let (_done, attempt) = starting_attempt(&id);
        broker.active.lock().await.insert(id.clone(), attempt);
        std::fs::write(broker.state_file(&id, "exit"), "0").unwrap();
        let app = router(broker.clone());
        let observe = || {
            app.clone().oneshot(authorized_post(
                format!("/runs/{id}/wait?{CODEX_CLOSE_WAIT_QUERY}"),
                Body::empty(),
            ))
        };

        // A full complement of observations must leave no unfinished bodies
        // occupying the transport while the node still needs to deliver Close.
        let pending = tokio::time::timeout(Duration::from_secs(2), async {
            futures_util::future::join_all((0..64).map(|_| async {
                let response = observe().await.unwrap();
                assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);
                assert!(
                    axum::body::to_bytes(response.into_body(), 1024)
                        .await
                        .unwrap()
                        .is_empty()
                );
            }))
            .await
        });
        pending.await.unwrap();

        broker.active.lock().await.remove(&id);
        let response = observe().await.unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({ "StatusCode": 0 })
        );
    }

    #[tokio::test]
    async fn pending_codex_receipts_release_response_slots_and_preserve_the_exact_turn() {
        use axum::http::{Request, StatusCode};
        use std::time::Duration;

        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        let attempt_id = crate::config::id();
        let turn = crate::config::id();
        let generation = crate::config::id();
        let (_done, attempt) = starting_attempt(&attempt_id);
        let environment = attempt.environment.clone();
        environment
            .attach_guest(root.path().join("unused.sock"), generation.clone())
            .await
            .unwrap();
        environment.begin(&turn, 4).await.unwrap();
        broker
            .active
            .lock()
            .await
            .insert(attempt_id.clone(), attempt);
        let app = router(broker);
        let query = format!("?{CODEX_RECEIPT_QUERY}");
        let request = |id: &str, query: &str, secret: &str| {
            Request::builder()
                .uri(format!("/runs/{attempt_id}/turn/{id}{query}"))
                .header("authorization", format!("Bearer {secret}"))
                .body(Body::empty())
                .unwrap()
        };

        let unauthorized = app
            .clone()
            .oneshot(request(&turn, &query, "invalid"))
            .await
            .unwrap();
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

        tokio::time::timeout(Duration::from_secs(2), async {
            futures_util::future::join_all((0..64).map(|_| async {
                let pending = app
                    .clone()
                    .oneshot(request(&turn, &query, SECRET))
                    .await
                    .unwrap();
                assert_eq!(pending.status(), StatusCode::ACCEPTED);
                assert!(
                    axum::body::to_bytes(pending.into_body(), 1024)
                        .await
                        .unwrap()
                        .is_empty()
                );
            }))
            .await;
        })
        .await
        .unwrap();

        let wait = app.clone().oneshot(request(&turn, "", SECRET));
        tokio::pin!(wait);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut wait)
                .await
                .is_err()
        );
        environment
            .finished(&attempt_id, &turn, 1, 9)
            .await
            .unwrap();
        let unrelated = app
            .clone()
            .oneshot(request(&crate::config::id(), &query, SECRET))
            .await
            .unwrap();
        assert_eq!(unrelated.status(), StatusCode::ACCEPTED);

        let observed = app.oneshot(request(&turn, &query, SECRET)).await.unwrap();
        for response in [observed, wait.await.unwrap()] {
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({
                    "attemptId": attempt_id, "turnId": turn, "generation": generation,
                    "code": 1, "logStart": 4, "logEnd": 9,
                })
            );
        }
    }

    #[tokio::test]
    async fn wait_does_not_report_completion_until_the_attempt_is_released() {
        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        let id = crate::config::id();
        let (_done, attempt) = starting_attempt(&crate::config::id());
        broker.active.lock().await.insert(id.clone(), attempt);

        // Execution writes its exit marker before asynchronous attempt cleanup.
        // A caller may resume this workspace as soon as /wait returns its status.
        std::fs::write(broker.state.join(format!("{id}.exit")), "0").unwrap();
        let app = router(broker.clone());
        let response = app
            .oneshot(authorized_post(format!("/runs/{id}/wait"), Body::empty()))
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let mut body = response.into_body().into_data_stream();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), body.next())
                .await
                .is_err(),
            "completion must not escape while the previous attempt still owns the workspace"
        );

        broker.active.lock().await.remove(&id);
        let bytes = tokio::time::timeout(Duration::from_secs(2), async {
            let mut bytes = Vec::new();
            while let Some(chunk) = body.next().await {
                bytes.extend_from_slice(&chunk.unwrap());
            }
            bytes
        })
        .await
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({ "StatusCode": 0 })
        );
    }

    #[tokio::test]
    async fn vm_failed_flush_survives_read_only_final_write_after_cleanup() {
        use crate::platform::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        let id = crate::config::id();
        let (_done, attempt) = starting_attempt(&crate::config::id());
        broker.active.lock().await.insert(id.clone(), attempt);
        let exit = broker.state.join(format!("{id}.exit"));
        let record = br#"{"StatusCode":70,"FinalizationFailed":true}"#;
        atomic_write(&exit, record).await.unwrap();
        let response = router(broker.clone())
            .oneshot(authorized_post(format!("/runs/{id}/wait"), Body::empty()))
            .await
            .unwrap();
        let mut body = response.into_body().into_data_stream();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), body.next())
                .await
                .is_err()
        );
        let other_path = broker.state.join(format!("{}.exit", crate::config::id()));
        crate::platform::os::unix::fs::symlink(&exit, &other_path).unwrap();
        std::fs::set_permissions(&broker.state, std::fs::Permissions::from_mode(0o500)).unwrap();
        let written = write_final_result(&exit, record, true).await;
        let other = write_final_result(&other_path, record, true).await;
        std::fs::write(&exit, b"{broken").unwrap();
        let corrupt = write_final_result(&exit, record, true).await;
        std::fs::write(&exit, record).unwrap();
        std::fs::set_permissions(&broker.state, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            written.is_ok(),
            "a committed failure must not require another write: {written:?}"
        );
        assert!(other.is_err() && corrupt.is_err());
        let hardlink = broker.state.join(format!("{}.exit", crate::config::id()));
        std::fs::hard_link(&exit, &hardlink).unwrap();
        std::fs::set_permissions(&broker.state, std::fs::Permissions::from_mode(0o500)).unwrap();
        let other = write_final_result(&hardlink, record, true).await;
        std::fs::set_permissions(&broker.state, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_file(hardlink).unwrap();
        assert!(other.is_err());
        broker.active.lock().await.remove(&id);
        let bytes = tokio::time::timeout(Duration::from_secs(2), async {
            let mut bytes = Vec::new();
            while let Some(chunk) = body.next().await {
                bytes.extend_from_slice(&chunk.unwrap());
            }
            bytes
        })
        .await
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({ "StatusCode": 70, "FinalizationFailed": true })
        );
        let mut request = authorized_post(format!("/runs/{id}"), Body::empty());
        *request.method_mut() = axum::http::Method::DELETE;
        let response = router(broker).oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200);
        let receipt = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&receipt).unwrap(),
            json!({ "StatusCode": 70, "FinalizationFailed": true })
        );
    }

    async fn request(
        app: &Router,
        run: &str,
        action: &str,
        transfer: &str,
        credential: &str,
    ) -> u16 {
        let request = axum::http::Request::builder()
            .method("POST")
            .uri(format!("/disks/{run}/{action}"))
            .header("authorization", format!("Bearer {credential}"))
            .body(Body::from(
                json!({ "transfer": transfer, "permanentlyDeleted": action == "delete" })
                    .to_string(),
            ))
            .unwrap();
        app.clone()
            .oneshot(request)
            .await
            .unwrap()
            .status()
            .as_u16()
    }

    #[tokio::test]
    async fn disconnected_retirement_keeps_ownership_until_its_receipt_is_durable() {
        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        let run = crate::config::id();
        let retirement = crate::config::id();
        let state = broker.state.clone();
        let directory = state.join("disks").join(&run);
        private_dir(&directory).await.unwrap();
        std::fs::write(directory.join("data.ext4"), b"old disk").unwrap();
        let active = broker.active.lock().await;
        let app = router(broker.clone());
        let caller = tokio::spawn(
            app.oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri(format!("/disks/{run}/delete"))
                    .header("authorization", format!("Bearer {SECRET}"))
                    .body(Body::from(
                        json!({ "retirementId": retirement }).to_string(),
                    ))
                    .unwrap(),
            ),
        );
        let receipts = state.join("disk-retirements").join(&run);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !receipts.join("lock").exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        caller.abort();
        let _ = caller.await;
        assert!(directory.join("data.ext4").exists());
        drop(active);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !receipts.join(&retirement).exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(!directory.join("data.ext4").exists());
        assert_eq!(
            std::fs::read_to_string(receipts.join(&retirement)).unwrap(),
            retirement
        );
    }

    #[tokio::test]
    async fn vm_retirement_erases_only_its_own_attempt_plans_on_a_shared_volume() {
        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        let run = crate::config::id();
        let (old, remote) = (crate::config::id(), crate::config::id());
        let plans = broker.data.join("runner-plans");
        private_dir(&plans).await.unwrap();
        for attempt in [&old, &remote] {
            std::fs::write(
                plans.join(format!("{attempt}.json")),
                json!({ "runId":run }).to_string(),
            )
            .unwrap();
        }
        std::fs::write(broker.state_file(&old, "run"), &run).unwrap();
        let disk = broker.state.join("disks").join(&run);
        private_dir(&disk).await.unwrap();
        std::fs::write(disk.join("data.ext4"), b"old disk").unwrap();
        let app = router(broker);
        let endpoint = format!("/disks/{run}/delete");
        let unidentified = app
            .clone()
            .oneshot(authorized_post(endpoint.clone(), Body::from("{}")))
            .await
            .unwrap();
        assert_eq!(unidentified.status(), 409);
        assert!(disk.join("data.ext4").exists());
        let retired = app
            .oneshot(authorized_post(
                endpoint,
                Body::from(json!({ "retirementId":crate::config::id() }).to_string()),
            ))
            .await
            .unwrap();
        assert_eq!(retired.status(), 200);
        assert!(!disk.join("data.ext4").exists());
        assert!(!plans.join(format!("{old}.json")).exists());
        assert!(plans.join(format!("{remote}.json")).exists());
    }

    #[tokio::test]
    async fn vm_retirement_retries_log_cleanup_after_restart_before_acknowledging() {
        for owner in ["plan", "run", "vm"] {
            let root = tempfile::tempdir().unwrap();
            let broker = fixture_broker(root.path()).await;
            let run = crate::config::id();
            let attempt = crate::config::id();
            let vm = crate::config::id();
            let retirement = crate::config::id();
            let state = broker.state.clone();
            let identity = match owner {
                "plan" => {
                    let plans = broker.data.join("runner-plans");
                    private_dir(&plans).await.unwrap();
                    std::fs::write(broker.state_file(&attempt, "stopped"), b"").unwrap();
                    let path = plans.join(format!("{attempt}.json"));
                    std::fs::write(&path, json!({ "runId":run }).to_string()).unwrap();
                    path
                }
                "run" => {
                    let path = broker.state_file(&attempt, "run");
                    std::fs::write(&path, &run).unwrap();
                    path
                }
                _ => {
                    let path = broker.state_file(&attempt, "vm.json");
                    std::fs::write(&path, json!({ "runId":run, "vmId":vm }).to_string()).unwrap();
                    for suffix in ["boot.log", "vmm.log"] {
                        std::fs::write(broker.state_file(&vm, suffix), b"old VM output").unwrap();
                    }
                    path
                }
            };
            let log = broker.state_file(&attempt, "log");
            private_dir(&log).await.unwrap();
            let endpoint = format!("/disks/{run}/delete");
            let body = json!({ "retirementId":retirement }).to_string();
            let app = router(broker);
            let failed = app
                .oneshot(authorized_post(endpoint.clone(), Body::from(body.clone())))
                .await
                .unwrap();
            assert!(!failed.status().is_success());
            let receipt = state.join("disk-retirements").join(&run).join(&retirement);
            assert!(!receipt.exists());
            assert!(
                identity.exists(),
                "{owner}: cleanup lost the run's attempt identity"
            );

            std::fs::remove_dir(&log).unwrap();
            std::fs::write(&log, b"old private output").unwrap();
            let restarted = router(fixture_broker(root.path()).await);
            let retired = restarted
                .oneshot(authorized_post(endpoint, Body::from(body)))
                .await
                .unwrap();
            assert_eq!(retired.status(), 200);
            assert!(receipt.exists());
            assert!(!identity.exists());
            assert!(!log.exists());
            for suffix in ["boot.log", "vmm.log"] {
                assert!(!state.join(format!("{vm}.{suffix}")).exists());
            }
        }
    }

    #[tokio::test]
    async fn manager_and_bundled_controller_keep_retry_ownership_across_plan_cleanup() {
        use crate::node_fixture::StoreNodeFixture;
        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        let (run, attempt, retirement) = (
            crate::config::id(),
            crate::config::id(),
            crate::config::id(),
        );
        let state = broker.state.clone();
        let plans = broker.data.join("runner-plans");
        private_dir(&plans).await.unwrap();
        let plan = plans.join(format!("{attempt}.json"));
        std::fs::write(&plan, json!({ "runId":run }).to_string()).unwrap();
        std::fs::write(broker.state_file(&attempt, "stopped"), b"").unwrap();
        let log = broker.state_file(&attempt, "log");
        private_dir(&log).await.unwrap();
        let (url, server) = crate::common::serve_locally(router(broker)).await;
        let mut config = crate::common::config(root.path());
        config.runner_url = url;
        let manager = crate::service::Service::new(config.clone()).await.unwrap();
        manager
            .store
            .put_node_fixture(json!({ "id":crate::nodes::LOCAL_NODE_ID, "local":true }))
            .await
            .unwrap();
        let pending = json!({
            "id":retirement, "runId":run, "cause":"node-change", "expiredAt":crate::config::now(),
            "nodes":[crate::nodes::LOCAL_NODE_ID], "attempt":attempt, "attemptNode":crate::nodes::LOCAL_NODE_ID,
            "attempts":[], "managerPlans":[attempt], "process":null, "isolated":true,
            "accountId":null, "workspaces":[], "projects":[], "fenced":true, "local":true,
            "cleaned":false, "error":null, "retryAfter":null
        });
        manager
            .store
            .write(move |db| db.put("environment-retirements", &pending))
            .await
            .unwrap();
        manager.retire_environments().await.unwrap();
        let pending = manager
            .store
            .get("environment-retirements", &retirement)
            .await
            .unwrap()
            .unwrap();
        assert!(pending["error"].is_string());
        assert!(
            plan.exists(),
            "manager must not remove a controller's retry identity before disk acknowledgement"
        );
        assert_eq!(
            std::fs::read_to_string(state.join(format!("{attempt}.run"))).unwrap(),
            run
        );
        let receipt = state.join("disk-retirements").join(&run).join(&retirement);
        assert!(!receipt.exists());
        // Ordinary worker release can independently remove the shared plan.
        std::fs::remove_file(&plan).unwrap();
        std::fs::remove_dir(&log).unwrap();
        std::fs::write(&log, b"old private output").unwrap();
        let owned = retirement.clone();
        manager
            .store
            .write(move |db| {
                let mut pending = db.get("environment-retirements", &owned)?.unwrap();
                pending["retryAfter"] = Value::Null;
                db.put("environment-retirements", &pending)
            })
            .await
            .unwrap();
        drop(manager);
        server.abort();
        let _ = server.await;
        let (url, restarted_server) =
            crate::common::serve_locally(router(fixture_broker(root.path()).await)).await;
        config.runner_url = url;
        let restarted = crate::service::Service::new(config).await.unwrap();
        restarted.retire_environments().await.unwrap();
        assert!(receipt.exists());
        assert!(!log.exists());
        assert!(
            restarted
                .store
                .get("environment-retirements", &retirement)
                .await
                .unwrap()
                .is_none()
        );
        restarted_server.abort();
    }

    #[tokio::test]
    async fn late_retirement_retry_preserves_the_next_vm_environment() {
        async fn retire(app: &Router, run: &str, id: &str) -> axum::response::Response {
            app.clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri(format!("/disks/{run}/delete"))
                        .header("authorization", format!("Bearer {SECRET}"))
                        .body(Body::from(json!({ "retirementId": id }).to_string()))
                        .unwrap(),
                )
                .await
                .unwrap()
        }
        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        let state = broker.state.clone();
        let run = crate::config::id();
        let retirement = crate::config::id();
        let directory = state.join("disks").join(&run);
        private_dir(&directory).await.unwrap();
        std::fs::write(directory.join("data.ext4"), b"old disk").unwrap();
        let app = router(broker);
        let response = retire(&app, &run, &retirement).await;
        assert_eq!(response.status(), 200);
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["retirementId"],
            retirement
        );
        assert!(!directory.join("data.ext4").exists());
        std::fs::write(directory.join("data.ext4"), b"new disk").unwrap();
        let active = crate::storage::environment::lock(&state, &run, "active")
            .await
            .unwrap();
        // Simulate a restarted controller: its receipt is entirely node-local.
        let restarted = router(fixture_broker(root.path()).await);
        assert_eq!(retire(&restarted, &run, &retirement).await.status(), 200);
        assert_eq!(
            std::fs::read(directory.join("data.ext4")).unwrap(),
            b"new disk"
        );
        drop(active);
        assert_eq!(
            retire(&restarted, &run, &crate::config::id())
                .await
                .status(),
            200
        );
        assert!(!directory.join("data.ext4").exists());
        std::fs::write(directory.join("data.ext4"), b"third environment").unwrap();
        assert_eq!(retire(&restarted, &run, &retirement).await.status(), 200);
        assert_eq!(
            std::fs::read(directory.join("data.ext4")).unwrap(),
            b"third environment"
        );
    }

    #[tokio::test]
    async fn deleting_an_attributed_disk_preserves_ownership_and_other_environments() {
        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        let state = broker.state.clone();
        let run = crate::config::id();
        let environment = crate::config::id();
        let directory = state.join("environments").join(&environment);
        private_dir(&directory).await.unwrap();
        std::fs::write(directory.join("private-work"), b"user data").unwrap();
        let physical = crate::file_lock::exclusive(&directory.join("lock"), "busy").unwrap();
        let owner = crate::storage::environment::assign(&state, &environment, &run)
            .await
            .unwrap();
        let logical = state.join("disks").join(&run);
        let inode = std::fs::metadata(directory.join("lock")).unwrap().ino();
        let ownership_inode = std::fs::metadata(logical.join("ownership.lock"))
            .unwrap()
            .ino();
        let other = state.join("environments").join(crate::config::id());
        private_dir(&other).await.unwrap();
        std::fs::write(other.join("private-work"), b"keep").unwrap();
        let app = router(broker);
        let transfer = crate::config::id();
        assert_eq!(request(&app, &run, "delete", &transfer, SECRET).await, 409);
        drop((owner, physical));
        assert_eq!(request(&app, &run, "delete", &transfer, SECRET).await, 200);
        assert!(!directory.join("private-work").exists());
        assert_eq!(
            crate::storage::environment::directory(&state, &run).unwrap(),
            directory
        );
        assert_eq!(
            std::fs::metadata(directory.join("lock")).unwrap().ino(),
            inode
        );
        assert_eq!(
            std::fs::metadata(logical.join("ownership.lock"))
                .unwrap()
                .ino(),
            ownership_inode
        );
        assert_eq!(std::fs::read(other.join("private-work")).unwrap(), b"keep");
        assert!(
            crate::storage::environment::assign(&state, &environment, &crate::config::id())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn stale_vm_disk_cleanup_preserves_native_workspace_scope() {
        let root = tempfile::tempdir().unwrap();
        let broker = fixture_broker(root.path()).await;
        let run = crate::config::id();
        let vm_attempt = crate::config::id();
        let native_attempt = crate::config::id();
        let plans = broker.data.join("runner-plans");
        private_dir(&plans).await.unwrap();

        for (attempt, backend) in [(&vm_attempt, "firecracker"), (&native_attempt, "native")] {
            let plan = json!({
                "id": attempt,
                "runId": run,
                "backend": backend,
                "nodeLeaseRequired": true,
            });
            std::fs::write(
                plans.join(format!("{attempt}.json")),
                serde_json::to_vec(&plan).unwrap(),
            )
            .unwrap();
        }
        let native_path = plans.join(format!("{native_attempt}.json"));
        let native_bytes = std::fs::read(&native_path).unwrap();
        std::fs::write(broker.state_file(&vm_attempt, "run"), &run).unwrap();
        let vm_stopped = broker.state_file(&vm_attempt, "stopped");
        let native_stopped = broker.state_file(&native_attempt, "stopped");
        let app = router(broker);

        assert_eq!(
            request(&app, &run, "delete", &crate::config::id(), SECRET).await,
            200
        );
        assert!(!plans.join(format!("{vm_attempt}.json")).exists());
        assert!(vm_stopped.exists(), "Deleted VM attempts must stay fenced");
        assert!(
            native_path.exists(),
            "Retiring an old VM disk must retain the native plan used by workspace MCP authorization"
        );
        assert_eq!(std::fs::read(native_path).unwrap(), native_bytes);
        assert!(!native_stopped.exists());
    }

    #[tokio::test]
    async fn workspace_disk_deletion_uses_authenticated_http_and_preserves_the_lock() {
        let root = tempfile::TempDir::new().unwrap();
        let data = root.path().join("data");
        let state = root.path().join("state");
        private_dir(&data).await.unwrap();
        private_dir(&state).await.unwrap();
        std::fs::write(data.join("runner-secret"), SECRET).unwrap();
        let stop = CancellationToken::new();
        let pool = Pool::new(
            state.clone(),
            root.path().join("unused-image"),
            stop.clone(),
            1,
        )
        .await
        .unwrap();
        let app = router(Broker::new(data.clone(), state.clone(), pool, stop));
        let run = crate::config::id();
        let failed_attempt = crate::config::id();
        std::fs::write(state.join(format!("{failed_attempt}.run")), &run).unwrap();
        std::fs::write(
            state.join(format!("{failed_attempt}.log")),
            "private agent output",
        )
        .unwrap();
        let transfer = crate::config::id();
        let directory = state.join("disks").join(&run);
        private_dir(&directory).await.unwrap();
        let mut file = std::fs::File::create(directory.join("data.ext4")).unwrap();
        file.seek(SeekFrom::Start(8 * 1024 * 1024)).unwrap();
        file.write_all(b"native session and unpublished work")
            .unwrap();
        file.sync_all().unwrap();
        assert_eq!(request(&app, &run, "delete", &transfer, "wrong").await, 401);
        assert!(directory.join("data.ext4").exists());
        assert_eq!(request(&app, &run, "export", &transfer, SECRET).await, 405);
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("lock"))
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        assert_eq!(request(&app, &run, "delete", &transfer, SECRET).await, 409);
        let inode = lock.metadata().unwrap().ino();
        assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
        drop(lock);
        assert_eq!(request(&app, &run, "delete", &transfer, SECRET).await, 200);
        assert!(!directory.join("data.ext4").exists());
        assert!(!state.join(format!("{failed_attempt}.log")).exists());
        assert!(state.join(format!("{failed_attempt}.stopped")).exists());
        assert_eq!(
            std::fs::metadata(directory.join("lock")).unwrap().ino(),
            inode
        );
        assert_eq!(request(&app, &run, "import", &transfer, SECRET).await, 405);
        assert!(!directory.join("data.ext4").exists());
    }
}
