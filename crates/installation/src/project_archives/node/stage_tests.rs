use super::*;
use crate::{native::disk, nodes::executor::Session};
use axum::{
    Router,
    body::{Body, Bytes},
    routing::{get, post},
};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

#[tokio::test]
async fn cold_archive_does_not_block_initial_seed_or_reclaim() {
    run_child("cold_archive_child").await;
}

#[tokio::test]
async fn new_revisions_are_prefetched_beside_an_active_conversation() {
    run_child("prefetch_beside_conversation_child").await;
}

async fn run_child(name: &str) {
    // The connector resolves the controller socket and data root from the
    // environment. Isolate those and the process-global cache lock.
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let output = tokio::process::Command::new(std::env::current_exe().unwrap())
        .env("CAIRN_NODE_BACKEND", "native")
        .env("RUNNER_STATE_DIR", temp.path().join("state"))
        .env("DATA_DIR", temp.path().join("data"))
        .args([
            "--exact",
            &format!("project_archives::node::stage_tests::{name}"),
            "--ignored",
            "--nocapture",
        ])
        .output()
        .await
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed; 0 failed;"),
        "{stdout}\n{stderr}"
    );
}

fn native_node() -> Result<(PathBuf, PathBuf)> {
    let data = crate::nodes::node_data_dir();
    let state = crate::native::state_dir();
    fs::create_dir(&state)?;
    fs::create_dir(&data)?;
    fs::create_dir(data.join("runs"))?;
    fs::write(
        state.join("node-budget.json"),
        br#"{"slots":4,"limits":{"cpu":2,"diskMiB":1024,"memoryMiB":1024},"nativeModeProtocol":1}"#,
    )?;
    fs::write(
        state.join("storage-policy.json"),
        br#"{"reserveMiB":64,"reservePercent":1}"#,
    )?;
    Ok((data, state))
}

