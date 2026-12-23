use super::*;
use crate::config::id;
use axum::{Router, extract::Request, response::IntoResponse};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

async fn service(root: &Path) -> Arc<Service> {
    service_with_runner(root, String::new()).await
}

async fn service_with_runner(root: &Path, runner_url: String) -> Arc<Service> {
    Service::new(crate::config::Config {
        codex_bin: "false".into(),
        claude_bin: "false".into(),
        opencode_bin: "false".into(),
        runner_url,
        ..crate::config::Config::for_test(root)
    })
    .await
    .unwrap()
}

async fn peer(app: Router) -> (String, tokio::task::AbortHandle) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, server.abort_handle())
}

#[test]
fn missing_native_directory_marks_last_good_metrics_stale_without_zeroing_them() {
    let previous = json!({
        "mode": "native",
        "localBytes": 8192,
    });
    let response = DiskStatus::missing_native_directory();

    let recorded = storage_with_missing_native_directory(&previous, &response, 123);

    assert_eq!(recorded["localBytes"], 8192);
    assert_eq!(recorded["availability"], "unavailable");
    assert_eq!(recorded["availabilityReason"], "missing_native_directory");
    assert_eq!(recorded["metricsAvailability"], "stale");
    assert_eq!(recorded["availabilityObservedAt"], 123);
}

#[tokio::test]
async fn storage_freeze_and_thaw_protect_a_turn_with_a_ready_wait() {
    use crate::{config::now, run_fixture::DbRunFixture, worker::control::resume_chat_wait_in};

    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;
    for mode in ["native", "vm-image"] {
        let (run, chat) = s
            .store
            .transaction(|db| {
                let chat = id();
                let run = chat.clone();
                let time = now();
                db.save_conversation_boundary(&json!({
                    "id": chat,
                    "wakeup": {
                        "id": "wake", "messageId": "turn", "reason": "Wait", "seconds": 1,
                        "createdAt": time - 800_000, "wakeAt": time - 799_000,
                    },
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": chat, "status": "running", "createdAt": time - 900_000,
                    "chatExecution": { "messageId": "turn", "text": "Finish the job" },
                }))?;
                Ok((run, chat))
            })
            .await
            .unwrap();

        assert_eq!(
            s.chat_detail(&chat).await.unwrap()["waitResume"]["state"],
            "blocked"
        );
        for paused in [true, false] {
            let previous = s.store.run(&run).await.unwrap();
            let status = json!({
                "mode": mode, "availability": "available", "localBytes": 8192, "paused": paused,
            });
            refresh_with_status(&s, &previous, async { Ok(status) })
                .await
                .unwrap();
            let detail = s.chat_detail(&chat).await.unwrap();
            assert_eq!(detail["execution"]["storage"]["paused"], paused);
            if paused {
                assert!(detail["waitResume"].is_null());
            } else {
                assert_eq!(detail["waitResume"]["state"], "waiting_for_turn");
            }
            let chat = chat.clone();
            s.store
                .transaction(move |db| {
                    let result =
                        resume_chat_wait_in(db, &chat, "wake", &std::collections::HashSet::new());
                    assert_eq!(result.unwrap_err().status, 409);
                    Ok(())
                })
                .await
                .unwrap();
            assert!(s.store.run(&run).await.unwrap()["cancelRequestedAt"].is_null());
        }
    }
    s.shutdown.cancel();
}

