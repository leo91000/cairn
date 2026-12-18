use super::*;

#[test]
fn list_frames_bound_encoded_bytes_even_for_fewer_than_256_changes() {
    let rows: Vec<_> = (0..200)
        .map(|id| serde_json::json!({"id": id.to_string(), "wait": "x".repeat(42 * 1024)}))
        .collect();
    let changes = ChatChanges::between(&[], &rows).unwrap();
    assert!(requires_list_pages(changes.upserts.len(), &changes).unwrap());
    assert!(requires_list_pages(rows.len(), &rows).unwrap());
    assert!(!requires_list_pages(1, &&rows[..1]).unwrap());

    let mut offset = 0;
    while offset < rows.len() {
        let end = list_page_end(&rows, offset).unwrap();
        assert!(end > offset);
        assert!(serde_json::to_vec(&rows[offset..end]).unwrap().len() <= LIST_PAGE_BYTES);
        offset = end;
    }
}

#[tokio::test]
async fn one_oversized_row_is_split_without_losing_unicode_or_neighboring_rows() {
    let rows = vec![
        serde_json::json!({"id": "first"}),
        serde_json::json!({"id": "large", "wait": "界🚀\"\\".repeat(800_000)}),
        serde_json::json!({"id": "last"}),
    ];
    let mut pages = ListPages {
        rows: Some(Arc::new(rows.clone())),
        commit: Some(Commit::Inline(Event::default().event("batch").data("done"))),
        ..Default::default()
    };
    let mut decoded = Vec::new();
    let mut fragments = Vec::new();
    while let Some(event) = pages.next().unwrap() {
        let response =
            Sse::new(futures_util::stream::once(async { Ok::<_, Error>(event) })).into_response();
        let body = axum::body::to_bytes(response.into_body(), LIST_PAGE_BYTES + 64)
            .await
            .unwrap();
        let frame = std::str::from_utf8(&body).unwrap();
        if frame.starts_with("event: batch") {
            assert!(decoded == rows);
            assert!(pages.next().unwrap().is_none());
            return;
        }
        let data = frame
            .strip_prefix("event: list-page\ndata: ")
            .unwrap()
            .trim_end();
        assert!(data.len() <= LIST_PAGE_BYTES);
        let page: Value = serde_json::from_str(data).unwrap();
        if let Some(items) = page.as_array() {
            assert!(fragments.is_empty());
            decoded.extend_from_slice(items);
        } else {
            assert_eq!(page["index"], fragments.len());
            fragments.push(page["data"].as_str().unwrap().to_owned());
            if page["last"] == true {
                assert!(fragments.len() > 2);
                decoded.push(serde_json::from_str(&fragments.concat()).unwrap());
                fragments.clear();
            }
        }
    }
    panic!("missing list commit");
}

#[tokio::test]
async fn the_combined_detail_and_list_or_delta_share_one_frame_budget() {
    let chat = serde_json::json!({"id": "large", "wait": "a".repeat(4_080_000)});
    for batch in [
        serde_json::json!({"state": {"chat": chat, "chats": [chat]}}),
        serde_json::json!({"state": {"chat": chat}, "chatChanges": {"upserts": [chat]}}),
    ] {
        let mut pages = ListPages {
            commit: Some(Commit::new(&batch, 42, true).unwrap()),
            ..Default::default()
        };
        let mut parts = Vec::new();
        let mut committed = false;
        while let Some(event) = pages.next().unwrap() {
            assert!(!committed);
            let response = Sse::new(futures_util::stream::once(async { Ok::<_, Error>(event) }))
                .into_response();
            let body = axum::body::to_bytes(response.into_body(), LIST_PAGE_BYTES + 64)
                .await
                .unwrap();
            let frame = std::str::from_utf8(&body).unwrap();
            assert!(frame.starts_with("event: batch"));
            let data = frame
                .lines()
                .find_map(|line| line.strip_prefix("data: "))
                .unwrap();
            assert!(data.len() <= LIST_PAGE_BYTES);
            let part: Value = serde_json::from_str(data).unwrap();
            assert_eq!(part["index"], parts.len());
            committed = part["last"].as_bool().unwrap();
            assert_eq!(frame.lines().any(|line| line == "id: 42"), committed);
            parts.push(part["data"].as_str().unwrap().to_owned());
        }
        assert!(committed && parts.len() > 1);
        assert!(serde_json::from_str::<Value>(&parts.concat()).unwrap() == batch);
    }
}

#[test]
fn a_reference_invalidates_the_streamed_reply_baseline() {
    let card = |revision: i64, text: &str| -> TimelineEntry {
        serde_json::from_value(serde_json::json!({
            "id": "message:1:a", "chatId": "run", "position": 1, "revision": revision,
            "source": revision, "turn": 1, "attempt": 0, "createdAt": 1, "updatedAt": revision,
            "content": {"kind": "agentMessage", "itemId": "a", "text": text, "state": "running"}
        }))
        .unwrap()
    };
    let mut replies = Replies::default();
    replies.encode(vec![card(1, "before")], false);
    replies.forget(&[LargeTimelineReference {
        snapshot: card(2, ""),
    }]);
    assert!(matches!(
        replies
            .encode(vec![card(3, "before changed")], false)
            .as_slice(),
        [TimelineChange::Upsert { .. }]
    ));
}

