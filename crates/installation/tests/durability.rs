use crate::common::run_fixture::DbRunFixture;
use cairn_contracts::EventKind;
use common::AgentFixture;
use common::ChatRunFixture;
use common::McpFixture;
use common::ProjectFixture;

use crate::common;

use cairn_installation::plugins::run_credentials::RunCredentials;
use cairn_installation::{
    config::{MAIN_AGENT_ID, id, now},
    error::{Error, Result},
    execution,
    run_status::RunStatus,
    service::{self, Service},
    store::Store,
    validation::parse,
    vault::Vault,
};
use serde_json::{Value, json};
use std::collections::HashSet;
use tempfile::TempDir;

const COMPLETE: &str = "The requested work is complete.";

/// A finished chat run of case `index`, whose summary may be missing from its events.
fn summarized_run(index: usize, run: &str) -> Value {
    let status = match index {
        3 => RunStatus::Running,
        4 => RunStatus::Failed,
        _ => RunStatus::Succeeded,
    };
    let summary = match index {
        5 => "x".repeat(100_000),
        6 => " \n\t".into(),
        _ => COMPLETE.into(),
    };
    json!({
        "chatId": run,
        "projectId": null,
        "status": status,
        "createdAt": 1,
        "finishedAt": 2,
        "summary": summary,
    })
}

#[tokio::test]
async fn restart_restores_missing_chat_summaries_once_without_repeating_existing_answers() {
    let root = TempDir::new().unwrap();
    let config = common::config(root.path());
    let service = Service::new(config.clone()).await.unwrap();
    let ids = [id(), id(), id(), id(), id(), id(), id()];
    let fixtures = ids.clone();
    service
        .store
        .transaction(move |db| {
            for (index, run_id) in fixtures.iter().enumerate() {
                db.add_run_fixture(&summarized_run(index, run_id))?;
                if index == 1 || index == 2 {
                    let existing = json!({
                        "type": "item.completed",
                        "item": { "id": "existing", "type": "agent_message", "text": format!("{COMPLETE}\n") },
                    });
                    db.event(run_id, &EventKind::ItemCompleted, COMPLETE, Some(&existing))?;
                }
                if index == 5 {
                    let longer = json!({
                        "item": { "type": "agent_message", "text": "x".repeat(100_001) },
                    });
                    db.event(run_id, &EventKind::ItemCompleted, "", Some(&longer))?;
                }
                if index == 2 {
                    db.event(run_id, &EventKind::ChatUser, "Check again", None)?;
                }
            }
            Ok(())
        })
        .await
        .unwrap();
    for _ in 0..2 {
        let restarted = Service::new(config.clone()).await.unwrap();
        restarted.worker.initialize(&restarted).await.unwrap();
        for (index, run_id) in ids.iter().enumerate() {
            let run_id = run_id.clone();
            let events = restarted
                .store
                .read(move |db| db.events_fixture(&run_id, 0, 100))
                .await
                .unwrap();
            let answers = events
                .iter()
                .filter(|e| e["payload"]["item"]["type"] == "agent_message")
                .count();
            assert_eq!(
                answers,
                [1, 1, 2, 0, 0, 1, 0][index],
                "case {index}: missing or duplicated summary"
            );
        }
    }
}

