use common::account_fixture::AccountFixtures;

mod common;

use cairn_installation::{
    accounts::broker, config::Config, opencode, provider::Provider, service::Service,
    validation::text,
};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const KEY: &str = "synthetic-opencode-key-never-a-real-credential";
const MODEL: &str = "opencode/ling-3.1-flash-free";

async fn service(root: &TempDir) -> std::sync::Arc<Service> {
    Service::new(Config {
        opencode_bin: common::fixture("opencode.mjs"),
        ..common::config(root.path())
    })
    .await
    .unwrap()
}

async fn connect(s: &Service) -> Value {
    serde_json::to_value(
        s.accounts
            .connect_api_key(s, Provider::Opencode, "Zen", "opencode", KEY, None)
            .await
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn incompatible_model_routes_are_not_reported_as_exhausted_usage_or_busy_slots() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let account = connect(&s).await;
    common::account_fixture::update_account_fixture(
        &s,
        text(&account, "id"),
        &json!({ "maxConcurrentRuns": 1 }),
    )
    .await
    .unwrap();
    let lease = s
        .accounts
        .acquire(&s, "busy-zen", Provider::Opencode, MODEL)
        .await
        .unwrap()
        .unwrap();
    let error = s
        .accounts
        .acquire(
            &s,
            "wrong-route",
            Provider::Opencode,
            "opencode-go/ling-3.1-flash-free",
        )
        .await
        .unwrap_err();
    assert!(error.message.contains("supports"), "{}", error.message);
    assert!(!error.message.contains("available usage"));
    assert!(!error.message.contains("free OpenCode account slot"));
    s.accounts.release(&s, &lease).await.unwrap();
}

#[tokio::test]
async fn api_keys_are_private_provider_bound_and_fenced_against_live_replacement() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let account = connect(&s).await;
    let id = text(&account, "id");
    assert_eq!(account["modelProviderName"], "OpenCode Zen");
    assert!(!account.to_string().contains(KEY));
    assert!(
        !serde_json::to_string(&s.store.account_fixtures().await.unwrap())
            .unwrap()
            .contains(KEY)
    );
    assert!(
        s.accounts
            .connect_api_key(&s, Provider::Opencode, "Duplicate", "opencode", KEY, None)
            .await
            .is_err()
    );
    assert!(
        s.accounts
            .connect_api_key(
                &s,
                Provider::Opencode,
                "Zen",
                "openai",
                "other-key",
                Some(id)
            )
            .await
            .is_err()
    );

    let models = s.opencode.models(&s).await.unwrap();
    assert!(models.to_string().contains(MODEL));
    assert!(!models.to_string().contains("openai/fixture-model"));
    let lease = s
        .accounts
        .acquire(&s, "key-fence", Provider::Opencode, MODEL)
        .await
        .unwrap()
        .unwrap();
    let broker = broker::serve(&s, &lease).await.unwrap();
    let credential = broker::request(
        &lease.home.join(broker::SOCKET),
        &broker::Request::default(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert_eq!(credential["key"], KEY);
    assert!(
        s.accounts
            .connect_api_key(
                &s,
                Provider::Opencode,
                "Zen",
                "opencode",
                "replacement-key",
                Some(id)
            )
            .await
            .is_err()
    );
    drop(broker);
    s.accounts.release(&s, &lease).await.unwrap();
    serde_json::to_value(
        s.accounts
            .connect_api_key(
                &s,
                Provider::Opencode,
                "Zen",
                "opencode",
                "replacement-key",
                Some(id),
            )
            .await
            .unwrap(),
    )
    .unwrap();
    s.accounts.remove(&s, id).await.unwrap();
    assert!(
        s.vault
            .get(&format!("opencode-account:{id}"))
            .await
            .unwrap()
            .is_none()
    );
}

fn plan(root: &TempDir, body: &str) -> Value {
    json!({
        "sandbox": "yolo",
        "model": MODEL,
        "cwd": root.path(),
        "inputDirectory": root.path().join("inbox"),
        "output": root.path().join("result.md"),
        "instructions": "Be concise.",
        "reasoning": "high",
        "execution": { "messageId": "initial", "text": body, "attachments": [] },
    })
}

async fn run(s: &Service, plan: Value) -> (cairn_installation::error::Result<()>, Vec<Value>) {
    run_with(s, plan, |_| {}).await
}

async fn run_with(
    s: &Service,
    plan: Value,
    mut observe: impl FnMut(&Value) + Send + 'static,
) -> (cairn_installation::error::Result<()>, Vec<Value>) {
    let lease = s
        .accounts
        .acquire(s, "protocol-test", Provider::Opencode, text(&plan, "model"))
        .await
        .unwrap()
        .unwrap();
    let broker = broker::serve(s, &lease).await.unwrap();
    let mut config = s.config.clone();
    config.home = lease.home.parent().unwrap().to_owned();
    let (tx, mut rx) = mpsc::channel(128);
    let output = tokio::spawn(async move {
        let mut values = Vec::new();
        while let Some(v) = rx.recv().await {
            observe(&v);
            values.push(v);
        }
        values
    });
    // Decoding the 84 MiB inline inbox in a debug build can take longer
    // than a small turn under CI load. Keep the 30s HTTP deadline in force.
    let budget = if plan["opencodeConfig"]["fixtureInlineBacklog"] == true {
        Duration::from_secs(45)
    } else {
        Duration::from_secs(10)
    };
    let result = tokio::time::timeout(
        budget,
        opencode::run(&config, plan, tx, CancellationToken::new()),
    )
    .await
    .expect("native turn must finish or fail without hanging");
    drop(broker);
    s.accounts.release(s, &lease).await.unwrap();
    (result, output.await.unwrap())
}

#[tokio::test]
async fn disk_notice_is_submitted_without_user_delivery_receipts_including_replay() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    tokio::fs::create_dir_all(root.path().join("inbox"))
        .await
        .unwrap();
    tokio::fs::write(
        root.path().join("inbox/disk-notice.json"),
        json!({ "id": "disk-notice", "operationalNotice": true, "text": "Runtime disk pressure" })
            .to_string(),
    )
    .await
    .unwrap();
    let input = plan(&root, "Build the status panel");
    for _ in 0..2 {
        let (result, events) = run(&s, input.clone()).await;
        result.unwrap();
        assert!(events.iter().any(|event| event["type"] == "turn.completed"));
        assert!(
            !events
                .iter()
                .any(|event| event["type"] == "chat.delivered"
                    && event["messageId"] == "disk-notice")
        );
    }
    let receipt = tokio::fs::read_to_string(root.path().join("result.opencode-receipt.json"))
        .await
        .unwrap();
    assert!(
        !serde_json::from_str::<Value>(&receipt).unwrap()["delivered"]
            .as_array()
            .unwrap()
            .contains(&json!("disk-notice"))
    );
}

#[tokio::test]
async fn later_submissions_settle_when_their_assistant_response_was_created_first() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    tokio::fs::create_dir_all(root.path().join("inbox"))
        .await
        .unwrap();
    tokio::fs::write(
        root.path().join("inbox/disk-notice.json"),
        json!({ "id": "disk-notice", "operationalNotice": true, "text": "Runtime disk pressure" })
            .to_string(),
    )
    .await
    .unwrap();
    let mut input = plan(&root, "Build the status panel");
    // Inline images force a single-row retry. The later prompt precedes
    // the initial one on a different page of the native transcript.
    input["opencodeConfig"] = json!({
        "fixtureReversePromptCompletion": true,
        "fixtureHistoricalMedia": true,
    });
    for _ in 0..2 {
        let (result, events) = run(&s, input.clone()).await;
        result.unwrap();
        assert_eq!(
            tokio::fs::read_to_string(root.path().join("result.md"))
                .await
                .unwrap(),
            "Runtime disk pressure"
        );
        assert!(
            events
                .iter()
                .any(|event| event["type"] == "chat.delivered" && event["messageId"] == "initial")
        );
        assert!(events.iter().any(|event| event["type"] == "turn.completed"));
        assert!(
            !events
                .iter()
                .any(|event| event["type"] == "chat.delivered"
                    && event["messageId"] == "disk-notice")
        );
    }
    let receipt = tokio::fs::read_to_string(root.path().join("result.opencode-receipt.json"))
        .await
        .unwrap();
    assert!(
        !serde_json::from_str::<Value>(&receipt).unwrap()["delivered"]
            .as_array()
            .unwrap()
            .contains(&json!("disk-notice"))
    );
}

#[tokio::test]
async fn native_turn_streams_and_completed_receipt_replays_without_an_engine() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let mut input = plan(&root, "Build the status panel");
    input["opencodeConfig"] = json!({ "fixtureMixedContent": true });
    let (result, events) = run(&s, input.clone()).await;
    result.unwrap();
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "chat.delivered" && e["messageId"] == "initial")
    );
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "item.completed" && e["item"]["type"] == "command_execution")
    );
    assert!(events.iter().any(|e| e["type"] == "turn.completed"));
    let answer = tokio::fs::read_to_string(root.path().join("result.md"))
        .await
        .unwrap();
    assert!(answer.contains("compact status panel"));
    assert!(!answer.contains(KEY));
    assert!(
        !events.iter().any(|e| e["item"]["type"] == "agent_message"
            && e["item"]["text"] == "Build the status panel")
    );
    let receipt = tokio::fs::read_to_string(root.path().join("result.opencode-receipt.json"))
        .await
        .unwrap();
    assert!(!receipt.contains(KEY));
    let answer_id = events
        .iter()
        .find(|e| e["type"] == "item.started" && e["item"]["type"] == "agent_message")
        .unwrap()["item"]["id"]
        .clone();
    assert_eq!(
        serde_json::from_str::<Value>(&receipt).unwrap()["items"][0]["id"],
        answer_id
    );
    let (tx, mut rx) = mpsc::channel(128);
    let config = Config {
        opencode_bin: "/nonexistent-opencode".into(),
        ..s.config.clone()
    };
    opencode::run(&config, input, tx, CancellationToken::new())
        .await
        .unwrap();
    let mut completed = false;
    while let Some(event) = rx.recv().await {
        if event["item"]["type"] == "agent_message" {
            assert_eq!(event["item"]["id"], answer_id);
        }
        completed |= event["type"] == "turn.completed";
    }
    assert!(completed);
}