#[tokio::test]
#[ignore = "explicit conversation list and live-page read measurements"]
async fn measure_conversation_reads_by_count_and_snapshot_size() {
    use serde_json::json;

    fn cpu_micros() -> u128 {
        let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
        // SAFETY: a successful clock_gettime initializes the supplied timespec.
        assert_eq!(
            unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, time.as_mut_ptr()) },
            0
        );
        // SAFETY: the successful call above initialized every field.
        let time = unsafe { time.assume_init() };
        time.tv_sec as u128 * 1_000_000 + time.tv_nsec as u128 / 1_000
    }

    for count in [1, 100, 300] {
        for kib in [0, 128, 512] {
            let root = tempfile::tempdir().unwrap();
            let store = crate::store::Store::open(root.path()).unwrap();
            let snapshot = cairn_contracts::ConversationSnapshot {
                native_configuration: None,
                task: serde_json::from_value(json!({
                    "id": "00000000-0000-4000-8000-000000000003",
                    "name": "Measured task", "prompt": "Measured prompt",
                    "agentId": crate::config::MAIN_AGENT_ID,
                }))
                .unwrap(),
                agent: serde_json::from_value(json!({
                    "id": crate::config::MAIN_AGENT_ID, "name": "Measured agent",
                    "revision": "measured", "createdAt": 0,
                    "instructions": "x".repeat(kib * 1024),
                    "access": cairn_contracts::AccessPolicy::default(),
                    "exclusiveNodes": [], "plugins": [],
                }))
                .unwrap(),
                project: None,
                projects: vec![],
                available_projects: vec![],
                skills: vec![],
                delegation: None,
            };
            store
                .transaction(move |db| {
                    for index in 0..count {
                        let chat = format!("chat-{index}");
                        db.save_conversation_boundary(&json!({
                            "id": chat, "title": "Measured conversation",
                            "agentId": crate::config::MAIN_AGENT_ID,
                        }))?;
                        let state = serde_json::from_value(json!({
                            "chatId": chat, "status": "running",
                        }))?;
                        db.admit_run(&state, Some(&snapshot), &json!({}))?;
                        db.event(
                            &chat,
                            &cairn_contracts::EventKind::Output,
                            "Measured output",
                            None,
                        )?;
                    }
                    Ok(())
                })
                .await
                .unwrap();

            let path = root.path().join("manager.db");
            let connection = rusqlite::Connection::open(&path).unwrap();
            let db = Db(&connection);
            let snapshot_bytes: i64 = connection
                .query_row(
                    "SELECT length(CAST(snapshot AS BLOB)) FROM conversation_snapshots WHERE chat_id='chat-0'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            let list_scope = Scope::new("", "measured-account");
            let lists = ConversationLists::default();
            let mut scope = Scope::new("chat-0", "measured-account");

            for operation in ["list_rebuild", "live_page", "live_page_cached_list"] {
                scope.with_list = operation == "live_page_cached_list";
                lists.get(&db, &list_scope, 1).unwrap();
                let read = |connection: &rusqlite::Connection| {
                    let transaction = connection.unchecked_transaction().unwrap();
                    let db = Db(&transaction);
                    if operation == "list_rebuild" {
                        return serde_json::to_vec(&conversations(&db, &list_scope).unwrap())
                            .unwrap()
                            .len();
                    }
                    let page = read_page(
                        &db,
                        &scope,
                        Request {
                            after: 0,
                            expected: None,
                            window: true,
                            recent: false,
                            resume: true,
                        },
                        &lists,
                        1,
                        None,
                    )
                    .unwrap();
                    // Include state serialization, as on the first live response.
                    // SSE framing and event serialization are outside this measurement.
                    assert_eq!(page.events.len(), 1);
                    serde_json::to_vec(&page.state).unwrap().len()
                };
                // A fresh private SQLite page cache; the host's OS cache stays warm.
                let measured_connection = rusqlite::Connection::open_with_flags(
                    &path,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX
                        | rusqlite::OpenFlags::SQLITE_OPEN_PRIVATE_CACHE,
                )
                .unwrap();
                let first = Instant::now();
                let encoded_bytes = read(&measured_connection);
                let sqlite_cold_us = first.elapsed().as_micros();
                let mut warm_us = Vec::new();
                let cpu = cpu_micros();
                for _ in 0..16 {
                    let started = Instant::now();
                    assert_eq!(
                        std::hint::black_box(read(&measured_connection)),
                        encoded_bytes
                    );
                    warm_us.push(started.elapsed().as_micros());
                }
                let warm_cpu_us = cpu_micros() - cpu;
                warm_us.sort_unstable();
                println!(
                    "conversation_read_measurement {}",
                    json!({
                        "operation": operation, "conversations": count,
                        "snapshot_bytes": snapshot_bytes, "encoded_state_or_list_bytes": encoded_bytes,
                        "sqlite_cold_us": sqlite_cold_us, "warm_median_us": warm_us[8],
                        "warm_min_us": warm_us[0], "warm_max_us": warm_us[15],
                        "warm_cpu_us": warm_cpu_us, "samples": warm_us.len(),
                        "database_bytes": std::fs::metadata(&path).unwrap().len(),
                        "wal_bytes": std::fs::metadata(path.with_extension("db-wal")).map_or(0, |file| file.len()),
                    })
                );
            }
        }
    }
}

#[test]
fn a_streaming_reply_resends_non_text_changes_whole() {
    let reply = |revision: i64, text: &str, echo: bool| TimelineEntry {
        id: "message:1:a".into(),
        chat_id: "run".into(),
        position: 1,
        revision,
        source: revision,
        turn: 1,
        attempt: 1,
        created_at: 1,
        updated_at: revision,
        content: TimelineContent::AgentMessage {
            item_id: "a".into(),
            text: text.into(),
            state: TimelineState::Running,
            via: None,
            echo,
        },
    };
    let mut replies = Replies::default();
    assert!(matches!(
        replies.encode(vec![reply(1, "One", false)], false)[0],
        TimelineChange::Upsert { .. }
    ));
    assert!(matches!(
        replies.encode(vec![reply(2, "One two", false)], false)[0],
        TimelineChange::Append { .. }
    ));
    assert!(matches!(
        replies.encode(vec![reply(3, "One two!", true)], false)[0],
        TimelineChange::Upsert { .. }
    ));
}

