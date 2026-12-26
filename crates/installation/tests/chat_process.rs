use crate::common;

use cairn_installation::{chat_process, config::Config, skills::atomic_write, validation::text};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn config(root: &TempDir) -> Config {
    Config {
        codex_bin: common::fixture("codex.mjs"),
        ..common::config(root.path())
    }
}

fn plan(root: &TempDir, text: &str) -> Value {
    json!({
        "execution": { "messageId": "original-message", "text": text, "recovery": false },
        "instructions": "Test instructions",
        "inputDirectory": root.path().join("inbox"),
        "output": root.path().join("result.md"),
        "cwd": root.path(),
        "model": "",
        "reasoning": "medium",
        "sandbox": "yolo",
        "writableRoots": [],
        "args": [],
    })
}

/// Creates the inbox and the Codex home of a plan, and returns that home.
fn prepare(root: &TempDir) -> PathBuf {
    std::fs::create_dir(root.path().join("inbox")).unwrap();
    let home = root.path().join("codex");
    std::fs::create_dir(&home).unwrap();
    home
}

#[tokio::test]
async fn native_sandbox_failures_stop_before_delivery_and_preserve_startup_diagnostics() {
    use std::os::unix::fs::PermissionsExt;

    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let mut config = config(&root);
    let binary = root.path().join("codex-wrapper");
    std::fs::write(
        &binary,
        format!(
            r#"#!/bin/sh
case " $* " in
    *" sandbox "*)
        if test -f "$CODEX_HOME/full"; then
            echo "PRIVATE STDERR EDQUOT" >&2
        else
            echo "bubblewrap is unavailable" >&2
        fi
        exit 101 ;;
esac
exec "{}" "$@"
"#,
            config.codex_bin
        ),
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    config.codex_bin = binary.to_string_lossy().into_owned();

    let run = async |sandbox: &str| {
        let mut turn = plan(&root, "hello");
        turn["backend"] = "native".into();
        turn["sandbox"] = sandbox.into();
        let (tx, mut rx) = mpsc::channel(64);
        let result = chat_process::run(&config, &home, turn, tx, CancellationToken::new()).await;
        if result.is_err() {
            assert!(rx.try_recv().is_err());
        }
        result
    };

    for sandbox in ["workspace-write", "read-only"] {
        let error = run(sandbox).await.unwrap_err();
        assert_eq!(error.status, 503);
        assert!(error.message.contains("bubblewrap"));
    }
    run("yolo").await.unwrap();

    std::fs::write(home.join("full"), "").unwrap();
    let error = run("workspace-write").await.unwrap_err();
    assert!(error.message.contains("EDQUOT"));
    assert!(!error.message.contains("PRIVATE STDERR"));

    std::fs::remove_file(binary).unwrap();
    let error = run("read-only").await.unwrap_err();
    assert!(error.message.contains("executable"));
    assert!(!error.message.contains("bubblewrap"));
}

#[tokio::test]
async fn replaying_a_turn_start_does_not_open_a_new_activity_boundary() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    let turn = plan(&root, "fixture:replayed-turn-start");
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        chat_process::run(&config, &home, turn, tx, CancellationToken::new()).await
    });
    let events = tokio::time::timeout(Duration::from_secs(30), async {
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        events
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();
    let activity: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "turn.started" || event["item"]["id"] == "tool-after-start"
        })
        .map(|event| text(event, "type"))
        .collect();
    assert_eq!(activity, ["turn.started", "item.started", "item.completed"]);
}

#[tokio::test]
async fn fine_text_deltas_do_not_exhaust_the_native_output_budget() {
    check_text_stream_output_budget(false).await;
}

#[tokio::test]
async fn ignored_provider_and_foreign_thread_notifications_do_not_force_text_snapshots() {
    check_text_stream_output_budget(true).await;
}

async fn check_text_stream_output_budget(ignored_noise: bool) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use cairn_installation::{microvm::protocol::Event, run_output};

    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let answer = "x".repeat(24_000);
    std::fs::write(
        home.join("fixture-text-stream.json"),
        json!({ "text": answer, "deltaCharacters": 4, "ignoredNoise": ignored_noise }).to_string(),
    )
    .unwrap();
    let config = config(&root);
    let turn = plan(&root, "fixture:bounded-text-stream");
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        chat_process::run(&config, &home, turn, tx, CancellationToken::new()).await
    });
    let mut encoded_bytes = 0;
    let mut snapshots = 0;
    let mut completed_text = None;
    let mut completed_turn = false;
    while let Some(event) = rx.recv().await {
        // The real adapter and guest serializer feed the native controller's
        // unchanged Output envelope. Per-line chunks conservatively include
        // more frame overhead than a pipe joining neighboring short lines.
        for chunk in run_output::event_line(&event).chunks(16_384) {
            encoded_bytes += serde_json::to_vec(&Event::Output {
                stderr: false,
                data: STANDARD.encode(chunk),
            })
            .unwrap()
            .len()
                + 1;
        }
        if event["item"]["type"] == "agent_message"
            && text(&event["item"], "id").starts_with("reply-")
        {
            snapshots += usize::from(event["type"] == "item.updated");
            if event["type"] == "item.completed" {
                completed_text = Some(text(&event["item"], "text").to_owned());
            }
        }
        completed_turn |= event["type"] == "turn.completed";
    }
    task.await.unwrap().unwrap();
    assert_eq!(completed_text.as_deref(), Some(answer.as_str()));
    assert!(completed_turn);
    assert!(snapshots > 1, "The answer must remain streamed.");
    assert!(
        encoded_bytes < 8 * 1024 * 1024,
        "24KB answer amplified into {encoded_bytes} native log bytes ({snapshots} snapshots)."
    );
}

#[tokio::test]
async fn idle_text_tail_reaches_live_consumers_before_they_release_more_output() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let limit = root.path().join("stream-limit");
    std::fs::write(&limit, "5").unwrap();
    let config = config(&root);
    let turn = plan(&root, &format!("fixture:stream-limit:{}", limit.display()));
    let stop = CancellationToken::new();
    let stopping = stop.clone();
    let (tx, mut rx) = mpsc::channel(64);
    let task =
        tokio::spawn(async move { chat_process::run(&config, &home, turn, tx, stopping).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = rx.recv().await.unwrap();
            assert_ne!(event["type"], "turn.failed");
            if event["type"] == "item.updated" && text(&event["item"], "text").ends_with(" 005") {
                break;
            }
        }
    })
    .await
    .expect("A paused stream's last20freshbytes must become visible without more provider output.");
    // The existing live/reconnect browser fixture waits for005 before releasing
    // more text. Stop this isolated turn after proving that same boundary.
    stop.cancel();
    while rx.recv().await.is_some() {}
    assert_eq!(
        task.await.unwrap().unwrap_err().message,
        "Conversation stopped."
    );
}

#[tokio::test]
async fn partial_utf8_text_is_flushed_before_provider_failure_and_eof() {
    for terminal in ["failed", "eof"] {
        let root = TempDir::new().unwrap();
        let home = prepare(&root);
        let answer = "é🌱\n\"fin\"";
        std::fs::write(
            home.join("fixture-text-stream.json"),
            json!({ "text": answer, "deltaCharacters": 1, "terminal": terminal }).to_string(),
        )
        .unwrap();
        let config = config(&root);
        let turn = plan(&root, "fixture:bounded-text-stream");
        let (tx, mut rx) = mpsc::channel(64);
        let task = tokio::spawn(async move {
            chat_process::run(&config, &home, turn, tx, CancellationToken::new()).await
        });
        let mut partial = String::new();
        let mut failed = false;
        while let Some(event) = rx.recv().await {
            if event["type"] == "item.updated" && text(&event["item"], "id").starts_with("reply-") {
                assert!(!failed, "Pending text must precede the failure marker.");
                partial = text(&event["item"], "text").to_owned();
            }
            failed |= event["type"] == "turn.failed";
            assert_ne!(event["type"], "turn.completed");
        }
        assert!(task.await.unwrap().is_err());
        assert_eq!(partial, answer, "{terminal}");
        assert_eq!(failed, terminal == "failed");
    }
}

#[tokio::test]
async fn cancellation_flushes_accepted_text_that_has_not_reached_a_snapshot_boundary() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let answer = "é🌱\n\"fin\"";
    std::fs::write(
        home.join("fixture-text-stream.json"),
        json!({ "text": answer, "deltaCharacters": 1, "terminal": "cancel" }).to_string(),
    )
    .unwrap();
    let config = config(&root);
    let turn = plan(&root, "fixture:bounded-text-stream");
    let stop = CancellationToken::new();
    let stopping = stop.clone();
    let processed = home.join("fixture-text-stream-processed");
    let (tx, mut rx) = mpsc::channel(64);
    let task =
        tokio::spawn(async move { chat_process::run(&config, &home, turn, tx, stopping).await });
    let first = loop {
        let event = rx.recv().await.unwrap();
        if event["type"] == "item.updated" && text(&event["item"], "id").starts_with("reply-") {
            break text(&event["item"], "text").to_owned();
        }
    };
    assert_eq!(first, "é");
    common::eventually(
        Duration::from_secs(5),
        Duration::from_millis(10),
        async || processed.exists().then_some(()),
    )
    .await;
    stop.cancel();
    let mut latest = first;
    while let Some(event) = rx.recv().await {
        if event["type"] == "item.updated" && text(&event["item"], "id").starts_with("reply-") {
            latest = text(&event["item"], "text").to_owned();
        }
        assert_ne!(event["type"], "turn.completed");
    }
    assert!(task.await.unwrap().is_err());
    assert_eq!(latest, answer);
}

