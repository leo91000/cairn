use super::*;
use crate::{
    native::disk,
    nodes::executor::Session,
    test_process::{CHILD_WATCHDOG, step, tmpfs_tempdir},
};
use axum::{
    Router,
    body::{Body, Bytes},
    response::IntoResponse as _,
    routing::{get, post},
};
use std::{
    fs,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

#[test]
fn cold_archive_does_not_block_initial_seed_or_reclaim() {
    run_child("cold_archive_child", &staging_tempdir(), CHILD_WATCHDOG);
}

#[test]
fn new_revisions_are_prefetched_beside_an_active_conversation() {
    run_child(
        "prefetch_beside_conversation_child",
        &staging_tempdir(),
        CHILD_WATCHDOG,
    );
}

#[test]
fn preloads_do_not_replace_current_archives() {
    run_child("current_archives_child", &staging_tempdir(), CHILD_WATCHDOG);
}

#[test]
fn starts_on_a_slow_link_share_the_progress_of_one_transfer() {
    run_child("slow_link_child", &staging_tempdir(), CHILD_WATCHDOG);
}

#[test]
fn a_kept_part_is_verified_and_survives_other_failures() {
    run_child("kept_part_child", &staging_tempdir(), CHILD_WATCHDOG);
}

/// Where a child keeps its node: a tmpfs when there is one, so that its
/// barriers do not wait for the rest of the host's writeback.
fn staging_tempdir() -> tempfile::TempDir {
    tmpfs_tempdir().unwrap_or_else(|| tempfile::tempdir_in("/tmp").unwrap())
}

fn run_child(name: &str, temp: &tempfile::TempDir, watchdog: Duration) -> String {
    // The connector resolves the controller socket and data root from the
    // environment. Isolate those and the process-global cache lock.
    let child = crate::test_process::spawn_exact(
        &format!("project_archives::node::stage_tests::{name}"),
        |command| {
            command
                .arg("--ignored")
                .env("CAIRN_NODE_BACKEND", "native")
                .env("RUNNER_STATE_DIR", temp.path().join("state"))
                .env("DATA_DIR", temp.path().join("data"));
        },
        watchdog,
    );
    child.assert_passed_once();
    child.stdout
}

fn write_budget(state: &Path, disk_mib: u64) -> std::io::Result<()> {
    fs::write(
        state.join("node-budget.json"),
        format!(
            r#"{{"slots":4,"limits":{{"cpu":2,"diskMiB":{disk_mib},"memoryMiB":1024}},"nativeModeProtocol":1}}"#
        ),
    )
}

fn staging_controller(state: &Path, initial: u64) -> Result<Arc<AtomicU64>> {
    let available = Arc::new(AtomicU64::new(initial));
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
    Ok(available)
}

async fn serve_manager(manager: Router) -> Result<url::Url> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let master: url::Url = format!("http://{}", listener.local_addr()?)
        .parse()
        .unwrap();
    tokio::spawn(async move { axum::serve(listener, manager).await.unwrap() });
    Ok(master)
}

fn partrest_archive() -> Archive {
    Archive {
        project_id: crate::config::id(),
        key: "a".repeat(64),
        revision: "b".repeat(40),
        origin_hash: None,
        hash: blake3::hash(b"partrest").to_hex().to_string(),
        bytes: 8,
        logical_bytes: 64 * disk::MIB,
    }
}

fn partrest_body(
    send: tokio::sync::mpsc::UnboundedSender<CancellationToken>,
    stall_before_eof: bool,
) -> Body {
    let first =
        futures_util::stream::once(async { Ok::<_, std::io::Error>(Bytes::from_static(b"part")) });
    let last = futures_util::stream::once(async move {
        let resume = CancellationToken::new();
        send.send(resume.clone()).unwrap();
        resume.cancelled().await;
        Ok::<_, std::io::Error>(Bytes::from_static(b"rest"))
    });
    if stall_before_eof {
        Body::from_stream(first.chain(last).chain(futures_util::stream::pending()))
    } else {
        Body::from_stream(first.chain(last))
    }
}

