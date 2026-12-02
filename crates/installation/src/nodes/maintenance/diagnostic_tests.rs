use super::*;
use crate::{
    attempt_fixture::{DbAttemptFixture, StoreAttemptFixture},
    config::{Config, id},
    node_fixture::StoreNodeFixture,
    run_fixture::DbRunFixture,
};
use axum::{Router, http::StatusCode, response::IntoResponse};
use std::{
    io::{self, Write},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use tracing_subscriber::{Layer, layer::SubscriberExt};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
struct PanickingWriter {
    capture: Capture,
    failures: Arc<AtomicUsize>,
}

impl Write for PanickingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if std::thread::current().name() == Some("cairn-diagnostics") {
            self.failures.fetch_add(1, Ordering::SeqCst);
            panic!("synthetic diagnostic writer failure");
        }
        self.capture.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.capture.flush()
    }
}

#[derive(Default)]
struct BlockedSink {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}

impl BlockedSink {
    fn wait(&self) {
        let mut state = self.state.lock().unwrap();
        state.0 = true;
        self.changed.notify_all();
        while !state.1 {
            state = self.changed.wait(state).unwrap();
        }
    }

    fn entered(&self) -> bool {
        self.state.lock().unwrap().0
    }

    fn release(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}

struct ReleaseSink(Arc<BlockedSink>);

impl Drop for ReleaseSink {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[derive(Clone)]
struct BlockedWriter {
    capture: Capture,
    sink: Arc<BlockedSink>,
}

impl Write for BlockedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if std::thread::current().name() == Some("cairn-diagnostics") {
            self.sink.wait();
        }
        self.capture.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.capture.flush()
    }
}

#[tokio::test]
async fn maintenance_reports_local_close_and_preserves_ownership() {
    for child in [
        "nodes::maintenance::diagnostic_tests::native_capture_retry_report_child",
        "nodes::maintenance::diagnostic_tests::event_only_filter_report_child",
        "nodes::maintenance::diagnostic_tests::layered_capture_retry_report_child",
        "nodes::maintenance::diagnostic_tests::panicking_filter_report_child",
        "nodes::maintenance::diagnostic_tests::panicking_writer_report_child",
        "nodes::maintenance::diagnostic_tests::blocked_writer_report_child",
    ] {
        // Abort regressions must not create a core dump or change the parent's limits.
        let output = tokio::process::Command::new("sh")
            .args([
                "-c",
                "ulimit -c 0 && exec \"$@\"",
                "maintenance-diagnostics-test",
            ])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", child, "--ignored", "--nocapture"])
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "isolated tracing dispatcher for actual maintenance path"]
async fn native_capture_retry_report_child() {
    let capture = Capture::default();
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .json()
            .with_ansi(false)
            .with_env_filter("info")
            .with_writer({
                let capture = capture.clone();
                move || capture.clone()
            })
            .finish(),
    )
    .unwrap();
    actual_drain_reports(capture, false, None).await;
}

struct Identity;

impl<S: tracing::Subscriber> Layer<S> for Identity {}

