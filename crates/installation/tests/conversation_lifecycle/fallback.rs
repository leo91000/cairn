//! A turn continues on its agent's fallback model when no account can run its own.
use super::*;
use crate::common::agent_fixture::AgentFixture;
use cairn_installation::{
    config::{MAIN_AGENT_ID, now},
    nodes::LOCAL_NODE_ID,
};

/// An account whose confirmed usage leaves `used` percent spent.
async fn account(app: &App, provider: Provider, changes: Value) -> Value {
    let account = app
        .service
        .accounts
        .create(&app.service, provider, "Fallback fixture")
        .await
        .unwrap();
    let mut account = serde_json::to_value(account).unwrap();
    // No credentials exist here. A first reading keeps the next one from replacing the usage.
    app.service
        .accounts
        .refresh(&app.service, text(&account, "id"))
        .await
        .unwrap();
    account["state"] = "ready".into();
    account["usage"] = usage(10);
    cairn_installation::store::merge(&mut account, &changes);
    app.service
        .store
        .save_account_fixture(account.clone())
        .await
        .unwrap();
    account
}

fn usage(used: u8) -> Value {
    json!({
        "allowed": true,
        "checkedAt": now(),
        "attemptedAt": now(),
        "windows": [{ "id": "w", "usedPercent": used, "models": [] }],
        "resets": null,
    })
}

fn exhausted() -> Value {
    json!({ "usage": usage(100) })
}

/// Only `gpt-6-sol` has a window of its own, and a turn just reached its limit.
fn only_sol_spent() -> Value {
    json!({
        "exhausted": { "at": now() - 1000, "model": "gpt-6-sol", "usage": null },
        "usage": {
            "allowed": true,
            "checkedAt": now(),
            "attemptedAt": now(),
            "windows": [
                { "id": "all", "usedPercent": 20, "models": [] },
                { "id": "sol", "usedPercent": 100, "models": ["gpt-6-sol"] },
            ],
            "resets": null,
        },
    })
}

/// A Codex account whose last readings failed, without a word about its sign-in.
fn unreadable() -> Value {
    json!({
        "state": "error",
        "error": "Unable to read this Codex account. Reconnect it and try again.",
        "checkedAt": now() - 3_600_000,
    })
}

/// A Codex account at its limit, with a banked reset Codex last answered with `error`.
fn banked(error: &str) -> Value {
    let mut usage = usage(100);
    usage["resets"] = json!({ "available": 1 });
    json!({
        "usage": usage,
        "exhausted": { "at": now() - 1000, "model": "gpt-6-sol", "usage": null },
        "resetError": error,
    })
}

async fn configure(app: &App, patch: Value) -> Value {
    app.service
        .agent_fixture(patch, Some(MAIN_AGENT_ID))
        .await
        .unwrap()
}

async fn with_fallback(fallback: Value) -> App {
    let app = App::new().await;
    std::fs::create_dir_all(&app.service.config.home).unwrap();
    common::relay_fixture::claimed(&app.service).await.unwrap();
    configure(
        &app,
        json!({ "provider": "codex", "model": "gpt-6-sol", "fallback": fallback }),
    )
    .await;
    app
}

/// Sends a message and lets admission look for an account once.
async fn send(app: &App, message: Value) -> (String, String, Value) {
    let chat = app.create_chat().await;
    let path = chat_path(&chat);
    let mut input = json!({ "id": id(), "text": "Continue whatever happens" });
    cairn_installation::store::merge(&mut input, &message);
    let (status, body) = app
        .request("POST", &format!("{path}/messages"), input)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    app.tick().await;
    let run_id = text(&chat, "id").to_owned();
    app.service.worker.tick(&app.service).await.unwrap();
    let run = app.service.store.run(&run_id).await.unwrap();
    (path, run_id, run)
}

/// Finishes an accepted switch without starting a coding agent.
async fn switched(app: &App, run_id: &str, provider: Provider) -> Value {
    app.disable_accounts().await;
    app.service.worker.tick(&app.service).await.unwrap();
    let run = wait_for_provider(&app.service, run_id, provider).await;
    assert_eq!(run["status"], "queued");
    assert!(run["cancelRequestedAt"].is_null());
    run
}