fn native_node() -> Result<(PathBuf, PathBuf)> {
    let data = crate::nodes::node_data_dir();
    let state = crate::native::state_dir();
    fs::create_dir(&state)?;
    fs::create_dir(&data)?;
    write_budget(&state, 1024)?;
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

    let available = staging_controller(&state, 0)?;

    let (send, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let manager = Router::new().route(
        "/internal/node-workspace/cache/{project}",
        post(move || {
            let send = send.clone();
            async move { partrest_body(send, false) }
        }),
    );
    let master = serve_manager(manager).await?;

    let archive = partrest_archive();
    let prefetch = || {
        let run = prefetch_into(
            data.clone(),
            reqwest::Client::new(),
            master.clone(),
            "fixture".into(),
            vec![CatalogueEntry {
                archive: archive.clone(),
                last_used_at: None,
            }],
            CancellationToken::new(),
        );
        // A behavior deadline, not a hang watchdog: a takeover must cancel the
        // download well before its 30 s idle timeout would also end it.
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

/// Two current archives that do not fit together used to replace each other on
/// every catalogue refresh.
#[tokio::test]
#[ignore = "isolated native archive retention child"]
async fn current_archives_child() -> Result<()> {
    const GIB: u64 = 1024 * disk::MIB;
    let (data, state) = native_node()?;
    fs::create_dir_all(data.join("project-archives"))?;
    // Sparse archives still count at their full length.
    write_budget(&state, 4096)?;
    fs::write(
        state.join("native-active-allowances-only"),
        crate::nodes::component_runtime(),
    )?;
    let staging = staging_controller(&state, 512 * disk::MIB)?;
    let requests = Arc::new(AtomicU64::new(0));
    let counter = requests.clone();
    let manager = Router::new().route(
        "/internal/node-workspace/cache/{project}",
        post(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            async { Body::from("tiny") }
        }),
    );
    let master = serve_manager(manager).await?;

    let offer = |hash: String, bytes| CatalogueEntry {
        archive: Archive {
            project_id: crate::config::id(),
            key: "a".repeat(64),
            revision: "b".repeat(40),
            origin_hash: None,
            hash,
            bytes,
            logical_bytes: bytes,
        },
        last_used_at: Some(1_700_000_000_000),
    };
    let present = |offer: &CatalogueEntry, age: Duration| {
        let file = fs::File::create(offer.archive.path(&data)).unwrap();
        file.set_len(offer.archive.bytes).unwrap();
        file.set_modified(std::time::SystemTime::now() - age)
            .unwrap();
    };
    let cached = offer("c".repeat(64), GIB);
    let missing = offer("d".repeat(64), GIB);
    let tiny = offer(blake3::hash(b"tiny").to_hex().to_string(), 4);
    let mut obsolete = offer("f".repeat(64), 1);
    obsolete.archive.project_id = tiny.archive.project_id.clone();
    present(&cached, 3 * SUPERSEDED_GRACE);
    present(&obsolete, 90 * SUPERSEDED_GRACE);
    let follow =
        async |offers: &[CatalogueEntry], grace| follow_catalog(&data, offers, grace).await;
    follow(&[obsolete.clone(), cached.clone()], Duration::ZERO).await?;

    // The manager offers nothing for a project while it rebuilds the archive, and
    // nothing at all to a paused node. Neither makes an archive obsolete.
    follow(&[], Duration::ZERO).await?;
    follow(std::slice::from_ref(&missing), Duration::ZERO).await?;
    let available = 512 * disk::MIB;
    let refused = Purpose::Preload.admit(&data, &missing.archive, Usable::of_node(available));
    assert_eq!(refused.await.unwrap_err().status, 413);
    assert!(cached.archive.path(&data).exists());
    assert!(obsolete.archive.path(&data).exists());
    follow(&[obsolete.clone(), cached.clone()], Duration::ZERO).await?;

    for _ in 0..3 {
        prefetch(
            reqwest::Client::new(),
            master.clone(),
            "fixture".into(),
            vec![missing.clone(), cached.clone(), tiny.clone()],
            CancellationToken::new(),
        )
        .await?;
    }
    // The large one waits for room; the small one still fits its share.
    assert_eq!(requests.load(Ordering::Relaxed), 1);
    assert_eq!(fs::read(tiny.archive.path(&data))?, b"tiny");
    assert!(cached.archive.path(&data).exists());
    assert!(!missing.archive.path(&data).exists());
    // A run prepared before a push may still ask for the previous revision,
    // even of a project that had not started for days.
    assert!(obsolete.archive.path(&data).exists());
    let offers = [cached.clone(), tiny.clone()];
    follow(&offers, Duration::ZERO).await?;
    assert!(!obsolete.archive.path(&data).exists());

    // A start on another node makes the project recent here as well.
    let dated = |offer: &CatalogueEntry| fs::metadata(offer.archive.path(&data))?.modified();
    let before = dated(&cached)?;
    let mut used = cached.clone();
    used.last_used_at = Some(crate::config::now().unsigned_abs());
    let other = offer("9".repeat(64), GIB / 10 * 9);
    present(&other, 5 * SUPERSEDED_GRACE);
    let offers = [used, tiny.clone(), other.clone()];
    follow(&offers, SUPERSEDED_GRACE).await?;
    assert!(dated(&cached)? > before);
    assert_eq!(Some(dated(&tiny)?), tiny.last_use());

    // A start on a new revision replaces the previous one of its own project,
    // although another project was used less recently.
    let next = Archive {
        hash: "8".repeat(64),
        ..cached.archive.clone()
    };
    Purpose::Start
        .admit(&data, &next, Usable::of_node(0))
        .await?;
    assert!(other.archive.path(&data).exists());
    assert!(!cached.archive.path(&data).exists());

    // Refusing an archive that would grow the cache does not refuse a new
    // revision, which only takes the place of the previous one.
    fs::remove_file(other.archive.path(&data))?;
    let previous = offer("1".repeat(64), 200 * disk::MIB);
    let idle = offer("2".repeat(64), 1000 * disk::MIB);
    present(&previous, Duration::ZERO);
    present(&idle, 5 * SUPERSEDED_GRACE);
    follow(&[previous.clone(), idle.clone()], SUPERSEDED_GRACE).await?;
    let mut pushed = previous.clone();
    pushed.archive.hash = "3".repeat(64);
    let new = offer("4".repeat(64), 200 * disk::MIB);
    staging.store(900 * disk::MIB, Ordering::Relaxed);
    let asked = requests.load(Ordering::Relaxed);
    prefetch(
        reqwest::Client::new(),
        master,
        "fixture".into(),
        vec![new, pushed, idle],
        CancellationToken::new(),
    )
    .await?;
    assert_eq!(requests.load(Ordering::Relaxed) - asked, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "isolated native archive stage child"]
async fn cold_archive_child() -> Result<()> {
    let (data, state) = native_node()?;
    fs::create_dir(data.join("runs"))?;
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

                        partrest_body(send, stall_before_eof)
                    }
                },
            ),
        );
    let master = serve_manager(manager).await?;
    let session = Session {
        client: reqwest::Client::new(),
        master,
        token: "fixture".into(),
        attempt: crate::config::id(),
    };
    let descriptor = partrest_archive();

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
    step(
        "first stage of a peak that tips into the serialized path",
        stage(
            &session,
            &first,
            std::slice::from_ref(&extra),
            None,
            false,
            &CancellationToken::new(),
        ),
    )
    .await?;
    assert_eq!(
        fs::read(pin(&first.join("project-archives"), &extra))?,
        b"extra"
    );
    // The seed that follows a refusal gets the space of cached archives, which
    // are not lost when they could not make enough of it.
    let cached = extra.path(&data);
    available.store(100, Ordering::Relaxed);
    abandon_stage(&first, None, &session.attempt).await?;
    assert!(cached.exists());
    let seed = |bytes, evicts| {
        Some(Seed {
            bytes,
            archives: std::slice::from_ref(&descriptor),
            evicts,
        })
    };
    abandon_stage(&first, seed(106, true), &session.attempt).await?;
    assert!(cached.exists());

    // Its own part goes first, and also when the stage failed for another reason.
    let directory = data.join("project-archives");
    let part = directory.join(format!(".tmp.partial-{}", descriptor.hash));
    fs::write(&part, b"part")?;
    abandon_stage(&first, seed(50, false), &session.attempt).await?;
    assert!(part.exists());
    abandon_stage(&first, seed(51, false), &session.attempt).await?;
    assert!(!part.exists());
    assert!(cached.exists());

    abandon_stage(&first, seed(105, true), &session.attempt).await?;
    assert!(!cached.exists());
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
        let refused = step(
            "stage refused for one missing byte",
            stage(&session, &run(), &descriptors, None, archive_only, &stop),
        )
        .await;
        assert_eq!(refused.unwrap_err().status, 507);
        assert!(requests.try_recv().is_err());

        // A stage that stays refused takes no archive from the cache.
        let unrelated = data.join("project-archives/unrelated.zip");
        fs::write(&unrelated, b"other")?;
        for (missing, kept) in [(6, true), (5, false)] {
            available.store(minimum - missing, Ordering::Relaxed);
            let root = run();
            let refused = step(
                "stage refused beside an unrelated cached archive",
                stage(&session, &root, &descriptors, None, archive_only, &stop),
            );
            assert_eq!(refused.await.unwrap_err().status, 507);
            assert_eq!(unrelated.exists(), kept);
        }

        // The serialized fallback still works without space for the
        // concurrent path's per-object overhead.
        if !archive_only {
            available.store(minimum, Ordering::Relaxed);
            let tight = run();
            let (result, ()) = step("serialized fallback stage", async {
                tokio::join!(
                    stage(&session, &tight, &descriptors, None, false, &stop),
                    async {
                        let resume = requests.recv().await.unwrap();
                        assert!(staging_tree(&data).is_none());
                        resume.cancel();
                    }
                )
            })
            .await;
            result?;
            assert_eq!(
                fs::read(pin(&tight.join("project-archives"), &extra))?,
                b"extra"
            );
            abandon_stage(&tight, None, &session.attempt).await?;
            reclaim_archives(&data, u64::MAX, &[]).await?;
        }

        available.store(reserved, Ordering::Relaxed);
        if !archive_only {
            // Lower the budget after the final file sync. This invalidates
            // legacy expansion and the negotiated proof for outstanding grants,
            // even though the ZIPs alone would fit under either limit.
            let interrupted = run();
            let (result, ()) = step("stage under a budget lowered after its sync", async {
                tokio::join!(
                    stage(&session, &interrupted, &descriptors, None, false, &stop),
                    async {
                        let resume = requests.recv().await.unwrap();
                        let _storage =
                            crate::file_lock::exclusive(&state.join("storage.lock"), "busy")
                                .unwrap();
                        resume.cancel();
                        foreground_waiter(&state).await;
                        write_budget(&state, 128).unwrap();
                    }
                )
            })
            .await;
            assert_eq!(result.unwrap_err().status, 507);
            assert!(!extra.path(&data).exists());
            assert!(!descriptor.path(&data).exists());
            // What was received stays for a start under a larger budget.
            assert_eq!(remove_parts(&data)?, 2);
            write_budget(&state, 1024)?;
        }

        if active && archive_only {
            // The last chunk arrives under a reduced budget and EOF never
            // arrives. Reject the chunk without waiting for publication.
            let stalled = Session {
                attempt: stalled_attempt.clone(),
                ..session.clone()
            };
            let interrupted = run();
            let (result, ()) = step("stalled archive refused under a reduced budget", async {
                tokio::join!(
                    stage(&stalled, &interrupted, &descriptors, None, true, &stop),
                    async {
                        let resume = requests.recv().await.unwrap();
                        wait_for_partial(&data).await.unwrap();
                        let _storage = disk::lock(&state).await.unwrap();
                        write_budget(&state, 896).unwrap();
                        resume.cancel();
                    }
                )
            })
            .await;
            assert_eq!(result.unwrap_err().status, 507);
            assert!(staging_tree(&data).is_none());
            assert!(!descriptor.path(&data).exists());
            // What was received stays for a start under a larger budget.
            assert_eq!(remove_parts(&data)?, 2);
            write_budget(&state, 1024)?;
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
                &Session {
                    attempt: crate::config::id(),
                    ..session.clone()
                },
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
        let (first, competition) = step("cold archive beside an initial seed and reclaim", async {
            tokio::join!(stage_first, compete)
        })
        .await;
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
            assert_eq!(remove_parts(&data)?, 2);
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

/// What a slow link delivers before the deadline of one start.
const PER_START: usize = 1024 * 1024;

/// A manager behind a link that stalls once it has delivered its limit.
struct Link {
    contents: Bytes,
    /// Where each transfer began.
    offsets: Mutex<Vec<u64>>,
    /// An earlier manager ignores the offset and sends the whole archive.
    resumes: AtomicBool,
    slow: AtomicBool,
    /// As a gateway does while its manager restarts.
    refuses: AtomicBool,
}

impl Link {
    fn new(contents: &[u8]) -> Arc<Self> {
        Arc::new(Self {
            contents: Bytes::copy_from_slice(contents),
            offsets: Mutex::default(),
            resumes: AtomicBool::new(true),
            slow: AtomicBool::new(true),
            refuses: AtomicBool::new(false),
        })
    }

    fn is_slow(&self) -> bool {
        self.slow.load(Ordering::Relaxed)
    }

    fn offsets(&self) -> Vec<u64> {
        std::mem::take(&mut self.offsets.lock().unwrap())
    }

    fn respond(&self, selection: &Value) -> axum::response::Response {
        let offset = selection["offset"]
            .as_u64()
            .filter(|_| self.resumes.load(Ordering::Relaxed));
        let start = offset.unwrap_or(0) as usize;
        self.offsets.lock().unwrap().push(start as u64);
        if self.refuses.load(Ordering::Relaxed) {
            return axum::http::StatusCode::BAD_GATEWAY.into_response();
        }

        let whole = self.contents.len();
        let end = if self.is_slow() {
            whole.min(start + PER_START)
        } else {
            whole
        };
        let sent = self.contents.slice(start..end);
        let first = futures_util::stream::once(async { Ok::<_, std::io::Error>(sent) });
        let mut response = axum::response::Response::new(if end == whole {
            Body::from_stream(first)
        } else {
            Body::from_stream(first.chain(futures_util::stream::pending()))
        });
        if let Some(offset) = offset {
            response
                .headers_mut()
                .insert("x-cairn-archive-offset", offset.into());
        }
        response
    }

    fn manager(self: &Arc<Self>) -> Router {
        let link = self.clone();
        Router::new().route(
            "/internal/node-workspace/{attempt}/archive",
            post(move |axum::Json(selection): axum::Json<Value>| {
                let response = link.respond(&selection);
                async move { response }
            }),
        )
    }

    /// The start of a new conversation. On a slow link, its deadline passes once
    /// the link has delivered all it can.
    async fn start(&self, session: &Session, data: &Path, archive: &Archive) -> Result<Vec<u8>> {
        let attempt = Session {
            attempt: crate::config::id(),
            ..session.clone()
        };
        let root = data.join("runs").join(crate::config::id());
        let stop = CancellationToken::new();
        let archives = std::slice::from_ref(archive);
        let before = self.offsets.lock().unwrap().len();
        let staged = stage(&attempt, &root, archives, None, false, &stop);
        let deadline = async {
            let delivered = || {
                let start = *self.offsets.lock().unwrap().get(before)?;
                let staged = staging_tree(data)?.join(&archive.hash);
                Some(staged.metadata().ok()?.len() == start + PER_START as u64)
            };
            while !self.is_slow() || delivered() != Some(true) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            stop.cancel();
            std::future::pending::<()>().await;
        };
        let staged = step("start of a conversation", async {
            tokio::select! {
                biased;
                result = staged => result,
                () = deadline => unreachable!(),
            }
        });
        staged.await?;
        Ok(fs::read(pin(&root.join("project-archives"), archive))?)
    }
}

/// Parts of interrupted transfers in the cache.
fn parts(data: &Path) -> Vec<PathBuf> {
    fs::read_dir(data.join("project-archives"))
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_name().to_string_lossy().contains("partial"))
        .map(|entry| entry.path())
        .collect()
}