#[tokio::test]
async fn pending_vm_measurements_credit_only_the_owner_without_publishing_a_disk() {
    use crate::{run_fixture::DbRunFixture, storage::image};

    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;
    let node = crate::nodes::LOCAL_NODE_ID;
    let run = id();
    let disk = root.path().join("initializing");
    std::fs::create_dir(&disk).unwrap();
    let intent = json!({
        "format": image::FORMAT, "size": 128 * 1024 * 1024, "context": { "owner": run }
    });
    std::fs::write(disk.join("image.pending.json"), intent.to_string()).unwrap();
    std::fs::write(disk.join("image.partial"), vec![1; 4 * 1024 * 1024]).unwrap();
    assert!(image::pending_bytes(&disk, &id()).await.is_err());
    let allocated = image::pending_bytes(&disk, &run).await.unwrap().unwrap();
    assert!(allocated > 0);
    std::fs::rename(disk.join("image.partial"), disk.join("data.ext4")).unwrap();
    assert_eq!(
        image::pending_bytes(&disk, &run).await.unwrap(),
        Some(allocated)
    );

    let stored = run.clone();
    let key = format!("{run}:{node}");
    let volume = json!({
        "id": key, "runId": stored, "nodeId": node,
        "materialized": true, "storageMode": "vm-image", "diskMiB": 128,
    });
    s.store
        .transaction(move |db| {
            db.add_run_fixture(&json!({
                "chatId": stored, "status": "queued", "createdAt": 0, "nodeId": node,
                "storage": { "mode": "vm-image" },
            }))?;
            db.put("node-volumes", &volume)?;
            Ok(())
        })
        .await
        .unwrap();
    let before = s.store.run(&run).await.unwrap();
    refresh_with_status(&s, &before, async {
        Ok(json!({"pendingVmBytes": allocated}))
    })
    .await
    .unwrap();
    let credit = s
        .store
        .read(move |db| db.get("node-volumes", &key))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(credit["measuredDiskMiB"], allocated / 1_048_576);
    assert_eq!(
        s.store.run(&run).await.unwrap()["storage"],
        before["storage"]
    );
    assert!(!image::exists(&disk));

    let mib = 1_048_576;
    let report = json!({
        "mode": "vm-image", "availability": "available", "paused": false,
        "localBytes": 51 * mib + 4096, "imageBytes": 50 * mib + mib / 8,
    });
    refresh_with_status(&s, &before, async { Ok(report) })
        .await
        .unwrap();
    let key = format!("{run}:{node}");
    let measured = s
        .store
        .read(move |db| db.get("node-volumes", &key))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(measured["diskMiB"], 52);
    assert_eq!(measured["measuredDiskMiB"], 50);
    s.shutdown.cancel();
}