#[tokio::test]
async fn interleaved_message_items_keep_their_latest_text_in_order() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let updates = json!([
        { "item": "a", "delta": "A" },
        { "item": "a", "delta": "é" },
        { "item": "b", "delta": "B" },
        { "item": "b", "delta": "🌱" },
        { "item": "a", "delta": "!" },
    ]);
    std::fs::write(
        home.join("fixture-text-stream.json"),
        json!({ "text": "Done", "updates": updates }).to_string(),
    )
    .unwrap();
    let config = config(&root);
    let turn = plan(&root, "fixture:bounded-text-stream");
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        chat_process::run(&config, &home, turn, tx, CancellationToken::new()).await
    });
    let mut received = Vec::new();
    while let Some(event) = rx.recv().await {
        let item = &event["item"];
        if event["type"] == "item.updated" && text(item, "id").starts_with("reply-") {
            let suffix = text(item, "id").rsplit(':').next().unwrap().to_owned();
            received.push((suffix, text(item, "text").to_owned()));
        }
    }
    task.await.unwrap().unwrap();
    assert_eq!(
        received,
        [
            ("a", "A"),
            ("a", "Aé"),
            ("b", "B"),
            ("b", "B🌱"),
            ("a", "Aé!")
        ]
        .map(|(id, text)| (id.to_owned(), text.to_owned()))
    );
}

/// Runs one turn to completion while discarding its events.
async fn run_quietly(config: &Config, home: &Path, plan: Value) {
    let (tx, mut rx) = mpsc::channel(64);
    let output = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    chat_process::run(config, home, plan, tx, CancellationToken::new())
        .await
        .unwrap();
    output.await.unwrap();
}

struct Resident {
    socket: PathBuf,
    stop: CancellationToken,
    task: tokio::task::JoinHandle<cairn_installation::error::Result<()>>,
}

impl Resident {
    async fn start(config: Config, home: PathBuf, root: &TempDir) -> Self {
        std::fs::create_dir_all(&config.home).unwrap();
        std::fs::write(home.join("fixture-lifecycle.jsonl"), "").unwrap();
        let socket = root.path().join("resident/codex.sock");
        let stop = CancellationToken::new();
        let endpoint = socket.clone();
        let stopping = stop.clone();
        let task = tokio::spawn(async move {
            chat_process::resident::serve(&config, &home, &endpoint, stopping).await
        });
        common::eventually(
            Duration::from_secs(5),
            Duration::from_millis(10),
            async || {
                chat_process::resident::ready(&socket)
                    .await
                    .ok()
                    .filter(|ready| *ready)
            },
        )
        .await;
        Self { socket, stop, task }
    }

    async fn run(&self, plan: Value) {
        let (events, mut received) = mpsc::channel::<Value>(32);
        let task = tokio::spawn(async move {
            let mut completed = false;
            while let Some(event) = received.recv().await {
                completed |= event["type"] == "turn.completed";
            }
            assert!(completed);
        });
        chat_process::resident::run(&self.socket, plan, events, CancellationToken::new())
            .await
            .unwrap();
        task.await.unwrap();
    }

    async fn stop(self) {
        self.stop.cancel();
        self.task.await.unwrap().unwrap();
    }
}

fn lifecycle(home: &Path) -> Vec<Value> {
    std::fs::read_to_string(home.join("fixture-lifecycle.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn manager_chat_plans_keep_mcp_configuration_out_of_process_arguments() {
    let root = TempDir::new().unwrap();
    let run = json!({ "snapshot": { "agent": { "provider": "codex" } } });
    let prepared = json!({ "output": root.path().join("output/result.md") });
    let mcp = json!({
        "args": ["-c", "mcp_servers.fixture={url=\"http://fixture\"}"],
        "codexConfig": { "fixture": { "url": "http://fixture" } },
    });
    let plan = cairn_installation::run_output::chat_plan(&run, &prepared, root.path(), &mcp, None)
        .unwrap();
    assert_eq!(
        plan["args"],
        json!([]),
        "MCP CLI duplication rejects a retained resident"
    );
    assert_eq!(plan["codexConfig"]["mcp_servers"], mcp["codexConfig"]);

    let claude = json!({ "snapshot": { "agent": { "provider": "claude" } } });
    let plan =
        cairn_installation::run_output::chat_plan(&claude, &prepared, root.path(), &mcp, None)
            .unwrap();
    assert_eq!(plan["args"], mcp["args"]);
}

#[tokio::test]
async fn resident_shell_commands_receive_only_the_current_runs_plugin_channel() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let service = Resident::start(config(&root), home.clone(), &root).await;
    let run = json!({ "snapshot": { "agent": { "provider": "codex" } } });
    let prepared = json!({
        "output": root.path().join("result.md"),
        "cwd": root.path(),
    });

    for (index, token) in [Some("first-lease"), Some("second-lease"), None]
        .into_iter()
        .enumerate()
    {
        let mut env = json!({ "UNRELATED_SECRET": "must-not-reach-shell" });
        if let Some(token) = token {
            env["CAIRN_MCP_RUN_TOKEN"] = token.into();
        }
        let origin = if index == 1 {
            env["CAIRN_MCP_ORIGIN"] = "http://127.0.0.1:5523".into();
            "http://127.0.0.1:5523"
        } else {
            "http://127.0.0.1:5202"
        };
        let mcp = json!({ "codexConfig": {}, "env": env });
        let generated =
            cairn_installation::run_output::chat_plan(&run, &prepared, root.path(), &mcp, None)
                .unwrap();
        let mut plan = plan(&root, &format!("message {index}"));
        plan["execution"]["messageId"] = format!("message-{index}").into();
        plan["codexConfig"] = generated["codexConfig"].clone();
        if index > 0 {
            plan["sessionId"] = "fixture-chat".into();
        }

        service.run(plan).await;
        assert_eq!(
            conversation(&home)["fixtureConfig"]["shell_environment_policy"]["set"],
            json!({
                "CAIRN_MCP_RUN_TOKEN": token.unwrap_or(""),
                "CAIRN_MCP_ORIGIN": origin,
            }),
            "A retained process must replace the plugin channel on every attempt, including removal",
        );
    }

    service.stop().await;
}

#[tokio::test]
async fn native_reconnect_notices_are_scoped_to_the_active_turn_without_failing_it() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    let plan = plan(&root, "fixture:codex-reconnect");
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        chat_process::run(&config, &home, plan, tx, CancellationToken::new()).await
    });
    let mut notices = Vec::new();
    let mut completed = false;
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            assert_ne!(event["type"], "turn.failed");
            completed |= event["type"] == "turn.completed";
            if event["type"] == "error" {
                notices.push(event);
            }
        }
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();
    assert!(completed);
    assert_eq!(
        notices,
        vec![json!({
            "type": "error",
            "error": { "message": "Reconnecting... 2/5", "codexErrorInfo": "other" },
            "willRetry": true,
        })]
    );
}

#[tokio::test]
async fn cold_chats_refresh_and_remove_thread_mcp_configuration() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    for (index, token) in [Some("first-lease"), Some("second-lease"), None]
        .into_iter()
        .enumerate()
    {
        let mut plan = plan(&root, &format!("message {index}"));
        plan["execution"]["messageId"] = format!("message-{index}").into();
        let servers = token.map_or_else(|| json!({}), |token| json!({
            "fixture": { "url": "http://fixture", "http_headers": { "Authorization": token } }
        }));
        plan["codexConfig"] = json!({ "mcp_servers": servers });
        if index > 0 {
            plan["sessionId"] = "fixture-chat".into();
        }
        run_quietly(&config, &home, plan).await;
        assert_eq!(conversation(&home)["fixtureConfig"]["mcp_servers"], servers);
    }
}

#[tokio::test]
async fn resident_starts_a_new_native_process_for_a_plan_turn_and_the_turn_after_it() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let service = Resident::start(config(&root), home.clone(), &root).await;
    let turns = [None, Some("planning"), Some("afterPlan"), None];
    for (index, mark) in turns.into_iter().enumerate() {
        let mut plan = plan(&root, &format!("message {index}"));
        plan["execution"]["messageId"] = format!("message-{index}").into();
        plan["codexConfig"] = json!({ "mcp_servers": {} });
        if index > 0 {
            plan["sessionId"] = "fixture-chat".into();
        }
        if let Some(mark) = mark {
            plan[mark] = true.into();
        }
        if mark == Some("planning") {
            plan["sandbox"] = "read-only".into();
        }
        service.run(plan).await;
    }
    service.stop().await;

    // Codex keeps a loaded sub-agent's sandbox: an earlier turn's writable sub-agent must
    // not be loaded in the process that runs a plan turn, nor a read-only one after it.
    let starts = lifecycle(&home)
        .into_iter()
        .filter(|entry| entry["method"] == "turn/start")
        .map(|entry| entry["pid"].as_i64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), 4);
    assert_ne!(
        starts[1], starts[0],
        "the plan turn reused a native process"
    );
    assert_ne!(starts[2], starts[1], "the turn after the plan reused it");
    assert_eq!(
        starts[3], starts[2],
        "ordinary turns keep the resident process"
    );
    for pid in &starts[..2] {
        assert_eq!(
            unsafe { libc::kill(*pid as i32, 0) },
            -1,
            "a replaced native process must be reaped"
        );
    }
}

#[tokio::test]
async fn resident_reuses_native_process_and_reloads_each_attempts_permissions() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let service = Resident::start(config(&root), home.clone(), &root).await;
    for (index, token) in [Some("first-lease"), Some("second-lease"), None]
        .into_iter()
        .enumerate()
    {
        let mut plan = plan(&root, &format!("message {index}"));
        plan["execution"]["messageId"] = format!("message-{index}").into();
        let servers = token.map_or_else(|| json!({}), |token| json!({
            "fixture": { "url": "http://fixture", "http_headers": { "Authorization": token } }
        }));
        plan["codexConfig"] = json!({ "mcp_servers": servers });
        if index > 0 {
            plan["sessionId"] = "fixture-chat".into();
            plan["sandbox"] = "workspace-write".into();
        }
        service.run(plan).await;
        let saved = conversation(&home);
        assert_eq!(saved["turns"].as_array().unwrap().len(), index + 1);
        assert_eq!(saved["fixtureConfig"]["mcp_servers"], servers);
    }
    service.stop().await;
    let log = lifecycle(&home);
    assert_eq!(
        log.iter()
            .filter(|entry| entry["method"] == "initialize")
            .count(),
        1
    );
    assert_eq!(
        log.iter()
            .filter(|entry| entry["method"] == "thread/unsubscribe")
            .count(),
        3
    );
    assert!(log.iter().all(|entry| entry["pid"] == log[0]["pid"]));
    let pid = log[0]["pid"].as_i64().unwrap() as i32;
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        -1,
        "Service shutdown must reap its native process"
    );
}