/// Leaves the next start nothing to continue. Returns how many parts there were.
fn remove_parts(data: &Path) -> Result<usize> {
    let parts = parts(data);
    for part in &parts {
        fs::remove_file(part)?;
    }
    Ok(parts.len())
}

/// Two and a half times what a slow link delivers to one start.
fn large_archive() -> (Vec<u8>, Archive) {
    let contents = (0..2 * PER_START + PER_START / 2)
        .map(|index| (index / 7) as u8)
        .collect::<Vec<_>>();
    let archive = Archive {
        hash: blake3::hash(&contents).to_hex().to_string(),
        bytes: contents.len() as u64,
        ..partrest_archive()
    };
    (contents, archive)
}

async fn negotiated_node(link: &Arc<Link>) -> Result<(PathBuf, Arc<AtomicU64>, Session)> {
    let (data, state) = native_node()?;
    fs::create_dir(data.join("runs"))?;
    fs::write(
        state.join("native-active-allowances-only"),
        crate::nodes::component_runtime(),
    )?;
    let available = staging_controller(&state, 512 * disk::MIB)?;
    let session = Session {
        client: reqwest::Client::new(),
        master: serve_manager(link.manager()).await?,
        token: "fixture".into(),
        attempt: crate::config::id(),
    };
    Ok((data, available, session))
}