#[tokio::test]
async fn many_text_deltas_fit_the_native_journal_and_replay_the_complete_answer() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use cairn_installation::{microvm::protocol::Event, run_output};

    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let mut input = plan(&root, "Stream the entire answer");
    input["backend"] = "native".into();
    input["opencodeConfig"] = json!({ "fixtureManyDeltas": true });
    let (result, events) = run(&s, input.clone()).await;
    result.unwrap();

    let mut encoded_log = 0;
    for event in &events {
        for bytes in run_output::event_line(event).chunks(8192) {
            let frame = Event::Output {
                stderr: false,
                data: STANDARD.encode(bytes),
            };
            encoded_log += serde_json::to_vec(&frame).unwrap().len() + 1;
        }
    }
    assert!(
        encoded_log < 64 * 1024 * 1024,
        "{encoded_log} encoded bytes"
    );

    let answer = "0123456789abcdef".repeat(4096);
    let id = &events
        .iter()
        .find(|e| e["type"] == "item.started" && e["item"]["type"] == "agent_message")
        .unwrap()["item"]["id"];
    assert!(events.iter().any(|e| e["type"] == "item.updated"
        && e["item"]["id"] == *id
        && !text(&e["item"], "text").is_empty()));
    let (result, replay) = run(&s, input).await;
    result.unwrap();
    for stream in [&events, &replay] {
        assert!(stream.iter().any(|e| e["type"] == "item.completed"
            && e["item"]["id"] == *id
            && e["item"]["text"] == answer));
        assert!(stream.iter().any(|e| e["type"] == "turn.completed"));
    }
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        answer
    );
}

#[tokio::test]
async fn recovery_wakes_the_durable_inbox_without_resubmitting_the_prompt() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let mut input = plan(&root, "Run this once");
    input["opencodeConfig"] = json!({ "fixtureStopAfterEnqueue": true });
    let (result, events) = run(&s, input.clone()).await;
    assert!(result.unwrap_err().message.contains("503"));

    let session = events
        .iter()
        .find(|e| e["type"] == "thread.started")
        .unwrap()["thread_id"]
        .clone();
    let path = Provider::Opencode
        .driver()
        .home(&s, "protocol-test")
        .join("data/opencode/fixture-sessions.json");
    let before: Value = serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
    let key = session.as_str().unwrap();
    let queued = &before[key]["pending"];
    assert_eq!(queued["type"], "user");
    input["sessionId"] = session.clone();
    input["execution"]["recovery"] = true.into();
    input["reconcileNativeInput"] = true.into();
    input["opencodeConfig"] = json!({});
    let mut changed = input.clone();
    changed["execution"]["text"] = "changed".into();
    assert!(run(&s, changed).await.0.is_err());

    let receipt_path = root.path().join("result.opencode-receipt.json");
    let original = std::fs::read(&receipt_path).unwrap();
    let mut conflicting: Value = serde_json::from_slice(&original).unwrap();
    conflicting["submissions"]
        .as_array_mut()
        .unwrap()
        .push(json!(["followup", queued["id"]]));
    std::fs::write(&receipt_path, conflicting.to_string()).unwrap();
    assert!(run(&s, input.clone()).await.0.is_err());
    let unchanged: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(unchanged[key]["pending"], *queued);
    assert_eq!(unchanged[key]["messages"], before[key]["messages"]);
    std::fs::write(receipt_path, original).unwrap();

    run(&s, input).await.0.unwrap();

    let after: Value = serde_json::from_slice(&tokio::fs::read(path).await.unwrap()).unwrap();
    assert!(after[key]["pending"].is_null());
    let users = after[key]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["type"] == "user")
        .collect::<Vec<_>>();
    assert_eq!(users.len(), 1);
    assert_eq!(users[0]["id"], queued["id"]);
    assert_eq!(users[0]["text"], queued["text"]);
}

#[tokio::test]
async fn missing_or_queued_first_prompt_recovers_beyond_the_turn_history_limit() {
    for (queued, reconcile) in [(true, false), (false, false), (false, true)] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        connect(&s).await;
        let mut input = plan(&root, "New prompt");
        input["opencodeConfig"] = json!({ "fixtureStopAfterEnqueue": true });
        let (result, events) = run(&s, input.clone()).await;
        assert!(result.unwrap_err().message.contains("503"));
        let session = events
            .iter()
            .find(|e| e["type"] == "thread.started")
            .unwrap()["thread_id"]
            .clone();
        let path = Provider::Opencode
            .driver()
            .home(&s, "protocol-test")
            .join("data/opencode/fixture-sessions.json");
        let mut history: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let saved = &mut history[session.as_str().unwrap()];
        let original_id = saved["pending"]["id"].clone();
        if !queued {
            saved["pending"] = Value::Null;
        }
        saved["messages"] = Value::Array(
            (0..2100)
                .map(|i| {
                    json!({
                        "id": format!("msg_old{i}"),
                        "type": "user",
                        "time": { "created": i },
                    })
                })
                .collect(),
        );
        std::fs::write(&path, history.to_string()).unwrap();
        input["sessionId"] = session.clone();
        input["execution"]["recovery"] = true.into();
        input["reconcileNativeInput"] = reconcile.into();
        input["opencodeConfig"] = json!({});
        if reconcile {
            // A key found outside the restorable turn window must never
            // become permission to resend the original request.
            let mut older = history.clone();
            older[session.as_str().unwrap()]["messages"][0]["id"] = original_id.clone();
            std::fs::write(&path, older.to_string()).unwrap();
            assert!(run(&s, input.clone()).await.0.is_err());
            let unchanged: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let key = session.as_str().unwrap();
            assert_eq!(unchanged[key]["messages"], older[key]["messages"]);
            std::fs::write(&path, history.to_string()).unwrap();
        }
        run(&s, input).await.0.unwrap();
        let history: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let messages = history[session.as_str().unwrap()]["messages"]
            .as_array()
            .unwrap();
        assert_eq!(messages[2100]["id"], original_id);
        assert_eq!(messages.len(), 2103);
    }
}

#[tokio::test]
async fn oversized_managed_instructions_fail_before_native_admission() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let mut input = plan(&root, "Keep all instructions");
    input["instructions"] = "é".repeat(256 * 1024 + 1).into();
    let (result, events) = run(&s, input).await;
    assert!(result.unwrap_err().message.contains("512 KiB"));
    assert!(events.is_empty());
}

#[tokio::test]
async fn a_new_turn_discards_withdrawn_steering_before_waking_the_native_session() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let mut input = plan(&root, "fixture:opencode-hang");
    input["opencodeConfig"] = json!({ "fixtureStopAfterSteer": true });
    let directory = root.path().join("inbox");
    std::fs::create_dir_all(&directory).unwrap();
    let inbox = directory.join("messages.json");
    std::fs::write(
        &inbox,
        json!([{ "id": "steer", "text": "withdraw me" }]).to_string(),
    )
    .unwrap();
    let (result, events) = run(&s, input.clone()).await;
    assert!(result.unwrap_err().message.contains("503"));

    std::fs::write(inbox, "[]").unwrap();
    input["sessionId"] = events
        .iter()
        .find(|e| e["type"] == "thread.started")
        .unwrap()["thread_id"]
        .clone();
    input["execution"]["messageId"] = "next".into();
    input["execution"]["text"] = "New request".into();
    run(&s, input).await.0.unwrap();
    let path = Provider::Opencode
        .driver()
        .home(&s, "protocol-test")
        .join("data/opencode/fixture-sessions.json");
    let history = std::fs::read_to_string(path).unwrap();
    assert!(!history.contains("withdraw me"));
    assert!(history.contains("New request"));
}

#[tokio::test]
async fn waking_queued_steering_reopens_the_original_delivery_before_the_next_steer() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let directory = root.path().join("inbox");
    std::fs::create_dir_all(&directory).unwrap();
    let inbox = directory.join("messages.json");
    let mut input = plan(&root, "fixture:opencode-hang Original");
    input["opencodeConfig"] = json!({ "fixtureStopAfterSteer": true });
    let pending = json!({ "id": "steer", "text": "fixture:opencode-hang Steer" });
    let first = pending.clone();
    let first_inbox = inbox.clone();
    let (result, events) = run_with(&s, input.clone(), move |event| {
        if event["type"] == "chat.delivered" && event["messageId"] == "initial" {
            std::fs::write(&first_inbox, json!([first]).to_string()).unwrap();
        }
    })
    .await;
    assert!(result.unwrap_err().message.contains("503"));

    input["sessionId"] = events
        .iter()
        .find(|e| e["type"] == "thread.started")
        .unwrap()["thread_id"]
        .clone();
    input["execution"]["recovery"] = true.into();
    input["opencodeConfig"] = json!({});
    let (result, events) = run_with(&s, input, move |event| {
        if event["type"] == "chat.delivered" && event["messageId"] == "initial" {
            let further = json!({ "id": "further", "text": "Finish now" });
            std::fs::write(&inbox, json!([pending, further]).to_string()).unwrap();
        }
    })
    .await;
    result.unwrap();
    let deliveries = events
        .iter()
        .filter(|e| e["type"] == "chat.delivered")
        .map(|e| text(e, "messageId"))
        .collect::<Vec<_>>();
    assert_eq!(deliveries.first(), Some(&"initial"));
    assert!(deliveries.contains(&"steer") && deliveries.contains(&"further"));
}

#[tokio::test]
async fn automatic_compaction_keeps_the_answer_and_respects_opt_out() {
    for (settings, expected) in [
        (json!({}), "After compaction."),
        (json!({ "compaction": { "auto": false } }), "No compaction."),
    ] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        connect(&s).await;
        let mut input = plan(&root, "fixture:compaction");
        input["opencodeConfig"] = settings;

        for _ in 0..2 {
            let (result, events) = run(&s, input.clone()).await;
            result.unwrap();
            assert_eq!(
                std::fs::read_to_string(root.path().join("result.md")).unwrap(),
                expected
            );
            assert!(
                !serde_json::to_string(&events)
                    .unwrap()
                    .contains("Internal summary")
            );
            assert!(events.iter().any(|e| e["type"] == "turn.completed"));
        }
    }
}

#[tokio::test]
async fn streamed_limits_report_safe_distinct_failures() {
    for (failure, expected) in [
        (json!({ "type": "output-limit" }), "output limit"),
        (json!({ "type": "compaction.failed" }), "could not compact"),
        (
            json!({
                "type": "provider.invalid-request",
                "status": 400,
                "message": "Input tokens plus max_tokens total 1257881, which exceeds the model context limit 1048576. Sensitive provider detail",
            }),
            "context window",
        ),
    ] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        connect(&s).await;
        let mut input = plan(&root, "Build the status panel");
        input["opencodeConfig"] = json!({ "fixtureFailure": failure });
        let (result, events) = run(&s, input).await;
        let error = result.unwrap_err().message;
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("Sensitive provider detail"));
        assert!(
            !serde_json::to_string(&events)
                .unwrap()
                .contains("Sensitive provider detail")
        );
    }
}