#[tokio::test]
async fn lost_resident_client_retires_native_instead_of_keeping_unknown_turn() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let service = Resident::start(config(&root), home.clone(), &root).await;
    let mut plan = plan(&root, "fixture:chat-hang");
    plan["codexConfig"] = json!({ "mcp_servers": {} });
    let (events, mut received) = mpsc::channel(32);
    let endpoint = service.socket.clone();
    let client = tokio::spawn(async move {
        chat_process::resident::run(&endpoint, plan, events, CancellationToken::new()).await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(event) = received.recv().await {
            if event["type"] == "turn.started" {
                break;
            }
        }
    })
    .await
    .unwrap();
    client.abort();
    let _ = client.await;
    assert!(
        tokio::time::timeout(Duration::from_secs(5), service.task)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    let log = lifecycle(&home);
    let pid = log[0]["pid"].as_i64().unwrap() as i32;
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert!(!service.socket.exists());
}

#[tokio::test]
async fn resident_rejects_a_concurrent_attempt_without_queuing_it() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let service = Resident::start(config(&root), home.clone(), &root).await;
    let mut plan = plan(&root, "fixture:chat-hang");
    plan["codexConfig"] = json!({ "mcp_servers": {} });
    let (events, mut received) = mpsc::channel(32);
    let endpoint = service.socket.clone();
    let first_plan = plan.clone();
    let client = tokio::spawn(async move {
        chat_process::resident::run(&endpoint, first_plan, events, CancellationToken::new()).await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(event) = received.recv().await {
            if event["type"] == "turn.started" {
                break;
            }
        }
    })
    .await
    .unwrap();
    let (events, _) = mpsc::channel(32);
    let error = tokio::time::timeout(
        Duration::from_secs(1),
        chat_process::resident::run(&service.socket, plan, events, CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(error.status, 409);
    client.abort();
    let _ = client.await;
    assert!(service.task.await.unwrap().is_err());
    let log = lifecycle(&home);
    assert_eq!(
        log.iter()
            .filter(|entry| entry["method"] == "turn/start")
            .count(),
        1
    );
}

#[tokio::test]
async fn stopping_resident_initialization_reaps_unresponsive_native_process() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    std::fs::create_dir_all(&config.home).unwrap();
    let control = home.join("fixture-initialize-wait");
    std::fs::write(&control, "").unwrap();
    let socket = root.path().join("resident/codex.sock");
    let endpoint = socket.clone();
    let stop = CancellationToken::new();
    let stopping = stop.clone();
    let service = tokio::spawn(async move {
        chat_process::resident::serve(&config, &home, &endpoint, stopping).await
    });
    let pid: i32 = common::eventually(
        Duration::from_secs(5),
        Duration::from_millis(10),
        async || std::fs::read_to_string(&control).ok()?.parse().ok(),
    )
    .await;
    stop.cancel();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), service)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert!(!socket.exists());
}

#[tokio::test]
async fn failed_readiness_notification_reaps_initialized_native_process() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    std::fs::create_dir_all(&config.home).unwrap();
    std::fs::write(home.join("fixture-lifecycle.jsonl"), "").unwrap();
    let socket = root.path().join("resident/codex.sock");
    let result = chat_process::resident::serve_with_ready(
        &config,
        &home,
        &socket,
        CancellationToken::new(),
        || {
            Err(cairn_installation::error::Error::unavailable(
                "Owner pipe closed.",
            ))
        },
    )
    .await;
    assert_eq!(result.unwrap_err().message, "Owner pipe closed.");
    let log = lifecycle(&home);
    assert_eq!(
        log.iter()
            .filter(|entry| entry["method"] == "initialize")
            .count(),
        1
    );
    let pid = log[0]["pid"].as_i64().unwrap() as i32;
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert!(!socket.exists());
}

/// The conversation the Codex fixture persisted in `home`.
fn conversation(home: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(home.join("fixture-conversation.json")).unwrap()).unwrap()
}

/// Writes messages the running process reads from its inbox.
async fn deliver(root: &TempDir, messages: &Value) {
    atomic_write(
        &root.path().join("inbox/messages.json"),
        messages.to_string().as_bytes(),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn oversized_inbox_fails_before_submitting_messages() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    std::fs::write(home.join("fixture-lifecycle.jsonl"), "").unwrap();
    std::fs::write(
        root.path().join("inbox/messages.json"),
        vec![b' '; 2_000_001],
    )
    .unwrap();
    let (tx, mut rx) = mpsc::channel::<Value>(64);
    let events = tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            assert_ne!(event["type"], "turn.completed");
        }
    });
    let error = tokio::time::timeout(
        Duration::from_secs(10),
        chat_process::run(
            &config,
            &home,
            plan(&root, "fixture:question"),
            tx,
            CancellationToken::new(),
        ),
    )
    .await
    .unwrap()
    .unwrap_err();
    events.await.unwrap();
    assert_eq!(error.status, 400);
    assert_eq!(error.message, "Chat inbox is too large.");
    assert!(
        lifecycle(&home)
            .iter()
            .all(|entry| { entry["method"] != "turn/start" && entry["method"] != "turn/steer" })
    );
}

#[tokio::test]
async fn resident_rejects_an_oversized_inbox_before_submitting_messages() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let service = Resident::start(config(&root), home.clone(), &root).await;
    std::fs::write(
        root.path().join("inbox/messages.json"),
        vec![b' '; 2_000_001],
    )
    .unwrap();
    let mut plan = plan(&root, "Continue the request");
    plan["codexConfig"] = json!({ "mcp_servers": {} });
    let (events, mut received) = mpsc::channel::<Value>(64);
    let output = tokio::spawn(async move {
        while let Some(event) = received.recv().await {
            assert_ne!(event["type"], "turn.completed");
        }
    });
    let error = tokio::time::timeout(
        Duration::from_secs(10),
        chat_process::resident::run(&service.socket, plan, events, CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap_err();
    output.await.unwrap();
    assert_eq!(error.status, 400);
    assert_eq!(error.message, "Chat inbox is too large.");
    let error = service.task.await.unwrap().unwrap_err();
    assert_eq!(error.status, 400);
    assert!(
        lifecycle(&home)
            .iter()
            .all(|entry| { entry["method"] != "turn/start" && entry["method"] != "turn/steer" })
    );
}

#[tokio::test]
async fn invalid_and_exact_limit_empty_inboxes_do_not_interrupt_a_turn() {
    for bytes in [
        b"invalid json".to_vec(),
        format!("[]{}", " ".repeat(1_999_998)).into_bytes(),
    ] {
        let root = TempDir::new().unwrap();
        let home = prepare(&root);
        std::fs::write(root.path().join("inbox/messages.json"), bytes).unwrap();
        run_quietly(&config(&root), &home, plan(&root, "Continue the request")).await;
    }
}

#[tokio::test]
async fn model_and_reasoning_reach_codex_and_model_changes_resolve_the_new_default() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    for (index, (model, reasoning, expected)) in [
        ("fixture-deep", "ultra", "ultra"),
        ("fixture-fast", "", "low"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut plan = plan(&root, "Check the model setting");
        plan["model"] = model.into();
        plan["reasoning"] = reasoning.into();
        plan["execution"]["messageId"] = format!("message-{index}").into();
        if index > 0 {
            plan["sessionId"] = "fixture-chat".into();
        }
        run_quietly(&config, &home, plan).await;
        let thread = conversation(&home);
        assert_eq!(thread["turns"][index]["model"], model);
        assert_eq!(thread["turns"][index]["effort"], expected);
    }
}

#[tokio::test]
async fn only_a_cairn_plan_turn_shows_a_codex_plan_as_a_proposed_plan() {
    for planning in [false, true] {
        let root = TempDir::new().unwrap();
        let home = prepare(&root);
        let config = config(&root);
        let mut turn = plan(&root, "fixture:plan-item Propose an approach");
        if planning {
            turn["planning"] = true.into();
            turn["sandbox"] = "read-only".into();
        }
        let (tx, mut rx) = mpsc::channel::<Value>(64);
        let events = tokio::spawn(async move {
            let mut events = Vec::new();
            while let Some(event) = rx.recv().await {
                events.push(event);
            }
            events
        });
        chat_process::run(&config, &home, turn, tx, CancellationToken::new())
            .await
            .unwrap();
        let events = events.await.unwrap();
        let shown = |kind: &str| {
            events.iter().any(|event| {
                event["item"]["type"] == kind
                    && event["item"]["text"] == "1. Read the composer.\n2. Add the toggle."
            })
        };
        // Outside a Cairn plan turn nothing guarantees the plan was not acted on.
        assert_eq!(shown("proposed_plan"), planning, "planning {planning}");
        assert_eq!(shown("reasoning"), !planning, "planning {planning}");
    }
}

#[tokio::test]
async fn plan_turns_override_the_thread_sandbox_and_the_next_turn_restores_it() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    let roots = json!([root.path()]);

    // Codex keeps a thread's first sandbox when a later resume asks for another one.
    let mut first = plan(&root, "Start the work");
    first["sandbox"] = "workspace-write".into();
    first["writableRoots"] = roots.clone();
    first["execution"]["messageId"] = "message-0".into();
    run_quietly(&config, &home, first).await;

    let mut planning = plan(&root, "Propose an approach");
    planning["planning"] = true.into();
    planning["sandbox"] = "read-only".into();
    planning["writableRoots"] = roots.clone();
    planning["sessionId"] = "fixture-chat".into();
    planning["execution"]["messageId"] = "message-1".into();
    let (tx, mut rx) = mpsc::channel(64);
    let events = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        events
    });
    chat_process::run(&config, &home, planning, tx, CancellationToken::new())
        .await
        .unwrap();
    let events = events.await.unwrap();
    let proposed = events
        .iter()
        .find(|event| event["item"]["type"] == "proposed_plan")
        .expect("the proposed plan is shown");
    assert_eq!(
        proposed["item"]["text"],
        "1. Read the composer.\n2. Add the toggle."
    );

    let mut next = plan(&root, "Implement the plan");
    next["afterPlan"] = true.into();
    next["sandbox"] = "workspace-write".into();
    next["writableRoots"] = roots.clone();
    next["sessionId"] = "fixture-chat".into();
    next["execution"]["messageId"] = "message-2".into();
    run_quietly(&config, &home, next).await;

    let thread = conversation(&home);
    let turns = thread["turns"].as_array().unwrap();
    assert!(turns[0]["sandboxPolicy"].is_null());
    assert!(turns[0]["collaborationMode"].is_null());

    assert_eq!(
        turns[1]["sandboxPolicy"],
        json!({ "type": "readOnly", "networkAccess": false })
    );
    assert_eq!(
        turns[1]["collaborationMode"],
        json!({
            "mode": "plan",
            "settings": {
                "model": "fixture-fast",
                "reasoning_effort": "medium",
                "developer_instructions": null,
            },
        })
    );
    assert_eq!(turns[1]["threadConfig"]["features.multi_agent"], false);

    assert_eq!(
        turns[2]["sandboxPolicy"],
        json!({ "type": "workspaceWrite", "writableRoots": roots, "networkAccess": true })
    );
    assert_eq!(turns[2]["collaborationMode"]["mode"], "default");
    assert!(turns[2]["threadConfig"]["features.multi_agent"].is_null());
}