#[tokio::test(flavor = "current_thread")]
#[ignore = "isolated layered JSON tracing dispatcher for actual maintenance path"]
async fn layered_capture_retry_report_child() {
    let capture = Capture::default();
    let formatting = tracing_subscriber::fmt::layer()
        .json()
        .with_ansi(false)
        .with_writer({
            let capture = capture.clone();
            move || capture.clone()
        })
        .with_filter(tracing_subscriber::filter::filter_fn(|metadata| {
            metadata.is_event() || metadata.name() == "private_fixture_parent"
        }));
    tracing::subscriber::set_global_default(
        tracing_subscriber::registry()
            .with(Identity)
            .with(formatting),
    )
    .unwrap();
    assert!(
        !tracing::info_span!(target: "cairn_performance", parent: None, "maintenance_summary")
            .is_disabled()
    );
    actual_drain_reports(capture, false, None).await;
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "isolated panicking diagnostic filter for actual maintenance path"]
async fn panicking_filter_report_child() {
    let capture = Capture::default();
    let failures = Arc::new(AtomicUsize::new(0));
    let observed = failures.clone();
    let formatting = tracing_subscriber::fmt::layer()
        .json()
        .with_ansi(false)
        .with_writer({
            let capture = capture.clone();
            move || capture.clone()
        })
        .with_filter(tracing_subscriber::filter::dynamic_filter_fn(
            move |metadata, _| {
                if metadata.target() == "cairn_performance"
                    && metadata.name().starts_with("enabled ")
                    && metadata.file().is_some_and(|file| {
                        file.ends_with("performance/isolated.rs")
                            || file.ends_with("src/performance.rs")
                    })
                {
                    observed.fetch_add(1, Ordering::SeqCst);
                    panic!("synthetic diagnostic filter failure");
                }
                true
            },
        ));
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(formatting))
        .unwrap();
    actual_drain_reports(capture, true, None).await;
    assert!(failures.load(Ordering::SeqCst) > 0);
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "isolated writer panic with span-close logging for actual maintenance path"]
async fn panicking_writer_report_child() {
    let capture = Capture::default();
    let failures = Arc::new(AtomicUsize::new(0));
    let writer = PanickingWriter {
        capture: capture.clone(),
        failures: failures.clone(),
    };
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .json()
            .with_ansi(false)
            .with_env_filter("info")
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::CLOSE)
            .with_writer(move || writer.clone())
            .finish(),
    )
    .unwrap();
    actual_drain_reports(capture, true, None).await;
    assert_eq!(failures.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "isolated blocked diagnostic writer for actual maintenance path"]
async fn blocked_writer_report_child() {
    let capture = Capture::default();
    let sink = Arc::new(BlockedSink::default());
    let _release = ReleaseSink(sink.clone());
    let writer = BlockedWriter {
        capture: capture.clone(),
        sink: sink.clone(),
    };
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .json()
            .with_ansi(false)
            .with_env_filter("info")
            .with_writer(move || writer.clone())
            .finish(),
    )
    .unwrap();
    actual_drain_reports(capture, false, Some(sink)).await;
}

