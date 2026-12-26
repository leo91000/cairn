use crate::common::run_fixture::DbRunFixture;

use crate::common;

use cairn_installation::{config::MAIN_AGENT_ID, service::Service, store::Store};
use serde_json::json;
use std::{collections::HashSet, time::Duration};

#[tokio::test]
async fn an_idle_scheduler_pass_does_not_wake_live_subscribers() {
    let root = tempfile::TempDir::new().unwrap();
    let mut service = Service::new(common::config(root.path())).await.unwrap();
    common::reconfigure(&mut service, |_| {}).await;
    service
        .chat_create(json!({ "agentId": MAIN_AGENT_ID }))
        .await
        .unwrap();
    let changes = service.store.subscribe();

    service.chat_tick(&HashSet::new()).await.unwrap();

    assert!(
        !changes.has_changed().unwrap(),
        "An idle chat pass must not trigger another full read for every live UI subscriber"
    );
    service.shutdown.cancel();
}

#[tokio::test]
async fn idle_chats_without_wakeups_do_not_need_the_writer() {
    for (status, paused) in [("failed", true), ("cancelled", true), ("succeeded", false)] {
        let root = tempfile::TempDir::new().unwrap();
        let service = Service::new(common::config(root.path())).await.unwrap();
        service
            .store
            .transaction(move |db| {
                db.save_conversation_boundary(&json!({
                    "id": "chat",
                    "paused": paused,
                    "wakeup": null,
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": "chat",
                    "status": status,
                    "createdAt": 0,
                }))?;
                db.put_message(&json!({
                    "id": "history",
                    "chatId": "chat",
                    "status": "delivered",
                    "text": "Already delivered",
                }))?;
                Ok(())
            })
            .await
            .unwrap();
        let before = service.store.conversation_boundary("chat").await.unwrap();
        let mut changes = service.store.subscribe();
        changes.borrow_and_update();

        // Occupy the writer, without holding a SQLite transaction or any reader.
        let (entered, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let store = service.store.clone();
        let writer = tokio::spawn(async move {
            store
                .write(move |_| {
                    entered.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(10)).unwrap();
                    Ok(())
                })
                .await
        });
        ready.await.unwrap();

        let ticks = tokio::time::timeout(Duration::from_secs(1), async {
            for _ in 0..10 {
                service.chat_tick(&HashSet::new()).await.unwrap();
            }
        })
        .await;

        release.send(()).unwrap();
        writer.await.unwrap().unwrap();
        assert!(ticks.is_ok(), "{status}: idle ticks waited for the writer");
        assert_eq!(
            service.store.conversation_boundary("chat").await.unwrap(),
            before
        );
        assert!(!changes.has_changed().unwrap());
        service.shutdown.cancel();
    }
}

#[tokio::test]
async fn input_committed_after_an_idle_pass_is_admitted_once_the_worker_releases_the_chat() {
    for status in ["queued", "sending"] {
        let root = tempfile::TempDir::new().unwrap();
        common::managed_codex_home(&root.path().join("home"));
        let service = Service::new(cairn_installation::config::Config {
            runner_url: "http://unused-runner:4311".into(),
            ..common::config(root.path())
        })
        .await
        .unwrap();
        let chat = cairn_installation::config::id();
        let message = cairn_installation::config::id();
        common::add_run(
            &service.store,
            &json!({
                "chatId": chat,
                "status": "succeeded",
                "createdAt": 0,
                "snapshot": {},
            }),
        )
        .await;

        common::set_checkpoint(
            &service.store,
            &chat,
            json!({ "completed": true, "launched": true }),
        )
        .await;

        let pending = json!({
            "chatId": chat,
            "id": message,
            "text": "Follow up",
            "status": status,
        });
        let (entered, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let store = service.store.clone();
        let writer = tokio::spawn(async move {
            store
                .transaction(move |db| {
                    db.put_message(&pending)?;
                    entered.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(10)).unwrap();
                    Ok(())
                })
                .await
        });
        ready.await.unwrap();

        // The uncommitted input is invisible to this pass and must not block it.
        let tick =
            tokio::time::timeout(Duration::from_secs(1), service.chat_tick(&HashSet::new())).await;
        release.send(()).unwrap();
        writer.await.unwrap().unwrap();
        tick.unwrap().unwrap();

        service
            .chat_tick(&HashSet::from([chat.clone()]))
            .await
            .unwrap();
        assert_eq!(
            service.store.run(&chat).await.unwrap()["status"],
            "succeeded"
        );
        service.chat_tick(&HashSet::new()).await.unwrap();
        let run = service.store.run(&chat).await.unwrap();
        assert_eq!(run["status"], "queued", "{status}");
        assert_eq!(run["chatExecution"]["messageId"], message);
        service.shutdown.cancel();
    }
}