#[tokio::test]
async fn output_limit_continuation_keeps_both_fragments_in_receipt_output_and_rollback() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let mut input = plan(&root, "fixture:opencode-length");
    input["opencodeConfig"] = json!({ "fixtureContinue": true });
    run(&s, input.clone()).await.0.unwrap();
    let (result, replay) = run(&s, input).await;
    result.unwrap();
    let answer = "first half, second half";
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        answer
    );
    let fragments = replay
        .iter()
        .filter(|e| e["item"]["type"] == "agent_message")
        .map(|e| text(&e["item"], "text"))
        .collect::<String>();
    assert_eq!(fragments, answer);
    let path = Provider::Opencode
        .driver()
        .home(&s, "protocol-test")
        .join("data/opencode/opencode.db");
    let db = rusqlite::Connection::open(path).unwrap();
    let projected: String = db
        .query_row(
            "SELECT json_extract(data, '$.text') FROM part ORDER BY rowid DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(projected, answer);
}

// Model a server exit between durable session updates and Cairn's completion
// receipt. Keep the actual submission IDs and acknowledgements from a real turn.
async fn interrupted_turn(root: &TempDir, s: &Service, phase: &str) -> Value {
    let mut input = plan(root, "Run this once");
    let (result, events) = run(s, input.clone()).await;
    result.unwrap();
    let session = events
        .iter()
        .find(|e| e["type"] == "thread.started")
        .unwrap()["thread_id"]
        .clone();
    let receipt_path = root.path().join("result.opencode-receipt.json");
    let mut receipt: Value =
        serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
    receipt["complete"] = false.into();
    receipt["items"] = json!([]);
    receipt["answer"] = "".into();
    std::fs::write(receipt_path, receipt.to_string()).unwrap();
    std::fs::remove_file(root.path().join("result.md")).unwrap();

    let path = Provider::Opencode
        .driver()
        .home(s, "protocol-test")
        .join("data/opencode/fixture-sessions.json");
    let mut history: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let saved = &mut history[session.as_str().unwrap()];
    let messages = saved["messages"].as_array_mut().unwrap();
    assert_eq!(messages[2]["type"], "idle");
    messages[1]["content"][0]["text"] = "Partial.".into();
    let notice = json!({
        "type": "synthetic",
        "id": "msg_pending",
        "text": "Result available",
    });
    match phase {
        "orphan" => {
            saved["job"] = json!({
                "kind": "shell",
                "status": "running",
                "sessionID": session,
                "time": { "started": receipt["submittedAt"] },
            });
        }
        "queued" => saved["pending"] = notice,
        "promoted" => messages.push(notice),
        "compacted" => {
            messages.pop();
            messages[1]["finish"] = "tool-calls".into();
            messages.push(json!({
                "type": "compaction",
                "id": "msg_checkpoint",
                "status": "completed",
                "reason": "auto",
                "text": "Internal summary",
            }));
        }
        "unconfirmed" => {
            messages.push(notice);
            messages.push(json!({
                "type": "assistant",
                "id": "msg_later",
                "finish": "stop",
                "time": { "completed": 2 },
                "content": [{ "type": "text", "text": "No idle yet." }],
            }));
        }
        "unconfirmed-text" => {
            messages.pop();
        }
        "unconfirmed-tool" => {
            messages.pop();
            messages[1]["content"] = json!([{
                "type": "tool",
                "id": "call_step",
                "name": "shell",
                "state": { "status": "completed", "output": "ok" },
            }]);
        }
        "tool-stop-refused" => {
            messages.pop();
            messages[1]["content"] = json!([
                { "type": "text", "text": "Partial." },
                {
                    "type": "tool",
                    "id": "call_step",
                    "name": "shell",
                    "state": { "status": "completed", "output": "ok" },
                }
            ]);
            let error = json!({ "type": "provider.quota" });
            messages.push(json!({
                "id": "msg_refused",
                "type": "assistant",
                "finish": "error",
                "error": error,
                "time": { "created": 3, "completed": 4 },
                "content": [],
            }));
            messages.push(json!({
                "type": "idle",
                "outcome": "failed",
                "error": error,
            }));
        }
        "truncated" | "continuing" | "interrupted" | "refused" => {
            messages.pop();
            messages[1]["finish"] = "length".into();
            if phase != "truncated" {
                messages.push(notice);
                messages.push(json!({
                    "id": "msg_partial",
                    "type": "assistant",
                    "time": { "created": 3 },
                    "content": [],
                }));
                if matches!(phase, "interrupted" | "refused") {
                    let stopped = phase == "interrupted";
                    let error =
                        json!({ "type": if stopped { "aborted" } else { "provider.quota" } });
                    let step = messages.last_mut().unwrap();
                    step["finish"] = "error".into();
                    step["error"] = error.clone();
                    step["time"]["completed"] = 4.into();
                    messages.push(json!({
                        "type": "idle",
                        "outcome": if stopped { "interrupted" } else { "failed" },
                        "error": error,
                    }));
                }
            }
        }
        "exhausted" => {
            messages[1]["finish"] = "length".into();
            messages[2] = json!({
                "type": "idle",
                "outcome": "failed",
                "error": { "type": "output-limit" },
            });
        }
        _ => unreachable!(),
    }
    std::fs::write(path, history.to_string()).unwrap();
    input["sessionId"] = session;
    input["execution"]["recovery"] = true.into();
    input
}

#[tokio::test]
async fn restarted_server_never_waits_for_or_replays_unconfirmed_background_work() {
    for (phase, expected) in [
        ("orphan", "background work"),
        ("exhausted", "output limit"),
        ("unconfirmed", "without confirming completion"),
        ("unconfirmed-text", "without confirming completion"),
        ("unconfirmed-tool", "without confirming completion"),
    ] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        connect(&s).await;
        let input = interrupted_turn(&root, &s, phase).await;
        let (result, events) = run(&s, input).await;
        assert!(result.unwrap_err().message.contains(expected));
        assert!(
            !events
                .iter()
                .any(|e| e["type"] == "turn.completed" || e["type"] == "turn.started")
        );
        assert!(!root.path().join("result.md").exists());
    }
}

#[tokio::test]
async fn restart_continues_pending_work_before_completing_the_original_request() {
    for phase in [
        "queued",
        "promoted",
        "compacted",
        "truncated",
        "continuing",
        "interrupted",
        "refused",
        "tool-stop-refused",
    ] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        connect(&s).await;
        let input = interrupted_turn(&root, &s, phase).await;
        run(&s, input.clone()).await.0.unwrap();
        let answer = std::fs::read_to_string(root.path().join("result.md")).unwrap();
        let expected = if phase == "compacted" {
            "Continued."
        } else if matches!(
            phase,
            "truncated" | "continuing" | "interrupted" | "refused"
        ) {
            "Partial.Continued."
        } else {
            "Partial.\n\nContinued."
        };
        assert_eq!(answer, expected, "{phase}");
        run(&s, input).await.0.unwrap();
        let path = Provider::Opencode
            .driver()
            .home(&s, "protocol-test")
            .join("data/opencode/fixture-sessions.json");
        let history = std::fs::read_to_string(path).unwrap();
        assert_eq!(history.matches("Run this once").count(), 1);
        assert_eq!(history.matches("Continued.").count(), 1);
        if matches!(phase, "interrupted" | "refused") {
            let path = Provider::Opencode
                .driver()
                .home(&s, "protocol-test")
                .join("data/opencode/opencode.db");
            let db = rusqlite::Connection::open(path).unwrap();
            let projected: String = db
                .query_row(
                    "SELECT json_extract(data, '$.text') FROM part ORDER BY rowid DESC LIMIT 1",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(projected, expected);
        }
    }
}

#[tokio::test]
async fn imported_v1_receipt_recovers_completed_text_and_continues_tool_stop() {
    for (phase, terminal_tool_stop, expected_answer, expected_continuations) in [
        ("unconfirmed-text", false, "Partial.", 0),
        ("unconfirmed-tool", false, "Continued.", 1),
        ("unconfirmed-tool", true, "Continued.", 1),
    ] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        connect(&s).await;
        let mut input = interrupted_turn(&root, &s, phase).await;
        if terminal_tool_stop {
            input["opencodeConfig"] = json!({ "fixtureTerminalToolStop": true });
        }
        let receipt_path = root.path().join("result.opencode-receipt.json");
        let mut receipt: Value =
            serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
        receipt.as_object_mut().unwrap().remove("sessionId");
        std::fs::write(&receipt_path, receipt.to_string()).unwrap();

        tokio::time::timeout(Duration::from_secs(10), run(&s, input))
            .await
            .expect("recovered v1 turn must settle live v2 completions without hanging")
            .0
            .unwrap();
        let answer = std::fs::read_to_string(root.path().join("result.md")).unwrap();
        assert_eq!(answer, expected_answer, "{phase}");
        let path = Provider::Opencode
            .driver()
            .home(&s, "protocol-test")
            .join("data/opencode/fixture-sessions.json");
        let history = std::fs::read_to_string(path).unwrap();
        assert_eq!(history.matches("Run this once").count(), 1, "{phase}");
        assert_eq!(
            history.matches("Continued.").count(),
            expected_continuations,
            "{phase}"
        );
        if terminal_tool_stop {
            let saved: Value = serde_json::from_str(&history).unwrap();
            let continuation = saved.as_object().unwrap().values().next().unwrap()["messages"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find(|row| row["type"] == "assistant")
                .unwrap();
            assert!(
                continuation["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|part| part["type"] == "tool"),
                "expected terminal tool-bearing stop message: {continuation}"
            );
        }
        let persisted: Value =
            serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
        assert!(persisted["sessionId"].is_string());
    }

    // Even if a v1 receipt on disk still lacks sessionId after an interrupted v2
    // continuation, an unconfirmed tool-bearing stop step after a synthetic row
    // must fail closed rather than posting another continuation.
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let input = interrupted_turn(&root, &s, "unconfirmed").await;
    let receipt_path = root.path().join("result.opencode-receipt.json");
    let mut receipt: Value =
        serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
    receipt.as_object_mut().unwrap().remove("sessionId");
    std::fs::write(&receipt_path, receipt.to_string()).unwrap();
    let history_path = Provider::Opencode
        .driver()
        .home(&s, "protocol-test")
        .join("data/opencode/fixture-sessions.json");
    let mut history: Value =
        serde_json::from_slice(&std::fs::read(&history_path).unwrap()).unwrap();
    let messages = history
        .as_object_mut()
        .unwrap()
        .values_mut()
        .next()
        .unwrap()["messages"]
        .as_array_mut()
        .unwrap();
    messages.last_mut().unwrap()["content"] = json!([{
        "type": "tool",
        "id": "call_v2_step",
        "name": "shell",
        "state": { "status": "completed", "output": "ok" },
    }]);
    std::fs::write(&history_path, history.to_string()).unwrap();

    let (result, events) = run(&s, input).await;
    assert!(
        result
            .unwrap_err()
            .message
            .contains("without confirming completion")
    );
    assert!(
        !events
            .iter()
            .any(|e| e["type"] == "turn.completed" || e["type"] == "turn.started")
    );
    assert!(!root.path().join("result.md").exists());
}

#[tokio::test]
async fn restart_reconciles_an_inline_media_backlog_larger_than_one_page() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let mut input = plan(&root, "Earlier request");
    input["opencodeConfig"] = json!({ "fixtureSeedBacklog": true });
    let (result, events) = run(&s, input.clone()).await;
    assert!(result.unwrap_err().message.contains("503"));

    input["sessionId"] = events
        .iter()
        .find(|e| e["type"] == "thread.started")
        .unwrap()["thread_id"]
        .clone();
    input["opencodeConfig"] = json!({ "fixtureInlineBacklog": true });
    input["execution"]["messageId"] = "next".into();
    input["execution"]["text"] = "New request".into();
    let (result, events) = run(&s, input).await;
    result.unwrap();
    assert!(events.iter().any(|e| e["type"] == "turn.completed"));
}