#[tokio::test]
async fn maintenance_preserves_the_native_start_disposition_before_releasing_placement() {
    for (receipt, exact, released, materialized) in [
        ("NativeStartFenced", true, true, false),
        ("NativeStartFencePending", true, false, true),
        ("NativeStartFenced", false, false, true),
        ("NativeStartMaterialized", true, true, true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let app = Router::new().fallback(move |request: Request| async move {
            assert_eq!(request.method(), "DELETE");
            let attempt = request.uri().path().rsplit('/').next().unwrap();
            let receipt_attempt = if exact { attempt.to_owned() } else { id() };
            axum::Json(json!({ (receipt): { "attemptId": receipt_attempt } }))
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = crate::common::config(root.path());
        config.public_url = format!("http://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let service = Service::new(config).await.unwrap();
        let (run, attempt, node) = add_attempt(&service, "native", false, false).await;
        let owner = id();
        let volume_id = format!("{run}:{node}");
        service
            .store
            .transaction({
                let (run, attempt, node, owner, volume_id) = (
                    run.clone(),
                    attempt.clone(),
                    node.clone(),
                    owner.clone(),
                    volume_id.clone(),
                );
                move |db| {
                    db.save_checkpoint_boundary(&run, &json!({
                    "nodeId": node, "runnerId": attempt, "startRejected": false,
                    "retainedNativeStartAttempt": attempt, "requiredNativeWorkspaceAttempt": owner,
                }))?;
                    db.put_attempt_fixture(&json!({
                        "id": attempt, "runId": run, "nodeId": node, "additionalDiskMiB": 64,
                        "resources": { "cpu": 1, "memoryMiB": 512, "diskMiB": 128 },
                    }))?;
                    db.put(
                        "node-volumes",
                        &json!({
                            "id": volume_id, "runId": run, "nodeId": node, "storageMode": "native",
                            "diskMiB": 128, "activeDiskMiB": 64, "materialized": true,
                            "materializedBy": owner,
                        }),
                    )?;
                    Ok(())
                }
            })
            .await
            .unwrap();
        crate::nodes::placement::materialize(&service, &attempt)
            .await
            .unwrap();

        let result = super::drain(&service, &node, &mut Drain::new()).await;
        peer.abort();
        assert_eq!(
            result.is_ok(),
            released,
            "unexpected drain result for {receipt}"
        );
        service
            .store
            .read(move |db| {
                let record = db.attempt(&attempt)?.unwrap();
                assert_eq!(record.released, released);
                assert_eq!(record.disk_materialized, materialized);
                let volume = db.get("node-volumes", &volume_id)?.unwrap();
                assert_eq!(volume["materializedBy"], owner);
                assert_eq!(volume["activeDiskMiB"], if materialized { 128 } else { 64 });
                Ok(())
            })
            .await
            .unwrap();
    }
}

async fn actual_drain_reports(
    capture: Capture,
    suppress_summary: bool,
    blocked_sink: Option<Arc<BlockedSink>>,
) {
    let private_span = tracing::info_span!(
        "private_fixture_parent",
        private = "private-context-must-not-escape"
    );
    let _entered = private_span.enter();
    let root = tempfile::tempdir().unwrap();
    let captures = Arc::new(AtomicUsize::new(0));
    let observed = captures.clone();
    let mode = Arc::new(AtomicUsize::new(0));
    let pause_entered = Arc::new(tokio::sync::Notify::new());
    let peer_mode = mode.clone();
    let peer_pause_entered = pause_entered.clone();
    let app = Router::new().fallback(move |request: Request| {
        let observed = observed.clone();
        let mode = peer_mode.clone();
        let entered = peer_pause_entered.clone();
        async move {
            if request.method() == "DELETE" {
                match mode.load(Ordering::SeqCst) {
                    1 => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    2 => {
                        entered.notify_one();
                        return std::future::pending().await;
                    }
                    _ => {}
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
                return StatusCode::NO_CONTENT.into_response();
            }
            if request.uri().path().ends_with("/health") {
                return axum::Json(json!({
                    "status": "ok",
                    "nodeProtocol": 2,
                }))
                .into_response();
            }
            if request.uri().path().ends_with("/snapshot-completed") {
                return if observed.fetch_add(1, Ordering::SeqCst) < 2 {
                    StatusCode::CONFLICT.into_response()
                } else {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                };
            }
            StatusCode::NOT_FOUND.into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let peer = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let service = Service::new(Config {
        data_dir: root.path().join("data"),
        home: root.path().join("home"),
        workspace_roots: vec![root.path().into()],
        public_url: url.clone(),
        host: "127.0.0.1".into(),
        port: 0,
        codex_bin: "false".into(),
        claude_bin: "false".into(),
        opencode_bin: "false".into(),
        opencode_go_usage_url: crate::accounts::opencode::USAGE_URL.into(),
        antigravity_bin: "agy".into(),
        concurrency: 1,
        logger: false,
        worker_enabled: false,
        runner_url: url.clone(),
    })
    .await
    .unwrap();
    let (run, attempt, node) = add_attempt(&service, "native", true, false).await;
    let reply = request(&service, &node, &json!({ "action": "drain" }))
        .await
        .unwrap();
    assert_eq!(reply["maintenance"], "draining");
    if let Some(sink) = blocked_sink {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !sink.entered() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let ready_while_blocked = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let current = service.node_boundary(&node).await.unwrap();
                if current["maintenance"] == "ready-to-update"
                    && !service.node_maintenance_tasks.lock().await.contains(&node)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        let (observed, delivered) = std::sync::mpsc::channel();
        let admitted: Vec<bool> = (0..16)
            .map(|_| {
                let observed = observed.clone();
                crate::performance::try_record(move |delivery| {
                    let _ = observed.send(delivery.dropped_reports_total);
                })
            })
            .collect();
        let full_rejected = !crate::performance::try_record(|_| {});
        // Always release the sink and await cleanup before reporting a failed assertion.
        sink.release();
        let flushed = crate::performance::flush(Duration::from_secs(5));
        tokio::time::timeout(Duration::from_secs(5), async {
            while service.node_maintenance_tasks.lock().await.contains(&node) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let bytes = capture.0.lock().unwrap().clone();
                if bytes
                    .windows(b"node_maintenance_drain".len())
                    .any(|window| window == b"node_maintenance_drain")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        service.shutdown.cancel();
        peer.abort();
        assert!(flushed);
        assert!(admitted.into_iter().all(|accepted| accepted));
        assert!(full_rejected);
        let drops: Vec<u64> = delivered.try_iter().collect();
        assert_eq!(drops.len(), 16);
        assert!(drops.into_iter().all(|total| total >= 1));
        assert!(
            ready_while_blocked.is_ok(),
            "Blocked diagnostics must not delay maintenance readiness or task cleanup"
        );
        return;
    }
    let drained = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !service.node_maintenance_tasks.lock().await.contains(&node) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(
        drained.is_ok(),
        "Diagnostic filter failure must preserve readiness and task cleanup"
    );
    assert_eq!(captures.load(Ordering::SeqCst), 0);
    assert_eq!(
        service
            .store
            .attempt_fixture(&attempt)
            .await
            .unwrap()
            .unwrap()["released"],
        true
    );
    assert!(crate::performance::flush(Duration::from_secs(5)));
    let logs = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    let reports: Vec<Value> = logs
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|row| row["fields"]["operation"] == "node_maintenance_drain")
        .collect();
    for report in &reports {
        assert!(report.get("span").is_none());
        assert!(report.get("spans").is_none());
    }
    if suppress_summary {
        assert!(reports.is_empty());
        let current = service.node_boundary(&node).await.unwrap();
        assert_eq!(current["maintenance"], "ready-to-update");
        assert!(current["maintenanceError"].is_null());
        service.shutdown.cancel();
        peer.abort();
        return;
    }
    assert_eq!(
        reports.len(),
        1,
        "Actual maintenance must report its bounded phase accounting"
    );
    let report = &reports[0]["fields"];
    assert_eq!(report["outcome"], "completed");
    assert_eq!(report["pause_requests"], 1);
    assert_eq!(report["placement_releases"], 1);
    let encoded = reports[0].to_string();
    for (index, private) in [
        run.as_str(),
        attempt.as_str(),
        node.as_str(),
        url.as_str(),
        "private-session",
        "private-context-must-not-escape",
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            !encoded.contains(private),
            "private fixture category {index}"
        );
    }

    // Both existing release paths retain their order and durable ownership change.
    for backend in ["native", "firecracker"] {
        capture.0.lock().unwrap().clear();
        let (_, attempt, node) = add_attempt(&service, backend, false, false).await;
        assert!(
            prepare(&service, &node, Duration::from_secs(5))
                .await
                .is_null()
        );
        assert_eq!(
            service
                .store
                .attempt_fixture(&attempt)
                .await
                .unwrap()
                .unwrap()["released"],
            true
        );
        let report = drain_report(&capture);
        assert_eq!(report["outcome"], "completed");
        assert_eq!(report["pause_requests"], 1);
        assert_eq!(report["placement_releases"], 1);
    }

    capture.0.lock().unwrap().clear();
    mode.store(1, Ordering::SeqCst);
    let (_, attempt, node) = add_attempt(&service, "native", false, false).await;
    assert!(
        !prepare(&service, &node, Duration::from_secs(5))
            .await
            .is_null()
    );
    assert_ne!(
        service
            .store
            .attempt_fixture(&attempt)
            .await
            .unwrap()
            .unwrap()["released"],
        true
    );
    let failed = drain_report(&capture);
    assert_eq!(failed["outcome"], "error");
    assert_eq!(failed["pause_failures"], 1);
    assert_eq!(failed["placement_releases"], 0);

    capture.0.lock().unwrap().clear();
    let (_, _, node) = add_attempt(&service, "native", false, true).await;
    assert!(
        prepare(&service, &node, Duration::from_secs(5))
            .await
            .is_null()
    );
    let stale = drain_report(&capture);
    assert_eq!(stale["stale_attempts"], 1);
    assert_eq!(stale["pause_requests"], 0);
    assert_eq!(stale["placement_releases"], 0);

    for cancel in [false, true] {
        capture.0.lock().unwrap().clear();
        mode.store(2, Ordering::SeqCst);
        let (_, attempt, node) = add_attempt(&service, "native", false, false).await;
        let owner = service.clone();
        let task =
            tokio::spawn(async move { prepare(&owner, &node, Duration::from_secs(5)).await });
        tokio::time::timeout(Duration::from_secs(3), pause_entered.notified())
            .await
            .unwrap();
        if cancel {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        } else {
            assert!(!task.await.unwrap().is_null());
        }
        let stopped = drain_report(&capture);
        assert_eq!(
            stopped["outcome"],
            if cancel { "cancelled" } else { "deadline" }
        );
        assert_eq!(stopped["phase"], "pause_request");
        assert_eq!(stopped["pause_requests"], 1);
        assert_eq!(stopped["pause_failures"], 0);
        assert_eq!(stopped["placement_releases"], 0);
        if !cancel {
            assert!(stopped["pause_request_ms"].as_u64().unwrap() >= 4000);
        }
        assert_ne!(
            service
                .store
                .attempt_fixture(&attempt)
                .await
                .unwrap()
                .unwrap()["released"],
            true
        );
    }
    service.shutdown.cancel();
    peer.abort();
}

fn drain_report(capture: &Capture) -> Value {
    assert!(crate::performance::flush(Duration::from_secs(5)));
    let bytes = capture.0.lock().unwrap().clone();
    let logs = String::from_utf8(bytes).unwrap();
    let reports: Vec<Value> = logs
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|row| row["fields"]["operation"] == "node_maintenance_drain")
        .collect();
    assert_eq!(reports.len(), 1);
    assert!(reports[0].get("span").is_none());
    assert!(reports[0].get("spans").is_none());
    let encoded = reports[0].to_string();
    assert!(!encoded.contains("private-context-must-not-escape"));
    let fields = reports[0]["fields"].clone();
    let phase_total: u64 = [
        "inventory_ms",
        "preparation_ms",
        "pause_request_ms",
        "placement_release_ms",
    ]
    .into_iter()
    .map(|key| fields[key].as_u64().unwrap())
    .sum();
    let elapsed = fields["elapsed_ms"].as_u64().unwrap();
    assert!(elapsed >= phase_total && elapsed - phase_total <= 5);
    fields
}

async fn add_attempt(
    service: &Service,
    backend: &str,
    session: bool,
    stale: bool,
) -> (String, String, String) {
    let node = id();
    service
        .store
        .put_node_fixture(json!({
            "id": node,
            "capabilities": { "backend": backend },
        }))
        .await
        .unwrap();
    let run = id();
    let attempt = id();
    let backend = backend.to_owned();
    let checkpoint_attempt = if stale { id() } else { attempt.clone() };
    let (run_id, attempt_id, node_id) = (run.clone(), attempt.clone(), node.clone());
    service
        .store
        .transaction(move |db| {
            db.add_run_fixture(
                &json!({
                    "id": run_id,
                    "taskId": id(),
                    "createdAt": 0,
                    "status": "running",
                    "nodeId": node_id,
                    "sessionId": if session { json!("private-session") } else { Value::Null },
                    "backup": {
                        "requestedRevision": 1,
                        "acknowledgedRevision": 0,
                        "blockEnvelope": 3,
                    },
                    "snapshot": { "agent": { "access": { "backend": backend } } },
                }),
                None,
            )?;
            db.save_checkpoint_boundary(
                &run_id,
                &json!({
                    "nodeId": node_id,
                    "runnerId": checkpoint_attempt,
                }),
            )?;
            db.put_attempt_fixture(&json!({
                "id": attempt_id,
                "runId": run_id,
                "nodeId": node_id,
                "role": "execution",
                "released": false,
            }))?;
            Ok(())
        })
        .await
        .unwrap();
    (run, attempt, node)
}

#[test]
#[ignore = "isolated event-only diagnostic filter with a private caller span"]
fn event_only_filter_report_child() {
    let capture = Capture::default();
    let formatting = tracing_subscriber::fmt::layer()
        .json()
        .with_ansi(false)
        .with_writer({
            let capture = capture.clone();
            move || capture.clone()
        })
        .with_filter(tracing_subscriber::filter::filter_fn(|metadata| {
            metadata.is_event() || metadata.name() == "private_fixture_parent"
        }));
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(formatting))
        .unwrap();
    assert!(
        tracing::info_span!(target: "cairn_performance", parent: None, "maintenance_summary")
            .is_disabled()
    );
    assert!(tracing::event_enabled!(target: "cairn_performance", tracing::Level::INFO));
    let private = tracing::info_span!(
        "private_fixture_parent",
        private = "private-context-must-not-escape"
    );
    let _entered = private.enter();
    Drain::new().finish(Outcome::Completed);
    let report = drain_report(&capture);
    assert_eq!(report["outcome"], "completed");
}