/// Ends the current turn as a success.
async fn finish(app: &App, run_id: &str) {
    let run = app.service.store.run(run_id).await.unwrap();
    app.service
        .store
        .change_run_fixture(run_id, json!({ "status": "running" }))
        .await
        .unwrap();
    app.service
        .chat_acknowledge(run_id, text(&run["chatExecution"], "messageId"))
        .await
        .unwrap();
    app.service
        .store
        .save_checkpoint_boundary(run_id, json!({ "completed": true, "launched": true }))
        .await
        .unwrap();
    app.service
        .store
        .change_run_fixture(
            run_id,
            json!({ "status": "succeeded", "sessionId": "saved", "workspace": "/saved", "recoveryPending": false }),
        )
        .await
        .unwrap();
}

async fn statuses(app: &App, run_id: &str) -> Vec<(String, Option<Value>)> {
    let run_id = run_id.to_owned();
    let events = app
        .service
        .store
        .read(move |db| db.event_page(&run_id, 0, 500))
        .await
        .unwrap();
    events
        .into_iter()
        .filter(|event| event.kind == EventKind::Status)
        .map(|event| {
            let payload = event.payload.map(|payload| payload.get().to_owned());
            (
                event.text,
                payload.map(|payload| serde_json::from_str(&payload).unwrap()),
            )
        })
        .collect()
}