#[tokio::test]
async fn go_subscription_refusals_do_not_request_replacement_keys() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    s.accounts
        .connect_api_key(&s, Provider::Opencode, "Go", "opencode-go", KEY, None)
        .await
        .unwrap();
    let mut input = plan(&root, "Check access");
    input["model"] = "opencode-go/ling-3.1-flash-free".into();
    input["opencodeConfig"] = json!({
        "fixtureQuotaError": { "type": "provider.go-access", "status": 403 },
    });
    let (result, events) = run(&s, input).await;
    let error = result.unwrap_err();
    assert!(error.message.contains("subscription"));
    assert!(!error.message.contains("key"));
    assert!(!error.message.contains("Sensitive provider detail"));
    assert!(!events.iter().any(cairn_installation::run_output::exhausted));
}

#[tokio::test]
async fn oversized_historical_images_do_not_block_text_settlement() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let mut input = plan(&root, "Read the workspace");
    input["opencodeConfig"] = json!({ "fixtureHistoricalMedia": true });
    let (result, events) = run(&s, input).await;
    result.unwrap();
    assert!(events.iter().any(|e| e["type"] == "turn.completed"));
}

#[tokio::test]
async fn rejected_credentials_are_masked_and_truncated_responses_fail_without_hanging() {
    for (input, expected) in [
        ("fixture:opencode-error", "authentication failed"),
        (
            "fixture:opencode-region",
            "OpenCode Go requires Global regions for this model.",
        ),
        (
            "fixture:opencode-unknown-error",
            "could not complete this response",
        ),
        ("fixture:opencode-length", "stopped before completing"),
        ("fixture:opencode-continuation", "unsupported continuation"),
    ] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        connect(&s).await;
        let (result, events) = run(&s, plan(&root, input)).await;
        let error = result.unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("Sensitive provider detail"));
        assert!(!serde_json::to_string(&events).unwrap().contains(KEY));
        assert!(
            !serde_json::to_string(&events)
                .unwrap()
                .contains("Continue if you have next steps")
        );
    }
}

#[tokio::test]
async fn resumed_child_denial_and_background_completion_precede_the_final_receipt() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let mut input = plan(&root, "fixture:resumed-child");
    input["opencodeConfig"] = json!({ "fixtureLateActivity": true });
    let (result, events) = run(&s, input).await;
    result.unwrap();
    let plan = events
        .iter()
        .position(|event| {
            event["type"] == "item.completed"
                && event["item"]["type"] == "todo_list"
                && event["item"]["items"][0]["text"] == "Child done"
        })
        .expect("read the delayed plan update");
    let completed = events
        .iter()
        .position(|e| e["type"] == "turn.completed")
        .unwrap();
    assert!(plan < completed);
    let answer = std::fs::read_to_string(root.path().join("result.md")).unwrap();
    assert_eq!(answer, "Child started.\n\nChild finished.");
}

#[tokio::test]
async fn a_provider_without_enabled_models_keeps_other_auto_routes_available() {
    use common::{AgentFixture, ChatRunFixture};

    let root = TempDir::new().unwrap();
    common::managed_codex_home(&root.path().join("home"));
    let s = Service::new(Config {
        opencode_bin: common::fixture("opencode.mjs"),
        runner_url: "http://runner:4311".into(),
        ..common::config(root.path())
    })
    .await
    .unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    connect(&s).await;
    s.accounts
        .connect_api_key(
            &s,
            Provider::Opencode,
            "Empty",
            "openai",
            "fixture-no-enabled-models",
            None,
        )
        .await
        .unwrap();
    let agent = s
        .agent_fixture(
            json!({
                "name": "Recovery",
                "provider": "codex",
                "access": { "sandbox": "yolo" },
            }),
            None,
        )
        .await
        .unwrap();
    let (chat, _) = s
        .chat_run_fixture(text(&agent, "id"), None, "Inspect only")
        .await
        .unwrap();
    let chat_id = text(&chat, "id");
    s.store
        .change_run(
            chat_id,
            cairn_installation::runs::RunChanges {
                account_wait_reason: Some(Some(
                    "Waiting for a Codex account with available usage.".into(),
                )),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let options = common::owner_api_route(
        &s,
        "GET",
        &format!("/api/chats/{chat_id}/coding-agent"),
        Value::Null,
    )
    .await
    .unwrap();
    assert!(
        options["choices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|choice| choice["provider"] == "opencode"),
        "{options}"
    );
    let models = s.opencode.models(&s).await.unwrap();
    assert!(models.to_string().contains(MODEL));
    assert!(!models.to_string().contains("openai/fixture-model"));
    let selected = s
        .opencode
        .route(&s, "auto/ling-3-1-flash-free", "opencode")
        .await
        .unwrap();
    assert!(selected.is_some());
}

#[tokio::test]
async fn delayed_preferred_provider_waits_for_plugin_activation_before_admitting_credits() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let go = s
        .accounts
        .connect_api_key(
            &s,
            Provider::Opencode,
            "Go",
            "opencode-go",
            "fixture-delayed-provider",
            None,
        )
        .await
        .unwrap();
    let _zen = connect(&s).await;

    let models = s.opencode.models(&s).await.unwrap();
    let entry = models["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["model"] == "auto/ling-3-1-flash-free")
        .unwrap();
    let providers = entry["routes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|route| text(route, "provider"))
        .collect::<Vec<_>>();
    assert_eq!(providers, vec!["opencode-go", "opencode"]);

    let lease = s
        .accounts
        .acquire(
            &s,
            "delayed-provider-order",
            Provider::Opencode,
            "auto/ling-3-1-flash-free",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lease.account_id, go.id);
}

#[tokio::test]
async fn structured_provider_caps_allow_replacement_without_exposing_provider_details() {
    for refusal in [
        json!({ "type": "APIError", "status": 402 }),
        json!({ "type": "provider.quota" }),
        json!({ "type": "provider.go-limit" }),
        json!({ "type": "provider.model-budget-limit" }),
    ] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        connect(&s).await;
        s.accounts
            .connect_api_key(&s, Provider::Opencode, "Go", "opencode-go", "go-key", None)
            .await
            .unwrap();
        let mut input = plan(&root, "Build the status panel");
        input["model"] = "opencode-go/ling-3.1-flash-free".into();
        input["opencodeConfig"] = json!({ "fixtureQuotaError": refusal });
        let (result, events) = run(&s, input.clone()).await;
        let error = result.unwrap_err();
        assert!(!error.message.contains("Sensitive provider detail"));
        assert!(cairn_installation::run_output::exhausted(&json!({
            "type": "turn.failed",
            "error": { "code": error.code, "message": error.message },
        })));
        input["sessionId"] = events
            .iter()
            .find(|e| e["type"] == "thread.started")
            .unwrap()["thread_id"]
            .clone();
        input["model"] = MODEL.into();
        input["execution"]["recovery"] = true.into();
        run(&s, input).await.0.unwrap();
    }
}

async fn blocked_steered_turn(root: &TempDir, s: &Service) -> (Value, Value) {
    connect(s).await;
    s.accounts
        .connect_api_key(s, Provider::Opencode, "Go", "opencode-go", "go-key", None)
        .await
        .unwrap();
    let mut input = plan(root, "Implement the change");
    input["opencodeConfig"] = json!({ "fixtureHangInitial": true });
    input["model"] = "opencode-go/ling-3.1-flash-free".into();
    let inbox = root.path().join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let (result, events) = run_with(s, input.clone(), move |event| {
        if event["type"] == "chat.delivered" && event["messageId"] == "initial" {
            std::fs::write(
                inbox.join("messages.json"),
                json!([{
                    "id": "steer",
                    "text": "fixture:opencode-limit Inspect only",
                }])
                .to_string(),
            )
            .unwrap();
        }
    })
    .await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("usage_limit_reached")
    );
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "chat.delivered" && e["messageId"] == "steer")
    );
    let session = events
        .iter()
        .find(|e| e["type"] == "thread.started")
        .unwrap()["thread_id"]
        .clone();
    input["opencodeConfig"] = json!({});
    input["model"] = MODEL.into();
    input["execution"]["recovery"] = true.into();
    (input, session)
}

#[tokio::test]
async fn oversized_v1_receipt_preserves_acknowledgements_without_blocking_a_new_turn() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let path = root.path().join("result.opencode-receipt.json");
    let answer = "a".repeat(4_100_000);
    let legacy = json!({
        "messageId": "before-upgrade",
        "submissions": [["before-upgrade", "msg_first"], ["steer", "msg_second"]],
        "submittedAt": 123,
        "delivered": ["before-upgrade", "steer"],
        "previouslyDelivered": ["earlier"],
        "operationalNotices": [],
        "complete": true,
        "answer": answer,
        "items": [{ "id": "prt_answer", "type": "agent_message", "text": answer }],
    });
    let bytes = serde_json::to_vec(&legacy).unwrap();
    assert!(bytes.len() > 8_000_000);
    std::fs::write(&path, bytes).unwrap();

    let (result, events) = run(&s, plan(&root, "A new request")).await;
    result.unwrap();
    assert!(events.iter().any(|e| e["type"] == "turn.completed"));
    let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["messageId"], "initial");
    let prior = saved["previouslyDelivered"].as_array().unwrap();
    for id in ["before-upgrade", "steer", "earlier"] {
        assert!(prior.contains(&json!(id)));
    }
}

#[tokio::test]
async fn interrupted_v1_handoff_cannot_rebind_steering_to_the_new_session() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let (mut input, previous) = blocked_steered_turn(&root, &s).await;
    let path = root.path().join("result.opencode-receipt.json");
    let mut legacy: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let fields = legacy.as_object_mut().unwrap();
    fields.remove("sessionId");
    fields.remove("fingerprints");
    std::fs::write(&path, legacy.to_string()).unwrap();

    input["execution"]["context"] = "User: Inspect only".into();
    let lease = s
        .accounts
        .acquire(&s, "protocol-test", Provider::Opencode, MODEL)
        .await
        .unwrap()
        .unwrap();
    let broker = broker::serve(&s, &lease).await.unwrap();
    let mut config = s.config.clone();
    config.home = lease.home.parent().unwrap().to_owned();
    let session = interrupt_at_session_start(&config, input.clone()).await;
    assert_ne!(session, previous);
    drop(broker);
    s.accounts.release(&s, &lease).await.unwrap();

    input["sessionId"] = session.clone().into();
    let (result, events) = run(&s, input).await;
    result.unwrap();
    assert!(events.iter().any(|e| e["type"] == "turn.completed"));
    let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["sessionId"], session);
    assert_eq!(saved["submissions"].as_array().unwrap().len(), 1);
    assert!(
        saved["previouslyDelivered"]
            .as_array()
            .unwrap()
            .contains(&json!("steer"))
    );
}