#[tokio::test]
async fn a_faster_tier_is_checked_against_codex_own_model_list_before_the_turn() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    // Codex's own catalog lists Fast (`priority`) for fixture-fast only; Ultrafast for none here.
    let cases = [
        (
            "fixture-fast",
            "priority",
            false,
            "priority",
            Some("offered"),
        ),
        ("", "priority", false, "priority", Some("offered")),
        (
            "fixture-deep",
            "priority",
            false,
            "default",
            Some("applied"),
        ),
        (
            "fixture-fast",
            "ultrafast",
            false,
            "default",
            Some("applied"),
        ),
        (
            "custom-alias",
            "priority",
            false,
            "priority",
            Some("unconfirmed"),
        ),
        (
            "fixture-fast",
            "priority",
            true,
            "priority",
            Some("unconfirmed"),
        ),
        ("fixture-deep", "default", false, "default", None),
        // A dated version of a listed model: Codex may apply the listed model's tiers to it.
        (
            "fixture-fast-2026-10-01",
            "priority",
            false,
            "priority",
            Some("unconfirmed"),
        ),
        // Without a chosen model, Codex runs the one its configuration sets, not the catalog's
        // default: fixture-deep lists no Fast.
        ("", "priority", false, "default", Some("applied")),
        // The process lists Fast, but the account's own catalog names the model without it: the
        // process fell back to Codex's built-in list, and the account runs Standard.
        (
            "fixture-fast",
            "priority",
            false,
            "default",
            Some("applied"),
        ),
        // Without the account's recent catalog, the process list alone confirms nothing.
        (
            "fixture-fast",
            "priority",
            false,
            "priority",
            Some("unconfirmed"),
        ),
    ];
    for (index, (model, tier, list_fails, sent, notice)) in cases.into_iter().enumerate() {
        let configured = home.join("fixture-config-model");
        if index == 8 {
            std::fs::write(&configured, "fixture-deep").unwrap();
        }
        let failure = home.join("fixture-model-list-error");
        if list_fails {
            std::fs::write(&failure, "").unwrap();
        } else {
            let _ = std::fs::remove_file(&failure);
        }
        let mut plan = plan(&root, "Check the speed");
        plan["model"] = model.into();
        plan["serviceTier"] = tier.into();
        // The account's recent catalog, as planning passes it: Fast for fixture-fast only.
        plan["accountTiers"] = match index {
            9 => json!({ "fixture-fast": [] }),
            10 => Value::Null,
            _ => json!({ "fixture-fast": ["priority"], "fixture-deep": [] }),
        };
        plan["execution"]["messageId"] = format!("speed-{index}").into();
        if index > 0 {
            plan["sessionId"] = "fixture-chat".into();
        }
        let (tx, mut rx) = mpsc::channel::<Value>(64);
        let events = tokio::spawn(async move {
            let mut speed = Vec::new();
            while let Some(event) = rx.recv().await {
                if event["type"] == "turn.speed" {
                    speed.push(event);
                }
            }
            speed
        });
        chat_process::run(&config, &home, plan, tx, CancellationToken::new())
            .await
            .unwrap();
        let speed = events.await.unwrap();
        let thread = conversation(&home);
        assert_eq!(thread["turns"][index]["serviceTier"], sent, "case {index}");
        match notice {
            None => assert!(speed.is_empty(), "case {index}: {speed:?}"),
            Some(kind) => {
                assert_eq!(speed.len(), 1, "case {index}: {speed:?}");
                assert_eq!(speed[0]["speed"]["requested"], tier);
                assert_eq!(speed[0]["messageId"], format!("speed-{index}"));
                match kind {
                    "offered" => {
                        assert_eq!(speed[0]["speed"]["confirmed"], true);
                        assert!(speed[0]["speed"].get("applied").is_none());
                    }
                    "applied" => assert_eq!(speed[0]["speed"]["applied"], "standard"),
                    _ => assert_eq!(speed[0]["speed"]["unconfirmed"], true),
                }
            }
        }
    }
}

#[tokio::test]
async fn resolved_speed_reaches_codex_and_a_plan_without_a_tier_sends_none() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    for (index, tier) in [Some("priority"), None, Some("default")]
        .into_iter()
        .enumerate()
    {
        let mut plan = plan(&root, "Check the speed setting");
        if let Some(tier) = tier {
            plan["serviceTier"] = tier.into();
        }
        plan["execution"]["messageId"] = format!("message-{index}").into();
        if index > 0 {
            plan["sessionId"] = "fixture-chat".into();
        }
        run_quietly(&config, &home, plan).await;
        let thread = conversation(&home);
        assert_eq!(
            thread["turns"][index]["serviceTier"],
            tier.map_or(Value::Null, Value::from)
        );
    }
}

#[tokio::test]
async fn disk_notice_reaches_codex_without_a_user_delivery_receipt() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    let next_config = config.clone();
    let next_home = home.clone();
    let input = plan(&root, "fixture:chat-hang");
    std::fs::write(
        root.path().join("inbox/disk-notice.json"),
        json!({ "id": "disk-notice", "operationalNotice": true,
            "text": "Runtime disk pressure" })
        .to_string(),
    )
    .unwrap();
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        chat_process::run(&config, &home, input, tx, CancellationToken::new()).await
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            assert!(!(event["type"] == "chat.delivered" && event["messageId"] == "disk-notice"));
            if event["type"] == "thread.started" {
                tokio::time::sleep(Duration::from_millis(500)).await;
                deliver(&root, &json!([{ "id": "finish", "text": "finish now" }])).await;
            }
        }
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();
    let mut next = plan(&root, "Continue after the disk notice");
    next["execution"]["messageId"] = "next-user-message".into();
    next["sessionId"] = "fixture-chat".into();
    // A newer operational notice replaces the file before the next turn.
    std::fs::write(root.path().join("inbox/disk-notice.json"),
        json!({ "id": "newer-disk-notice", "operationalNotice": true, "text": "Updated runtime notice" }).to_string()).unwrap();
    let (tx, mut rx) = mpsc::channel(64);
    let next_task = tokio::spawn(async move {
        chat_process::run(&next_config, &next_home, next, tx, CancellationToken::new()).await
    });
    let mut completed = false;
    while let Some(event) = rx.recv().await {
        if event["type"] == "chat.delivered" {
            let id = event["messageId"].as_str().unwrap();
            assert!(!id.contains("disk-notice"), "{event}");
        }
        completed |= event["type"] == "turn.completed";
    }
    next_task.await.unwrap().unwrap();
    assert!(completed);
    assert!(
        std::fs::read_to_string(root.path().join("codex/fixture-conversation.json"))
            .unwrap()
            .contains("Runtime disk pressure")
    );
}

#[tokio::test]
async fn native_question_requests_are_refused_in_favor_of_the_common_tool() {
    for blocking in [false, true] {
        let root = TempDir::new().unwrap();
        let home = prepare(&root);
        let observed = home.clone();
        let config = config(&root);
        let input = plan(
            &root,
            if blocking {
                "fixture:question blocking"
            } else {
                "fixture:question"
            },
        );
        let (tx, mut rx) = mpsc::channel(64);
        let task = tokio::spawn(async move {
            chat_process::run(&config, &home, input, tx, CancellationToken::new()).await
        });
        let mut completed = false;
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(event) = rx.recv().await {
                assert_ne!(event["type"], "chat.question");
                completed |= event["type"] == "turn.completed";
            }
        })
        .await
        .unwrap();
        task.await.unwrap().unwrap();
        assert!(completed);
        let thread = conversation(&observed);
        let rejected = thread["turns"][0]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["type"] == "fixtureAnswer")
            .unwrap();
        assert!(text(&rejected["error"], "message").contains("cairn_workspace.ask_questions"));
        assert!(rejected["answers"].is_null());
        assert_eq!(
            thread["fixtureConfig"]["features.default_mode_request_user_input"],
            false
        );
    }
}