#[tokio::test]
async fn list_cache_coalesces_revisions_and_preserves_account_and_external_refreshes() {
    let root = tempfile::tempdir().unwrap();
    let _store = crate::store::Store::open(root.path()).unwrap();
    let connection = rusqlite::Connection::open(root.path().join("manager.db")).unwrap();
    let db = Db(&connection);
    db.save_conversation_boundary(&serde_json::json!({ "id": "chat", "title": "before" }))
        .unwrap();
    let lists = ConversationLists::default();
    let scope = Scope::new("", "first-account");
    let frozen = Instant::now();
    let clock = || frozen;
    let (initial, deadline) = lists.get_with_clock(&db, &scope, 1, clock).unwrap();
    assert!(deadline.is_none());
    assert_eq!(initial[0]["title"], "before");
    db.0.execute("UPDATE conversations SET title='after' WHERE id='chat'", [])
        .unwrap();
    let (coalesced, deadline) = lists.get_with_clock(&db, &scope, 2, clock).unwrap();
    assert_eq!(coalesced[0]["title"], "before");
    assert!(deadline.is_some());
    let other = Scope::new("", "second-account");
    assert_eq!(
        lists.get_with_clock(&db, &other, 2, clock).unwrap().0[0]["title"],
        "after"
    );
    lists
        .cache
        .lock()
        .unwrap()
        .get_mut(&scope.account)
        .unwrap()
        .built_at -= LIST_INTERVAL;
    let (fresh, deadline) = lists.get_with_clock(&db, &scope, 2, clock).unwrap();
    assert_eq!(fresh[0]["title"], "after");
    assert!(deadline.is_none());
    db.0.execute(
        "UPDATE conversations SET title='external' WHERE id='chat'",
        [],
    )
    .unwrap();
    assert_eq!(
        lists.get_with_clock(&db, &scope, 2, clock).unwrap().0[0]["title"],
        "after"
    );
    lists.invalidate(&scope.account);
    assert_eq!(
        lists.get_with_clock(&db, &scope, 2, clock).unwrap().0[0]["title"],
        "external"
    );
}

#[tokio::test]
async fn concurrent_list_subscribers_share_one_rebuild_without_blocking_sqlite_actors() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    let lists = Arc::new(ConversationLists::default());
    let mut readers = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let store = store.clone();
        let lists = lists.clone();
        readers.spawn(async move {
            let scope = Scope::new("", "same-account");
            let gate = lists.gate(&scope.account);
            let _permit = gate.lock().await;
            store
                .read(move |db| lists.get(db, &scope, 1))
                .await
                .unwrap();
        });
    }
    while let Some(result) = readers.join_next().await {
        result.unwrap();
    }
    let metrics = lists.metrics.lock().unwrap();
    assert_eq!(metrics.rebuilds, 1);
    assert_eq!(metrics.cache_hits, 7);
}

#[tokio::test]
async fn a_blocked_conversation_read_does_not_block_another_tabs_events() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store.transaction(|db| {
        db.save_conversation_boundary(&serde_json::json!({ "id": "slow" }))?;
        db.put_message(&serde_json::json!({ "id": "message", "chatId": "slow", "text": "body", "status": "queued" }))?;
        db.save_conversation_boundary(&serde_json::json!({ "id": "fast" }))?;
        let state = serde_json::from_value(serde_json::json!({ "chatId": "fast", "status": "running" }))?;
        db.admit_run(&state, None, &serde_json::json!({}))?;
        db.event("fast", &cairn_contracts::EventKind::Output, "new output", None)?;
        Ok(())
    }).await.unwrap();
    let path = root.path().join("manager.db");
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "ALTER TABLE chat_messages RENAME TO retained_messages;
CREATE VIEW chat_messages AS SELECT rowid AS rowid,id,chat_id,revision,
    body_probe(text) AS text,provider,model,reasoning,speed,mode,status,created_at,question_id,plan
    FROM retained_messages;",
        )
        .unwrap();
    let lists = Arc::new(ConversationLists::default());
    let gate = lists.gate("account");
    let permit = gate.clone().lock_owned().await;
    let (blocked_tx, blocked_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let reader_lists = lists.clone();
    let reader_path = path.clone();
    let slow = tokio::task::spawn_blocking(move || {
        let connection = rusqlite::Connection::open(reader_path).unwrap();
        let blocked_tx = std::sync::Mutex::new(Some(blocked_tx));
        connection
            .create_scalar_function(
                "body_probe",
                1,
                rusqlite::functions::FunctionFlags::SQLITE_UTF8,
                move |ctx| {
                    if let Some(tx) = blocked_tx.lock().unwrap().take() {
                        tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                    }
                    ctx.get::<String>(0)
                },
            )
            .unwrap();
        let scope = Scope {
            with_list: true,
            ..Scope::new("slow", "account")
        };
        let tx = connection.unchecked_transaction().unwrap();
        read_page(
            &Db(&tx),
            &scope,
            Request {
                after: 0,
                expected: None,
                window: true,
                recent: false,
                resume: true,
            },
            &reader_lists,
            1,
            Some(permit),
        )
        .unwrap();
    });
    tokio::time::timeout(Duration::from_secs(2), blocked_rx)
        .await
        .unwrap()
        .unwrap();
    let next = tokio::time::timeout(Duration::from_secs(1), gate.lock_owned()).await;
    // Always release the fixture, including when the regression reappears.
    if next.is_err() {
        release_tx.send(()).unwrap();
        slow.await.unwrap();
        panic!("the slow conversation held the account's event reads");
    }
    let permit = next.unwrap();
    let fast = tokio::task::spawn_blocking(move || {
        let connection = rusqlite::Connection::open(path).unwrap();
        connection
            .create_scalar_function(
                "body_probe",
                1,
                rusqlite::functions::FunctionFlags::SQLITE_UTF8,
                |ctx| ctx.get::<String>(0),
            )
            .unwrap();
        let scope = Scope {
            with_list: true,
            ..Scope::new("fast", "account")
        };
        let tx = connection.unchecked_transaction().unwrap();
        read_page(
            &Db(&tx),
            &scope,
            Request {
                after: 0,
                expected: None,
                window: true,
                recent: false,
                resume: true,
            },
            &lists,
            1,
            Some(permit),
        )
        .unwrap()
        .events
    })
    .await;
    release_tx.send(()).unwrap();
    slow.await.unwrap();
    let events = fast.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].text, "new output");
}