#[tokio::test]
async fn returning_to_opencode_transfers_delivered_steering_once_into_a_new_session() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let (mut input, previous) = blocked_steered_turn(&root, &s).await;
    input["execution"]["context"] = "User: Inspect only".into();
    let (result, events) = run(&s, input).await;
    result.unwrap();
    let session = events
        .iter()
        .find(|e| e["type"] == "thread.started")
        .unwrap()["thread_id"]
        .clone();
    assert_ne!(session, previous);
    assert!(
        !events
            .iter()
            .any(|e| e["type"] == "chat.delivered" && e["messageId"] == "steer")
    );
    let path = Provider::Opencode
        .driver()
        .home(&s, "protocol-test")
        .join("data/opencode/fixture-sessions.json");
    let history: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let users = history[session.as_str().unwrap()]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["type"] == "user")
        .collect::<Vec<_>>();
    assert_eq!(users.len(), 1);
    assert!(text(users[0], "text").contains("Inspect only"));
}

#[tokio::test]
async fn provider_replacement_preserves_the_latest_delivered_steering() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let (mut input, session) = blocked_steered_turn(&root, &s).await;
    input["sessionId"] = session;
    let (result, events) = run(&s, input).await;
    result.unwrap();
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "chat.delivered" && e["messageId"] == "initial")
    );
    let path = Provider::Opencode
        .driver()
        .home(&s, "protocol-test")
        .join("data/opencode/fixture-sessions.json");
    let history = std::fs::read_to_string(path).unwrap();
    assert_eq!(history.matches("Implement the change").count(), 1);
    assert_eq!(history.matches("Inspect only").count(), 1);
    assert_eq!(history.matches("Continued.").count(), 1);
}

#[tokio::test]
async fn persisted_usage_errors_do_not_poison_the_replacement_provider() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    serde_json::to_value(
        s.accounts
            .connect_api_key(&s, Provider::Opencode, "Go", "opencode-go", "go-key", None)
            .await
            .unwrap(),
    )
    .unwrap();
    let mut first = plan(&root, "fixture:opencode-limit Build the status panel.");
    first["model"] = "opencode-go/ling-3.1-flash-free".into();
    let (result, events) = run(&s, first.clone()).await;
    assert!(result.unwrap_err().message.contains("Usage limit reached"));
    let session = text(
        events
            .iter()
            .find(|event| event["type"] == "thread.started")
            .unwrap(),
        "thread_id",
    )
    .to_owned();
    let native_path = Provider::Opencode
        .driver()
        .home(&s, "protocol-test")
        .join("data/opencode/fixture-sessions.json");
    let mut history: Value =
        serde_json::from_slice(&tokio::fs::read(&native_path).await.unwrap()).unwrap();
    let messages = history[session.as_str()]["messages"].as_array().unwrap();
    assert_eq!(messages.last().unwrap()["error"]["status"], 429);
    // Across an ID rollover the old error sorts after the replacement's response.
    // Full creation times must decide which assistant response is newest.
    history[session.as_str()]["messages"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap()["id"] = "msg_ffffffffffffabcdefghijklmn".into();
    tokio::fs::write(&native_path, history.to_string())
        .await
        .unwrap();

    // Keep the same native session and receipt, as the worker does on fallback.
    let mut resumed = first;
    resumed["sessionId"] = session.clone().into();
    resumed["model"] = MODEL.into();
    resumed["execution"]["recovery"] = true.into();
    resumed["opencodeConfig"] = json!({ "fixtureStopAfterEnqueue": true });
    assert!(
        run(&s, resumed.clone())
            .await
            .0
            .unwrap_err()
            .message
            .contains("503")
    );
    resumed["opencodeConfig"] = json!({});
    let (result, events) = run(&s, resumed).await;
    result.unwrap();
    let admission = events
        .iter()
        .position(|event| event["type"] == "chat.delivered" && event["messageId"] == "initial")
        .expect("the replacement must reopen steering");
    assert!(
        events[admission + 1..]
            .iter()
            .any(|event| event["type"] == "turn.completed")
    );
    let history: Value =
        serde_json::from_slice(&tokio::fs::read(native_path).await.unwrap()).unwrap();
    assert_eq!(
        history[session.as_str()]["lastModel"]["providerID"],
        "opencode"
    );
    assert!(
        tokio::fs::read_to_string(root.path().join("result.md"))
            .await
            .unwrap()
            .contains("compact status panel")
    );
}

#[tokio::test]
async fn unknown_go_usage_can_recover_and_resume_the_same_native_session() {
    let (listener, address) = common::bind().await;
    let usage = axum::Router::new().route(
        "/usage",
        axum::routing::get(|| async {
            axum::Json(json!({
                "usage": {
                    "rolling": { "status": "ok", "percent": 25, "resetInSec": 7200 },
                    "weekly": { "status": "ok", "percent": 60, "resetInSec": 86400 },
                    "monthly": { "status": "ok", "percent": 85, "resetInSec": 604800 },
                },
            }))
        }),
    );
    let usage_server = common::serve(listener, usage);
    let root = TempDir::new().unwrap();
    let s = Service::new(Config {
        opencode_bin: common::fixture("opencode.mjs"),
        opencode_go_usage_url: format!("http://{address}/usage"),
        antigravity_bin: "agy".into(),
        ..common::config(root.path())
    })
    .await
    .unwrap();
    let account = s
        .accounts
        .connect_api_key(&s, Provider::Opencode, "Go", "opencode-go", KEY, None)
        .await
        .unwrap();
    let account_id = account.id.to_string();
    assert!(
        s.accounts
            .account(&s, &account_id)
            .await
            .unwrap()
            .usage
            .is_none()
    );

    let mut first = plan(&root, "fixture:opencode-limit Build the status panel.");
    first["model"] = "opencode-go/ling-3.1-flash-free".into();
    let (result, events) = run(&s, first.clone()).await;
    assert!(result.unwrap_err().message.contains("Usage limit reached"));
    let session = text(
        events
            .iter()
            .find(|event| event["type"] == "thread.started")
            .unwrap(),
        "thread_id",
    )
    .to_owned();

    s.accounts
        .exhausted(&s, &account_id, text(&first, "model"))
        .await
        .unwrap();

    // Recovery compares millisecond timestamps. Pin exhaustion before the new
    // reading even when the loopback request completes within one clock tick.
    let mut exhausted = s.accounts.account(&s, &account_id).await.unwrap();
    exhausted.exhausted.as_mut().unwrap().at -= 1;
    s.store.save_coding_account(&exhausted).await.unwrap();

    s.accounts.refresh(&s, &account_id).await.unwrap();
    let recovered = s.accounts.account(&s, &account_id).await.unwrap();
    assert!(recovered.exhausted.is_none());
    assert!(recovered.usage.is_some());

    // A new healthy reading can restore the same account. The saved terminal
    // error must not prevent another native request on that account and session.
    let mut resumed = first;
    resumed["sessionId"] = session.clone().into();
    resumed["execution"]["recovery"] = true.into();
    let (result, events) = run(&s, resumed).await;
    assert!(result.unwrap_err().message.contains("Usage limit reached"));
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "thread.started" && event["thread_id"] == session)
    );
    assert!(events.iter().any(|event| event["type"] == "turn.started"));

    usage_server.abort();
}

async fn read_startup_pid(pid_file: &Path) -> Option<i32> {
    let content = match tokio::fs::read_to_string(pid_file).await {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => panic!("could not read startup PID: {error}"),
    };

    if content.is_empty() {
        return None;
    }

    let pid = content
        .parse::<i32>()
        .expect("fixture must publish an integer PID");
    assert!(pid > 0, "fixture must publish a positive PID");
    Some(pid)
}

#[tokio::test]
async fn startup_pid_readiness_waits_for_publication() {
    let root = TempDir::new().unwrap();
    let pid_file = root.path().join("startup.pid");
    assert_eq!(read_startup_pid(&pid_file).await, None);

    tokio::fs::write(&pid_file, "").await.unwrap();
    assert_eq!(read_startup_pid(&pid_file).await, None);

    let expected = i32::try_from(std::process::id()).unwrap();
    tokio::fs::write(&pid_file, expected.to_string())
        .await
        .unwrap();
    assert_eq!(read_startup_pid(&pid_file).await, Some(expected));
}