#[tokio::test]
async fn an_idle_tick_does_not_lose_a_concurrently_committed_wakeup() {
    let root = tempfile::TempDir::new().unwrap();
    let service = Service::new(common::config(root.path())).await.unwrap();
    service
        .store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({ "id": "chat", "paused": true }))?;
            db.add_run_fixture(&json!({
                "chatId": "chat",
                "status": "failed",
                "createdAt": 0,
            }))?;
            Ok(())
        })
        .await
        .unwrap();

    let (entered, ready) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let store = service.store.clone();
    let writer = tokio::spawn(async move {
        store
            .write(move |db| {
                entered.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(10)).unwrap();
                let mut chat = db.conversation_boundary("chat")?.unwrap();
                chat["wakeup"] =
                    serde_json::to_value(common::run_fixture::complete_wakeup_fixture(&json!({
                        "id": "concurrent-wakeup", "createdAt": cairn_installation::config::now(),
                        "wakeAt": cairn_installation::config::now() + 3600000,
                    })))?;
                chat["title"] = "Concurrent edit".into();
                db.save_conversation_boundary(&chat)
            })
            .await
    });
    ready.await.unwrap();

    // The pending writer adds the wakeup after the idle tick's read.
    let tick =
        tokio::time::timeout(Duration::from_secs(1), service.chat_tick(&HashSet::new())).await;
    release.send(()).unwrap();
    writer.await.unwrap().unwrap();
    tick.unwrap().unwrap();
    assert!(
        service
            .store
            .conversation_boundary("chat")
            .await
            .unwrap()
            .unwrap()["wakeup"]
            .is_object()
    );

    service.chat_tick(&HashSet::new()).await.unwrap();

    let chat = service
        .store
        .conversation_boundary("chat")
        .await
        .unwrap()
        .unwrap();
    assert!(chat["wakeup"].is_null());
    assert_eq!(chat["title"], "Concurrent edit");
    assert_eq!(chat["paused"], true);
    service.shutdown.cancel();
}

/// Local actor/SQLite measurements; fresh connections do not evict the OS cache.
#[tokio::test]
#[ignore = "explicit F22 local scheduler measurements"]
async fn measure_failed_paused_scheduler() {
    use std::time::Instant;

    fn median(mut samples: Vec<f64>) -> f64 {
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    }

    fn cpu_seconds() -> f64 {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        assert_eq!(
            unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) },
            0
        );
        let usage = unsafe { usage.assume_init() };
        (usage.ru_utime.tv_sec + usage.ru_stime.tv_sec) as f64
            + (usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) as f64 / 1_000_000.0
    }

    for status in ["failed", "cancelled"] {
        let root = tempfile::TempDir::new().unwrap();
        let service = Service::new(common::config(root.path())).await.unwrap();
        let mut chat = service
            .store
            .transaction(move |db| {
                let chat = db.save_conversation_boundary(&json!({
                    "id": "chat",
                    "paused": true,
                    "wakeup": null,
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": "chat",
                    "status": status,
                    "createdAt": 0,
                }))?;
                assert_eq!(db.run_state("chat")?.unwrap().status.as_str(), status);
                Ok(chat)
            })
            .await
            .unwrap();

        let before_cpu = cpu_seconds();
        let mut warm = Vec::new();
        let mut cold = Vec::new();
        let mut writes = Vec::new();
        let mut ticks = Vec::new();
        for _ in 0..50 {
            let start = Instant::now();
            service.store.conversation_boundary("chat").await.unwrap();
            warm.push(start.elapsed().as_secs_f64() * 1000.0);

            let reopened = Store::open(&service.config.data_dir).unwrap();
            let start = Instant::now();
            reopened.conversation_boundary("chat").await.unwrap();
            cold.push(start.elapsed().as_secs_f64() * 1000.0);
            drop(reopened);

            let start = Instant::now();
            chat = service
                .store
                .save_conversation_boundary(chat.clone())
                .await
                .unwrap();
            writes.push(start.elapsed().as_secs_f64() * 1000.0);

            let start = Instant::now();
            service.chat_tick(&HashSet::new()).await.unwrap();
            ticks.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        println!(
            "{}",
            json!({
                "status": status,
                "chatEncodedBytes": serde_json::to_vec(&chat).unwrap().len(),
                "warmReadMedianMs": median(warm),
                "coldConnectionReadMedianMs": median(cold),
                "writeMedianMs": median(writes),
                "tickMedianMs": median(ticks),
                "cpuSeconds": cpu_seconds() - before_cpu,
            })
        );
        assert_eq!(
            service.store.conversation_boundary("chat").await.unwrap(),
            Some(chat)
        );
        service.shutdown.cancel();
    }
}

#[tokio::test]
async fn a_zero_row_delete_after_a_real_write_does_not_notify_again() {
    let root = tempfile::TempDir::new().unwrap();
    let store = Store::open(root.path()).unwrap();
    let mut changes = store.subscribe();
    store.set("existing", json!(true), None).await.unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();

    store.delete("absent").await.unwrap();

    assert!(!changes.has_changed().unwrap());
    assert_eq!(store.kv("existing").await.unwrap(), Some(json!(true)));
}