#[tokio::test]
async fn opening_window_includes_an_older_active_background_wait_once() {
    use cairn_contracts::{EventKind, NoticeCode, TimelineContent};
    use serde_json::json;

    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({"id": "wait-run"}))?;
            let run = serde_json::from_value(json!({"chatId":"wait-run", "status":"running"}))?;
            db.admit_run(&run, None, &json!({}))?;
            db.event(
                "wait-run",
                &EventKind::TurnWaiting,
                "",
                Some(&json!({"tasks":[{"id":"child","description":"Build"}]})),
            )?;
            for _ in 0..120 {
                db.event("wait-run", &EventKind::Diagnostic, "progress", None)?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let cards = store
        .read(|db| {
            let mut range = CardRange {
                run: "wait-run".into(),
                from: 50,
                upto: 121,
                window: true,
                earlier: true,
                active_wait_pending: true,
                position: 0,
                id: String::new(),
            };
            let mut cards = Vec::new();
            loop {
                let (part, more) = range.read(db)?;
                cards.extend(part);
                if !more {
                    break;
                }
            }
            Ok(cards)
        })
        .await
        .unwrap();
    let waits = cards.iter().filter(|card| matches!(&card.content,
        TimelineContent::Notice { notice } if notice.code == NoticeCode::BackgroundTasks && notice.waiting_since.is_some()
    )).collect::<Vec<_>>();
    assert_eq!(waits.len(), 1);
    assert!(waits[0].position < 50);
}

#[test]
fn oversized_wait_reference_omits_source_owned_tasks_and_ids() {
    let card: TimelineEntry = serde_json::from_value(serde_json::json!({
        "id":"notice:1", "chatId":"run", "position":1, "revision":1, "source":1,
        "turn":0, "attempt":0, "createdAt":1, "updatedAt":1,
        "content":{"kind":"notice", "notice":{
            "code":"backgroundTasks", "state":"info", "prominent":false,
            "tasks":["x".repeat(300_000)], "taskIds":["y".repeat(300_000)], "waitingSince":1
        }}
    }))
    .unwrap();
    let reference = large_reference(card);
    let value = serde_json::to_value(reference).unwrap();
    let notice = &value["snapshot"]["content"]["notice"];
    assert!(notice.get("tasks").is_none());
    assert!(notice.get("taskIds").is_none());
    assert_eq!(notice["waitingSince"], 1);
    assert!(serde_json::to_vec(&value).unwrap().len() < 1024);
}

