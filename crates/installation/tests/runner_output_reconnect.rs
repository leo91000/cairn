//! Exercise the shipped client, including stdout, across a truncated response.
use crate::common;
use axum::{
    Json, Router,
    extract::Query,
    response::IntoResponse,
    routing::{get, post},
};
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn output_reconnect_does_not_restart_stop_or_repeat_the_attempt() {
    check_reconnect(false).await;
    check_reconnect(true).await;
}

async fn check_reconnect(report_admission: bool) {
    let starts = Arc::new(AtomicUsize::new(0));
    let stops = Arc::new(AtomicUsize::new(0));
    let offsets = Arc::new(Mutex::new(Vec::new()));
    let drained = CancellationToken::new();
    let app = Router::new()
        .route("/runs/{id}", post({
            let starts = starts.clone();
            move || { let starts = starts.clone(); async move { starts.fetch_add(1, Ordering::SeqCst); Json(json!({})) } }
        }).delete({
            let stops = stops.clone();
            move || { let stops = stops.clone(); async move { stops.fetch_add(1, Ordering::SeqCst); Json(json!({})) } }
        }))
        .route("/runs/{id}/logs", get({
            let (offsets, drained) = (offsets.clone(), drained.clone());
            move |Query(query): Query<HashMap<String,String>>| {
                let (offsets, drained) = (offsets.clone(), drained.clone());
                async move {
                    assert_eq!(query.get("cursor").map(String::as_str), Some("1"));
                    let offset: u64 = query["offset"].parse().unwrap();
                    offsets.lock().unwrap().push(offset);
                    let body = if offset == 0 {
                        // The next packet is torn; only the complete first output
                        // has been acknowledged when the connection disappears.
                        "{\"type\":\"log\",\"offset\":100,\"event\":{\"type\":\"output\",\"stderr\":false,\"data\":\"Zmlyc3QK\"}}\n{\"type\":"
                    } else {
                        assert_eq!(offset, 100);
                        drained.cancel();
                        "{\"type\":\"log\",\"offset\":200,\"event\":{\"type\":\"output\",\"stderr\":false,\"data\":\"c2Vjb25kCg==\"}}\n{\"type\":\"end\",\"offset\":200}\n"
                    };
                    ([("content-type", "application/vnd.cairn.log-cursor+ndjson")],body).into_response()
                }
            }
        }))
        .route("/runs/{id}/wait", post(move || {
            let drained = drained.clone();
            async move { drained.cancelled().await; Json(json!({"StatusCode":0})) }
        }));
    let (runner_url, server) = common::serve_locally(app).await;
    let root = tempfile::tempdir().unwrap();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cairn"));
    command.env_clear();
    if report_admission {
        command.env("CAIRN_REPORT_DISK_ADMISSION", "1");
    }
    let output = command
        .args(["runner-client", "00000000-0000-4000-8000-000000000123"])
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root.path())
        .env("RUNNER_URL", runner_url)
        .env("RUNNER_TOKEN", "synthetic-controller-credential")
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(10), output)
        .await
        .unwrap()
        .unwrap();
    server.abort();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = if report_admission {
        "{\"type\":\"runner.disk_admitted\"}\nfirst\nsecond\n"
    } else {
        "first\nsecond\n"
    };
    assert_eq!(output.stdout, expected.as_bytes());
    assert_eq!(*offsets.lock().unwrap(), [0, 100]);
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(stops.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn managed_disk_wait_needs_a_confirmed_turn_cursor() {
    use axum::http::StatusCode;

    for accepted in [false, true] {
        let attempt = cairn_installation::config::id();
        let turn = cairn_installation::config::id();
        let receipt = json!({
            "attemptId": attempt,
            "turnId": turn,
            "generation": "fixture",
            "logStart": 0,
            "logEnd": 0,
            "code": 0,
        });
        let pending = CancellationToken::new();
        let confirm = CancellationToken::new();
        let app = Router::new()
            .route("/runs/{id}", post(|| async { Json(json!({})) }))
            .route(
                "/runs/{id}/turn/{turn}/start",
                get({
                    let pending = pending.clone();
                    let confirm = confirm.clone();
                    move || {
                        let pending = pending.clone();
                        let confirm = confirm.clone();
                        async move {
                            if !pending.is_cancelled() {
                                pending.cancel();
                                return StatusCode::ACCEPTED.into_response();
                            }
                            confirm.cancelled().await;
                            if accepted {
                                Json(json!({ "offset": 0 })).into_response()
                            } else {
                                StatusCode::CONFLICT.into_response()
                            }
                        }
                    }
                }),
            )
            .route(
                "/runs/{id}/turn/{turn}",
                get(move || async move { Json(receipt) }),
            )
            .route(
                "/runs/{id}/logs",
                get(|| async {
                    (
                        [("content-type", "application/vnd.cairn.log-cursor+ndjson")],
                        "{\"type\":\"end\",\"offset\":0}\n",
                    )
                }),
            );
        let (runner_url, server) = common::serve_locally(app).await;
        let root = tempfile::tempdir().unwrap();
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_cairn"))
            .args(["runner-client", &attempt])
            .env_clear()
            .env("HOME", root.path())
            .env("RUNNER_URL", runner_url)
            .env("RUNNER_TOKEN", "synthetic-controller-credential")
            .env("CAIRN_PROVIDER_TURN", turn)
            .env("CAIRN_REPORT_DISK_ADMISSION", "1")
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), pending.cancelled())
            .await
            .unwrap();
        let stdout = child.stdout.as_mut().unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), stdout.read_u8())
                .await
                .is_err()
        );
        confirm.cancel();
        let output = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        server.abort();
        assert_eq!(output.status.success(), accepted);
        let expected = if accepted {
            "{\"type\":\"runner.disk_admitted\"}\n"
        } else {
            ""
        };
        assert_eq!(output.stdout, expected.as_bytes());
    }
}