#[tokio::test]
async fn restart_checks_the_whole_latest_turn_when_the_last_item_is_not_the_answer() {
    let root = TempDir::new().unwrap();
    let config = common::config(root.path());
    let service = Service::new(config.clone()).await.unwrap();
    let ids = [id(), id(), id()];
    let fixtures = ids.clone();

    service
        .store
        .transaction(move |db| {
            let [early, legacy, missing] = &fixtures;
            let answer = json!({
                "item": { "type": "agent_message", "text": format!("\t{COMPLETE}\r\n") },
            });

            for chat in &fixtures {
                db.add_run_fixture(&summarized_run(0, chat))?;
                if chat == missing {
                    db.event(chat, &EventKind::ItemCompleted, COMPLETE, Some(&answer))?;
                }
                db.event(chat, &EventKind::ChatUser, "Do work", None)?;
            }

            // Typed messages count even on non-completion events.
            db.event(early, &EventKind::ItemUpdated, "", Some(&answer))?;

            let tool = json!({
                "item": { "type": "command_execution", "text": COMPLETE },
            });
            for _ in 0..6 {
                db.event(early, &EventKind::ItemCompleted, COMPLETE, Some(&tool))?;
                db.event(legacy, &EventKind::ItemCompleted, COMPLETE, Some(&tool))?;
            }

            // Older backups may contain only the completed item's event text.
            db.event(legacy, &EventKind::ItemCompleted, COMPLETE, None)?;
            db.event(missing, &EventKind::ItemCompleted, COMPLETE, Some(&tool))?;

            for chat in &fixtures {
                db.event(chat, &EventKind::TurnCompleted, "", None)?;
                db.event(chat, &EventKind::Status, "succeeded", None)?;
            }
            Ok(())
        })
        .await
        .unwrap();

    for _ in 0..2 {
        let restarted = Service::new(config.clone()).await.unwrap();
        restarted.worker.initialize(&restarted).await.unwrap();
        for (chat, expected) in ids.clone().into_iter().zip([0, 0, 1]) {
            let events = restarted
                .store
                .read(move |db| db.events_fixture(&chat, 0, 100))
                .await
                .unwrap();
            let repairs = events
                .iter()
                .filter(|e| e["payload"]["item"]["recovered"] == true)
                .count();
            assert_eq!(repairs, expected);
        }
    }
}

#[test]
fn weekly_schedules_dst_leap_days_and_day_union_have_explicit_calendar_results() {
    let cases = json!([
        ["0 9 * * 1", "Europe/Paris", "2026-09-11T08:00:00Z"],
        ["30 2 * * *", "Europe/Paris", "2026-03-28T22:00:00Z"],
        ["30 2 * * *", "Europe/Paris", "2026-10-24T22:00:00Z"],
        ["0 * * * *", "America/New_York", "2026-11-01T04:00:00Z"],
        ["0 0 29 2 *", "UTC", "2026-01-01T00:00:00Z"],
        ["15 4 1 * MON", "UTC", "2026-09-11T08:00:00Z"]
    ]);
    let expected: Vec<Vec<&str>> = vec![
        vec![
            "2026-09-14T07:00:00Z",
            "2026-09-21T07:00:00Z",
            "2026-09-28T07:00:00Z",
            "2026-10-05T07:00:00Z",
            "2026-10-12T07:00:00Z",
        ],
        vec![
            "2026-03-29T01:30:00Z",
            "2026-03-30T00:30:00Z",
            "2026-03-31T00:30:00Z",
            "2026-04-01T00:30:00Z",
            "2026-04-02T00:30:00Z",
        ],
        vec![
            "2026-10-25T00:30:00Z",
            "2026-10-26T01:30:00Z",
            "2026-10-27T01:30:00Z",
            "2026-10-28T01:30:00Z",
            "2026-10-29T01:30:00Z",
        ],
        vec![
            "2026-11-01T05:00:00Z",
            "2026-11-01T06:00:00Z",
            "2026-11-01T07:00:00Z",
            "2026-11-01T08:00:00Z",
            "2026-11-01T09:00:00Z",
        ],
        vec![
            "2028-02-29T00:00:00Z",
            "2032-02-29T00:00:00Z",
            "2036-02-29T00:00:00Z",
            "2040-02-29T00:00:00Z",
            "2044-02-29T00:00:00Z",
        ],
        vec![
            "2026-09-14T04:15:00Z",
            "2026-09-21T04:15:00Z",
            "2026-09-28T04:15:00Z",
            "2026-10-01T04:15:00Z",
            "2026-10-05T04:15:00Z",
        ],
    ];
    for (case, expected) in cases.as_array().unwrap().iter().zip(expected) {
        let time = chrono::DateTime::parse_from_rfc3339(case[2].as_str().unwrap())
            .unwrap()
            .timestamp_millis();
        assert_eq!(
            service::next_occurrences(
                case[0].as_str().unwrap(),
                case[1].as_str().unwrap(),
                time,
                5
            )
            .unwrap(),
            expected
                .into_iter()
                .map(|date| chrono::DateTime::parse_from_rfc3339(date)
                    .unwrap()
                    .timestamp_millis())
                .collect::<Vec<_>>(),
            "{case}"
        );
    }
}