#[tokio::test]
async fn oversized_wait_reference_rehydrates_task_ids_from_the_source() {
    use cairn_contracts::{EventKind, TimelineContent};
    use serde_json::json;

    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store.transaction(|db| {
        db.save_conversation_boundary(&json!({"id": "large-wait"}))?;
        let run = serde_json::from_value(json!({"chatId":"large-wait", "status":"running"}))?;
        db.admit_run(&run, None, &json!({}))?;
        db.event("large-wait", &EventKind::TurnWaiting, "", Some(&json!({"tasks":[{"id":"y".repeat(300_000), "description":"x".repeat(300_000)}]})))?;
        Ok(())
    }).await.unwrap();
    store
        .read(|db| {
            let card = crate::timeline::active_wait(db, "large-wait")?.unwrap();
            let reference = large_reference(card);
            let restored =
                crate::timeline::snapshot_from_source(db, "large-wait", reference.snapshot)?;
            match restored.content {
                TimelineContent::Notice { notice } => {
                    assert_eq!(notice.tasks, vec!["x".repeat(300_000)]);
                    assert_eq!(notice.task_ids, vec!["y".repeat(300_000)]);
                    assert!(notice.waiting_since.is_some());
                }
                _ => panic!("expected background wait"),
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn oversized_plan_user_reference_restores_provenance_from_source() {
    use cairn_contracts::EventKind;
    use serde_json::json;
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({"id": "large-plan"}))?;
            let run = serde_json::from_value(json!({"chatId":"large-plan", "status":"running"}))?;
            db.admit_run(&run, None, &json!({}))?;
            db.event(
                "large-plan",
                &EventKind::ChatUser,
                "",
                Some(&json!({
                    "messageId":"request", "text":"x".repeat(300_000), "plan":true
                })),
            )?;
            let card = crate::timeline::between_bounded(db, "large-plan", 0, i64::MAX)?
                .0
                .pop()
                .unwrap();
            let reference = large_reference(card);
            assert!(matches!(
                &reference.snapshot.content,
                TimelineContent::UserMessage { plan: false, .. }
            ));
            let restored =
                crate::timeline::snapshot_from_source(db, "large-plan", reference.snapshot)?;
            match restored.content {
                TimelineContent::UserMessage { plan, text, .. } => {
                    assert!(plan);
                    assert_eq!(text.len(), 300_000);
                }
                _ => panic!("expected user message"),
            }
            Ok(())
        })
        .await
        .unwrap();
}

/// Opening a long, tool-heavy conversation transfers summaries, not tool output.
/// Fails when the opening window or an older page outgrows its byte budget.
#[tokio::test]
async fn opening_a_tool_heavy_conversation_stays_within_its_byte_budget() {
    use cairn_contracts::EventKind;
    use serde_json::json;
    use std::io::Write;

    const RUN: &str = "heavy-run";
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let chat: crate::chats::Conversation = serde_json::from_value(json!({
                "id": RUN, "slug": RUN, "title": "Heavy", "agentId": "agent",
                "createdAt": 1, "updatedAt": 1, "revision": "r1",
            }))?;
            db.save_conversation(&chat)?;
            let state = serde_json::from_value(json!({
                "id": RUN, "chatId": RUN, "status": "running",
            }))?;
            db.admit_run(&state, None, &json!({}))?;
            let item = |db: &Db<'_>, kind: EventKind, item: Value| {
                let event = json!({ "type": kind.as_str(), "item": item });
                db.event(RUN, &kind, "", Some(&event))
            };
            let output = "compiling crate\n".repeat(1_000);
            for turn in 0..6 {
                db.event(RUN, &EventKind::ChatUser, &format!("Request {turn}"), None)?;
                db.event(RUN, &EventKind::TurnStarted, "", Some(&json!({"type": "turn.started"})))?;
                for call in 0..60 {
                    let id = format!("cmd-{turn}-{call}");
                    item(db, EventKind::ItemStarted, json!({"id": id, "type": "command_execution", "command": "cargo build", "status": "in_progress"}))?;
                    item(db, EventKind::ItemCompleted, json!({"id": id, "type": "command_execution", "command": "cargo build", "aggregated_output": output, "exit_code": 0, "status": "completed"}))?;
                }
                let agent = format!("agent-{turn}");
                item(db, EventKind::ItemStarted, json!({"id": agent, "type": "subagent", "name": "Reviewer", "prompt": "Review ".repeat(500), "status": "in_progress"}))?;
                for step in 0..100 {
                    item(db, EventKind::ItemCompleted, json!({"id": format!("{agent}-{step}"), "parent_id": agent, "type": "command_execution", "command": "rg todo", "aggregated_output": output, "exit_code": 0, "status": "completed"}))?;
                }
                item(db, EventKind::ItemCompleted, json!({"id": agent, "type": "subagent", "name": "Reviewer", "result": "Looks good. ".repeat(500), "status": "completed"}))?;
                item(db, EventKind::ItemCompleted, json!({"id": format!("reply-{turn}"), "type": "agent_message", "text": "Done."}))?;
                db.event(RUN, &EventKind::TurnCompleted, "", Some(&json!({"type": "turn.completed"})))?;
            }
            Ok(())
        })
        .await
        .unwrap();

    let gzip = |bytes: &[u8]| {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap().len()
    };
    let (window, older, raw) = store
        .read(|db| {
            let window = db.live_window(RUN)?;
            let oldest = window.oldest;
            let window = ui_events(window.events, wire::Shape::Window);
            let older = db.ui_events_before(RUN, oldest)?.events;
            let older = ui_events(older, wire::Shape::Window);
            // The previous opening window: the newest 100 events, whole.
            let (raw, _) = db.events_before(RUN, i64::MAX)?;
            let raw = raw[raw.len().saturating_sub(100)..].to_vec();
            Ok((window, older, raw))
        })
        .await
        .unwrap();
    let window_json = serde_json::to_vec(&window).unwrap();
    let older_json = serde_json::to_vec(&older).unwrap();
    let raw_json = serde_json::to_vec(&raw).unwrap();
    eprintln!(
        "opening window: {} events, {} B ({} B gzip); older page: {} events, {} B ({} B gzip); \
         previous 100-event window: {} B ({} B gzip)",
        window.len(),
        window_json.len(),
        gzip(&window_json),
        older.len(),
        older_json.len(),
        gzip(&older_json),
        raw_json.len(),
        gzip(&raw_json),
    );

    let text = String::from_utf8(window_json.clone()).unwrap();
    assert!(!text.contains("aggregated_output"));
    assert!(
        window
            .iter()
            .any(|event| event.kind.as_str() == wire::FOLDED)
    );
    // Each subagent's steps arrive as its latest step only.
    assert!(
        window
            .iter()
            .filter(|event| event
                .payload
                .as_ref()
                .is_some_and(|payload| payload.get().contains("\"parent_id\"")))
            .count()
            <= 6
    );
    // The window reaches back several requests.
    assert!(
        window
            .iter()
            .filter(|event| event.kind == EventKind::ChatUser)
            .count()
            >= 2
    );
    assert!(window_json.len() <= 64 * 1024, "{} B", window_json.len());
    assert!(gzip(&window_json) <= 8 * 1024);
    assert!(older_json.len() <= 64 * 1024, "{} B", older_json.len());
}