#[tokio::test]
async fn subagent_threads_show_as_steps_of_their_subagent() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    let plan = plan(&root, "fixture:subagents");
    let (tx, mut rx) = mpsc::channel(256);
    let task = tokio::spawn(async move {
        chat_process::run(&config, &home, plan, tx, CancellationToken::new()).await
    });
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    task.await.unwrap().unwrap();

    let subagent: Vec<_> = events
        .iter()
        .filter(|e| e["item"]["type"] == "subagent")
        .map(|e| {
            (
                e["type"].as_str().unwrap(),
                e["item"]["status"].as_str().unwrap(),
            )
        })
        .collect();
    // The spawn call completes at once; the child's turn and the wait settle the subagent.
    // Closing it afterwards keeps its completion.
    assert_eq!(
        subagent,
        vec![
            ("item.started", "in_progress"),
            ("item.completed", "in_progress"),
            ("item.updated", "completed"),
        ]
    );
    let last = events
        .iter()
        .rfind(|e| e["item"]["type"] == "subagent")
        .unwrap();
    assert_eq!(last["item"]["name"], "Review the keyboard handling");
    assert_eq!(last["item"]["model"], "gpt-fixture-mini");
    assert_eq!(last["item"]["result"], "Keyboard handling looks right.");

    let spawn = last["item"]["id"].as_str().unwrap();
    let children: Vec<_> = events
        .iter()
        .filter(|e| e["item"]["parent_id"] == spawn)
        .map(|e| e["item"]["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        children,
        vec![
            "command_execution",
            "subagent_message",
            "subagent_message",
            "subagent_message"
        ]
    );
    // Waiting only refreshes statuses; closing the subagent remains a visible step.
    let tools: Vec<_> = events
        .iter()
        .filter(|e| e["item"]["type"] == "collab_tool_call")
        .map(|e| e["item"]["tool"].as_str().unwrap())
        .collect();
    assert_eq!(tools, vec!["closeAgent"]);
    let output = std::fs::read_to_string(root.path().join("result.md")).unwrap();
    assert!(
        !output.contains("Keyboard handling looks right."),
        "{output}"
    );
}

#[tokio::test]
async fn messages_to_the_parent_preserve_its_commands_reply_and_turn_completion() {
    for fixture in [
        "fixture:subagents-message-parent",
        "fixture:subagents-message-parent-direct",
    ] {
        let root = TempDir::new().unwrap();
        let home = prepare(&root);
        let config = config(&root);
        let plan = plan(&root, fixture);
        let (tx, mut rx) = mpsc::channel(256);
        let stop = CancellationToken::new();
        let stopping = stop.clone();
        let task =
            tokio::spawn(
                async move { chat_process::run(&config, &home, plan, tx, stopping).await },
            );
        let mut events = Vec::new();
        let collected = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(event) = rx.recv().await {
                events.push(event);
            }
        })
        .await;
        stop.cancel();
        let result = task.await.unwrap();
        assert!(collected.is_ok(), "{fixture}: parent completion was lost");
        result.unwrap();

        let commands: Vec<_> = events
            .iter()
            .filter(|event| event["item"]["command"] == "pnpm check")
            .collect();
        assert_eq!(commands.len(), 2, "{fixture}");
        assert_eq!(commands[0]["type"], "item.started");
        assert_eq!(commands[1]["type"], "item.completed");
        for event in commands {
            assert_eq!(event["item"]["id"], "parent-command");
            assert!(event["item"]["parent_id"].is_null());
        }
        assert!(events.iter().any(|event| event["type"] == "turn.completed"));
        assert!(events.iter().all(|event| event["item"]["name"] != "root"));
        assert!(events.iter().any(|event| {
            event["item"]["type"] == "subagent_message"
                && event["item"]["text"] == "Keyboard handling looks right."
        }));
        let output = std::fs::read_to_string(root.path().join("result.md")).unwrap();
        assert!(output.contains("Ready for the next step."), "{output}");
        assert!(
            !output.contains("Keyboard handling looks right."),
            "{output}"
        );
    }
}

#[test]
fn shortened_subagent_activity_preserves_a_redacted_prompt_and_report() {
    let event = json!({
        "type": "item.completed",
        "item": {
            "id": "spawn",
            "type": "subagent",
            "status": "completed",
            "name": "Review",
            "replaces_id": "early",
            "prompt": format!("{}secret-value", "é".repeat(20_000)),
            "result": format!("secret-value {}", "é".repeat(20_000)),
            "model": "model",
            "tokens": 100,
        },
    });
    let shortened =
        cairn_installation::run_output::compact_activity(&event, &["secret-value".into()]);
    let item = &shortened["item"];
    assert_eq!(item["replaces_id"], "early");
    assert_eq!(item["tokens"], 100);
    assert!(item["prompt"].as_str().unwrap().ends_with('…'));
    assert!(item["result"].as_str().unwrap().starts_with("[redacted] "));
    assert!(serde_json::to_vec(&shortened).unwrap().len() < 16 * 1024);
    assert!(!shortened.to_string().contains("secret-value"));
}

#[tokio::test]
async fn codex_plan_updates_show_as_one_plan_per_turn() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    let plan = plan(&root, "fixture:plan");
    let (tx, mut rx) = mpsc::channel(256);
    let task = tokio::spawn(async move {
        chat_process::run(&config, &home, plan, tx, CancellationToken::new()).await
    });
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    task.await.unwrap().unwrap();

    let plans: Vec<_> = events
        .iter()
        .filter(|e| e["item"]["type"] == "todo_list")
        .collect();
    assert_eq!(plans.len(), 3);
    // Every update replaces the same plan of the turn.
    assert!(plans.iter().all(|e| e["type"] == "item.updated"));
    assert!(
        plans
            .iter()
            .all(|e| e["item"]["id"] == plans[0]["item"]["id"])
    );
    assert_eq!(
        plans[0]["item"]["explanation"],
        "Data model first, then the middleware."
    );
    let states = |event: &Value| -> Vec<String> {
        event["item"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|step| step["status"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        states(plans[1]),
        vec!["completed", "in_progress", "pending", "pending"]
    );
    assert_eq!(plans[1]["item"]["items"][3]["text"], "Run the checks");
    assert!(states(plans[2]).iter().all(|state| state == "completed"));
}

#[test]
fn shortened_plans_keep_step_states() {
    let event = json!({
        "type": "item.updated",
        "item": {
            "id": "plan:turn",
            "type": "todo_list",
            "explanation": "Data model first.",
            "items": [
                {
                    "text": "Add the migration",
                    "status": "completed",
                    "completed": true,
                },
                {
                    "text": "Refresh tokens",
                    "status": "in_progress",
                    "completed": false,
                    "active_text": "Refreshing tokens",
                },
            ],
        },
    });

    let shortened = cairn_installation::run_output::compact_activity(&event, &[]);

    let item = &shortened["item"];
    assert_eq!(item["explanation"], "Data model first.");
    assert_eq!(item["items"][0]["status"], "completed");
    assert_eq!(item["items"][1]["status"], "in_progress");
    assert_eq!(item["items"][1]["active_text"], "Refreshing tokens");
}

#[tokio::test]
async fn subagent_lifecycle_handles_early_activity_nested_spawns_and_interruption() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    let (tx, mut rx) = mpsc::channel(256);
    let task = tokio::spawn(async move {
        chat_process::run(
            &config,
            &home,
            plan(&root, "fixture:subagents-lifecycle"),
            tx,
            CancellationToken::new(),
        )
        .await
    });
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    task.await.unwrap().unwrap();
    let spawn = events
        .iter()
        .find(|event| event["item"]["replaces_id"] == "early-activity")
        .unwrap();
    let id = spawn["item"]["id"].as_str().unwrap();
    let last = events
        .iter()
        .rfind(|event| event["item"]["id"] == id)
        .unwrap();
    assert_eq!(last["item"]["status"], "completed");
    assert_eq!(last["item"]["name"], "keyboard");
    assert!(
        events.iter().any(|event| event["item"]["command"] == "pwd"
            && event["item"]["parent_id"] == "early-activity")
    );
    let nested = events
        .iter()
        .rfind(|event| event["item"]["type"] == "subagent" && event["item"]["parent_id"] == id)
        .unwrap();
    assert_eq!(nested["item"]["status"], "completed");
    let nested_id = &nested["item"]["id"];
    assert!(
        events
            .iter()
            .any(|event| event["item"]["command"] == "pnpm test"
                && event["item"]["parent_id"] == *nested_id)
    );
    let interrupted = events
        .iter()
        .find(|event| event["item"]["id"] == "interrupted-spawn")
        .unwrap();
    assert_eq!(interrupted["item"]["status"], "stopped");
}

#[tokio::test]
async fn failed_subagents_keep_their_failure_after_completion_activity_and_close() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    let (tx, mut rx) = mpsc::channel(256);
    let task = tokio::spawn(async move {
        chat_process::run(
            &config,
            &home,
            plan(&root, "fixture:subagents-errored"),
            tx,
            CancellationToken::new(),
        )
        .await
    });
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    task.await.unwrap().unwrap();
    let states: Vec<_> = events
        .iter()
        .filter(|event| event["item"]["type"] == "subagent")
        .map(|event| event["item"]["status"].as_str().unwrap())
        .collect();
    assert_eq!(
        states,
        vec!["in_progress", "in_progress", "failed", "failed"]
    );
}

#[tokio::test]
async fn subagent_followups_clear_the_previous_report() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    let (tx, mut rx) = mpsc::channel(256);
    let task = tokio::spawn(async move {
        chat_process::run(
            &config,
            &home,
            plan(&root, "fixture:subagents-followup"),
            tx,
            CancellationToken::new(),
        )
        .await
    });
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    task.await.unwrap().unwrap();
    let last = events
        .iter()
        .rfind(|event| event["item"]["type"] == "subagent")
        .unwrap();
    assert_eq!(last["item"]["status"], "in_progress");
    assert_eq!(last["item"]["result"], "");
}

