use crate::{config::id, native, nodes};
use axum::{
    Json, Router,
    routing::{get, post},
};
use serde_json::json;
use std::{
    fs,
    sync::{OnceLock, mpsc},
    time::Duration,
};
use tokio::time::timeout;

// Only the isolated child installs a gate. Hold the completion of a real
// descriptor sync so cancellation and error ordering don't depend on disk speed.
type Release = mpsc::Sender<std::io::Result<()>>;

static GATE: OnceLock<tokio::sync::mpsc::UnboundedSender<Release>> = OnceLock::new();
const WAIT: Duration = Duration::from_secs(10);

pub(super) fn after_sync() -> std::io::Result<()> {
    if let Some(gate) = GATE.get() {
        let (release, wait) = mpsc::channel();
        gate.send(release).unwrap();
        return wait.recv_timeout(WAIT).unwrap();
    }
    Ok(())
}

#[test]
fn live_projects_drain_before_cleanup_or_publication() {
    for backend in ["native", "microvm"] {
        let fixture = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "nodes::files::project_tests::project_child",
                "--ignored",
                "--nocapture",
            ])
            .env("CAIRN_TEST_PROJECT_DIR", fixture.path())
            .env("CAIRN_NODE_BACKEND", backend)
            .env("DATA_DIR", fixture.path().join("data"))
            .env("RUNNER_STATE_DIR", fixture.path().join("state"))
            .status()
            .unwrap();
        assert!(status.success(), "{backend}");
        assert!(fixture.path().join("complete").is_file());
    }
}

#[tokio::test]
#[ignore = "isolated node environment; run by its parent"]
async fn project_child() {
    let (gate, mut syncs) = tokio::sync::mpsc::unbounded_channel();
    GATE.set(gate).unwrap();

    let data = nodes::node_data_dir();
    let state = native::state_dir();
    let fixture = std::path::PathBuf::from(std::env::var_os("CAIRN_TEST_PROJECT_DIR").unwrap());
    assert_eq!(data, fixture.join("data"));
    assert_eq!(state, fixture.join("state"));

    let (run, attempt, project) = (id(), id(), id());
    let root = data.join("runs").join(&run).join("workspace");
    let target = root.join(&project);
    fs::create_dir_all(data.join("runner-plans")).unwrap();
    fs::write(
        data.join("runner-plans").join(format!("{attempt}.json")),
        json!({
            "id": attempt,
            "runId": run,
            "guestDataRoot": data,
            "projectRoot": root,
        })
        .to_string(),
    )
    .unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("old"), "private").unwrap();

    fs::create_dir_all(&state).unwrap();
    fs::write(
        state.join("storage-policy.json"),
        br#"{"reserveMiB":64,"reservePercent":1}"#,
    )
    .unwrap();
    fs::write(
        state.join("node-budget.json"),
        br#"{"nativeModeProtocol":1,"slots":1,"limits":{"cpu":1,"memoryMiB":1024,"diskMiB":1024}}"#,
    )
    .unwrap();
    let budget = Router::new().route(
        "/staging-budget",
        get(|| async { Json(json!({ "availableBytes": 1048576, "usedBytes": 0 })) }),
    );
    let socket = tokio::net::UnixListener::bind(state.join("controller.sock")).unwrap();
    tokio::spawn(async move { axum::serve(socket, budget).await.unwrap() });

    let app = Router::new().route(
        "/internal/node-workspace/{attempt}/seed",
        post(|| async {
            let mut frames = String::new();
            for index in 0..super::FileSyncs::LIMIT {
                frames.push_str(&format!(
                    "{{\"kind\":\"file\",\"path\":\"empty-{index}\",\"size\":0}}\n"
                ));
            }
            frames.push_str(concat!(
                "{\"kind\":\"file\",\"path\":\"last\",\"size\":3}\n{\"data\":\"YWJj\"}\n",
                "{\"complete\":true}\n"
            ));
            frames
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let path = format!("/runs/{attempt}/projects/{project}");
    let body = json!({ "runId": run, "source": target }).to_string();
    for outcome in ["cancel", "sync_error", "success"] {
        let (path, body) = (path.clone(), body.clone());
        let executor = std::sync::Arc::new(nodes::executor::Executor::default());
        let receiver = executor.clone();
        let mut request = tokio::spawn(async move {
            receiver
                .before(
                    &reqwest::Client::new(),
                    &format!("http://{address}").parse().unwrap(),
                    "fixture",
                    "POST",
                    &path,
                    body.as_bytes(),
                )
                .await
                .map(|_| ())
        });

        let mut pending = Vec::new();
        for _ in 0..super::FileSyncs::LIMIT {
            pending.push(timeout(WAIT, syncs.recv()).await.unwrap().unwrap());
        }
        let staging = fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path != &target)
            .unwrap();
        assert!(!staging.join("last").exists());
        pending.pop().unwrap().send(Ok(())).unwrap();
        let last = timeout(WAIT, syncs.recv()).await.unwrap().unwrap();
        assert_eq!(fs::read(staging.join("last")).unwrap(), b"abc");

        for sync in pending {
            sync.send(Ok(())).unwrap();
        }

        if outcome == "cancel" {
            request.abort();
            assert!((&mut request).await.unwrap_err().is_cancelled());
        } else {
            assert!(!request.is_finished());
        }
        assert_eq!(fs::read(target.join("old")).unwrap(), b"private");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        if native::enabled() {
            assert!(
                native::disk::lock_staging(&state, &run)
                    .await
                    .is_err_and(|error| error.is_conflict())
            );
            assert!(
                crate::file_lock::exclusive(&state.join("storage.lock"), "busy")
                    .is_err_and(|error| error.is_conflict())
            );
        }

        let close = executor.close();
        tokio::pin!(close);
        if outcome == "cancel" {
            assert!(futures_util::poll!(&mut close).is_pending());
        }
        let completion = if outcome == "sync_error" {
            Err(std::io::Error::other("writeback failed"))
        } else {
            Ok(())
        };
        last.send(completion).unwrap();
        timeout(WAIT, close).await.unwrap();
        if outcome != "cancel" {
            let result = timeout(WAIT, request).await.unwrap().unwrap();
            if outcome == "success" {
                result.unwrap();
                assert_eq!(fs::read(target.join("last")).unwrap(), b"abc");
                assert_eq!(fs::metadata(target.join("empty-0")).unwrap().len(), 0);
                assert!(!target.join("old").exists());
                continue;
            }
            assert_eq!(result.unwrap_err().status, 500);
        }

        timeout(WAIT, async {
            while fs::read_dir(&root).unwrap().count() != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(fs::read(target.join("old")).unwrap(), b"private");
    }
    fs::write(fixture.join("complete"), []).unwrap();
}