/// Older pages continue below the subagent steps they skip, however many there are.
#[tokio::test]
async fn older_pages_skip_long_runs_of_subagent_steps_in_few_reads() {
    use cairn_contracts::EventKind;
    use serde_json::json;

    const RUN: &str = "steps-run";
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let chat: crate::chats::Conversation = serde_json::from_value(json!({
                "id": RUN, "slug": RUN, "title": "Steps", "agentId": "agent",
                "createdAt": 1, "updatedAt": 1, "revision": "r1",
            }))?;
            db.save_conversation(&chat)?;
            let state = serde_json::from_value(json!({
                "id": RUN, "chatId": RUN, "status": "running",
            }))?;
            db.admit_run(&state, None, &json!({}))?;
            db.event(RUN, &EventKind::ChatUser, "Review everything", None)?;
            for step in 0..10_000 {
                let event = json!({"type": "item.completed", "item": {
                    "id": format!("step-{step}"), "parent_id": "agent",
                    "type": "command_execution", "command": "rg todo", "status": "completed",
                }});
                db.event(RUN, &EventKind::ItemCompleted, "", Some(&event))?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let pages = store
        .read(|db| {
            let (first, _) = event_bounds(db, RUN)?;
            let history = format!("v2:{RUN}:{first}");
            let mut before = i64::MAX;
            let mut pages = 0;
            loop {
                pages += 1;
                let page = history_page(db, RUN, before, &history, true)?;
                if page
                    .events
                    .iter()
                    .any(|event| event.kind == EventKind::ChatUser)
                {
                    return Ok(pages);
                }
                assert!(page.has_older && page.oldest < before);
                before = page.oldest;
            }
        })
        .await
        .unwrap();
    assert!(pages <= 4, "{pages} pages");
}

/// Older pages cut to their byte budget continue at their oldest delivered event.
#[tokio::test]
async fn older_pages_cut_to_their_budget_leave_no_gap() {
    use cairn_contracts::EventKind;
    use serde_json::json;

    const RUN: &str = "large-run";
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    let ids = store
        .transaction(|db| {
            let chat: crate::chats::Conversation = serde_json::from_value(json!({
                "id": RUN, "slug": RUN, "title": "Large", "agentId": "agent",
                "createdAt": 1, "updatedAt": 1, "revision": "r1",
            }))?;
            db.save_conversation(&chat)?;
            let state = serde_json::from_value(json!({
                "id": RUN, "chatId": RUN, "status": "running",
            }))?;
            db.admit_run(&state, None, &json!({}))?;
            // Replies arrive whole: incompressible ones fill the budget in a few events.
            let mut seed = 7_u64;
            for reply in 0..120 {
                let text: String = (0..30_000)
                    .map(|_| {
                        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                        char::from(b'a' + (seed >> 59) as u8)
                    })
                    .collect();
                let event = json!({"type": "item.completed", "item": {
                    "id": format!("reply-{reply}"), "type": "agent_message", "text": text,
                }});
                db.event(RUN, &EventKind::ItemCompleted, "", Some(&event))?;
            }
            Ok(db
                .event_page(RUN, 0, 1000)?
                .into_iter()
                .map(|event| event.id)
                .collect::<Vec<_>>())
        })
        .await
        .unwrap();
    let delivered = store
        .read(|db| {
            let (first, _) = event_bounds(db, RUN)?;
            let history = format!("v2:{RUN}:{first}");
            let mut before = i64::MAX;
            let mut delivered = Vec::new();
            loop {
                let page = history_page(db, RUN, before, &history, true)?;
                assert_eq!(page.oldest, page.events.first().unwrap().id);
                delivered.splice(0..0, page.events.iter().map(|event| event.id));
                if !page.has_older {
                    return Ok(delivered);
                }
                before = page.oldest;
            }
        })
        .await
        .unwrap();
    assert_eq!(delivered, ids);
}

/// An opened folded run read over several pages keeps each call's start, and large
/// events arrive as references within the page size.
#[tokio::test]
async fn opened_folded_runs_keep_starts_across_pages_and_stay_bounded() {
    use cairn_contracts::{EventKind, ReadChatActivityInput};
    use serde_json::json;

    const RUN: &str = "00000000-0000-4000-8000-00000000f01d";
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let chat: crate::chats::Conversation = serde_json::from_value(json!({
                "id": RUN, "slug": RUN, "title": "Fold", "agentId": "agent",
                "createdAt": 1, "updatedAt": 1, "revision": "r1",
            }))?;
            db.save_conversation(&chat)?;
            let state = serde_json::from_value(json!({
                "id": RUN, "chatId": RUN, "status": "running",
            }))?;
            db.admit_run(&state, None, &json!({}))?;
            db.event(
                RUN,
                &EventKind::TurnStarted,
                "",
                Some(&json!({"type": "turn.started"})),
            )?;
            let call = |db: &Db<'_>, kind: EventKind, id: &str, status: &str| {
                let event = json!({"type": kind.as_str(), "item": {
                    "id": id, "type": "reasoning", "text": "x".repeat(200), "status": status,
                }});
                db.event(RUN, &kind, "", Some(&event))
            };
            call(db, EventKind::ItemStarted, "long", "in_progress")?;
            for _ in 0..600 {
                call(db, EventKind::ItemUpdated, "long", "in_progress")?;
            }
            call(db, EventKind::ItemCompleted, "long", "completed")?;
            let plan = json!({"type": "item.completed", "item": {
                "id": "plan", "type": "proposed_plan", "text": "p".repeat(200_000),
            }});
            db.event(RUN, &EventKind::ItemCompleted, "", Some(&plan))?;
            Ok(())
        })
        .await
        .unwrap();
    let pages = store
        .read(|db| {
            let events = db.event_page(RUN, 0, 1000)?;
            let started = events[1].created_at;
            let first = events[events.len() - 2].id;
            let mut after = events[1].id - 1;
            let mut pages = Vec::new();
            loop {
                let input: ReadChatActivityInput = serde_json::from_value(json!({
                    "chatId": RUN, "after": after, "finishedFrom": first,
                }))?;
                let page = activity_page(db, &input)?;
                assert!(crate::validation::encoded_size(&page)? <= PAGE_BYTES + 1024);
                after = page.next_after;
                let more = page.has_more;
                pages.push((page, started));
                if !more {
                    return Ok(pages);
                }
            }
        })
        .await
        .unwrap();
    assert!(pages.len() > 1);
    let events: Vec<_> = pages
        .iter()
        .flat_map(|(page, _)| page.events.clone())
        .collect();
    let started = pages[0].1;
    let call = events
        .iter()
        .find(|event| {
            event
                .payload
                .as_ref()
                .is_some_and(|p| p.get().contains("\"long\""))
        })
        .unwrap();
    let item: Value = serde_json::from_str(call.payload.as_ref().unwrap().get()).unwrap();
    assert_eq!(item["item"]["started_at"], started);
    let plan = events.last().unwrap();
    assert_eq!(
        plan.payload.as_ref().unwrap().get(),
        r#"{"_cairnEventContent":true}"#
    );
}