#[tokio::test]
#[ignore = "isolated native archive stage child"]
async fn slow_link_child() -> Result<()> {
    let (contents, archive) = large_archive();
    let link = Link::new(&contents);
    let (data, _available, session) = negotiated_node(&link).await?;

    let mut staged = None;
    for _ in 0..5 {
        staged = link.start(&session, &data, &archive).await.ok();
        if staged.is_some() {
            break;
        }
    }
    let part = PER_START as u64;
    assert_eq!(link.offsets(), [0, part, 2 * part]);
    assert!(staged.unwrap() == contents);
    assert!(parts(&data).is_empty());

    // A start that waits for the transfer of another one continues it as well.
    fs::remove_file(archive.path(&data))?;
    let queued = async {
        while link.offsets.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        link.start(&session, &data, &archive).await
    };
    let (first, queued) = tokio::join!(link.start(&session, &data, &archive), queued);
    assert!(first.is_err() && queued.is_err());
    assert_eq!(link.offsets(), [0, part]);
    assert_eq!(fs::metadata(&parts(&data)[0])?.len(), 2 * part);
    Ok(())
}

#[tokio::test]
#[ignore = "isolated native archive stage child"]
async fn kept_part_child() -> Result<()> {
    let (contents, archive) = large_archive();
    let link = Link::new(&contents);
    let (data, available, session) = negotiated_node(&link).await?;
    let state = crate::native::state_dir();
    let part = PER_START as u64;
    let unit = disk::archive_allocation_unit(&data.join("runs"))?;
    let peak = archive.bytes + archive_overhead(unit)?;
    let interrupt = async || {
        link.slow.store(true, Ordering::Relaxed);
        let stopped = link.start(&session, &data, &archive).await.unwrap_err();
        assert_eq!(stopped.message, "Node workspace preparation stopped.");
        assert_eq!(link.offsets(), [0]);
        link.slow.store(false, Ordering::Relaxed);

        // Only the part is left, and nothing promises more space for it.
        let kept = parts(&data);
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::metadata(&kept[0]).unwrap().len(), part);
        assert!(!archive.path(&data).exists());
        assert!(staging_tree(&data).is_none());
        let receipts = fs::read_dir(state.join("native-preparations")).unwrap();
        assert_eq!(receipts.count(), 0);
        kept[0].clone()
    };
    // The next conversation needs another revision of the project first.
    let forget = || fs::remove_file(archive.path(&data));

    // A manager that does not know offsets sends everything again.
    interrupt().await;
    link.resumes.store(false, Ordering::Relaxed);
    assert!(link.start(&session, &data, &archive).await? == contents);
    assert_eq!(link.offsets(), [0]);
    assert!(parts(&data).is_empty());
    link.resumes.store(true, Ordering::Relaxed);
    forget()?;

    // A damaged part never becomes a cache entry, and is not used twice.
    let kept = interrupt().await;
    let mut damaged = fs::read(&kept)?;
    damaged[0] ^= 1;
    fs::write(&kept, damaged)?;
    let refused = link.start(&session, &data, &archive).await.unwrap_err();
    assert_eq!(refused.message, "Project archive checksum mismatch.");
    assert_eq!(link.offsets(), [part]);
    assert!(parts(&data).is_empty());
    assert!(!archive.path(&data).exists());
    assert!(link.start(&session, &data, &archive).await? == contents);
    assert_eq!(link.offsets(), [0]);
    forget()?;

    // The part is already paid for: only the rest needs room.
    interrupt().await;
    available.store(peak - part, Ordering::Relaxed);
    assert!(link.start(&session, &data, &archive).await? == contents);
    assert_eq!(link.offsets(), [part]);
    available.store(512 * disk::MIB, Ordering::Relaxed);
    forget()?;

    // Without room for the rest, an unused archive goes, but not the part.
    let kept = interrupt().await;
    let unrelated = data.join("project-archives/unrelated.zip");
    fs::write(&unrelated, b"other")?;
    available.store(archive.bytes - part - 5, Ordering::Relaxed);
    let refused = link.start(&session, &data, &archive).await.unwrap_err();
    assert_eq!(refused.status, 507);
    assert!(link.offsets().is_empty());
    assert!(!unrelated.exists());
    assert_eq!(parts(&data), [kept]);
    available.store(512 * disk::MIB, Ordering::Relaxed);

    // A manager that cannot answer costs nothing either.
    link.refuses.store(true, Ordering::Relaxed);
    let refused = link.start(&session, &data, &archive).await.unwrap_err();
    assert_eq!(refused.status, 502);
    link.refuses.store(false, Ordering::Relaxed);
    assert!(link.start(&session, &data, &archive).await? == contents);
    assert_eq!(link.offsets(), [part, part]);
    forget()?;

    // Other work can take its space like that of any unused archive.
    interrupt().await;
    assert_eq!(reclaim_archives(&data, 1, &[]).await?, part);
    assert!(parts(&data).is_empty());

    // A start can end with everything received, while other work keeps the gate.
    let attempt = Session {
        attempt: crate::config::id(),
        ..session.clone()
    };
    let root = data.join("runs").join(crate::config::id());
    let stop = CancellationToken::new();
    let archives = std::slice::from_ref(&archive);
    let stopped = stage(&attempt, &root, archives, None, false, &stop);
    let gate = async {
        while link.offsets.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let gate = disk::lock(&state).await.unwrap();
        let received = || {
            let staged = staging_tree(&data)?.join(&archive.hash);
            Some(staged.metadata().ok()?.len())
        };
        while received() != Some(archive.bytes) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        stop.cancel();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(parts(&data).is_empty());
        drop(gate);
    };
    link.slow.store(false, Ordering::Relaxed);
    let (stopped, ()) = step("interruption beside a held gate", async {
        tokio::join!(stopped, gate)
    })
    .await;
    assert_eq!(stopped.unwrap_err().status, 503);
    assert_eq!(fs::metadata(&parts(&data)[0])?.len(), archive.bytes);
    assert!(link.start(&session, &data, &archive).await? == contents);
    assert_eq!(link.offsets(), [0, archive.bytes]);
    assert!(parts(&data).is_empty());
    let receipts = fs::read_dir(state.join("native-preparations"))?;
    assert_eq!(receipts.count(), 0);
    Ok(())
}