#[tokio::test]
async fn replayed_child_boundaries_do_not_reopen_or_settle_a_different_turn() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    let turn = plan(&root, "fixture:subagents-followup-replay");
    let (tx, mut rx) = mpsc::channel(256);
    let task = tokio::spawn(async move {
        chat_process::run(&config, &home, turn, tx, CancellationToken::new()).await
    });
    let events = tokio::time::timeout(Duration::from_secs(30), async {
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        events
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();
    let boundary = events
        .iter()
        .position(|event| event["item"]["id"] == "between-child-turns")
        .unwrap();
    let reopened: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| (event["item"]["run_started"] == true).then_some(index))
        .collect();
    let tool_start = events
        .iter()
        .position(|event| {
            event["type"] == "item.started"
                && text(&event["item"], "id").ends_with(":follow-up-tool")
        })
        .unwrap();
    assert_eq!(reopened.len(), 1);
    assert!(boundary < reopened[0] && reopened[0] < tool_start);
    let tool_end = events
        .iter()
        .position(|event| {
            event["type"] == "item.completed"
                && text(&event["item"], "id").ends_with(":follow-up-tool")
        })
        .unwrap();
    let child_id = &events[reopened[0]]["item"]["id"];
    let settled = events
        .iter()
        .enumerate()
        .skip(reopened[0] + 1)
        .find_map(|(index, event)| {
            (event["item"]["id"] == *child_id && event["item"]["status"] == "completed")
                .then_some(index)
        })
        .unwrap();
    assert!(tool_end < settled);
}

#[tokio::test]
async fn replay_of_completed_turn_does_not_submit_the_instruction_again() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    let mut plan = plan(&root, "One instruction");
    for resume in [false, true] {
        if resume {
            plan["sessionId"] = "fixture-chat".into();
            plan["execution"]["recovery"] = true.into();
        }
        run_quietly(&config, &home, plan.clone()).await;
    }
    assert_eq!(conversation(&home)["turns"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn plan_presets_keep_the_model_codex_runs_the_thread_with() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    // No model chosen: Codex runs its configured model, not the catalog's default.
    std::fs::write(home.join("fixture-config-model"), "fixture-deep").unwrap();
    let mut first = plan(&root, "Start the work");
    first["execution"]["messageId"] = "message-0".into();
    run_quietly(&config, &home, first).await;
    for (index, mark) in [(1, "planning"), (2, "afterPlan")] {
        let mut turn = plan(&root, "Continue");
        turn[mark] = true.into();
        turn["sessionId"] = "fixture-chat".into();
        turn["execution"]["messageId"] = format!("message-{index}").into();
        run_quietly(&config, &home, turn).await;
    }
    let turns = conversation(&home)["turns"].clone();
    assert_eq!(turns[1]["collaborationMode"]["mode"], "plan");
    assert_eq!(turns[2]["collaborationMode"]["mode"], "default");
    for index in [1, 2] {
        assert_eq!(
            turns[index]["collaborationMode"]["settings"]["model"], "fixture-deep",
            "turn {index}"
        );
    }
}

#[tokio::test]
async fn plan_presets_omit_a_model_when_codex_does_not_report_its_configured_model() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    std::fs::write(home.join("fixture-config-model"), "fixture-deep").unwrap();
    std::fs::write(home.join("fixture-unknown-thread-model"), "").unwrap();

    let mut initial = plan(&root, "Start the work");
    initial["execution"]["messageId"] = "message-0".into();
    run_quietly(&config, &home, initial).await;

    for (index, mark) in [(1, "planning"), (2, "afterPlan")] {
        let mut turn = plan(&root, "Continue");
        turn[mark] = true.into();
        turn["sessionId"] = "fixture-chat".into();
        turn["execution"]["messageId"] = format!("message-{index}").into();
        run_quietly(&config, &home, turn).await;
    }

    let turns = conversation(&home)["turns"].clone();
    for (index, mode) in [(1, "plan"), (2, "default")] {
        assert_eq!(turns[index]["collaborationMode"]["mode"], mode);
        assert!(
            turns[index]["collaborationMode"]["settings"]
                .get("model")
                .is_none(),
            "turn {index} must let Codex keep its configured model"
        );
    }
}

#[tokio::test]
async fn recovery_replays_a_completed_plan_only_turn_without_starting_another() {
    for steering in [false, true] {
        let root = TempDir::new().unwrap();
        let home = prepare(&root);
        let config = config(&root);
        let mut planning = plan(&root, "Propose an approach");
        planning["planning"] = true.into();
        planning["sandbox"] = "read-only".into();
        run_quietly(&config, &home, planning.clone()).await;

        // Codex answers a plan turn with its plan alone: the history holds the request and
        // the plan, without an agent message.
        let file = home.join("fixture-conversation.json");
        let mut thread = conversation(&home);
        let items = thread["turns"][0]["items"].as_array_mut().unwrap();
        items.retain(|item| item["type"] == "userMessage" || item["type"] == "plan");
        assert_eq!(items.len(), 2);
        if steering {
            items.push(json!({ "id": "clarification", "type": "userMessage", "clientId": "later-clarification", "content": [{ "type": "inputText", "text": "Clarify the approach" }] }));
        }
        if steering {
            thread["turns"].as_array_mut().unwrap().insert(0, json!({ "id": "older-turn", "status": "completed", "items": [
                { "id": "older-user", "type": "userMessage", "clientId": "older-request", "content": [] }
            ] }));
        }
        std::fs::write(&file, thread.to_string()).unwrap();

        planning["sessionId"] = "fixture-chat".into();
        planning["execution"]["recovery"] = true.into();
        planning["output"] = root
            .path()
            .join("recovered.md")
            .to_string_lossy()
            .into_owned()
            .into();
        let (tx, mut rx) = mpsc::channel::<Value>(64);
        let events = tokio::spawn(async move {
            let mut events = Vec::new();
            while let Some(event) = rx.recv().await {
                events.push(event);
            }
            events
        });
        chat_process::run(&config, &home, planning, tx, CancellationToken::new())
            .await
            .unwrap();
        let events = events.await.unwrap();

        let proposal = "1. Read the composer.\n2. Add the toggle.";
        assert!(
            events
                .iter()
                .any(|event| event["item"]["type"] == "proposed_plan"
                    && event["item"]["text"] == proposal),
            "{events:?}"
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("recovered.md")).unwrap(),
            proposal
        );
        let recovered = events
            .iter()
            .find(|event| event["item"]["type"] == "proposed_plan")
            .unwrap();
        assert_eq!(
            recovered["item"]["request_id"], "original-message",
            "{events:?}"
        );
        if steering {
            assert!(events.iter().any(|event| event["type"] == "chat.delivered"
                && event["messageId"] == "later-clarification"));
        }
        let deliveries: Vec<_> = events
            .iter()
            .filter(|event| event["type"] == "chat.delivered")
            .map(|event| event["messageId"].clone())
            .collect();
        assert_eq!(
            deliveries,
            if steering {
                vec![
                    json!("older-request"),
                    json!("original-message"),
                    json!("later-clarification"),
                ]
            } else {
                vec![json!("original-message")]
            }
        );
        assert_eq!(
            conversation(&home)["turns"].as_array().unwrap().len(),
            if steering { 2 } else { 1 }
        );
    }
}

#[tokio::test]
async fn plan_requests_only_steer_a_plan_turn() {
    for planning in [false, true] {
        let root = TempDir::new().unwrap();
        let home = prepare(&root);
        let config = config(&root);
        // Left in the inbox for an earlier turn, or claimed before the turn changed.
        deliver(
            &root,
            &json!([
                { "id": "plan-request", "text": "Plan it, then finish now", "plan": true },
                { "id": "ordinary", "text": "Keep going and finish now" },
            ]),
        )
        .await;
        let mut plan = plan(&root, "fixture:chat-hang");
        if planning {
            plan["planning"] = true.into();
            plan["sandbox"] = "read-only".into();
        }
        let (tx, mut rx) = mpsc::channel::<Value>(64);
        let events = tokio::spawn(async move {
            let mut delivered = Vec::new();
            while let Some(event) = rx.recv().await {
                if event["type"] == "chat.delivered" {
                    delivered.push(event["messageId"].clone());
                }
            }
            delivered
        });
        tokio::time::timeout(
            Duration::from_secs(10),
            chat_process::run(&config, &home, plan, tx, CancellationToken::new()),
        )
        .await
        .unwrap()
        .unwrap();
        let delivered = events.await.unwrap();
        let steered = conversation(&home)["turns"][0]["items"].to_string();
        // A turn that can change files never receives the plan request.
        assert_eq!(
            delivered.contains(&json!("plan-request")),
            planning,
            "{delivered:?}"
        );
        assert_eq!(steered.contains("Plan it"), planning, "{steered}");
    }
}

#[tokio::test]
async fn images_and_files_reach_start_and_steer_as_readable_inputs() {
    let root = TempDir::new().unwrap();
    let config = config(&root);
    let home = root.path().join("codex");
    std::fs::create_dir(&home).unwrap();
    let image = json!({ "id": "image-id", "name": "design.png", "kind": "image" });
    let document = json!({ "id": "file-id", "name": "notes.md", "kind": "file" });
    for attachment in [&image, &document] {
        let path = root
            .path()
            .join("inbox/attachments")
            .join(attachment["id"].as_str().unwrap());
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join(attachment["name"].as_str().unwrap()),
            b"fixture content",
        )
        .unwrap();
    }
    let mut plan = plan(&root, "fixture:chat-hang");
    plan["execution"]["attachments"] = json!([image, document]);
    let (tx, mut rx) = mpsc::channel(64);
    let run_home = home.clone();
    let task = tokio::spawn(async move {
        chat_process::run(&config, &run_home, plan, tx, CancellationToken::new()).await
    });
    let steering = json!([{
        "id": "steer-image",
        "text": "finish now",
        "attachments": [image, document],
    }]);
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            if event["type"] == "chat.delivered" && event["messageId"] == "original-message" {
                deliver(&root, &steering).await;
            }
        }
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();
    let thread = conversation(&home);
    let users = thread["turns"][0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["type"] == "userMessage")
        .collect::<Vec<_>>();
    assert_eq!(users.len(), 2);
    for user in users {
        let input = user["content"].as_array().unwrap();
        let image = input.iter().find(|i| i["type"] == "localImage").unwrap();
        assert_eq!(
            std::fs::read(image["path"].as_str().unwrap()).unwrap(),
            b"fixture content"
        );
        assert!(
            input
                .iter()
                .any(|i| i["text"].as_str().is_some_and(|s| s.contains("notes.md")))
        );
    }
    let isolated = cairn_installation::attachments::input(
        "Review",
        &json!([image, document]),
        Path::new("/run/cairn-chat"),
    );
    assert!(
        isolated
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["path"] == "/run/cairn-chat/attachments/image-id/design.png")
    );
}