/// Storage qualification for summarized activity (AGENTS.md): the reference reads the
/// previous wire (raw events, no step index); the candidate reads summarized pages, and
/// opened subagent steps with the schema-44 step index. Run alone: `--ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "local storage measurement for summarized activity"]
fn measure_summarized_activity_storage() {
    use cairn_contracts::EventKind;
    use serde_json::json;
    use std::io::Write;
    use std::time::Instant;

    const RUN: &str = "00000000-0000-4000-8000-00000000ae5d";
    fn cpu_micros() -> u128 {
        let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
        // SAFETY: a successful clock_gettime initializes the supplied timespec.
        assert_eq!(
            unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, time.as_mut_ptr()) },
            0
        );
        // SAFETY: the successful call above initialized every field.
        let time = unsafe { time.assume_init() };
        time.tv_sec as u128 * 1_000_000 + time.tv_nsec as u128 / 1_000
    }
    fn gzip(bytes: &[u8]) -> usize {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap().len()
    }
    fn median(mut samples: Vec<u128>) -> (u128, u128) {
        samples.sort_unstable();
        (
            samples[samples.len() / 2],
            samples[samples.len() * 95 / 100],
        )
    }
    // One turn: a request, 40 commands (start and completion, 8 KiB output each), a
    // subagent with 60 steps of 8 KiB output, a reply and the turn's end.
    // Each event commits on its own, as the writer actor commits them; returns each commit's
    // latency.
    fn turn(connection: &rusqlite::Connection, turn: usize) -> crate::error::Result<Vec<u128>> {
        let latencies = std::cell::RefCell::new(Vec::new());
        let write = |kind: &EventKind, text: &str, payload: Option<&Value>| {
            let started = Instant::now();
            let tx = connection.unchecked_transaction()?;
            Db(&tx).event(RUN, kind, text, payload)?;
            tx.commit()?;
            latencies.borrow_mut().push(started.elapsed().as_micros());
            crate::error::Result::Ok(())
        };
        let output = "compiling crate v0.1.0\n".repeat(360);
        let item = |kind: EventKind, item: Value| {
            let event = json!({ "type": kind.as_str(), "item": item });
            write(&kind, "", Some(&event))
        };
        write(&EventKind::ChatUser, &format!("Request {turn}"), None)?;
        write(
            &EventKind::TurnStarted,
            "",
            Some(&json!({"type": "turn.started"})),
        )?;
        for call in 0..40 {
            let id = format!("cmd-{turn}-{call}");
            item(
                EventKind::ItemStarted,
                json!({"id": id, "type": "command_execution", "command": "cargo build", "status": "in_progress"}),
            )?;
            item(
                EventKind::ItemCompleted,
                json!({"id": id, "type": "command_execution", "command": "cargo build", "aggregated_output": output, "exit_code": 0, "status": "completed"}),
            )?;
        }
        let agent = format!("agent-{turn}");
        item(
            EventKind::ItemStarted,
            json!({"id": agent, "type": "subagent", "name": "Reviewer", "prompt": "Review the change.", "status": "in_progress"}),
        )?;
        for step in 0..60 {
            item(
                EventKind::ItemCompleted,
                json!({"id": format!("{agent}-{step}"), "parent_id": agent, "type": "command_execution", "command": "rg todo", "aggregated_output": output, "exit_code": 0, "status": "completed"}),
            )?;
        }
        item(
            EventKind::ItemCompleted,
            json!({"id": agent, "type": "subagent", "name": "Reviewer", "result": "Looks good.", "status": "completed"}),
        )?;
        item(
            EventKind::ItemCompleted,
            json!({"id": format!("reply-{turn}"), "type": "agent_message", "text": "Done."}),
        )?;
        write(
            &EventKind::TurnCompleted,
            "",
            Some(&json!({"type": "turn.completed"})),
        )?;
        Ok(latencies.into_inner())
    }

    // The wire before summarized activity: every event whole, reply snapshots replaced
    // by their timeline card and very large proposals read apart.
    fn previous_wire(events: Vec<crate::store::Event>) -> Vec<crate::store::Event> {
        events
            .into_iter()
            .filter_map(|mut event| {
                let (reply, covered) = crate::timeline::presentation(&event);
                event.timeline = covered;
                if !reply
                    && crate::validation::encoded_size(&event)
                        .is_ok_and(|size| size > PAGE_BYTES - 1024)
                    && event
                        .payload
                        .as_ref()
                        .is_some_and(|payload| payload.get().contains("\"proposed_plan\""))
                {
                    event.text.clear();
                    event.payload = Some(
                        serde_json::value::to_raw_value(&json!({"_cairnEventContent": true}))
                            .expect("static event reference"),
                    );
                }
                (!reply).then_some(event)
            })
            .collect()
    }

    for reference in [true, false, true, false] {
        let root = tempfile::tempdir().unwrap();
        drop(crate::store::Store::open(root.path()).unwrap());
        let path = root.path().join("manager.db");
        let connection = rusqlite::Connection::open(&path).unwrap();
        if reference {
            connection
                .execute_batch("DROP INDEX events_steps;")
                .unwrap();
        }
        let db = Db(&connection);
        let chat: crate::chats::Conversation = serde_json::from_value(json!({
            "id": RUN, "slug": RUN, "title": "Measure", "agentId": "agent",
            "createdAt": 1, "updatedAt": 1, "revision": "r1",
        }))
        .unwrap();
        db.save_conversation(&chat).unwrap();
        let state =
            serde_json::from_value(json!({"id": RUN, "chatId": RUN, "status": "running"})).unwrap();
        db.admit_run(&state, None, &json!({})).unwrap();

        // Writes: one transaction per event, as the writer actor commits them.
        let mut writes = Vec::new();
        let cpu_before = cpu_micros();
        for n in 0..20 {
            writes.extend(turn(&connection, n).unwrap());
        }
        let write_cpu = cpu_micros() - cpu_before;
        let events: i64 = connection
            .query_row(
                "SELECT count(*) FROM events WHERE chat_id=?",
                [RUN],
                |row| row.get(0),
            )
            .unwrap();
        let file_bytes = std::fs::metadata(&path).unwrap().len()
            + std::fs::metadata(root.path().join("manager.db-wal")).map_or(0, |m| m.len());

        let opening = |db: &Db<'_>| -> Vec<u8> {
            let events = if reference {
                previous_wire(db.raw_live_window(RUN).unwrap().0)
            } else {
                ui_events(db.live_window(RUN).unwrap().events, wire::Shape::Window)
            };
            serde_json::to_vec(&events).unwrap()
        };
        let live = |db: &Db<'_>, after: i64| -> Vec<u8> {
            let events = if reference {
                previous_wire(db.event_batch(RUN, after, 100, 256 * 1024).unwrap())
            } else {
                ui_events(
                    db.ui_event_batch(RUN, after, 100, 256 * 1024).unwrap(),
                    wire::Shape::Live,
                )
            };
            serde_json::to_vec(&events).unwrap()
        };
        let older = |db: &Db<'_>, before: i64| -> Vec<u8> {
            let events = if reference {
                previous_wire(db.events_before(RUN, before).unwrap().0)
            } else {
                ui_events(
                    db.ui_events_before(RUN, before).unwrap().events,
                    wire::Shape::Window,
                )
            };
            serde_json::to_vec(&events).unwrap()
        };
        let sample = |name: &str, read: &dyn Fn(&Db<'_>) -> Vec<u8>| {
            let bytes = read(&Db(&connection));
            let mut warm = Vec::new();
            let cpu_before = cpu_micros();
            for _ in 0..30 {
                let started = Instant::now();
                std::hint::black_box(read(&Db(&connection)));
                warm.push(started.elapsed().as_micros());
            }
            let warm_cpu = (cpu_micros() - cpu_before) / 30;
            let mut cold = Vec::new();
            for _ in 0..10 {
                let fresh = rusqlite::Connection::open(&path).unwrap();
                let started = Instant::now();
                std::hint::black_box(read(&Db(&fresh)));
                cold.push(started.elapsed().as_micros());
            }
            let (warm_p50, warm_p95) = median(warm);
            let (cold_p50, cold_p95) = median(cold);
            eprintln!(
                "{} {name}: {} B ({} B gzip), warm p50 {warm_p50} µs p95 {warm_p95} µs, \
                 cold p50 {cold_p50} µs p95 {cold_p95} µs, CPU {warm_cpu} µs/read",
                if reference { "reference" } else { "candidate" },
                bytes.len(),
                gzip(&bytes),
            );
        };
        // Opening a subagent. The previous wire carried its steps whole in the history: the
        // reference reads them so, without the step index; the candidate reads the pages the
        // endpoint sends, by the index.
        let steps = |db: &Db<'_>| -> Vec<u8> {
            if reference {
                let mut statement =
                    db.0.prepare(
                        "SELECT id,created_at,type,text,payload FROM events WHERE chat_id=?1
                           AND json_extract(payload,'$.item.parent_id')='agent-10' ORDER BY id",
                    )
                    .unwrap();
                let rows: Vec<crate::store::Event> = statement
                    .query_map([RUN], |row| {
                        Ok(crate::store::Event {
                            id: row.get(0)?,
                            created_at: row.get(1)?,
                            kind: EventKind::from_adapter(&row.get::<_, String>(2)?),
                            text: row.get(3)?,
                            payload: row.get::<_, Option<String>>(4)?.map(|payload| {
                                serde_json::value::RawValue::from_string(payload).unwrap()
                            }),
                            display_id: None,
                            chat_id: RUN.to_owned(),
                            timeline: false,
                        })
                    })
                    .unwrap()
                    .collect::<rusqlite::Result<_>>()
                    .unwrap();
                return serde_json::to_vec(&previous_wire(rows)).unwrap();
            }
            let mut after = 0;
            let mut pages = Vec::new();
            loop {
                let input: cairn_contracts::ReadChatActivityInput = serde_json::from_value(
                    json!({"chatId": RUN, "after": after, "parentIds": ["agent-10"]}),
                )
                .unwrap();
                let page = activity_page(db, &input).unwrap();
                after = page.next_after;
                let more = page.has_more;
                pages.push(page);
                if !more {
                    return serde_json::to_vec(&pages).unwrap();
                }
            }
        };
        sample("opening window", &opening);
        sample("subagent steps", &steps);
        sample("live batch", &|db| live(db, events / 2));
        sample("older page", &|db| older(db, events / 2));
        // Building the index when an existing database upgrades.
        if !reference {
            connection
                .execute_batch("DROP INDEX events_steps;")
                .unwrap();
            let started = Instant::now();
            connection
                .execute_batch(
                    "CREATE INDEX IF NOT EXISTS events_steps ON events(chat_id,json_extract(payload,'$.item.parent_id'),id) WHERE json_extract(payload,'$.item.parent_id') IS NOT NULL;",
                )
                .unwrap();
            eprintln!(
                "candidate index build over {events} events: {} µs",
                started.elapsed().as_micros()
            );
        }
        let (write_p50, write_p95) = median(writes);
        eprintln!(
            "{} writes: {events} events in 20 turns, {file_bytes} B on disk, per-event commit \
             p50 {write_p50} µs p95 {write_p95} µs, CPU {} µs/event",
            if reference { "reference" } else { "candidate" },
            write_cpu / events as u128,
        );
    }
}