#[tokio::test]
async fn cancelling_during_native_startup_kills_the_waiting_process() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let lease = s
        .accounts
        .acquire(&s, "startup-cancel", Provider::Opencode, MODEL)
        .await
        .unwrap()
        .unwrap();
    let _broker = broker::serve(&s, &lease).await.unwrap();
    let mut config = s.config.clone();
    config.home = lease.home.parent().unwrap().to_owned();
    let mut input = plan(&root, "Never reaches the model");
    input["opencodeConfig"] = json!({ "fixtureStartupHang": true });
    let pid_file = lease.home.join("data/opencode/startup.pid");
    let stop = CancellationToken::new();
    let cancellation = stop.clone();
    let (tx, _rx) = mpsc::channel(128);
    let task = tokio::spawn(async move { opencode::run(&config, input, tx, cancellation).await });
    let pid = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(pid) = read_startup_pid(&pid_file).await {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    stop.cancel();
    let result = tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap();
    assert!(result.unwrap_err().message.contains("stopped"));
    tokio::time::timeout(Duration::from_secs(3), async {
        while unsafe { libc::kill(pid, 0) } == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("native process survived startup cancellation");
}

#[tokio::test]
async fn planned_native_stop_during_opencode_subscription_never_sends_the_prompt() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let lease = s
        .accounts
        .acquire(&s, "cancel-test", Provider::Opencode, MODEL)
        .await
        .unwrap()
        .unwrap();
    let _broker = broker::serve(&s, &lease).await.unwrap();
    let mut config = s.config.clone();
    config.home = lease.home.parent().unwrap().to_owned();
    let data = lease.home.join("data/opencode");
    let mut input = plan(&root, "fixture:opencode-hang");
    input["backend"] = "native".into();
    input["opencodeConfig"] = json!({ "fixtureHoldSubscription": true });
    let cancel = CancellationToken::new();
    let stopping = cancel.clone();
    let (tx, _rx) = mpsc::channel(128);
    let task = tokio::spawn(async move { opencode::run(&config, input, tx, stopping).await });
    tokio::time::timeout(Duration::from_secs(10), async {
        while !data.join("subscribing").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    cancel.cancel();
    std::fs::write(data.join("release-subscription"), "go").unwrap();
    let error = task.await.unwrap().unwrap_err();
    assert_ne!(
        error.code.as_deref(),
        Some(cairn_installation::background_jobs::environment::ADAPTER_STOPPED)
    );
    assert!(!data.join("prompt-after-stop").exists());
    assert!(!root.path().join("result.opencode-receipt.json").exists());
}

#[tokio::test]
async fn maintenance_pause_preserves_a_parked_steer_for_exactly_one_delivery_on_resume() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let lease = s
        .accounts
        .acquire(&s, "protocol-test", Provider::Opencode, MODEL)
        .await
        .unwrap()
        .unwrap();
    let broker = broker::serve(&s, &lease).await.unwrap();
    let mut config = s.config.clone();
    config.home = lease.home.parent().unwrap().to_owned();
    let directory = root.path().join("inbox");
    tokio::fs::create_dir_all(&directory).await.unwrap();
    let data = lease.home.join("data/opencode");
    let mut input = plan(&root, "fixture:opencode-hang Original");
    input["backend"] = "native".into();
    input["opencodeConfig"] = json!({
        "fixtureAbortError": "StreamAborted",
        "fixtureParkSteer": true,
    });
    let cancel = CancellationToken::new();
    let (tx, mut rx) = mpsc::channel(128);
    let plan = input.clone();
    let stopping = cancel.clone();
    let task = tokio::spawn(async move { opencode::run(&config, plan, tx, stopping).await });
    let mut session = Value::Null;
    let wire = tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(event) = rx.recv().await {
            if event["type"] == "thread.started" {
                session = event["thread_id"].clone();
            }
            if event["type"] == "chat.delivered" && event["messageId"] == "initial" {
                tokio::fs::write(
                    directory.join("messages.json"),
                    json!([{
                        "id": "steer",
                        "text": "Park this",
                    }])
                    .to_string(),
                )
                .await
                .unwrap();
                break;
            }
        }
        loop {
            if let Ok(wire) = tokio::fs::read_to_string(data.join("parked-steer")).await
                && !wire.is_empty()
            {
                break wire;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the native inbox must accept steering");
    cancel.cancel();
    let paused = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(
        paused.code.as_deref(),
        Some(cairn_installation::background_jobs::environment::ADAPTER_STOPPED)
    );
    while let Some(event) = rx.recv().await {
        assert!(!(event["type"] == "chat.delivered" && event["messageId"] == "steer"));
    }
    drop(broker);
    s.accounts.release(&s, &lease).await.unwrap();

    input["sessionId"] = session.clone();
    input["execution"]["recovery"] = true.into();
    input["opencodeConfig"] = json!({});
    let (result, events) = run(&s, input).await;
    result.unwrap();
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "chat.delivered" && e["messageId"] == "steer")
    );
    let history: Value = serde_json::from_slice(
        &tokio::fs::read(data.join("fixture-sessions.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    let saved = &history[session.as_str().unwrap()];
    assert!(saved["pending"].is_null());
    let users = saved["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["type"] == "user")
        .collect::<Vec<_>>();
    assert_eq!(users.len(), 2);
    assert_eq!(users[1]["id"], wire);
    assert_eq!(users[1]["text"], "Park this");
}

#[tokio::test]
async fn cancellation_stops_a_busy_native_turn() {
    for (error, delayed) in [
        ("MessageAbortedError", false),
        ("APIError", false),
        ("MessageAbortedError", true),
        ("APIError", true),
        ("DelayedInterruption", true),
        ("StreamAborted", true),
        ("StreamFailure", true),
        ("StillActive", true),
        ("NoTerminal", true),
    ] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        connect(&s).await;
        let lease = s
            .accounts
            .acquire(&s, "cancel-test", Provider::Opencode, MODEL)
            .await
            .unwrap()
            .unwrap();
        let _broker = broker::serve(&s, &lease).await.unwrap();
        let mut config = s.config.clone();
        config.home = lease.home.parent().unwrap().to_owned();
        let cancel = CancellationToken::new();
        let (tx, mut rx) = mpsc::channel(128);
        let mut input = plan(&root, "fixture:opencode-hang");
        input["backend"] = "native".into();
        input["opencodeConfig"] = json!({
            "fixtureAbortError": error,
            "fixtureAbortBeforeEvents": delayed,
        });
        let stopping = cancel.clone();
        let task = tokio::spawn(async move { opencode::run(&config, input, tx, stopping).await });
        // Bound fixture startup separately from the short cancellation deadline.
        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(event) = rx.recv().await {
                if event["type"] == "turn.started" {
                    return;
                }
            }
            panic!("OpenCode stopped before the fixture started the turn");
        })
        .await
        .unwrap();
        cancel.cancel();
        let stopped = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(
            stopped.code.as_deref()
                == Some(cairn_installation::background_jobs::environment::ADAPTER_STOPPED),
            matches!(
                error,
                "MessageAbortedError" | "DelayedInterruption" | "StreamAborted"
            ),
            "{error}: {stopped:?}"
        );
    }
}

/// Optional native qualification: the real OpenCode release reports the provider and
/// model catalog that account connection and the model picker read.
/// Run with OPENCODE_NATIVE_BIN set via the credential-isolated backend launcher.
#[tokio::test]
#[ignore = "requires a native OpenCode binary"]
async fn native_cli_lists_providers_and_models() {
    let binary = std::env::var("OPENCODE_NATIVE_BIN").expect("set OPENCODE_NATIVE_BIN");
    let root = TempDir::new().unwrap();
    let s = Service::new(Config {
        opencode_bin: binary,
        ..common::config(root.path())
    })
    .await
    .unwrap();
    let providers = s.opencode.providers(&s).await.unwrap();
    for provider in [
        "opencode",
        "opencode-go",
        "openai",
        "openrouter",
        "anthropic",
    ] {
        assert!(
            providers
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["id"] == provider && !text(p, "name").is_empty()),
            "{providers}"
        );
    }
    // Connecting checks the provider against the same native catalog.
    serde_json::to_value(
        s.accounts
            .connect_api_key(&s, Provider::Opencode, "OpenAI", "openai", KEY, None)
            .await
            .unwrap(),
    )
    .unwrap();
    let models = s.opencode.models(&s).await.unwrap();
    assert!(!models.to_string().contains(KEY));
    assert_eq!(models["error"], "", "{models}");
    assert!(!models["models"].as_array().unwrap().is_empty(), "{models}");
}

/// Optional pinned-native smoke: real OpenCode, a local model server, synthetic auth.
/// Run with OPENCODE_NATIVE_BIN set via the credential-isolated backend launcher.
/// OPENCODE_NATIVE_RESUME_BIN resumes the session with another release: a newer
/// one taking over sessions an installation already holds, or an older one after
/// a rollback.
#[tokio::test]
#[ignore = "requires a native OpenCode binary"]
async fn pinned_native_cli_executes_and_resumes_without_global_plugins() {
    native_round_trip(None, None).await;
}

#[tokio::test]
#[ignore = "requires OPENCODE_NATIVE_BIN (v2) and OPENCODE_V1_BIN (1.19.6)"]
async fn native_cli_migrates_v1_and_rolls_back() {
    let v1 = std::env::var("OPENCODE_V1_BIN").unwrap();
    native_round_trip(Some(&v1), Some("Original V1 prompt.")).await;
    // The v1 adapter published the session ID before submitting any input.
    native_round_trip(Some(&v1), Some("")).await;
    native_round_trip(Some(&v1), None).await;
}

/// Drive the old image's actual HTTP contract. No V1 code or executable is
/// needed in a deployed V2 image.
async fn legacy_turn(
    binary: &str,
    home: &Path,
    plan: &Value,
    id: Option<&str>,
    prompt: &str,
) -> String {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut command = tokio::process::Command::new(binary);
    let mut native = plan["opencodeConfig"].clone();
    native["provider"]["fixture"]["options"]["apiKey"] = KEY.into();
    native["model"] = plan["model"].clone();
    native["small_model"] = plan["model"].clone();
    native["enabled_providers"] = json!(["fixture"]);
    native["mcp"] = json!({});
    let password = uuid::Uuid::new_v4().to_string();
    let mut server = command
        .args(["serve", "--hostname", "127.0.0.1", "--port", "0"])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("OPENCODE_CONFIG_DIR", home.join("config/opencode"))
        .env("OPENCODE_SERVER_PASSWORD", &password)
        .env("OPENCODE_DISABLE_PROJECT_CONFIG", "true")
        .env("OPENCODE_DISABLE_MODELS_FETCH", "true")
        .env("OPENCODE_CONFIG_CONTENT", native.to_string())
        .current_dir(text(plan, "cwd"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
    let url = loop {
        let line = lines.next_line().await.unwrap().unwrap();
        if let Some((_, address)) = line.split_once("listening on ") {
            break address.to_string();
        }
    };
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send = async |path: String, body: Value| {
        client
            .post(format!("{url}{path}"))
            .basic_auth("opencode", Some(&password))
            .json(&body)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let session = match id {
        Some(id) => id.to_owned(),
        None => text(&send("/session".into(), json!({})).await, "id").to_owned(),
    };
    if prompt.is_empty() {
        server.kill().await.unwrap();
        return session;
    }
    let answer = send(
        format!("/session/{session}/message"),
        json!({
            "model": { "providerID": "fixture", "modelID": "fixture-model" },
            "system": "Current legacy instructions.",
            "parts": [{ "type": "text", "text": prompt }],
        }),
    )
    .await;
    assert_eq!(answer["info"]["finish"], "stop");
    server.kill().await.unwrap();
    session
}

// Drop the execution the instant the manager can persist the session ID.
async fn interrupt_at_session_start(config: &Config, input: Value) -> String {
    let (tx, mut rx) = mpsc::channel(1);
    tokio::time::timeout(Duration::from_secs(60), async {
        tokio::select! {
            biased;
            event = rx.recv() => {
                let event: Value = event.unwrap();
                assert_eq!(event["type"], "thread.started");
                text(&event, "thread_id").to_owned()
            }
            result = opencode::run(config, input, tx, CancellationToken::new()) => {
                panic!("session did not start: {result:?}");
            }
        }
    })
    .await
    .unwrap()
}

async fn native_round_trip(v1: Option<&str>, upgrade: Option<&str>) {
    use axum::{Router, http::HeaderMap, routing::post};
    let binary = std::env::var("OPENCODE_NATIVE_BIN").expect("set OPENCODE_NATIVE_BIN");
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let account = serde_json::to_value(
        s.accounts
            .connect_api_key(&s, Provider::Opencode, "Local model", "openai", KEY, None)
            .await
            .unwrap(),
    )
    .unwrap();
    // Keep the public API restricted to built-in providers. This test's custom
    // local provider avoids the native OpenAI-specific Responses loader.
    let id = text(&account, "id");
    let mut stored = s.store.account_fixture(id).await.unwrap().unwrap();
    stored["modelProvider"] = "fixture".into();
    s.store.save_account_fixture(stored).await.unwrap();
    s.vault
        .set(
            &format!("opencode-account:{id}"),
            &json!({ "modelProvider": "fixture", "key": KEY }),
        )
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    // Model requests, to check that a resumed session sends its earlier turns.
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let recorded = requests.clone();
    let check_child = v1.is_none();
    let router = Router::new().route("/v1/chat/completions", post(move |headers: HeaderMap, body: axum::body::Bytes| async move {
        assert_eq!(headers["authorization"], format!("Bearer {KEY}"));
        let request: Value = serde_json::from_slice(&body).unwrap();
        let tools = request["tools"].to_string();
        let messages = request["messages"].to_string();
        let child = request["messages"].as_array().unwrap().iter().any(|message| {
            message["role"] == "user" && message["content"].to_string().contains("Child isolation request")
        });
        let call = if child {
            (!messages.contains("child-shell-check")).then_some("shell")
        } else if tools.contains("probe_allowed") && tools.contains("todowrite") && !messages.contains("native-plan-probe") {
            Some("todowrite")
        } else if tools.contains("probe_allowed") && !messages.contains("called-allowed") {
            Some("probe_allowed")
        } else if tools.contains("probe_confirm") && messages.contains("called-allowed") && !messages.contains("probe_confirm") {
            Some("probe_confirm")
        } else if tools.contains("probe_allowed") && messages.contains("probe_confirm") && !messages.contains("shell-isolated") {
            Some("shell")
        } else if check_child && tools.contains("probe_allowed") && !messages.contains("Child isolation request") {
            Some("subagent")
        } else {
            None
        };
        recorded.lock().unwrap().push(request);
        let (delta, finish) = if let Some(name) = call {
            let arguments = if name == "todowrite" {
                json!({ "todos": [{ "content": "native-plan-probe", "status": "in_progress" }] })
            } else if name == "subagent" {
                json!({
                    "agent": "general",
                    "prompt": "Child isolation request",
                    "description": "Check child shell environment",
                })
            } else if name == "shell" && child {
                json!({
                    "command": "test -z \"$OPENCODE_CONFIG_CONTENT$OPENCODE_PASSWORD$OPENCODE_SERVER_PASSWORD\" && touch child-shell-check",
                    "description": "Check child environment",
                })
            } else if name == "shell" {
                json!({
                    "command": "test -z \"$OPENCODE_CONFIG_CONTENT$OPENCODE_PASSWORD$OPENCODE_SERVER_PASSWORD\" && printf shell-isolated",
                    "description": "Check shell environment",
                })
            } else {
                json!({})
            };
            (json!({
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": format!("call_{name}"),
                    "type": "function",
                    "function": { "name": name, "arguments": arguments.to_string() },
                }],
            }), "tool_calls")
        } else {
            (json!({ "role": "assistant", "content": "Native OpenCode local model passed." }), "stop")
        };
        let chunks = [
            json!({
                "id": "local",
                "object": "chat.completion.chunk",
                "created": 1,
                "model": "fixture-model",
                "choices": [{ "index": 0, "delta": delta, "finish_reason": null }],
            }),
            json!({
                "id": "local",
                "object": "chat.completion.chunk",
                "created": 1,
                "model": "fixture-model",
                "choices": [{ "index": 0, "delta": {}, "finish_reason": finish }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 8, "total_tokens": 18 },
            }),
        ];
        let body = format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n", chunks[0], chunks[1]);
        ([("content-type", "text/event-stream")], body)
    }));
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let model = "fixture/fixture-model";
    let lease = s
        .accounts
        .acquire(&s, "native-test", Provider::Opencode, model)
        .await
        .unwrap()
        .unwrap();
    let _broker = broker::serve(&s, &lease).await.unwrap();
    let mut config = s.config.clone();
    config.opencode_bin = binary;
    config.home = lease.home.parent().unwrap().to_owned();
    // OpenCode must not load this unrelated global config despite HOME being shared
    // with other command-line tools. A nonexistent plugin makes contamination fail.
    tokio::fs::create_dir_all(config.home.join(".opencode"))
        .await
        .unwrap();
    tokio::fs::write(
        config.home.join(".opencode/opencode.json"),
        json!({ "plugin": ["file:///nonexistent-cairn-global-plugin.mjs"] }).to_string(),
    )
    .await
    .unwrap();
    let mut input = plan(
        &root,
        "Reply with the local model result. Do not call tools.",
    );
    input["model"] = model.into();
    input["reasoning"] = "".into();
    input["instructions"] = "Managed instruction for native test.".into();
    input["opencodeConfig"] = json!({
        "mcp": { "probe": {
            "type": "local",
            "command": ["node", common::fixture("opencode-mcp.mjs")],
            "codemode": false,
        } },
        "permission": {
            "*": "allow",
            "probe_*": "deny",
            "probe_allowed": "allow",
            "probe_confirm": "ask",
        },
        "provider": { "fixture": {
            "npm": "@ai-sdk/openai-compatible", "name": "Local test model",
            "options": { "baseURL": format!("http://{address}/v1") },
            "models": { "fixture-model": { "name": "Local test", "limit": { "context": 32000, "output": 4000 } } },
        } },
    });
    if let Some((binary, original)) = v1.zip(upgrade) {
        let session = tokio::time::timeout(
            Duration::from_secs(60),
            legacy_turn(binary, &lease.home, &input, None, original),
        )
        .await
        .unwrap();
        input["sessionId"] = session.into();
    }
    tokio::fs::write(
        root.path().join("opencode.json"),
        r#"{"permission":{"probe_allowed":"deny"}}"#,
    )
    .await
    .unwrap();
    let (tx, mut rx) = mpsc::channel(512);
    let output = tokio::spawn(async move {
        let mut values = Vec::new();
        while let Some(v) = rx.recv().await {
            values.push(v);
        }
        values
    });
    let result = tokio::time::timeout(
        Duration::from_secs(60),
        opencode::run(&config, input.clone(), tx, CancellationToken::new()),
    )
    .await;
    result.expect("native execution timed out").unwrap();
    let events = output.await.unwrap();
    assert!(events.iter().any(|e| e["type"] == "turn.completed"));
    assert!(
        events.iter().any(|event| {
            event["type"] == "item.completed"
                && event["item"]["type"] == "todo_list"
                && event["item"]["items"][0]["text"] == "native-plan-probe"
                && event["item"]["items"][0]["status"] == "in_progress"
        }),
        "the real v2 tool must publish an agent plan"
    );
    if check_child {
        assert!(
            root.path().join("child-shell-check").is_file(),
            "native child must run with a clean environment before completion"
        );
    }
    let answer = tokio::fs::read_to_string(root.path().join("result.md"))
        .await
        .unwrap();
    // The local model returns the same text on every stop. The child can
    // finish before the first stop or wake a second parent response.
    let response = "Native OpenCode local model passed.";
    assert!(
        answer == response || (check_child && answer == format!("{response}\n\n{response}")),
        "{answer}"
    );
    assert!(!lease.home.join("data/opencode/auth.json").exists());

    let session = text(
        events
            .iter()
            .find(|event| event["type"] == "thread.started")
            .unwrap(),
        "thread_id",
    )
    .to_owned();
    for file in std::fs::read_dir(lease.home.join("data/opencode")).unwrap() {
        let path = file.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(path).unwrap();
            assert!(
                !bytes
                    .windows(KEY.len())
                    .any(|window| window == KEY.as_bytes()),
                "native state retained the leased key"
            );
        }
    }
    assert!(
        events
            .iter()
            .any(|event| event["item"]["type"] == "command_execution"
                && event["item"]["exit_code"] == 0
                && text(&event["item"], "aggregated_output").contains("shell-isolated"))
    );
    if upgrade.is_some() {
        assert_eq!(input["sessionId"], session);
        assert!(
            lease
                .home
                .join("data/opencode/cairn-original-v1.db")
                .is_file()
        );
    }
    {
        let recorded = requests.lock().unwrap();
        let main = recorded
            .iter()
            .find(|request| request["tools"].to_string().contains("probe_allowed"))
            .expect("allowed MCP tool missing");
        assert!(!main["tools"].to_string().contains("probe_blocked"));
        assert!(
            !main["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["function"]["name"] == "question")
        );
        assert!(
            main["messages"]
                .to_string()
                .contains("Managed instruction for native test.")
        );
        assert!(!main.to_string().contains(KEY));
        if upgrade.is_some_and(|prompt| !prompt.is_empty()) {
            assert!(main["messages"].to_string().contains("Original V1 prompt."));
        }
        assert!(
            recorded
                .iter()
                .any(|r| r["messages"].to_string().contains("called-allowed"))
        );
        assert!(
            recorded
                .iter()
                .any(|r| r["messages"].to_string().contains("probe_confirm"))
        );
        assert!(
            !recorded
                .iter()
                .any(|r| r["messages"].to_string().contains("called-confirm"))
        );
        assert!(
            events
                .iter()
                .any(|event| event["item"]["tool"] == "probe_allowed"
                    && event["type"] == "item.completed")
        );
    }
    if let Some(binary) = v1 {
        let start = requests.lock().unwrap().len();
        tokio::time::timeout(
            Duration::from_secs(60),
            legacy_turn(
                binary,
                &lease.home,
                &input,
                Some(&session),
                "Rollback prompt.",
            ),
        )
        .await
        .unwrap();
        assert!(requests.lock().unwrap()[start..].iter().any(|request| {
            let messages = request["messages"].to_string();
            messages.contains("Reply with the local model result")
                && messages.contains("Native OpenCode local model passed.")
                && messages.contains("Rollback prompt.")
                && messages.contains("Current legacy instructions.")
                && !messages.contains("Managed instruction for native test.")
        }));
    }
    if let Ok(binary) = std::env::var("OPENCODE_NATIVE_RESUME_BIN") {
        config.opencode_bin = binary;
    }
    let first_turn = requests.lock().unwrap().len();
    input["sessionId"] = session.clone().into();
    input["execution"]["messageId"] = "follow-up".into();
    input["execution"]["text"] = "Continue in the same session. Do not call tools.".into();
    input["output"] = root
        .path()
        .join("follow-up.md")
        .to_string_lossy()
        .into_owned()
        .into();
    let (tx, mut rx) = mpsc::channel(512);
    let output = tokio::spawn(async move {
        let mut values = Vec::new();
        while let Some(value) = rx.recv().await {
            values.push(value);
        }
        values
    });
    let result = tokio::time::timeout(
        Duration::from_secs(60),
        opencode::run(&config, input.clone(), tx, CancellationToken::new()),
    )
    .await;
    result.expect("native resume timed out").unwrap();
    let events = output.await.unwrap();
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "thread.started" && event["thread_id"] == session)
    );
    assert!(events.iter().any(|event| event["type"] == "turn.completed"));
    assert_eq!(
        tokio::fs::read_to_string(root.path().join("follow-up.md"))
            .await
            .unwrap(),
        "Native OpenCode local model passed."
    );
    // The resuming release loaded the stored history rather than starting over.
    assert!(
        requests.lock().unwrap()[first_turn..]
            .iter()
            .any(|request| {
                let messages = request["messages"].to_string();
                messages.contains("Reply with the local model result")
                    && messages.contains("Native OpenCode local model passed.")
                    && messages.contains("Continue in the same session")
                    && (v1.is_none() || messages.contains("Rollback prompt."))
            }),
        "The follow-up request did not include the first turn"
    );

    if let Some(binary) = v1.filter(|_| upgrade.is_none()) {
        // A v1 thread created after a rollback can be empty, even when
        // earlier messages have already been imported and mirrored.
        let empty = tokio::time::timeout(
            Duration::from_secs(60),
            legacy_turn(binary, &lease.home, &input, None, ""),
        )
        .await
        .unwrap();
        input["execution"]["messageId"] = "empty-legacy".into();
        input["sessionId"] = empty.clone().into();
        assert_eq!(
            interrupt_at_session_start(&config, input.clone()).await,
            empty
        );

        input["execution"]["messageId"] = "interrupted".into();
        input["sessionId"] = Value::Null;
        let interrupted = interrupt_at_session_start(&config, input.clone()).await;
        assert_ne!(interrupted, empty);
        tokio::time::timeout(
            Duration::from_secs(60),
            legacy_turn(
                binary,
                &lease.home,
                &input,
                Some(&interrupted),
                "Resume after interruption.",
            ),
        )
        .await
        .unwrap();

        // The v1 adapter resubmits the initial request after a refusal.
        // Verify the real downgraded model input also includes the restriction
        // already acknowledged by v2, even if the manager cleared its inbox.
        let blocked = TempDir::new().unwrap();
        let service = service(&blocked).await;
        let (_, steered) = blocked_steered_turn(&blocked, &service).await;
        let home = Provider::Opencode.driver().home(&service, "protocol-test");
        std::fs::remove_file(blocked.path().join("inbox/messages.json")).unwrap();
        let start = requests.lock().unwrap().len();
        tokio::time::timeout(
            Duration::from_secs(60),
            legacy_turn(
                binary,
                &home,
                &input,
                Some(steered.as_str().unwrap()),
                "Continue the interrupted request. Preserve completed work and verify external effects before repeating an action.\nImplement the change",
            ),
        )
        .await
        .unwrap();
        let recorded = requests.lock().unwrap();
        let messages = recorded[start]["messages"].to_string();
        assert!(messages.contains("Continue the interrupted request."));
        assert_eq!(messages.matches("Inspect only").count(), 1);
    }
    server.abort();
}

#[tokio::test]
async fn native_questions_are_rejected_without_creating_a_cairn_question() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s).await;
    let lease = s
        .accounts
        .acquire(&s, "withdraw-question-test", Provider::Opencode, MODEL)
        .await
        .unwrap()
        .unwrap();
    let _broker = broker::serve(&s, &lease).await.unwrap();
    let mut config = s.config.clone();
    config.home = lease.home.parent().unwrap().to_owned();
    let input = plan(&root, "fixture:opencode-question");
    let (tx, mut rx) = mpsc::channel(128);
    let task =
        tokio::spawn(
            async move { opencode::run(&config, input, tx, CancellationToken::new()).await },
        );
    let mut completed = false;
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            if event["type"] == "chat.question" {
                tokio::fs::create_dir_all(root.path().join("inbox")).await.unwrap();
                tokio::fs::write(root.path().join("inbox/messages.json"), json!([{
                    "id": "withdrawal", "questionId": event["question"]["id"], "questionCancelled": true,
                }]).to_string()).await.unwrap();
            }
            assert!(!(event["type"] == "chat.delivered" && event["messageId"] == "withdrawal"));
            completed |= event["type"] == "turn.completed";
        }
    }).await.unwrap();
    task.await.unwrap().unwrap();
    assert!(completed);
    assert!(lease.home.join("data/opencode/form-rejected").is_file());
    assert_eq!(
        tokio::fs::read_to_string(root.path().join("result.md"))
            .await
            .unwrap(),
        "Native question tools are disabled. Use cairn_workspace.ask_questions to ask the user."
    );
}