fn staging_tree(data: &Path) -> Option<PathBuf> {
    // A refusal comes before anything is created.
    fs::read_dir(data.join("runs"))
        .ok()?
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

#[test]
#[ignore = "manual measurement"]
fn measure_node_archive_retention() {
    // Production-sized archives belong on a disk, not in memory. Their
    // measurement can take long: bound only a forgotten hang.
    let output = run_child(
        "node_archive_retention_child",
        &tempfile::tempdir_in("/tmp").unwrap(),
        Duration::from_secs(6 * 60 * 60),
    );
    println!("{output}");
}

/// Two projects alternating on a node through the production staging path, with
/// the archive sizes that evicted each other in production.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "isolated native archive retention child"]
async fn node_archive_retention_child() -> Result<()> {
    const CHUNK: usize = 1024 * 1024;
    let (data, state) = native_node()?;
    fs::create_dir(data.join("runs"))?;
    write_budget(&state, 65536)?;
    fs::write(
        state.join("native-active-allowances-only"),
        crate::nodes::component_runtime(),
    )?;
    let socket = tokio::net::UnixListener::bind(state.join("controller.sock"))?;
    let controller = Router::new().route(
        "/staging-budget",
        get(|| async {
            let used =
                disk::usage_sync(&crate::nodes::node_data_dir(), &crate::native::state_dir())
                    .unwrap();
            let bytes = disk::available(65536 * disk::MIB, used);
            axum::Json(serde_json::json!({ "availableBytes": bytes }))
        }),
    );
    tokio::spawn(async move { axum::serve(socket, controller).await.unwrap() });

    let archive = |fill: u8, bytes: u64| {
        let mut hash = blake3::Hasher::new();
        let block = vec![fill; CHUNK];
        let mut left = bytes;
        while left > 0 {
            let length = left.min(CHUNK as u64);
            hash.update(&block[..length as usize]);
            left -= length;
        }
        Archive {
            project_id: crate::config::id(),
            key: "a".repeat(64),
            revision: "b".repeat(40),
            origin_hash: None,
            hash: hash.finalize().to_hex().to_string(),
            bytes,
            logical_bytes: bytes,
        }
    };
    let large = archive(1, 2_109_337_218);
    let small = archive(2, 88_175_980);
    let moved = Archive {
        project_id: large.project_id.clone(),
        ..archive(3, 2_109_337_218)
    };
    let contents = [(1u8, &large), (2, &small), (3, &moved)]
        .map(|(fill, archive)| (archive.hash.clone(), fill, archive.bytes));

    let sent = Arc::new(AtomicU64::new(0));
    let counter = sent.clone();
    let manager = Router::new().route(
        "/internal/node-workspace/{attempt}/archive",
        post(move |axum::Json(selection): axum::Json<Value>| {
            let contents = contents.clone();
            let counter = counter.clone();
            async move {
                let (_, fill, bytes) = contents
                    .into_iter()
                    .find(|(hash, _, _)| selection["hash"] == hash.as_str())
                    .unwrap();
                counter.fetch_add(bytes, Ordering::Relaxed);
                let block = Bytes::from(vec![fill; CHUNK]);
                let blocks = (0..bytes.div_ceil(CHUNK as u64)).map(move |index| {
                    let length = (bytes - index * CHUNK as u64).min(CHUNK as u64);
                    Ok::<_, std::io::Error>(block.slice(..length as usize))
                });
                Body::from_stream(futures_util::stream::iter(blocks))
            }
        }),
    );
    let master = serve_manager(manager).await?;

    for (step, archive) in [
        ("A parent", &large),
        ("B", &small),
        ("A child", &large),
        ("A new revision", &moved),
        ("B again", &small),
    ] {
        let session = Session {
            client: reqwest::Client::new(),
            master: url::Url::clone(&master),
            token: "fixture".into(),
            attempt: crate::config::id(),
        };
        let root = data.join("runs").join(crate::config::id());
        let before = sent.load(Ordering::Relaxed);
        let started = std::time::Instant::now();
        stage(
            &session,
            &root,
            std::slice::from_ref(archive),
            None,
            true,
            &CancellationToken::new(),
        )
        .await?;
        let elapsed = started.elapsed();
        abandon_stage(&root, None, &session.attempt).await?;
        fs::remove_dir_all(&root)?;
        let cached = Inventory::read(&data).await?;
        println!(
            "{}",
            serde_json::json!({
                "step": step,
                "wallMs": elapsed.as_millis() as u64,
                "downloadedBytes": sent.load(Ordering::Relaxed) - before,
                "cachedBytes": cached.evictable_bytes(),
            })
        );
    }
    Ok(())
}

#[test]
fn starts_reuse_blocks_and_verify_the_complete_zip_before_publication() {
    run_child("delta_child", &staging_tempdir(), CHILD_WATCHDOG);
}

#[tokio::test]
#[ignore = "isolated native archive stage child"]
async fn delta_child() -> Result<()> {
    let (data, state) = native_node()?;
    fs::create_dir(data.join("runs"))?;
    fs::write(
        state.join("native-active-allowances-only"),
        crate::nodes::component_runtime(),
    )?;
    let _available = staging_controller(&state, 512 * disk::MIB)?;
    let directory = data.join("project-archives");
    fs::create_dir(&directory)?;
    let mut bytes = vec![0; 16 * 1024 * 1024];
    let old = Archive {
        hash: blake3::hash(&bytes).to_string(),
        bytes: bytes.len() as u64,
        ..partrest_archive()
    };
    let initial = Bytes::copy_from_slice(&bytes);
    let initial_manager = Router::new().route(
        "/internal/node-workspace/{attempt}/archive",
        post(move || async move { initial }),
    );
    let initial_session = Session {
        client: reqwest::Client::new(),
        master: serve_manager(initial_manager).await?,
        token: "fixture".into(),
        attempt: crate::config::id(),
    };
    stage(
        &initial_session,
        &data.join("runs").join(crate::config::id()),
        std::slice::from_ref(&old),
        None,
        false,
        &CancellationToken::new(),
    )
    .await?;
    assert!(old.path(&data).is_file());
    assert!(Catalog::load(&directory).is_none());

    bytes[0] = 1;
    let new = Archive {
        hash: blake3::hash(&bytes).to_string(),
        revision: "c".repeat(40),
        ..old.clone()
    };
    let source = data.join("source");
    fs::write(&source, &bytes)?;
    let previous = old.path(&data);
    let expected = new.hash.clone();
    let requests = Arc::new(AtomicU64::new(0));
    let calls = requests.clone();
    let manager = Router::new().route(
        "/internal/node-workspace/{attempt}/archive",
        post(move |axum::Json(selection): axum::Json<Value>| {
            calls.fetch_add(1, Ordering::Relaxed);
            let reply = if let Some(hashes) = selection["blocksV1"].as_array() {
                assert_eq!(hashes.len(), 2);
                // The second start loses the backing archive after offering it.
                if selection["hash"] == expected {
                    fs::remove_file(&previous).unwrap();
                }
                delta::response(fs::File::open(&source).unwrap(), hashes).unwrap()
            } else {
                assert_eq!(selection["offset"], 8 * disk::MIB);
                let suffix = fs::read(&source).unwrap().split_off(8 * disk::MIB as usize);
                ([(ARCHIVE_OFFSET, "8388608")], suffix).into_response()
            };
            async move { reply }
        }),
    );
    let master = serve_manager(manager).await?;
    let stop = CancellationToken::new();
    for correct in [false, true] {
        let session = Session {
            client: reqwest::Client::new(),
            master: master.clone(),
            token: "fixture".into(),
            attempt: crate::config::id(),
        };
        let root = data.join("runs").join(crate::config::id());
        let mut wanted = new.clone();
        if !correct {
            wanted.hash = "f".repeat(64);
        }
        let result = stage(
            &session,
            &root,
            std::slice::from_ref(&wanted),
            None,
            true,
            &stop,
        )
        .await;
        if correct {
            result?;
            assert_eq!(requests.load(Ordering::Relaxed), 3);
            assert!(fs::read(wanted.path(&data))? == bytes);
        } else {
            assert_eq!(
                result.unwrap_err().message,
                "Project archive checksum mismatch."
            );
            assert!(!wanted.path(&data).exists());
            assert!(parts(&data).is_empty());
        }
    }
    Ok(())
}

#[tokio::test]
async fn large_verified_zip_can_be_pinned_without_retaining_a_cache_copy() -> Result<()> {
    let root = tempfile::tempdir()?;
    let data = root.path();
    let mut pins = StagePins {
        directory: data.join("pins"),
        created: Vec::new(),
    };
    fs::create_dir(&pins.directory)?;
    let source = data.join("staged");
    let archive = Archive {
        bytes: 2560 * disk::MIB,
        ..partrest_archive()
    };
    let previous = Archive {
        hash: "c".repeat(64),
        bytes: 4,
        ..archive.clone()
    };
    fs::create_dir(data.join("project-archives"))?;
    fs::write(previous.path(data), b"base")?;
    delta::remember(data, &previous);
    fs::File::create(&source)?.set_len(archive.bytes)?;
    publish_staged(
        data,
        &source,
        &[&archive],
        Usable::of_node(50 * 1024 * disk::MIB),
        &mut pins,
        &CancellationToken::new(),
    )
    .await?;
    fs::remove_file(source)?;
    assert!(!archive.path(data).exists());
    assert!(
        Basis::find(data, &archive, &CancellationToken::new())
            .await
            .is_some()
    );
    let path = pin(&pins.directory, &archive);
    assert_eq!(path.metadata()?.len(), archive.bytes);
    drop(pins);
    assert!(!path.exists());
    Ok(())
}