/// Runs one execution and returns its events with its result.
async fn collect(
    config: &Config,
    home: &Path,
    plan: Value,
) -> (Vec<Value>, cairn_installation::error::Result<()>) {
    let (tx, mut rx) = mpsc::channel(256);
    let output = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        events
    });
    let result = tokio::time::timeout(
        Duration::from_secs(20),
        chat_process::run(config, home, plan, tx, CancellationToken::new()),
    )
    .await
    .unwrap();
    (output.await.unwrap(), result)
}

fn compaction_plan(root: &TempDir) -> Value {
    let mut plan = plan(root, "");
    plan["sessionId"] = "fixture-chat".into();
    plan["execution"] = json!({
        "messageId": "compact:fixture",
        "text": "",
        "attachments": [],
        "recovery": false,
        "operation": "compact",
    });
    plan
}

#[tokio::test]
async fn context_usage_is_the_latest_request_against_the_model_window() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let (events, result) = collect(&config(&root), &home, plan(&root, "Inspect usage")).await;
    result.unwrap();

    let usage = events
        .iter()
        .filter(|event| event["type"] == "context.usage")
        .collect::<Vec<_>>();
    assert_eq!(usage.len(), 1);
    // The thread total (93,000 tokens) is spend, not occupancy, and is never reported.
    assert_eq!(
        usage[0]["usage"],
        json!({
            "contextTokens": 40_900,
            "contextWindow": 258_400,
            "cachedTokens": 36_000,
            "estimated": false,
        })
    );
}

#[tokio::test]
async fn compaction_runs_natively_without_a_user_turn_or_steering() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    run_quietly(&config, &home, plan(&root, "First request")).await;

    // A message written meanwhile is not steered into the compaction.
    deliver(
        &root,
        &json!([{ "id": "later", "text": "Next request", "attachments": [] }]),
    )
    .await;
    let (events, result) = collect(&config, &home, compaction_plan(&root)).await;
    result.unwrap();

    let saved = conversation(&home);
    let turns = saved["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 2);
    assert!(
        turns[1]["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["type"] == "contextCompaction")
    );
    let compactions = std::fs::read_to_string(home.join("fixture-compactions.jsonl")).unwrap();
    assert_eq!(compactions.lines().count(), 1);

    let compaction = events
        .iter()
        .filter(|event| event["item"]["type"] == "context_compaction")
        .map(|event| (event["type"].clone(), event["item"]["status"].clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        compaction,
        [
            (json!("item.started"), json!("in_progress")),
            (json!("item.completed"), json!("completed")),
        ]
    );
    let usage = events
        .iter()
        .rfind(|event| event["type"] == "context.usage")
        .unwrap();
    assert_eq!(usage["usage"]["contextTokens"], 6_200);
    assert_eq!(usage["usage"]["estimated"], true);
    assert!(
        !events
            .iter()
            .any(|event| event["type"] == "chat.delivered" && event["messageId"] == "later")
    );
    assert!(
        !events
            .iter()
            .any(|event| event["item"]["type"] == "agent_message")
    );
    assert_eq!(events.last().unwrap()["type"], "turn.completed");
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        ""
    );
}

#[tokio::test]
async fn failed_or_sessionless_compactions_fail_without_completing() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let config = config(&root);
    let mut sessionless = compaction_plan(&root);
    sessionless.as_object_mut().unwrap().remove("sessionId");
    let (events, result) = collect(&config, &home, sessionless).await;
    assert!(
        result
            .unwrap_err()
            .message
            .contains("no saved Codex session")
    );
    assert!(events.is_empty());

    run_quietly(&config, &home, plan(&root, "First request")).await;
    std::fs::write(home.join("fixture-compaction-fails"), "").unwrap();
    let (events, result) = collect(&config, &home, compaction_plan(&root)).await;
    assert_eq!(result.unwrap_err().message, "Fixture compaction failed");
    assert!(!events.iter().any(|event| event["type"] == "turn.completed"));
    assert!(events.iter().any(|event| event["type"] == "turn.failed"));
    assert!(
        !events
            .iter()
            .any(|event| event["item"]["status"] == "completed")
    );
}

#[test]
fn structured_tool_payloads_redact_credentials_and_nested_output() {
    let event = json!({
        "arguments": { "access_token": "private-value", "query": "public query" },
        "result": [{ "text": "Bearer private-token" }, { "nested": ["a configured-secret value"] }],
    });
    let redacted = cairn_installation::run_output::payload(&event, &["configured-secret".into()]);
    assert_eq!(
        redacted,
        json!({
            "arguments": { "access_token": "[redacted]", "query": "public query" },
            "result": [{ "text": "Bearer [redacted]" }, { "nested": ["a [redacted] value"] }],
        })
    );
}

fn side_question(id: &str, text: &str) -> Value {
    json!({ "id": format!("side-question:{id}"), "sideQuestion": { "id": id, "text": text } })
}

/// The `thread/sample` requests and cancellations the Codex fixture received.
fn fixture_lines(home: &Path, name: &str) -> Vec<Value> {
    std::fs::read_to_string(home.join(name))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn until(condition: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn side_questions_are_sampled_from_the_running_turn_without_joining_it() {
    const ANSWERED: &str = "a1b2c3d4-0000-4000-8000-000000000001";
    const TOOL: &str = "a1b2c3d4-0000-4000-8000-000000000002";
    const WITHDRAWN: &str = "a1b2c3d4-0000-4000-8000-000000000003";
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let observed = home.clone();
    let config = config(&root);
    let input = plan(&root, "fixture:chat-hang");
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        chat_process::run(&config, &home, input, tx, CancellationToken::new()).await
    });
    let mut inbox = vec![
        side_question(
            ANSWERED,
            "About this reply of yours:\n> Done.\n\nWhy this order?",
        ),
        side_question(TOOL, "fixture:side-tool"),
        side_question(WITHDRAWN, "fixture:side-hold"),
    ];
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = rx.recv().await {
            events.push(event.clone());
            if event["type"] == "chat.side.available" {
                deliver(&root, &json!(inbox)).await;
            }
            let settled = |id: &str| {
                events.iter().any(|event| {
                    event["sideQuestionId"] == id
                        && matches!(
                            text(event, "type"),
                            "chat.side.answered" | "chat.side.failed"
                        )
                })
            };
            if settled(ANSWERED) && settled(TOOL) && inbox.len() == 3 {
                inbox.push(json!({
                    "id": format!("withdraw-side-question:{WITHDRAWN}"),
                    "sideQuestionId": WITHDRAWN,
                    "sideQuestionCancelled": true,
                }));
                deliver(&root, &json!(inbox)).await;
                until(|| !fixture_lines(&observed, "fixture-sample-cancels.jsonl").is_empty())
                    .await;
                inbox.push(json!({ "id": "finish", "text": "finish now" }));
                deliver(&root, &json!(inbox)).await;
            }
        }
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();

    let answered = position(&events, "chat.side.answered");
    assert_eq!(events[answered]["sideQuestionId"], ANSWERED);
    assert_eq!(events[answered]["text"], "Side answer: Why this order?");
    let failed = position(&events, "chat.side.failed");
    assert_eq!(events[failed]["sideQuestionId"], TOOL);
    assert!(text(&events[failed], "error").contains("tried to use a tool"));
    // A withdrawn question settles silently; admission closes before the reply completes.
    assert!(
        !events
            .iter()
            .any(|event| event["sideQuestionId"] == WITHDRAWN)
    );
    assert!(position(&events, "chat.side.closed") < position(&events, "turn.completed"));

    // Each question was sampled from the running turn, as a side question.
    let samples = fixture_lines(&observed, "fixture-samples.jsonl");
    assert_eq!(samples.len(), 3);
    let turn = conversation(&observed)["turns"][0]["id"].clone();
    for sample in &samples {
        assert_eq!(sample["threadId"], "fixture-chat");
        assert_eq!(sample["expectedTurnId"], turn);
        assert_eq!(sample["allowInProgressTurn"], true);
        assert!(text(sample, "prompt").starts_with("The user asks you a side question"));
    }
    assert!(text(&samples[0], "prompt").ends_with("Why this order?"));
    let held = samples
        .iter()
        .find(|sample| text(sample, "prompt").ends_with("fixture:side-hold"))
        .unwrap();
    assert_eq!(
        fixture_lines(&observed, "fixture-sample-cancels.jsonl"),
        vec![json!({ "requestId": held["requestId"] })]
    );
    // None of them steered the turn or entered its history.
    let history = conversation(&observed).to_string();
    for question in ["Why this order?", "fixture:side-tool", "fixture:side-hold"] {
        assert!(!history.contains(question), "{question}");
    }
}

#[tokio::test]
async fn a_finished_turn_withdraws_the_side_questions_codex_is_still_answering() {
    const HELD: &str = "a1b2c3d4-0000-4000-8000-000000000004";
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let observed = home.clone();
    let config = config(&root);
    let input = plan(&root, "fixture:chat-hang");
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        chat_process::run(&config, &home, input, tx, CancellationToken::new()).await
    });
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = rx.recv().await {
            events.push(event.clone());
            if event["type"] == "chat.side.available" {
                let held = side_question(HELD, "fixture:side-hold");
                deliver(&root, &json!([held])).await;
                until(|| !fixture_lines(&observed, "fixture-samples.jsonl").is_empty()).await;
                let finish = json!({ "id": "finish", "text": "finish now" });
                deliver(&root, &json!([held, finish])).await;
            }
        }
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();

    let failed = position(&events, "chat.side.failed");
    assert_eq!(events[failed]["sideQuestionId"], HELD);
    assert!(text(&events[failed], "error").starts_with("The reply stopped before"));
    assert!(position(&events, "chat.side.closed") < failed);
    assert!(failed < position(&events, "turn.completed"));
    assert_eq!(
        fixture_lines(&observed, "fixture-sample-cancels.jsonl").len(),
        1
    );
}