#[tokio::test]
async fn key_replacement_keeps_concurrent_account_edits() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let id = text(&connect(&s).await, "id").to_owned();
    let update_guard = s.accounts.lock(&id).await;
    let mut updated = s.accounts.account(&s, &id).await.unwrap();
    let mut replace = Box::pin(s.accounts.connect_api_key(
        &s,
        Provider::Opencode,
        "Zen",
        "opencode",
        "replacement-key",
        Some(&id),
    ));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut replace)
            .await
            .is_err(),
        "replacement must wait for the account edit"
    );
    updated.name = "Paused Zen".into();
    updated.enabled = false;
    updated.max_concurrent_runs = Some(1);
    s.store
        .save_account_fixture(updated.to_value())
        .await
        .unwrap();
    drop(update_guard);

    tokio::time::timeout(Duration::from_secs(5), replace)
        .await
        .unwrap()
        .unwrap();
    let account = s.accounts.account(&s, &id).await.unwrap();
    assert_eq!(account.name, "Paused Zen");
    assert!(!account.enabled);
    assert_eq!(account.max_concurrent_runs, Some(1));
    let credentials = s
        .vault
        .get(&format!("opencode-account:{id}"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(credentials["key"], "replacement-key");
}

#[tokio::test]
async fn connection_order_waits_for_in_flight_account_updates() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let zen = text(&connect(&s).await, "id").to_owned();
    let go = serde_json::to_value(
        s.accounts
            .connect_api_key(&s, Provider::Opencode, "Go", "opencode-go", "go-key", None)
            .await
            .unwrap(),
    )
    .unwrap();
    let go = text(&go, "id").to_owned();

    // A refresh or edit holds this lock while saving its account snapshot.
    let update_guard = s.accounts.lock(&zen).await;
    let mut updating = s.accounts.account(&s, &zen).await.unwrap();
    let order = [go.clone(), zen.clone()];
    let mut reorder = Box::pin(s.accounts.reorder(&s, Provider::Opencode, &order));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut reorder)
            .await
            .is_err(),
        "ordering must wait for the account update to finish"
    );
    updating.name = "Updated Zen".into();
    s.store
        .save_account_fixture(updating.to_value())
        .await
        .unwrap();
    drop(update_guard);

    tokio::time::timeout(Duration::from_secs(5), reorder)
        .await
        .unwrap()
        .unwrap();
    let zen = s.accounts.account(&s, &zen).await.unwrap();
    assert_eq!(zen.name, "Updated Zen");
    assert_eq!(zen.priority, Some(1));
    assert_eq!(s.accounts.account(&s, &go).await.unwrap().priority, Some(0));
}