#[tokio::test]
#[ignore = "isolated native archive prefetch child"]
async fn prefetch_beside_conversation_child() -> Result<()> {
    let (data, state) = native_node()?;
    fs::write(
        state.join("native-active-allowances-only"),
        crate::nodes::component_runtime(),
    )?;
    let conversation = state.join("native").join(crate::config::id());
    fs::create_dir_all(&conversation)?;
    let _running = crate::file_lock::exclusive(&conversation.join("owner.lock"), "busy")?;

    let available = Arc::new(AtomicU64::new(0));
    let socket = tokio::net::UnixListener::bind(state.join("controller.sock"))?;
    let budget = available.clone();
    let controller = Router::new().route(
        "/staging-budget",
        get(move || {
            let bytes = budget.load(Ordering::Relaxed);
            async move { axum::Json(serde_json::json!({ "availableBytes": bytes })) }
        }),
    );
    tokio::spawn(async move { axum::serve(socket, controller).await.unwrap() });

    let (send, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let manager = Router::new().route(
        "/internal/node-workspace/cache/{project}",
        post(move || {
            let send = send.clone();
            async move {
                let first = futures_util::stream::once(async {
                    Ok::<_, std::io::Error>(Bytes::from_static(b"part"))
                });
                let last = futures_util::stream::once(async move {
                    let resume = CancellationToken::new();
                    send.send(resume.clone()).unwrap();
                    resume.cancelled().await;
                    Ok::<_, std::io::Error>(Bytes::from_static(b"rest"))
                });
                Body::from_stream(first.chain(last))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let master: url::Url = format!("http://{}", listener.local_addr()?)
        .parse()
        .unwrap();
    tokio::spawn(async move { axum::serve(listener, manager).await.unwrap() });

    let archive = Archive {
        project_id: crate::config::id(),
        key: "a".repeat(64),
        revision: "b".repeat(40),
        origin_hash: None,
        hash: blake3::hash(b"partrest").to_hex().to_string(),
        bytes: 8,
        logical_bytes: 64 * disk::MIB,
    };
    let prefetch = || {
        let run = prefetch_into(
            data.clone(),
            reqwest::Client::new(),
            master.clone(),
            "fixture".into(),
            vec![archive.clone()],
            CancellationToken::new(),
        );
        tokio::time::timeout(Duration::from_secs(10), run)
    };
    let settled = || {
        staging_tree(&data).is_none()
            && fs::read_dir(state.join("native-preparations"))
                .is_ok_and(|mut entries| entries.next().is_none())
    };

    // Space promised to the conversation is not available to a download.
    prefetch().await.unwrap()?;
    assert!(requests.try_recv().is_err());
    assert!(staging_tree(&data).is_none());
    // Nor does the refusal invalidate what the manager has observed.
    let generation = disk::independent_storage_generation(&state);
    assert_eq!(generation.as_deref(), Some(""));

    // Most of the rest stays free for the next one.
    let unit = disk::archive_allocation_unit(&data)?;
    available.store(2 * (8 + archive_overhead(unit)?), Ordering::Relaxed);
    prefetch().await.unwrap()?;
    assert!(requests.try_recv().is_err());

    // A conversation's own transfer takes over at once.
    available.store(512 * disk::MIB, Ordering::Relaxed);
    let foreground = async {
        let _resume = requests.recv().await.unwrap();
        crate::file_lock::exclusive(&state.join("archive-download.lock"), "busy").unwrap()
    };
    let (yielded, transfer) = tokio::join!(prefetch(), foreground);
    yielded.unwrap()?;
    assert!(settled() && !archive.path(&data).exists());
    drop(transfer);

    // An operation that needs the space waits until it is free again.
    let refused = async {
        let _resume = requests.recv().await.unwrap();
        assert!(!settled());
        let _gate = disk::try_storage_lock(&state, "test", "", "busy").unwrap();
        assert!(stop_prefetch(&state).await.unwrap());
        assert!(settled());
    };
    let (yielded, ()) = tokio::join!(prefetch(), refused);
    yielded.unwrap()?;
    assert!(!archive.path(&data).exists());
    assert!(!stop_prefetch(&state).await?);

    // The transfer holds a reservation, not the gate, until it publishes.
    let observe = async {
        let resume = requests.recv().await.unwrap();
        let gate = disk::try_storage_lock(&state, "test", "", "busy").unwrap();
        assert!(!settled());
        resume.cancel();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!archive.path(&data).exists());
        drop(gate);
    };
    let (published, ()) = tokio::join!(prefetch(), observe);
    published.unwrap()?;
    assert_eq!(fs::read(archive.path(&data))?, b"partrest");
    assert!(settled());
    Ok(())
}

#[tokio::test]
#[ignore = "isolated native archive stage child"]
async fn cold_archive_child() -> Result<()> {
    let (data, state) = native_node()?;
    let socket = tokio::net::UnixListener::bind(state.join("controller.sock"))?;
    let available = Arc::new(AtomicU64::new(0));
    let controller = Router::new().route(
        "/staging-budget",
        get({
            let available = available.clone();
            move || {
                let bytes = match available.load(Ordering::Relaxed) {
                    u64::MAX => {
                        let used = disk::usage_sync(
                            &crate::nodes::node_data_dir(),
                            &crate::native::state_dir(),
                        )
                        .unwrap();
                        disk::available(1024 * disk::MIB, used)
                    }
                    bytes => bytes,
                };
                async move { axum::Json(serde_json::json!({ "availableBytes": bytes })) }
            }
        }),
    );
    tokio::spawn(async move { axum::serve(socket, controller).await.unwrap() });

    let (send, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let stalled_attempt = crate::config::id();
    let stall = stalled_attempt.clone();
    let manager = Router::new()
        .route(
            "/internal/node-workspace/{attempt}/seed",
            post(|| async { "{\"complete\":true}\n" }),
        )
        .route(
            "/internal/node-workspace/{attempt}/archive",
            post(
                move |axum::extract::Path(attempt): axum::extract::Path<String>,
                      axum::Json(selection): axum::Json<Value>| {
                    let stall_before_eof = attempt == stall;
                    let send = send.clone();
                    async move {
                        if selection["hash"] == blake3::hash(b"extra").to_hex().as_str() {
                            return Body::from("extra");
                        }

                        let first = futures_util::stream::once(async {
                            Ok::<_, std::io::Error>(Bytes::from_static(b"part"))
                        });
                        let last = futures_util::stream::once(async move {
                            let resume = CancellationToken::new();
                            send.send(resume.clone()).unwrap();
                            resume.cancelled().await;
                            Ok::<_, std::io::Error>(Bytes::from_static(b"rest"))
                        });
                        if stall_before_eof {
                            Body::from_stream(
                                first.chain(last).chain(futures_util::stream::pending()),
                            )
                        } else {
                            Body::from_stream(first.chain(last))
                        }
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let master = format!("http://{}", listener.local_addr()?)
        .parse()
        .unwrap();
    tokio::spawn(async move { axum::serve(listener, manager).await.unwrap() });
    let session = Session {
        client: reqwest::Client::new(),
        master,
        token: "fixture".into(),
        attempt: crate::config::id(),
    };
    let descriptor = Archive {
        project_id: crate::config::id(),
        key: "a".repeat(64),
        revision: "b".repeat(40),
        origin_hash: None,
        hash: blake3::hash(b"partrest").to_hex().to_string(),
        bytes: 8,
        logical_bytes: 64 * disk::MIB,
    };

    let extra = Archive {
        project_id: crate::config::id(),
        hash: blake3::hash(b"extra").to_hex().to_string(),
        bytes: 5,
        ..descriptor.clone()
    };
    let run = || data.join("runs").join(crate::config::id());
    let probe = tempfile::tempdir_in(data.join("runs"))?;
    let per_zip = archive_overhead(disk::archive_allocation_unit(probe.path())?)?;
    drop(probe);

    // On the first write the generation file tips an exact legacy peak
    // into the serialized path. Model existing logical usage with a sparse file.
    let filler = data.join("filler");
    let file = fs::File::create(&filler)?;
    let free = disk::available(1024 * disk::MIB, disk::usage_sync(&data, &state)?);
    let peak = extra.logical_bytes + extra.bytes + per_zip;
    file.set_len(free - peak)?;
    drop(file);
    available.store(u64::MAX, Ordering::Relaxed);
    let first = run();
    stage(
        &session,
        &first,
        std::slice::from_ref(&extra),
        None,
        false,
        &CancellationToken::new(),
    )
    .await?;
    assert_eq!(
        fs::read(pin(&first.join("project-archives"), &extra))?,
        b"extra"
    );
    abandon_stage(&first, true, &session.attempt).await?;
    fs::remove_file(filler)?;

    for (active, archive_only, cancel) in [
        (false, false, true),
        (true, false, true),
        (true, true, false),
    ] {
        if active {
            fs::write(
                state.join("native-active-allowances-only"),
                crate::nodes::component_runtime(),
            )?;
        }
        let root = run();
        let other = run();
        let descriptors = [
            extra.clone(),
            descriptor.clone(),
            Archive {
                project_id: crate::config::id(),
                ..descriptor.clone()
            },
        ];
        let stop = CancellationToken::new();
        let reserved = descriptor.bytes
            + extra.bytes
            + 2 * per_zip
            + if active {
                0
            } else {
                3 * descriptor.logical_bytes
            };
        let minimum = if archive_only {
            reserved
        } else {
            reserved - 2 * per_zip
        };
        available.store(minimum - 1, Ordering::Relaxed);
        let refused = tokio::time::timeout(
            Duration::from_secs(5),
            stage(&session, &run(), &descriptors, None, archive_only, &stop),
        )
        .await
        .unwrap();
        assert_eq!(refused.unwrap_err().status, 507);
        assert!(requests.try_recv().is_err());

        // The serialized fallback still works without space for the
        // concurrent path's per-object overhead.
        if !archive_only {
            available.store(minimum, Ordering::Relaxed);
            let tight = run();
            let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
                tokio::join!(
                    stage(&session, &tight, &descriptors, None, false, &stop),
                    async {
                        let resume = requests.recv().await.unwrap();
                        assert!(staging_tree(&data).is_none());
                        resume.cancel();
                    }
                )
            })
            .await
            .unwrap();
            result?;
            assert_eq!(
                fs::read(pin(&tight.join("project-archives"), &extra))?,
                b"extra"
            );
            abandon_stage(&tight, true, &session.attempt).await?;
        }

        available.store(reserved, Ordering::Relaxed);
        if !archive_only {
            // Lower the budget after the final file sync. This invalidates
            // legacy expansion and the negotiated proof for outstanding grants,
            // even though the ZIPs alone would fit under either limit.
            let interrupted = run();
            let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
                tokio::join!(
                    stage(&session, &interrupted, &descriptors, None, false, &stop),
                    async {
                        let resume = requests.recv().await.unwrap();
                        let _storage = crate::file_lock::exclusive(&state.join("storage.lock"),"busy").unwrap();
                        resume.cancel();
                        foreground_waiter(&state).await;
                        fs::write(
                            state.join("node-budget.json"),
                            br#"{"slots":4,"limits":{"cpu":2,"diskMiB":128,"memoryMiB":1024},"nativeModeProtocol":1}"#,
                        )
                        .unwrap();
                    }
                )
            })
            .await
            .unwrap();
            assert_eq!(result.unwrap_err().status, 507);
            assert!(!extra.path(&data).exists());
            assert!(!descriptor.path(&data).exists());
            fs::write(
                state.join("node-budget.json"),
                br#"{"slots":4,"limits":{"cpu":2,"diskMiB":1024,"memoryMiB":1024},"nativeModeProtocol":1}"#,
            )?;
        }

        if active && archive_only {
            // The last chunk arrives under a reduced budget and EOF never
            // arrives. Reject the chunk without waiting for publication.
            let stalled = Session {
                attempt: stalled_attempt.clone(),
                ..session.clone()
            };
            let interrupted = run();
            let (result,())=tokio::time::timeout(Duration::from_secs(10),async {
                tokio::join!(
                    stage(&stalled,&interrupted,&descriptors,None,true,&stop),
                    async {
                        let resume=requests.recv().await.unwrap();
                        wait_for_partial(&data).await.unwrap();
                        let _storage=disk::lock(&state).await.unwrap();
                        fs::write(
                            state.join("node-budget.json"),
                            br#"{"slots":4,"limits":{"cpu":2,"diskMiB":896,"memoryMiB":1024},"nativeModeProtocol":1}"#,
                        ).unwrap();
                        resume.cancel();
                    }
                )
            }).await.unwrap();
            assert_eq!(result.unwrap_err().status, 507);
            assert!(staging_tree(&data).is_none());
            assert!(!descriptor.path(&data).exists());
            fs::write(
                state.join("node-budget.json"),
                br#"{"slots":4,"limits":{"cpu":2,"diskMiB":1024,"memoryMiB":1024},"nativeModeProtocol":1}"#,
            )?;
        }

        let stage_first = stage(&session, &root, &descriptors, None, archive_only, &stop);
        let compete = async {
            let resume = requests.recv().await.unwrap();
            wait_for_partial(&data).await?;
            let staging = staging_tree(&data).unwrap();
            assert_eq!(fs::read(staging.join(&extra.hash))?, b"extra");
            assert_eq!(fs::read(staging.join(&descriptor.hash))?, b"part");
            {
                let _storage = disk::lock(&state).await?;
                assert_eq!(reclaim_for_foreground(&data, u64::MAX, &[]).await?, 0);
                assert!(!descriptor.path(&data).exists());
                assert!(!extra.path(&data).exists());
                let used = disk::usage_sync(&data, &state)?;
                assert!(
                    (reserved..reserved + 1024).contains(&used),
                    "{used} vs {reserved}"
                );
            }

            if archive_only {
                cancel_mixed_waiter(&session, &data, &run(), &descriptor).await?;
            }
            available.store(1024 * disk::MIB, Ordering::Relaxed);
            crate::nodes::workspace::seed(
                &session.client,
                &session.master,
                &session.token,
                &crate::config::id(),
                serde_json::json!({ "kind": "initial" }),
                &run(),
            )
            .await?;
            if cancel {
                stop.cancel();
            } else {
                let peer = Session {
                    attempt: crate::config::id(),
                    ..session.clone()
                };
                let peer_stop = CancellationToken::new();
                let second = stage(&peer, &other, &descriptors, None, archive_only, &peer_stop);
                tokio::pin!(second);
                tokio::select! {
                    result = &mut second => panic!("Concurrent miss finished early: {result:?}"),
                    () = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
                resume.cancel();
                second.await?;
            }
            Ok::<_, Error>(())
        };
        let (first, competition) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(stage_first, compete)
        })
        .await
        .unwrap();
        competition?;
        assert!(requests.try_recv().is_err());
        assert_eq!(fs::read_dir(state.join("native-preparations"))?.count(), 0);
        assert!(fs::read_dir(data.join("runs"))?.all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(disk::SEED_TEMP_PREFIX)
        }));
        if cancel {
            assert_eq!(
                first.unwrap_err().message,
                "Node workspace preparation stopped."
            );
            assert!(!descriptor.path(&data).exists());
        } else {
            first?;
            for run in [root, other] {
                for archive in &descriptors {
                    assert_eq!(
                        fs::read(pin(&run.join("project-archives"), archive))?,
                        if archive.hash == extra.hash {
                            b"extra".as_slice()
                        } else {
                            b"partrest".as_slice()
                        }
                    );
                }
            }
        }
    }
    Ok(())
}

fn staging_tree(data: &Path) -> Option<PathBuf> {
    fs::read_dir(data.join("runs"))
        .unwrap()
        .filter_map(std::result::Result::ok)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(disk::SEED_TEMP_PREFIX)
        })
        .map(|entry| entry.path())
}