#[tokio::test]
async fn an_unavailable_model_moves_the_turn_and_tells_why() {
    for (reason, changes, status) in [
        (
            "usage",
            exhausted(),
            "Codex: usage limit reached. Switching to the agent's fallback, Claude Code.",
        ),
        (
            "account",
            json!({ "enabled": false }),
            "Codex: no account signed in and active. Switching to the agent's fallback, Claude Code.",
        ),
        (
            "account",
            json!({ "state": "error" }),
            "Codex: no account signed in and active. Switching to the agent's fallback, Claude Code.",
        ),
        (
            "account",
            unreadable(),
            "Codex: no account signed in and active. Switching to the agent's fallback, Claude Code.",
        ),
        (
            "usage",
            banked("Banked reset is not eligible yet; checking again automatically."),
            "Codex: usage limit reached. Switching to the agent's fallback, Claude Code.",
        ),
    ] {
        let app = with_fallback(
            json!({ "provider": "claude", "model": "opus", "reasoning": "high", "speed": "" }),
        )
        .await;
        let first = account(&app, Provider::Codex, changes).await;
        app.service
            .accounts
            .unread_since(text(&first, "id"), now() - 660_000);
        account(&app, Provider::Claude, json!({})).await;

        let (path, run_id, run) = send(&app, json!({})).await;
        assert!(run["cancelRequestedAt"].is_number(), "{run}");
        let detail = app.get(&path).await.1;
        assert_eq!(detail["codingAgentSwitch"]["provider"], "claude");
        assert_eq!(detail["codingAgentSwitch"]["automatic"], true);
        assert!(detail["fallback"].is_null(), "{detail}");

        let run = switched(&app, &run_id, Provider::Claude).await;
        assert_eq!(run["snapshot"]["agent"]["model"], "opus");
        assert_eq!(run["snapshot"]["agent"]["reasoning"], "high");
        assert_eq!(
            run["chatExecution"]["messageId"],
            detail["messages"][0]["id"]
        );
        // Rules and plugins read the mark: a failure before the move did not end the turn.
        let mark = json!({ "switchedTurnId": run["chatExecution"]["messageId"] });
        assert!(
            statuses(&app, &run_id)
                .await
                .contains(&(status.to_owned(), Some(mark)))
        );

        let detail = app.get(&path).await.1;
        assert!(detail["codingAgentSwitch"].is_null());
        assert_eq!(detail["fallback"]["provider"], "codex");
        assert_eq!(detail["fallback"]["model"], "gpt-6-sol");
        assert_eq!(detail["fallback"]["reason"], reason);
        assert_eq!(detail["messages"].as_array().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_busy_or_unknown_account_keeps_the_turn_waiting_for_its_model() {
    for (changes, others) in [
        // Its usage could not be read recently: nobody knows whether it is spent.
        (
            json!({ "usage": { "checkedAt": now() - 600_000 } }),
            json!({ "enabled": false }),
        ),
        // Its readings began to fail a moment ago, long after the last good one: the next can
        // succeed.
        (unreadable(), json!({ "enabled": false })),
        // Its banked reset is about to end the limit.
        (banked(""), json!({ "enabled": false })),
        // Another account still has usage, and only lacks a free slot.
        (exhausted(), json!({ "maxConcurrentRuns": 1 })),
    ] {
        let app = with_fallback(json!({ "provider": "claude" })).await;
        account(&app, Provider::Codex, changes).await;
        let other = account(&app, Provider::Codex, others).await;
        account(&app, Provider::Claude, json!({})).await;
        if other["enabled"] == true {
            app.service
                .accounts
                .acquire(&app.service, "other-run", Provider::Codex, "gpt-6-sol")
                .await
                .unwrap()
                .unwrap();
        }

        let (path, _, run) = send(&app, json!({})).await;
        assert!(run["cancelRequestedAt"].is_null(), "{run}");
        assert!(run["accountWaitReason"].is_string(), "{run}");
        assert_eq!(run["snapshot"]["agent"]["provider"], "codex");
        assert!(app.get(&path).await.1["codingAgentSwitch"].is_null());
    }
}

#[tokio::test]
async fn without_a_usable_fallback_the_turn_waits_and_says_so() {
    // No fallback: nothing changes.
    let app = App::new().await;
    std::fs::create_dir_all(&app.service.config.home).unwrap();
    common::relay_fixture::claimed(&app.service).await.unwrap();
    account(&app, Provider::Codex, exhausted()).await;
    account(&app, Provider::Claude, json!({})).await;
    let (_, _, run) = send(&app, json!({})).await;
    assert!(run["cancelRequestedAt"].is_null(), "{run}");
    assert!(
        !text(&run, "accountWaitReason").contains("fallback"),
        "{run}"
    );

    // Its fallback has no usage left either: both reasons show.
    let app = with_fallback(json!({ "provider": "claude" })).await;
    account(&app, Provider::Codex, exhausted()).await;
    account(&app, Provider::Claude, exhausted()).await;
    let (path, run_id, run) = send(&app, json!({})).await;
    let reason = text(&run, "accountWaitReason");
    assert!(
        reason.starts_with("Waiting for a Codex account"),
        "{reason}"
    );
    assert!(
        reason
            .ends_with("The fallback, Claude Code, is not available either: usage limit reached."),
        "{reason}"
    );
    assert!(run["cancelRequestedAt"].is_null(), "{run}");

    // The fallback recovers first, and takes the waiting turn.
    let mut accounts = app.service.store.account_fixtures().await.unwrap();
    let recovered = accounts
        .iter_mut()
        .find(|account| account["provider"] == "claude")
        .unwrap();
    recovered["usage"] = usage(0);
    app.service
        .store
        .save_account_fixture(recovered.clone())
        .await
        .unwrap();
    app.service.worker.tick(&app.service).await.unwrap();
    switched(&app, &run_id, Provider::Claude).await;
    assert_eq!(app.get(&path).await.1["fallback"]["reason"], "usage");
}

#[tokio::test]
async fn an_unknown_model_catalog_never_moves_the_turn() {
    // OpenCode cannot list its models here: nobody knows what its account offers.
    let app = with_fallback(json!({ "provider": "claude" })).await;
    configure(
        &app,
        json!({ "provider": "opencode", "model": "auto/cat-jam-free" }),
    )
    .await;
    account(
        &app,
        Provider::Opencode,
        json!({ "modelProvider": "opencode" }),
    )
    .await;
    account(&app, Provider::Claude, json!({})).await;
    let (_, _, run) = send(&app, json!({})).await;
    assert_eq!(run["snapshot"]["agent"]["provider"], "opencode");
    assert!(run["cancelRequestedAt"].is_null(), "{run}");
    assert!(run["accountWaitReason"].is_string(), "{run}");
}

#[tokio::test]
async fn codex_without_an_account_or_a_host_login_is_no_fallback() {
    let app = with_fallback(json!({ "provider": "claude" })).await;
    configure(
        &app,
        json!({ "provider": "claude", "model": "", "fallback": { "provider": "codex" } }),
    )
    .await;
    account(&app, Provider::Claude, exhausted()).await;
    let (_, _, run) = send(&app, json!({})).await;
    assert!(run["cancelRequestedAt"].is_null(), "{run}");
    assert!(
        text(&run, "accountWaitReason").ends_with(
            "The fallback, Codex, is not available either: no account signed in and active."
        ),
        "{run}"
    );
}

#[tokio::test]
async fn codex_that_was_never_connected_moves_the_turn_unless_the_host_is_signed_in() {
    let app = with_fallback(json!({ "provider": "claude", "model": "opus" })).await;
    account(&app, Provider::Claude, json!({})).await;
    let (path, run_id, _) = send(&app, json!({})).await;
    switched(&app, &run_id, Provider::Claude).await;
    assert_eq!(app.get(&path).await.1["fallback"]["reason"], "account");

    let app = with_fallback(json!({ "provider": "claude", "model": "opus" })).await;
    account(&app, Provider::Claude, json!({})).await;
    let login = app.service.config.home.join(".codex");
    std::fs::create_dir_all(&login).unwrap();
    std::fs::write(
        login.join("auth.json"),
        json!({ "OPENAI_API_KEY": "fixture" }).to_string(),
    )
    .unwrap();
    let (path, _, run) = send(&app, json!({})).await;
    assert_eq!(run["snapshot"]["agent"]["provider"], "codex", "{run}");
    assert!(app.get(&path).await.1["codingAgentSwitch"].is_null());

    // Its fallback cannot run either: the turn starts as before, and the log says why.
    let app = with_fallback(json!({ "provider": "claude", "model": "opus" })).await;
    account(&app, Provider::Claude, exhausted()).await;
    let (_, run_id, run) = send(&app, json!({})).await;
    assert_eq!(run["snapshot"]["agent"]["provider"], "codex", "{run}");
    let why = "The fallback, Claude Code, is not available either: usage limit reached.";
    let logged = statuses(&app, &run_id).await;
    assert!(logged.iter().any(|(text, _)| text == why), "{logged:?}");
}

#[tokio::test]
async fn a_turn_never_moves_to_an_account_nobody_can_tell_about() {
    let app = with_fallback(json!({ "provider": "claude" })).await;
    configure(
        &app,
        json!({ "provider": "claude", "model": "", "fallback": { "provider": "codex" } }),
    )
    .await;
    account(&app, Provider::Claude, exhausted()).await;
    let second = account(&app, Provider::Codex, unreadable()).await;
    let (_, run_id, run) = send(&app, json!({})).await;
    assert!(run["cancelRequestedAt"].is_null(), "{run}");
    assert!(
        text(&run, "accountWaitReason")
            .ends_with("The fallback, Codex, is not available either: no account ready yet."),
        "{run}"
    );

    // Its next reading succeeds: it takes the waiting turn.
    let mut read = second;
    read["state"] = "ready".into();
    read["error"] = "".into();
    app.service.store.save_account_fixture(read).await.unwrap();
    app.service.worker.tick(&app.service).await.unwrap();
    let run = app.service.store.run(&run_id).await.unwrap();
    assert!(run["cancelRequestedAt"].is_number(), "{run}");
}

#[tokio::test]
async fn waiting_messages_written_for_the_first_model_follow_the_conversation() {
    let app =
        with_fallback(json!({ "provider": "claude", "model": "opus", "reasoning": "high" })).await;
    account(&app, Provider::Codex, exhausted()).await;
    account(&app, Provider::Claude, json!({})).await;
    let chat = app.create_chat().await;
    let path = chat_path(&chat);
    let mut sent = Vec::new();
    for message in [
        json!({ "text": "First" }),
        json!({ "text": "Same coding agent", "provider": "codex" }),
        json!({ "text": "Another model", "model": "gpt-6-luna" }),
        json!({ "text": "Same model", "provider": "codex", "model": "gpt-6-sol", "reasoning": "low", "speed": "fast" }),
        json!({ "text": "Another coding agent", "provider": "antigravity" }),
        json!({ "text": "After another coding agent" }),
        json!({ "text": "Back to the first", "provider": "codex" }),
    ] {
        let mut input = json!({ "id": id(), "mode": "queue" });
        cairn_installation::store::merge(&mut input, &message);
        let (status, body) = app
            .request("POST", &format!("{path}/messages"), input.clone())
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        sent.push(input);
    }
    app.tick().await;
    app.service.worker.tick(&app.service).await.unwrap();
    switched(&app, text(&chat, "id"), Provider::Claude).await;

    let detail = app.get(&path).await.1;
    let choices = detail["messages"]
        .as_array()
        .unwrap()
        .iter()
        .skip(1)
        .map(|message| {
            ["provider", "model", "reasoning", "speed"].map(|field| text(message, field))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        choices,
        [
            // Named: a message ahead of it that keeps another choice would lend it its own.
            ["claude", "opus", "high", ""],
            ["codex", "gpt-6-luna", "", ""],
            ["claude", "opus", "high", ""],
            ["antigravity", "", "", ""],
            ["", "", "", ""],
            ["claude", "opus", "high", ""],
        ],
        "{detail}"
    );

    // An app that missed the first answer sends the same messages again.
    for input in &sent {
        let (status, body) = app
            .request("POST", &format!("{path}/messages"), input.clone())
            .await;
        assert_eq!(status, StatusCode::OK, "{input} {body}");
    }
    let mut other = sent[2].clone();
    other["text"] = "Another request".into();
    let (status, body) = app
        .request("POST", &format!("{path}/messages"), other)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        app.get(&path).await.1["messages"].as_array().unwrap().len(),
        sent.len()
    );

    // Cairn made these changes: removing the messages still finds them as their person left them.
    for message in &detail["messages"].as_array().unwrap()[1..] {
        let (status, body) = app
            .request(
                "DELETE",
                &format!("{path}/messages/{}", text(message, "id")),
                json!({}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let chat = text(&chat, "id").to_owned();
    let (person, reached): (Option<String>, Option<String>) = app
        .service
        .store
        .read(move |db| {
            Ok(db.0.query_row(
                "SELECT account_id,reached_by FROM conversation_writers WHERE chat_id=?",
                [chat],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        })
        .await
        .unwrap();
    assert!(person.is_some());
    assert_eq!(reached, None);
}

#[tokio::test]
async fn the_fallback_follows_the_defaults_of_its_coding_agent() {
    let app = with_fallback(json!({ "provider": "claude", "model": "opus" })).await;
    common::save_native_configuration(
        &app.service,
        "claude",
        None,
        r#"{"effortLevel":"low","model":"haiku"}"#,
    )
    .await;
    account(&app, Provider::Codex, exhausted()).await;
    account(&app, Provider::Claude, json!({})).await;
    let (_, run_id, _) = send(&app, json!({})).await;
    let run = switched(&app, &run_id, Provider::Claude).await;
    assert_eq!(run["snapshot"]["agent"]["model"], "opus");
    assert_eq!(run["snapshot"]["agent"]["reasoning"], "low");

    // OpenCode needs a model: its default completes the choice, and without one it is refused.
    let choice = json!({ "fallback": { "provider": "opencode" } });
    let refused = app
        .service
        .agent_fixture(choice.clone(), Some(MAIN_AGENT_ID))
        .await;
    assert!(refused.is_err(), "{refused:?}");
    common::save_native_configuration(
        &app.service,
        "opencode",
        None,
        r#"{"model":"opencode/cat-jam-free"}"#,
    )
    .await;
    let saved = configure(&app, choice).await;
    assert_eq!(saved["fallback"]["provider"], "opencode");
    assert_eq!(saved["fallback"]["model"], "");
}

#[tokio::test]
async fn the_conversation_stays_on_the_fallback_until_someone_returns_to_the_first_model() {
    let app = with_fallback(json!({ "provider": "claude", "model": "opus" })).await;
    account(&app, Provider::Codex, exhausted()).await;
    account(&app, Provider::Claude, json!({})).await;
    let (path, run_id, _) = send(&app, json!({})).await;
    switched(&app, &run_id, Provider::Claude).await;

    let next = async |message: Value| {
        finish(&app, &run_id).await;
        let mut input = json!({ "id": id(), "text": "Next" });
        cairn_installation::store::merge(&mut input, &message);
        let (status, body) = app
            .request("POST", &format!("{path}/messages"), input)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        app.tick().await;
        app.get(&path).await.1
    };

    let detail = next(json!({})).await;
    assert_eq!(
        detail["execution"]["snapshot"]["agent"]["provider"],
        "claude"
    );
    assert_eq!(detail["fallback"]["model"], "gpt-6-sol");

    // The button selects the first model for the next message, and the notice leaves.
    let first = detail["fallback"].clone();
    let detail = next(json!({ "provider": first["provider"], "model": first["model"] })).await;
    assert_eq!(
        detail["execution"]["snapshot"]["agent"]["provider"], "codex",
        "{detail}"
    );
    assert_eq!(
        detail["execution"]["snapshot"]["agent"]["model"],
        "gpt-6-sol"
    );
    assert!(detail["fallback"].is_null(), "{detail}");

    // A new conversation starts on the first model again.
    let chat = app.create_chat().await;
    let (_, detail) = app.get(&chat_path(&chat)).await;
    assert!(detail["fallback"].is_null(), "{detail}");
}

#[tokio::test]
async fn a_message_for_another_model_does_not_hide_the_way_back_from_the_next_one() {
    let app = with_fallback(json!({ "provider": "claude", "model": "opus" })).await;
    account(&app, Provider::Codex, exhausted()).await;
    account(&app, Provider::Claude, json!({})).await;
    let chat = app.create_chat().await;
    let path = chat_path(&chat);
    for message in [
        json!({ "text": "First" }),
        json!({ "text": "Another coding agent", "provider": "antigravity" }),
        json!({ "text": "Written for the first model", "provider": "codex" }),
        json!({ "text": "Another one", "provider": "antigravity" }),
    ] {
        let mut input = json!({ "id": id(), "mode": "queue" });
        cairn_installation::store::merge(&mut input, &message);
        let (status, body) = app
            .request("POST", &format!("{path}/messages"), input)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    app.tick().await;
    app.service.worker.tick(&app.service).await.unwrap();
    let run_id = text(&chat, "id");
    switched(&app, run_id, Provider::Claude).await;

    for (provider, first) in [
        ("antigravity", Value::Null),
        ("claude", "gpt-6-sol".into()),
        ("antigravity", Value::Null),
    ] {
        finish(&app, run_id).await;
        app.tick().await;
        let detail = app.get(&path).await.1;
        assert_eq!(
            detail["execution"]["snapshot"]["agent"]["provider"], provider,
            "{detail}"
        );
        assert_eq!(detail["fallback"]["model"], first, "{detail}");
    }
    // Nothing is left to bring the conversation back.
    let run = app.service.store.run(run_id).await.unwrap();
    assert!(run["codingAgentFallback"].is_null(), "{run}");
}

#[tokio::test]
async fn a_move_someone_stops_can_start_again_once_the_turn_resumes() {
    let app = with_fallback(json!({ "provider": "claude", "model": "opus" })).await;
    account(&app, Provider::Codex, exhausted()).await;
    account(&app, Provider::Claude, json!({})).await;
    let (path, run_id, run) = send(&app, json!({})).await;
    assert!(run["cancelRequestedAt"].is_number(), "{run}");

    for (action, input) in [("stop", json!({})), ("resume", json!({}))] {
        let (status, body) = app
            .request("POST", &format!("{path}/{action}"), input)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let detail = app.get(&path).await.1;
        assert!(detail["codingAgentSwitch"].is_null(), "{detail}");
        assert_eq!(
            detail["execution"]["snapshot"]["agent"]["provider"],
            "codex"
        );
    }
    app.service.worker.tick(&app.service).await.unwrap();
    let detail = app.get(&path).await.1;
    assert_eq!(
        detail["codingAgentSwitch"]["provider"], "claude",
        "{detail}"
    );
    switched(&app, &run_id, Provider::Claude).await;
}

#[tokio::test]
async fn a_message_returned_after_the_move_comes_back_for_the_fallback() {
    let app = with_fallback(json!({ "provider": "claude", "model": "opus" })).await;
    account(&app, Provider::Codex, exhausted()).await;
    account(&app, Provider::Claude, json!({})).await;
    let (path, run_id, _) = send(&app, json!({ "provider": "codex" })).await;
    switched(&app, &run_id, Provider::Claude).await;

    let (status, body) = app
        .request("POST", &format!("{path}/stop"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    app.service.worker.tick(&app.service).await.unwrap();
    common::eventually(
        std::time::Duration::from_secs(5),
        std::time::Duration::from_millis(20),
        async || {
            let run = app.service.store.run(&run_id).await.unwrap();
            (run["status"] == "cancelled").then_some(())
        },
    )
    .await;
    app.tick().await;
    let detail = app.get(&path).await.1;
    assert!(detail["messages"][0]["returnedTo"].is_string(), "{detail}");
    assert_eq!(detail["messages"][0]["provider"], "claude");
    assert_eq!(detail["fallback"]["provider"], "codex");
}

#[tokio::test]
async fn stopping_a_second_move_keeps_the_way_back_to_the_first_model() {
    let app = with_fallback(json!({ "provider": "claude", "model": "opus" })).await;
    account(&app, Provider::Codex, exhausted()).await;
    account(&app, Provider::Claude, json!({})).await;
    let (path, run_id, _) = send(&app, json!({})).await;
    switched(&app, &run_id, Provider::Claude).await;

    // The next turn chose another model of the fallback's coding agent, now out of usage.
    let turn = id();
    let mut run = app.service.store.run(&run_id).await.unwrap();
    run["snapshot"]["agent"]["model"] = "sonnet".into();
    run["chatExecution"]["messageId"] = turn.clone().into();
    app.service
        .store
        .change_run_fixture(
            &run_id,
            json!({ "snapshot": run["snapshot"], "chatExecution": run["chatExecution"] }),
        )
        .await
        .unwrap();
    for mut saved in app.service.store.account_fixtures().await.unwrap() {
        if saved["provider"] == "claude" {
            saved["enabled"] = true.into();
            saved["usage"] = json!({
                "allowed": true,
                "checkedAt": now(),
                "attemptedAt": now(),
                "windows": [
                    { "id": "all", "usedPercent": 20, "models": [] },
                    { "id": "sonnet", "usedPercent": 100, "models": ["sonnet"] },
                ],
                "resets": null,
            });
            app.service.store.save_account_fixture(saved).await.unwrap();
        }
    }
    assert_eq!(app.get(&path).await.1["fallback"]["provider"], "codex");
    app.service.worker.tick(&app.service).await.unwrap();
    let detail = app.get(&path).await.1;
    assert_eq!(detail["codingAgentSwitch"]["automatic"], true, "{detail}");

    let (status, body) = app
        .request("POST", &format!("{path}/stop"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let detail = app.get(&path).await.1;
    assert!(detail["codingAgentSwitch"].is_null(), "{detail}");
    assert_eq!(detail["fallback"]["provider"], "codex", "{detail}");
}

#[tokio::test]
async fn a_turn_never_moves_to_a_coding_agent_its_nodes_cannot_run() {
    for (os, moves) in [("windows", false), ("linux", true)] {
        let app = with_fallback(json!({ "provider": "antigravity" })).await;
        app.service
            .store
            .put_node_fixture(json!({
                "id": LOCAL_NODE_ID,
                "local": true,
                "accepting": true,
                "capabilities": { "os": os, "backend": "firecracker" },
            }))
            .await
            .unwrap();
        account(&app, Provider::Codex, exhausted()).await;
        account(&app, Provider::Antigravity, json!({})).await;

        let (_, _, run) = send(&app, json!({})).await;
        assert_eq!(run["cancelRequestedAt"].is_number(), moves, "{os}: {run}");
    }
}

#[tokio::test]
async fn one_turn_moves_once() {
    let app = with_fallback(json!({ "provider": "claude" })).await;
    account(&app, Provider::Codex, exhausted()).await;
    account(&app, Provider::Claude, json!({})).await;
    let (path, run_id, run) = send(&app, json!({})).await;
    switched(&app, &run_id, Provider::Claude).await;

    // Someone goes back to Codex for this turn: it waits there instead of leaving again.
    app.service
        .store
        .change_run_fixture(
            &run_id,
            json!({ "accountWaitReason": "Waiting for a Claude Code account with available usage." }),
        )
        .await
        .unwrap();
    for mut saved in app.service.store.account_fixtures().await.unwrap() {
        saved["enabled"] = true.into();
        saved["usage"] = usage(0);
        app.service.store.save_account_fixture(saved).await.unwrap();
    }
    let (status, body) = app
        .request(
            "POST",
            &format!("{path}/coding-agent"),
            json!({ "requestId": uuid::Uuid::new_v4(), "turnId": run["chatExecution"]["messageId"], "provider": "codex" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    switched(&app, &run_id, Provider::Codex).await;
    for mut saved in app.service.store.account_fixtures().await.unwrap() {
        saved["enabled"] = true.into();
        if saved["provider"] == "codex" {
            saved["usage"] = usage(100);
        }
        app.service.store.save_account_fixture(saved).await.unwrap();
    }
    app.service.worker.tick(&app.service).await.unwrap();
    let run = app.service.store.run(&run_id).await.unwrap();
    assert!(run["cancelRequestedAt"].is_null(), "{run}");
    assert_eq!(run["snapshot"]["agent"]["provider"], "codex");
    assert!(app.get(&path).await.1["fallback"].is_null());
}

#[tokio::test]
async fn a_plan_turn_only_moves_to_a_coding_agent_that_can_keep_it() {
    for (provider, model, moves) in [
        (Provider::Opencode, "opencode/cat-jam-free", false),
        (Provider::Claude, "", true),
    ] {
        let app = with_fallback(json!({ "provider": provider.as_str(), "model": model })).await;
        app.enable_plan().await;
        account(&app, Provider::Codex, exhausted()).await;
        let model_provider = json!({ "modelProvider": "opencode" });
        let changes = if provider == Provider::Opencode {
            model_provider
        } else {
            json!({})
        };
        account(&app, provider, changes).await;
        let (_, run_id, run) = send(&app, json!({ "plan": true })).await;
        assert_eq!(run["chatExecution"]["plan"], true, "{run}");
        assert_eq!(run["cancelRequestedAt"].is_number(), moves, "{run}");
        if moves {
            let run = switched(&app, &run_id, provider).await;
            assert_eq!(run["chatExecution"]["plan"], true, "{run}");
        }
    }
}

#[tokio::test]
async fn another_model_of_the_same_coding_agent_can_be_the_fallback() {
    let app = with_fallback(json!({ "provider": "codex", "model": "gpt-6-luna" })).await;
    account(&app, Provider::Codex, only_sol_spent()).await;
    let (path, run_id, run) = send(&app, json!({})).await;
    assert!(run["cancelRequestedAt"].is_number(), "{run}");
    let lease = |model| {
        app.service
            .accounts
            .acquire(&app.service, "other-run", Provider::Codex, model)
    };
    assert!(lease("gpt-6-sol").await.is_err());
    lease("gpt-6-luna").await.unwrap().unwrap();
    app.disable_accounts().await;
    app.service.worker.tick(&app.service).await.unwrap();
    let run = common::eventually(
        std::time::Duration::from_secs(5),
        std::time::Duration::from_millis(20),
        async || {
            let run = app.service.store.run(&run_id).await.unwrap();
            (run["snapshot"]["agent"]["model"] == "gpt-6-luna").then_some(run)
        },
    )
    .await;
    assert_eq!(run["snapshot"]["agent"]["provider"], "codex");
    assert_eq!(app.get(&path).await.1["fallback"]["model"], "gpt-6-sol");
    // It never launched, and says so: Antigravity sends a relaunched message only on that proof.
    let checkpoint = app
        .service
        .store
        .read(move |db| db.checkpoint_boundary(&run_id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(checkpoint["launched"], false, "{checkpoint}");
}

#[tokio::test]
async fn the_next_account_is_one_that_can_run_every_model() {
    let app = with_fallback(json!({ "provider": "codex", "model": "gpt-6-luna" })).await;
    let spent = account(&app, Provider::Codex, only_sol_spent()).await;
    let other = account(&app, Provider::Codex, json!({ "usage": usage(50) })).await;
    let listed = serde_json::to_value(app.service.accounts.list(&app.service).await.unwrap());
    let status = |account: &Value| {
        listed
            .as_ref()
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .find(|listed| listed["id"] == account["id"])
            .unwrap()["status"]
            .clone()
    };
    assert_eq!(status(&spent), "waiting");
    assert_eq!(status(&other), "next");
}

#[tokio::test]
async fn an_agent_keeps_replaces_and_drops_its_fallback() {
    let app = with_fallback(json!({ "provider": "claude", "model": "opus" })).await;
    let saved = configure(&app, json!({ "description": "Older editor" })).await;
    assert_eq!(saved["fallback"]["provider"], "claude");

    let save = async |patch: Value| {
        app.service
            .agent_fixture(patch, Some(MAIN_AGENT_ID))
            .await
            .map_err(|error| error.message)
    };
    for (fallback, message) in [
        (
            json!({ "provider": "codex" }),
            "Name two different models to use the same coding agent as a fallback.",
        ),
        (
            json!({ "provider": "codex", "model": "gpt-6-sol" }),
            "Name two different models to use the same coding agent as a fallback.",
        ),
        (
            json!({ "provider": "claude", "speed": "fast" }),
            "Speed applies only to Codex. Remove it from the fallback model.",
        ),
    ] {
        assert_eq!(
            save(json!({ "fallback": fallback })).await,
            Err(message.into())
        );
    }

    // An editor that does not know the field moves the agent to its fallback's model, which
    // nobody could then correct there.
    let agent = app
        .service
        .store
        .agent(MAIN_AGENT_ID)
        .await
        .unwrap()
        .unwrap();
    let mut settings = serde_json::to_value(&agent.settings).unwrap();
    let put = async |settings: &Value| {
        app.request(
            "PUT",
            &format!("/api/agents/{MAIN_AGENT_ID}"),
            json!({
                "agentId": MAIN_AGENT_ID,
                "revision": agent.revision,
                "settings": settings,
                "review": { "nativeNodeReviews": [], "reapproveDelegations": [] },
            }),
        )
        .await
    };
    // A forgotten provider is an error, not a removal.
    settings["fallback"] = json!({ "model": "sonnet" });
    let (status, refused) = put(&settings).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");

    settings["provider"] = "claude".into();
    settings["model"] = "opus".into();
    settings.as_object_mut().unwrap().remove("fallback");
    let (status, saved) = put(&settings).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert!(saved["fallback"].is_null(), "{saved}");

    let saved = save(json!({ "fallback": { "provider": "codex", "speed": "fast" } }))
        .await
        .unwrap();
    assert_eq!(saved["fallback"]["speed"], "fast");
    let saved = save(json!({ "fallback": { "provider": null } }))
        .await
        .unwrap();
    assert!(saved["fallback"].is_null(), "{saved}");
    let saved = configure(&app, json!({ "description": "Still none" })).await;
    assert!(saved["fallback"].is_null(), "{saved}");
}