#[tokio::test]
async fn auto_models_follow_the_connection_order_and_fall_back_when_one_is_exhausted() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let zen = text(&connect(&s).await, "id").to_owned();
    let go = serde_json::to_value(
        s.accounts
            .connect_api_key(&s, Provider::Opencode, "Go", "opencode-go", "go-key", None)
            .await
            .unwrap(),
    )
    .unwrap();
    let go = text(&go, "id").to_owned();
    assert!(
        s.accounts
            .reorder(&s, Provider::Opencode, std::slice::from_ref(&go))
            .await
            .is_err(),
        "an order must list every account"
    );
    serde_json::to_value(
        s.accounts
            .reorder(&s, Provider::Opencode, &[go.clone(), zen.clone()])
            .await
            .unwrap(),
    )
    .unwrap();

    let auto = "auto/ling-3-1-flash-free";
    let models = s.opencode.models(&s).await.unwrap();
    let entry = models["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model"] == auto)
        .unwrap();
    assert_eq!(
        entry["routes"][0]["model"],
        "opencode-go/ling-3.1-flash-free"
    );
    assert_eq!(entry["routes"][1]["model"], MODEL);

    let first = s
        .accounts
        .acquire(&s, "auto-first", Provider::Opencode, auto)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.account_id, go);
    s.accounts.release(&s, &first).await.unwrap();
    s.accounts.exhausted(&s, &go, auto).await.unwrap();
    let next = s
        .accounts
        .acquire(&s, "auto-next", Provider::Opencode, auto)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.account_id, zen);
    s.accounts.release(&s, &next).await.unwrap();

    // A pinned route never moves to another provider.
    let pinned = s
        .accounts
        .acquire(
            &s,
            "pinned",
            Provider::Opencode,
            "opencode-go/ling-3.1-flash-free",
        )
        .await;
    assert!(pinned.unwrap_err().is_conflict());
}

#[tokio::test]
async fn dispatched_native_input_requires_a_readable_transcript_before_reusing_a_missing_key() {
    let root = TempDir::new().unwrap();
    let service = service(&root).await;
    connect(&service).await;
    let mut input = plan(&root, "Run this once");
    input["opencodeConfig"] = json!({ "fixtureStopAfterEnqueue": true });
    let (result, events) = run(&service, input.clone()).await;
    assert!(result.unwrap_err().message.contains("503"));

    let session = events
        .iter()
        .find(|e| e["type"] == "thread.started")
        .unwrap()["thread_id"]
        .as_str()
        .unwrap();
    let path = Provider::Opencode
        .driver()
        .home(&service, "protocol-test")
        .join("data/opencode/fixture-sessions.json");
    let mut history: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let original = history[session]["pending"]["id"].clone();
    input["sessionId"] = session.into();
    input["execution"]["recovery"] = true.into();
    input["reconcileNativeInput"] = true.into();
    input["opencodeConfig"] = json!({});

    for kind in ["synthetic", "unknown"] {
        history[session]["pending"]["type"] = kind.into();
        std::fs::write(&path, history.to_string()).unwrap();
        assert!(run(&service, input.clone()).await.0.is_err());
        let unchanged: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(unchanged[session]["pending"], history[session]["pending"]);
        assert_eq!(unchanged[session]["messages"], history[session]["messages"]);
    }
    history[session]["pending"] = Value::Null;
    for row in [
        json!({"type": "user"}),
        json!({"type": "assistant", "id": original}),
    ] {
        history[session]["messages"] = json!([row]);
        std::fs::write(&path, history.to_string()).unwrap();
        assert!(run(&service, input.clone()).await.0.is_err());
        let unchanged: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(unchanged[session]["messages"], history[session]["messages"]);
    }
    history[session]["messages"] = json!([]);
    std::fs::write(&path, history.to_string()).unwrap();
    run(&service, input).await.0.unwrap();
    let after: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(after[session]["messages"][0]["id"], original);
    assert_eq!(after[session]["messages"][0]["text"], "Run this once");
}