async fn wait_for_partial(data: &Path) -> Result<()> {
    let temporary = staging_tree(data).unwrap();
    while !fs::read_dir(&temporary)?.any(|e| e.unwrap().metadata().unwrap().len() == 4) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Ok(())
}

async fn cancel_mixed_waiter(
    session: &Session,
    data: &Path,
    root: &Path,
    miss: &Archive,
) -> Result<()> {
    let hit = Archive {
        project_id: crate::config::id(),
        hash: blake3::hash(b"warm").to_hex().to_string(),
        bytes: 4,
        ..miss.clone()
    };
    fs::write(hit.path(data), b"warm")?;
    let target = pin(&root.join("project-archives"), &hit);
    let descriptors = [hit.clone(), miss.clone()];
    let stop = CancellationToken::new();
    let peer = Session {
        attempt: crate::config::id(),
        ..session.clone()
    };
    let waiter = stage(&peer, root, &descriptors, None, true, &stop);
    let cancel = async {
        while !target.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // The transfer owner is still stalled. Wait until the waiter
        // has left the mutation gate to queue for that owner.
        let _storage = disk::lock(&crate::native::state_dir()).await.unwrap();
        stop.cancel();
    };
    let (result, ()) = tokio::join!(waiter, cancel);
    assert!(result.is_err());
    assert!(!target.exists());
    let _storage = disk::lock(&crate::native::state_dir()).await?;
    assert_eq!(
        reclaim_for_foreground(data, u64::MAX, &[]).await?,
        hit.bytes
    );
    assert!(!hit.path(data).exists());
    Ok(())
}