/// A replacement keeps the cutoff of the environment it replaces, often hours away.
/// Its relay must not keep asking a controller that no longer has the environment.
#[tokio::test]
async fn a_recovered_start_ends_when_its_environment_is_gone() {
    use axum::http::StatusCode;

    let attempt = cairn_installation::config::id();
    let turn = cairn_installation::config::id();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new().fallback({
        let requests = requests.clone();
        let start = format!("/runs/{attempt}/turn/{turn}/start");
        move |request: axum::extract::Request| async move {
            let asked = request.uri().path() == start;
            requests.lock().unwrap().push(request.method().to_string());
            if !asked {
                return Json(json!({})).into_response();
            }
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "error": "Execution environment is not active.",
                    "code": "environment_turn_receipt_terminal",
                })),
            )
                .into_response()
        }
    });
    let (runner_url, server) = common::serve_locally(app).await;
    let root = tempfile::tempdir().unwrap();
    let cutoff = cairn_installation::config::now() + 10 * 3_600_000;
    let started = std::time::Instant::now();
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_cairn"))
        .args(["runner-client", &attempt])
        .env_clear()
        .env("HOME", root.path())
        .env("RUNNER_URL", runner_url)
        .env("RUNNER_TOKEN", "synthetic-controller-credential")
        .env("CAIRN_PROVIDER_TURN", &turn)
        .env("CAIRN_NATIVE_START_OBSERVE_UNTIL_MS", cutoff.to_string())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(60), output)
        .await
        .expect("the relay still watches a start that cannot happen")
        .unwrap();
    server.abort();

    // A stop can publish its receipt shortly after the environment leaves.
    assert!(started.elapsed() >= Duration::from_secs(30));
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    assert!(
        diagnostic.contains("The execution environment stopped before the provider turn started."),
        "{diagnostic}"
    );
    let requests = requests.lock().unwrap();
    assert_eq!(
        requests.iter().filter(|method| *method == "POST").count(),
        1
    );
}