#[tokio::test]
async fn native_storage_refresh_marks_missing_metrics_stale_then_clears_on_recovery() {
    use crate::{node_fixture::StoreNodeFixture, run_fixture::DbRunFixture};

    let root = tempfile::tempdir().unwrap();
    let run_id = id();
    let runner_id = id();
    let node_id = crate::nodes::LOCAL_NODE_ID;
    let missing_journal = Arc::new(AtomicBool::new(true));
    let controller = Router::new().fallback({
        let missing_journal = missing_journal.clone();
        let run_id = run_id.clone();
        move |request: Request| {
            let (missing_journal, run_id) = (missing_journal.clone(), run_id.clone());
            async move {
                assert_eq!(
                    request.uri().path(),
                    format!("/disks/{run_id}/storage-status")
                );
                let status = if missing_journal.load(Ordering::Relaxed) {
                    json!({
                        "mode": "native",
                        "availability": "unavailable",
                        "reason": "missing_native_directory"
                    })
                } else {
                    json!({
                        "mode": "native",
                        "availability": "available",
                        "localBytes": 16384,
                        "paused": false
                    })
                };
                axum::Json(status).into_response()
            }
        }
    });
    let (controller, server) = peer(controller).await;
    let s = service_with_runner(root.path(), controller).await;
    s.store
        .put_node_fixture(json!({ "id": node_id, "revoked": false }))
        .await
        .unwrap();

    let (saved_run, saved_checkpoint_run, saved_node, saved_runner) = (
        run_id.clone(),
        run_id.clone(),
        node_id.to_owned(),
        runner_id.clone(),
    );
    s.store
        .transaction(move |db| {
            db.add_run_fixture(&json!({
                "id": saved_run,
                "taskId": id(),
                "status": "cancelled",
                "createdAt": 0,
                "nodeId": saved_node,
                "isolated": true,
                "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID } },
                "storage": {
                    "mode": "native",
                    "availability": "unavailable",
                    "availabilityReason": "missing_native_directory",
                    "metricsAvailability": "stale",
                    "localBytes": 8192
                }
            }))?;
            db.save_checkpoint_boundary(
                &saved_checkpoint_run,
                &json!({
                    "nodeId": saved_node,
                    "runnerId": saved_runner
                }),
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let missing = s.store.run(&run_id).await.unwrap();
    refresh(&s, &missing).await.unwrap();
    let recorded = s.store.run(&run_id).await.unwrap();
    assert_eq!(recorded["storage"]["localBytes"], 8192);
    assert_eq!(recorded["storage"]["metricsAvailability"], "stale");
    assert_eq!(
        recorded["storage"]["availabilityReason"],
        "missing_native_directory"
    );

    missing_journal.store(false, Ordering::Relaxed);
    refresh(&s, &recorded).await.unwrap();
    let recovered = s.store.run(&run_id).await.unwrap();
    assert_eq!(recovered["storage"]["localBytes"], 16384);
    assert_eq!(recovered["storage"]["activeLocalBytes"], 16384);
    assert_eq!(recovered["storage"]["storage"], "local-directory-v1");
    assert_eq!(recovered["storage"]["availability"], "available");
    assert!(recovered["storage"].get("metricsAvailability").is_none());

    server.abort();
    s.shutdown.cancel();
}

async fn apply_delayed_storage_refresh_pair(
    s: &Service,
    run: &Value,
    first_status: Value,
    second_status: Value,
) {
    let (started, wait_until_started) = tokio::sync::oneshot::channel();
    let (release, wait_until_released) = tokio::sync::oneshot::channel();
    let first_status = async move {
        let _ = started.send(());
        wait_until_released
            .await
            .map_err(crate::error::Error::internal)?;
        Ok(first_status)
    };
    let mut first = Box::pin(refresh_with_status(s, run, first_status));

    assert!(futures_util::poll!(first.as_mut()).is_pending());
    wait_until_started.await.unwrap();

    let mut second = Box::pin(refresh_with_status(
        s,
        run,
        std::future::ready(Ok(second_status)),
    ));
    let second_completed = match futures_util::poll!(second.as_mut()) {
        std::task::Poll::Ready(result) => {
            result.unwrap();
            true
        }
        std::task::Poll::Pending => false,
    };

    release.send(()).unwrap();
    if second_completed {
        first.await.unwrap();
    } else {
        let (first, second) = tokio::join!(first.as_mut(), second.as_mut());
        first.unwrap();
        second.unwrap();
    }
}

#[tokio::test]
async fn concurrent_native_storage_refreshes_preserve_observation_order() {
    use crate::run_fixture::DbRunFixture;

    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;
    let run_id = id();
    let saved_run = run_id.clone();
    let node_id = crate::nodes::LOCAL_NODE_ID;
    s.store
        .transaction(move |db| {
            db.add_run_fixture(&json!({
                "id": saved_run,
                "taskId": id(),
                "status": "cancelled",
                "createdAt": 0,
                "nodeId": node_id,
                "isolated": true,
                "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID } },
                "storage": {
                    "mode": "native",
                    "availability": "unavailable",
                    "availabilityReason": "missing_native_directory",
                    "metricsAvailability": "stale",
                    "localBytes": 8192
                }
            }))?;
            Ok(())
        })
        .await
        .unwrap();
    let run = s.store.run(&run_id).await.unwrap();

    apply_delayed_storage_refresh_pair(
        &s,
        &run,
        json!({
            "mode": "native",
            "availability": "unavailable",
            "reason": "missing_native_directory"
        }),
        json!({
            "mode": "native",
            "availability": "available",
            "localBytes": 16384,
            "paused": false
        }),
    )
    .await;
    let recovered = s.store.run(&run_id).await.unwrap();
    assert_eq!(recovered["storage"]["localBytes"], 16384);
    assert_eq!(recovered["storage"]["activeLocalBytes"], 16384);
    assert_eq!(recovered["storage"]["storage"], "local-directory-v1");
    assert_eq!(recovered["storage"]["availability"], "available");
    assert!(recovered["storage"].get("metricsAvailability").is_none());

    apply_delayed_storage_refresh_pair(
        &s,
        &run,
        json!({
            "mode": "native",
            "availability": "available",
            "localBytes": 32768,
            "paused": false
        }),
        json!({
            "mode": "native",
            "availability": "unavailable",
            "reason": "missing_native_directory"
        }),
    )
    .await;
    let unavailable = s.store.run(&run_id).await.unwrap();
    assert_eq!(unavailable["storage"]["localBytes"], 32768);
    assert_eq!(unavailable["storage"]["availability"], "unavailable");
    assert_eq!(unavailable["storage"]["metricsAvailability"], "stale");

    s.shutdown.cancel();
}