#[tokio::test]
async fn an_answer_codex_sent_as_the_turn_ends_is_recorded_before_admission_closes() {
    const LAST: &str = "a1b2c3d4-0000-4000-8000-000000000006";
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let observed = home.clone();
    let config = config(&root);
    let input = plan(&root, "fixture:chat-hang");
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        chat_process::run(&config, &home, input, tx, CancellationToken::new()).await
    });
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = rx.recv().await {
            events.push(event.clone());
            if event["type"] == "chat.side.available" {
                // Codex answers it while the adapter steers the turn to its end, and
                // completes the turn before refusing that steer.
                let question = side_question(LAST, "fixture:side-finish");
                deliver(&root, &json!([question])).await;
                until(|| !fixture_lines(&observed, "fixture-samples.jsonl").is_empty()).await;
                let finish = json!({ "id": "finish", "text": "finish now" });
                deliver(&root, &json!([question, finish])).await;
            }
        }
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();

    // The worker expires the questions still open once admission closes, so the answer
    // must come first.
    let answered = position(&events, "chat.side.answered");
    assert_eq!(events[answered]["sideQuestionId"], LAST);
    assert_eq!(events[answered]["text"], "Side answer: fixture:side-finish");
    assert!(answered < position(&events, "chat.side.closed"));
    assert!(
        !events
            .iter()
            .any(|event| event["type"] == "chat.side.failed")
    );
}

#[tokio::test]
async fn side_questions_wait_while_codex_compacts_the_turn() {
    const WAITING: &str = "a1b2c3d4-0000-4000-8000-000000000007";
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let observed = home.clone();
    let config = config(&root);
    let input = plan(&root, "fixture:chat-hang fixture:mid-turn-compaction");
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        chat_process::run(&config, &home, input, tx, CancellationToken::new()).await
    });
    let mut events = Vec::new();
    let mut sampled_while_compacting = None;
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = rx.recv().await {
            events.push(event.clone());
            if event["type"] == "chat.side.compacting" && event["compacting"] == true {
                let question = side_question(WAITING, "Why?");
                deliver(&root, &json!([question])).await;
                // Several inbox polls, none of which may sample it yet.
                tokio::time::sleep(Duration::from_millis(800)).await;
                sampled_while_compacting =
                    Some(!fixture_lines(&observed, "fixture-samples.jsonl").is_empty());
                let end = json!({ "id": "end", "text": "end compaction" });
                deliver(&root, &json!([question, end])).await;
            }
            if event["type"] == "chat.side.answered" {
                let finish = json!({ "id": "finish", "text": "finish now" });
                deliver(&root, &json!([finish])).await;
            }
        }
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();

    assert_eq!(sampled_while_compacting, Some(false));
    let started = events
        .iter()
        .position(|event| event["type"] == "chat.side.compacting" && event["compacting"] == true)
        .unwrap();
    let ended = events
        .iter()
        .position(|event| event["type"] == "chat.side.compacting" && event["compacting"] == false)
        .unwrap();
    let answered = position(&events, "chat.side.answered");
    assert!(started < ended && ended < answered);
    assert_eq!(events[answered]["sideQuestionId"], WAITING);
}

#[tokio::test]
async fn a_codex_release_before_thread_sample_never_takes_side_questions() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    std::fs::write(home.join("fixture-release"), "0.171.0").unwrap();
    let observed = home.clone();
    let config = config(&root);
    let input = plan(&root, "fixture:chat-hang");
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        chat_process::run(&config, &home, input, tx, CancellationToken::new()).await
    });
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = rx.recv().await {
            events.push(event.clone());
            if event["type"] == "chat.side.unavailable" {
                let question = side_question("a1b2c3d4-0000-4000-8000-000000000005", "Why?");
                deliver(&root, &json!([question])).await;
                tokio::time::sleep(Duration::from_millis(600)).await;
                let finish = json!({ "id": "finish", "text": "finish now" });
                deliver(&root, &json!([question, finish])).await;
            }
        }
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();

    let unavailable = position(&events, "chat.side.unavailable");
    assert_eq!(events[unavailable]["release"], "0.171.0");
    for kind in [
        "chat.side.available",
        "chat.side.answered",
        "chat.side.failed",
        "chat.side.closed",
    ] {
        assert!(!events.iter().any(|event| event["type"] == kind), "{kind}");
    }
    // The question was neither sampled nor mistaken for steering.
    assert!(fixture_lines(&observed, "fixture-samples.jsonl").is_empty());
    assert!(!conversation(&observed).to_string().contains("Why?"));
}

fn position(events: &[Value], kind: &str) -> usize {
    events
        .iter()
        .position(|event| event["type"] == kind)
        .unwrap_or_else(|| panic!("missing {kind}"))
}

async fn receipt_turn(root: &TempDir, home: &Path, plan: Value) -> Vec<Value> {
    let (tx, mut rx) = mpsc::channel(64);
    let events = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        events
    });
    tokio::time::timeout(
        Duration::from_secs(15),
        chat_process::run(&config(root), home, plan, tx, CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap();
    events.await.unwrap()
}

#[tokio::test]
async fn only_a_fresh_input_on_the_same_verified_history_skips_item_pages() {
    let root = TempDir::new().unwrap();
    let home = prepare(&root);
    let mut first = plan(&root, "fixture:hang");
    first["runId"] = "run".into();
    deliver(&root, &json!([{ "id": "steer", "text": "finish now" }])).await;
    let events = receipt_turn(&root, &home, first).await;
    let snapshot = events
        .iter()
        .find(|event| event["type"] == "chat.codex.receipts")
        .unwrap();
    let mut next = plan(&root, "fixture:hang");
    next["sessionId"] = "fixture-chat".into();
    next["execution"]["messageId"] = "fresh".into();
    next["runId"] = "run".into();
    next["codexReceipts"] = json!({
        "snapshot": snapshot["receipts"],
        "ids": ["original-message", "steer"],
    });
    let file = home.join("fixture-conversation.json");
    let pages = home.join("fixture-item-pages.jsonl");
    let saved = conversation(&home);

    // Every uncertainty goes back through the provider, even when recovery is false.
    for case in [
        "replay",
        "restart",
        "recovery",
        "revision",
        "header",
        "turns",
        "digest",
        "paused",
        "replaced",
        "shrunk",
        "unlisted",
        "missing",
        "corrupt",
        "interrupted",
        "session",
    ] {
        let mut attempt = next.clone();
        attempt["execution"]["text"] = "finish now".into();
        let mut history = saved.clone();
        match case {
            "replay" => attempt["execution"]["messageId"] = "steer".into(),
            "restart" => attempt["codexReceipts"] = Value::Null,
            "recovery" => attempt["execution"]["recovery"] = true.into(),
            "revision" => attempt["codexReceipts"]["snapshot"]["revision"] = "old".into(),
            "turns" => history["turns"][0]["id"] = "changed".into(),
            "session" => attempt["codexReceipts"]["snapshot"]["threadId"] = "other".into(),
            "corrupt" => attempt["codexReceipts"]["snapshot"] = json!([]),
            "missing" => history["fixtureMissingRevision"] = true.into(),
            "interrupted" => history["turns"][0]["status"] = "interrupted".into(),
            "unlisted" => history["fixtureUnlistedTurns"] = json!(["turn-1"]),
            "shrunk" => history["turns"] = json!([]),
            "replaced" => history["turns"][0]["items"][0]["clientId"] = "fresh".into(),
            "header" => history["fixtureHeaderRevision"] = "changed".into(),
            "digest" => attempt["codexReceipts"]["ids"] = json!(["original-message"]),
            "paused" => {
                attempt["codexRequireSavedInput"] = true.into();
                attempt["execution"]["messageId"] = "steer".into();
                attempt["execution"]["recovery"] = true.into();
                attempt["backend"] = "native".into();
            }
            _ => unreachable!(),
        }
        std::fs::write(&file, history.to_string()).unwrap();
        let events = receipt_turn(&root, &home, attempt).await;
        assert!(pages.exists(), "{case}");
        assert_eq!(
            events
                .iter()
                .any(|event| event["type"] == "chat.codex.receipts"),
            case == "restart",
            "{case}"
        );
        std::fs::remove_file(&pages).unwrap();
        assert_eq!(
            events
                .iter()
                .any(|e| e["type"] == "chat.delivered" && e["messageId"] == "steer"),
            case != "shrunk",
            "{case}"
        );
        if matches!(case, "replay" | "paused" | "replaced") {
            assert_eq!(conversation(&home)["turns"].as_array().unwrap().len(), 1);
        }
    }

    std::fs::write(&file, saved.to_string()).unwrap();
    let mut planning = next.clone();
    planning["planning"] = true.into();
    planning["execution"]["text"] = "plan".into();
    let events = receipt_turn(&root, &home, planning).await;
    assert!(!pages.exists());
    assert!(
        events
            .iter()
            .any(|e| e["item"]["type"] == "proposed_plan" && e["item"]["request_id"] == "fresh")
    );

    std::fs::write(&file, saved.to_string()).unwrap();
    next["backend"] = "native".into();
    deliver(
        &root,
        &json!([
            { "id": "steer", "text": "stale steering" },
            { "id": "another", "text": "finish now" },
        ]),
    )
    .await;
    let events = receipt_turn(&root, &home, next).await;
    assert!(!pages.exists());
    let delivered: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "chat.delivered")
        .map(|e| text(e, "messageId"))
        .collect();
    assert_eq!(delivered, ["fresh", "another"]);
    for marker in ["turn.started", "turn.completed", "chat.codex.receipts"] {
        assert_eq!(events.iter().filter(|e| e["type"] == marker).count(), 1);
    }
    assert_eq!(events.last().unwrap()["type"], "turn.completed");
    assert!(
        !conversation(&home)["turns"][1]
            .to_string()
            .contains("stale steering")
    );
}