#[tokio::test]
async fn restricted_agents_cannot_escalate_projects_skills_or_the_main_policy() {
    let root = TempDir::new().unwrap();
    let config = common::config(root.path());
    tokio::fs::create_dir(&config.home).await.unwrap();
    let s = Service::new(config).await.unwrap();
    let allowed_path = tempfile::tempdir_in(root.path()).unwrap();
    let foreign_path = tempfile::tempdir_in(root.path()).unwrap();
    let project = s
        .project_fixture(
            json!({ "name": "Allowed", "path": allowed_path.path() }),
            None,
        )
        .await
        .unwrap();
    let foreign = s
        .project_fixture(
            json!({ "name": "Foreign", "path": foreign_path.path() }),
            None,
        )
        .await
        .unwrap();
    let restricted = json!({
        "name": "Restricted",
        "access": {
            "projects": [project["id"]],
            "skills": [],
            "mcps": [],
            "sandbox": "read-only",
        },
    });
    let agent = s.agent_fixture(restricted, None).await.unwrap();
    assert!(service::isolated(&agent));
    let main = json!({ "name": "Main", "access": { "projects": [] } });
    assert!(s.agent_fixture(main, Some(MAIN_AGENT_ID)).await.is_err());
    let chat = |project: &Value| json!({ "agentId": agent["id"], "projectId": project["id"] });
    let allowed = s.chat_create(chat(&project)).await.unwrap();
    assert_eq!(allowed["projectId"], project["id"]);
    assert_eq!(s.chat_create(chat(&foreign)).await.unwrap_err().status, 400);
    let (_chat, run) = s
        .chat_run_fixture(agent["id"].as_str().unwrap(), None, "inspect")
        .await
        .unwrap();
    assert!(
        execution::prepare(&run, &s.config, &RunCredentials::default(), None, None)
            .await
            .is_err(),
        "Restricted execution must never fall back without a runner"
    );
    assert!(
        cairn_installation::skills::parse(
            "---\nname: example\ndescription: Example\n---not-a-delimiter\n"
        )
        .is_err()
    );
    let outside = TempDir::new().unwrap();
    let link = root.path().join("escape");
    std::os::unix::fs::symlink(outside.path(), &link).unwrap();
    assert!(
        s.project_fixture(json!({ "name": "Escape", "path": link }), None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn writes_serialize_and_failed_transactions_roll_back() {
    let root = TempDir::new().unwrap();
    let store = Store::open(root.path()).unwrap();
    store.set("counter", json!(0), None).await.unwrap();
    let mut jobs = Vec::new();
    for _ in 0..100 {
        let store = store.clone();
        jobs.push(tokio::spawn(async move {
            store
                .transaction(|db| {
                    let n = db.kv("counter")?.unwrap().as_i64().unwrap();
                    db.set("counter", &json!(n + 1), None)
                })
                .await
                .unwrap();
        }));
    }
    for job in jobs {
        job.await.unwrap();
    }
    assert_eq!(store.kv("counter").await.unwrap(), Some(json!(100)));
    let result: Result<()> = store
        .transaction(|db| {
            db.set("counter", &json!(0), None)?;
            Err(Error::bad("rollback"))
        })
        .await;
    assert!(result.is_err());
    assert_eq!(store.kv("counter").await.unwrap(), Some(json!(100)));
    let reopened = Store::open(root.path()).unwrap();
    assert_eq!(reopened.kv("counter").await.unwrap(), Some(json!(100)));
}

/// A lock held by another SQLite connection must not discard a queued write.
#[tokio::test]
async fn a_slow_external_writer_can_release_its_lock_without_losing_a_transition() {
    let root = TempDir::new().unwrap();
    let store = Store::open(root.path()).unwrap();
    let other = rusqlite::Connection::open(root.path().join("manager.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();

    let waiting = tokio::spawn({
        let store = store.clone();
        async move { store.set("after-lock", json!("preserved"), None).await }
    });
    // Exceed the previous five-second busy timeout while the other connection
    // owns the real SQLite write lock.
    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
    assert!(
        !waiting.is_finished(),
        "the queued write failed before the lock was released"
    );
    other.execute_batch("COMMIT").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), waiting)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        store.kv("after-lock").await.unwrap(),
        Some(json!("preserved"))
    );
}

/// The worker integration tests patch a run from a second process while the
/// worker patches the same run. Neither writer may drop the other's fields.
///
/// SQLite does not queue connections waiting for its write lock: a connection
/// that keeps writing back to back can hold it past the other's busy timeout.
/// Each round therefore starts both transitions together, so they contend for
/// the lock while every wait stays bounded by one competing transaction.
#[tokio::test]
async fn run_transitions_from_two_connections_preserve_each_others_fields() {
    const ROUNDS: usize = 200;

    let root = TempDir::new().unwrap();
    let first = Store::open(root.path()).unwrap();
    let second = Store::open(root.path()).unwrap();
    let run_id = id();
    let run = json!({
        "chatId": run_id,
        "status": RunStatus::Queued,
        "createdAt": now(),
    });
    common::add_run(&first, &run).await;

    for index in 0..ROUNDS {
        let summary = cairn_installation::runs::RunChanges {
            summary: Some(format!("first-{index}")),
            ..Default::default()
        };
        let wait_reason = cairn_installation::runs::RunChanges {
            account_wait_reason: Some(Some(format!("second-{index}"))),
            ..Default::default()
        };

        // Each store runs its transition on its own writer connection.
        let (first_change, second_change) = tokio::join!(
            first.change_run(&run_id, summary),
            second.change_run(&run_id, wait_reason),
        );
        first_change.unwrap();
        second_change.unwrap();

        let state = first.run_state(&run_id).await.unwrap();
        assert_eq!(state.summary, format!("first-{index}"));
        assert_eq!(state.account_wait_reason, Some(format!("second-{index}")));
    }
}

#[tokio::test]
async fn vault_round_trips_json_and_authentication_rejects_tampering() {
    let root = TempDir::new().unwrap();
    let store = Store::open(root.path()).unwrap();
    let vault = Vault::new(store, root.path()).unwrap();
    let ciphertext = vault
        .encrypt("fixture", &json!({ "token": "test-only" }))
        .unwrap();
    assert_eq!(
        vault.decrypt("fixture", &ciphertext).unwrap(),
        json!({ "token": "test-only" })
    );
    assert!(vault.decrypt("another-record", &ciphertext).is_err());
    let mut encoded = ciphertext.as_str().unwrap().as_bytes().to_vec();
    encoded[50] = if encoded[50] == b'A' { b'B' } else { b'A' };
    assert!(
        vault
            .decrypt("fixture", &String::from_utf8(encoded).unwrap().into())
            .is_err()
    );
}

#[tokio::test]
async fn binary_vault_records_preserve_bytes_and_reject_wrong_scope_or_damage() {
    let root = TempDir::new().unwrap();
    let vault = Vault::new(Store::open(root.path()).unwrap(), root.path()).unwrap();
    for plain in [Vec::new(), (0..=255).collect::<Vec<u8>>()] {
        let encrypted = vault.encrypt_bytes("backup-block", &plain).unwrap();
        assert_eq!(encrypted.len(), plain.len() + 28);
        assert_eq!(
            vault.decrypt_bytes("backup-block", &encrypted).unwrap(),
            plain
        );
        assert!(vault.decrypt_bytes("other-block", &encrypted).is_err());
        assert_ne!(
            vault.encrypt_bytes("backup-block", &plain).unwrap(),
            encrypted
        );
        for length in [0, 12, 27, encrypted.len() - 1] {
            assert!(
                vault
                    .decrypt_bytes("backup-block", &encrypted[..length])
                    .is_err()
            );
        }
        let mut damaged = encrypted;
        *damaged.last_mut().unwrap() ^= 1;
        assert!(vault.decrypt_bytes("backup-block", &damaged).is_err());
    }
}

#[tokio::test]
async fn schemas_apply_defaults_but_reject_ambiguous_questions_and_bad_mcp() {
    let search = parse("mcp:search", json!({})).unwrap();
    assert_eq!(search["detail"], "summary");
    assert_eq!(search["limit"], 10);

    let mut fields: Vec<cairn_contracts::QuestionField> = serde_json::from_value(json!([
        { "id": "q", "title": "One" },
        { "id": "other", "title": "Two" },
    ]))
    .unwrap();
    assert_eq!(fields[0].mode, "single");
    cairn_contracts::validate_question_fields(&fields).unwrap();
    fields[1].id = "q".into();
    assert!(cairn_contracts::validate_question_fields(&fields).is_err());

    let root = TempDir::new().unwrap();
    let s = Service::new(common::config(root.path())).await.unwrap();
    let server = |url: &str| json!({ "name": "Example", "transport": "http", "url": url });
    let error = s
        .mcp_fixture(server("https://secret@example.com/mcp"), None)
        .await
        .unwrap_err();
    assert_eq!(error.status, 400);
    s.mcp_fixture(server("https://example.com/mcp"), None)
        .await
        .unwrap();
}

#[tokio::test]
async fn concurrent_messages_and_answers_are_idempotent_and_survive_restart() {
    let root = TempDir::new().unwrap();
    let config = common::config(root.path());
    let service = Service::new(config.clone()).await.unwrap();
    let chat = service
        .chat_create(json!({ "agentId": MAIN_AGENT_ID }))
        .await
        .unwrap();
    let chat_id = chat["id"].as_str().unwrap();
    let message = json!({ "id": id(), "text": "Investigate this", "mode": "queue" });
    let (a, b) = tokio::join!(
        service.chat_send(chat_id, message.clone()),
        service.chat_send(chat_id, message.clone())
    );
    assert_eq!(a.unwrap(), b.unwrap());
    let run_id = chat_id.to_owned();
    let run = json!({
        "chatId": run_id,
        "projectId": null,
        "status": RunStatus::Running,
        "createdAt": now(),
        "snapshot": { "agent": { "id": MAIN_AGENT_ID, "provider": "codex" } },
    });
    common::add_run(&service.store, &run).await;
    let question = json!({
        "id": "a".repeat(64),
        "blocking": false,
        "fields": [{ "id": "choice", "title": "Which approach?", "secret": true }],
    });
    service
        .question_receive(&run_id, question.clone())
        .await
        .unwrap();
    service
        .question_receive(&run_id, question.clone())
        .await
        .unwrap();
    assert_eq!(service.store.keys("push-outbox:").await.unwrap().len(), 1);
    let pending = cairn_installation::notifications::pending(
        &service,
        HashSet::new(),
        String::new(),
        10,
        true,
    )
    .await
    .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, question["id"].as_str().unwrap());
    let question_id = question["id"].as_str().unwrap();
    let answer = json!({ "id": id(), "answers": { "choice": { "selected": [], "comment": "A private answer" } } });
    let (a, b) = tokio::join!(
        service.question_answer(chat_id, question_id, answer.clone()),
        service.question_answer(chat_id, question_id, answer.clone())
    );
    assert_eq!(a.unwrap(), b.unwrap());
    let reopened = Service::new(config).await.unwrap();
    let detail = reopened.chat_detail(chat_id).await.unwrap();
    assert_eq!(detail["messages"].as_array().unwrap().len(), 2);
    assert_eq!(detail["questions"][0]["status"], "answering");
    let pending = cairn_installation::notifications::pending(
        &reopened,
        HashSet::new(),
        String::new(),
        10,
        true,
    )
    .await
    .unwrap();
    assert!(
        pending.is_empty(),
        "An answered question must not be relayed after restart"
    );
    assert!(
        reopened
            .store
            .keys("push-outbox:")
            .await
            .unwrap()
            .is_empty()
    );
    reopened
        .chat_acknowledge(&run_id, answer["id"].as_str().unwrap())
        .await
        .unwrap();
    reopened
        .chat_acknowledge(&run_id, answer["id"].as_str().unwrap())
        .await
        .unwrap();
    let events = reopened
        .store
        .read(move |db| db.events_fixture(&run_id, 0, 100))
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["text"], "Answered a private question.");
    assert_eq!(
        reopened.chat_detail(chat_id).await.unwrap()["questions"][0]["status"],
        "answered"
    );
}