#[tokio::test]
async fn cancelling_a_writer_caller_still_notifies_after_its_commit() {
    let root = tempfile::TempDir::new().unwrap();
    let store = Store::open(root.path()).unwrap();
    let mut changes = store.subscribe();
    let (entered, ready) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let writer = store.clone();
    let caller = tokio::spawn(async move {
        writer
            .transaction(move |db| {
                db.set("committed", &json!(true), None)?;
                entered.send(()).unwrap();
                wait.recv().unwrap();
                Ok(())
            })
            .await
    });
    ready.await.unwrap();
    assert!(
        !changes.has_changed().unwrap(),
        "The transaction is not committed yet"
    );
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();

    tokio::time::timeout(Duration::from_secs(1), changes.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(store.kv("committed").await.unwrap(), Some(json!(true)));
}

#[tokio::test]
async fn rolled_back_state_and_events_never_publish_a_store_revision() {
    let root = tempfile::TempDir::new().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.add_run_fixture(&json!({"id": "run", "taskId": "task", "status": "running"}))?;
            Ok(())
        })
        .await
        .unwrap();
    let changes = store.subscribe();
    let result = store
        .transaction(|db| {
            db.change_run(
                "run",
                cairn_installation::runs::RunChanges {
                    session_id: Some(Some("must-roll-back".into())),
                    ..Default::default()
                },
            )?;
            db.event("run", &cairn_contracts::EventKind::TurnStarted, "", None)?;
            Err::<(), _>(cairn_installation::error::Error::conflict(
                "Abort publication",
            ))
        })
        .await;
    assert!(result.is_err());
    assert!(!changes.has_changed().unwrap());
    assert!(store.run_state("run").await.unwrap().session_id.is_none());
    assert!(
        store
            .read(|db| db.event_page("run", 0, 100))
            .await
            .unwrap()
            .is_empty()
    );
    store.transaction(|_| Ok(())).await.unwrap();
    assert!(!changes.has_changed().unwrap());
    store
        .transaction(|db| {
            db.change_run(
                "run",
                cairn_installation::runs::RunChanges {
                    session_id: Some(Some("committed".into())),
                    ..Default::default()
                },
            )?;
            db.event("run", &cairn_contracts::EventKind::TurnStarted, "", None)
        })
        .await
        .unwrap();
    assert!(changes.has_changed().unwrap());
    assert_eq!(
        store.run_state("run").await.unwrap().session_id.as_deref(),
        Some("committed")
    );
    assert_eq!(
        store
            .read(|db| db.event_page("run", 0, 100))
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn a_caught_transition_rollback_only_notifies_for_retained_work() {
    let root = tempfile::TempDir::new().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.add_run_fixture(&json!({"id": "run", "taskId": "task", "status": "running"}))?;
            Ok(())
        })
        .await
        .unwrap();
    let mut changes = store.subscribe();
    for retain_event in [false, true] {
        store
            .transaction(move |db| {
                let rejected = db.change_run(
                    "run",
                    cairn_installation::runs::RunChanges {
                        session_id: Some(Some("discarded".into())),
                        boundary: Some(json!({"status": "failed"})),
                        ..Default::default()
                    },
                );
                assert!(rejected.is_err());
                if retain_event {
                    db.event("run", &cairn_contracts::EventKind::TurnStarted, "", None)?;
                }
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(changes.has_changed().unwrap(), retain_event);
        assert!(store.run_state("run").await.unwrap().session_id.is_none());
        changes.borrow_and_update();
    }
    assert_eq!(
        store
            .read(|db| db.event_page("run", 0, 100))
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn a_rejected_message_attachment_write_restores_the_message_and_publishes_no_change() {
    let root = tempfile::tempdir().unwrap();
    let store = cairn_installation::store::Store::open(root.path()).unwrap();
    store.transaction(|db| {
        db.save_conversation(&serde_json::from_value(serde_json::json!({"id":"chat"}))?)?;
        db.put_message(&serde_json::json!({
            "id":"message", "chatId":"chat", "text":"initial",
            "attachments":[{"id":"attachment", "chatId":"chat", "name":"file.txt", "size":10, "mediaType":"text/plain", "kind":"file", "digest":"digest", "createdAt":1}],
        }))?;
        Ok(())
    }).await.unwrap();
    let before = store.revision();
    store
        .transaction(|db| {
            let mut message = db.conversation_message("chat", "message")?.unwrap();
            message.text = "must roll back".into();
            let duplicate = message.attachments[0].clone();
            message.attachments.push(duplicate);
            assert!(db.save_message(&message).is_err());
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(store.revision(), before);
    store
        .read(|db| {
            let message = db.conversation_message("chat", "message")?.unwrap();
            assert_eq!(message.text, "initial");
            assert_eq!(message.attachments.len(), 1);
            Ok(())
        })
        .await
        .unwrap();
}
