use common::account_fixture::AccountFixtures;

use crate::common;

use cairn_installation::{
    accounts::{
        Lease, broker,
        codex::{Client, normalize},
        usage::Usage,
    },
    chat_process,
    config::{Config, id, now},
    models::cached_defaults,
    provider::Provider,
    rpc::Session,
    service::Service,
};
use common::eventually;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const FIRST_RUN: &str = "11111111-1111-4111-8111-111111111111";
const SECOND_RUN: &str = "22222222-2222-4222-8222-222222222222";

#[tokio::test]
async fn chat_binary_compacts_large_mcp_pages_before_guest_transport() {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    let root = TempDir::new().unwrap();
    let config = config(&root);
    let config_file = root.path().join("config.json");
    std::fs::write(&config_file, serde_json::to_vec(&config).unwrap()).unwrap();
    let home = codex_home(&config);
    let plan = json!({
        "provider": "codex",
        "cwd": root.path(),
        "model": "fixture",
        "reasoning": "medium",
        "sandbox": "yolo",
        "output": root.path().join("result.md"),
        "inputDirectory": root.path(),
        "writableRoots": [],
        "execution": {
            "messageId": "fixture-message",
            "text": "fixture:verbose-mcp",
            "attachments": [],
        },
    });
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_cairn"))
        .args(["chat", &common::fixture("codex.mjs")])
        .env("CAIRN_CONFIG", &config_file)
        .env("CODEX_HOME", &home)
        .env("RUST_LOG", "warn")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(plan.to_string().as_bytes()).await.unwrap();
    drop(stdin);
    let output = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.len() < 1_000_000,
        "160 MCP pages must not consume the guest's 100 MB output budget: {} bytes",
        output.stdout.len(),
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let events = stdout
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    let pages = events
        .iter()
        .filter(|event| event["item"]["tool"] == "get_run")
        .collect::<Vec<_>>();
    assert_eq!(pages.len(), 160);
    assert!(
        pages
            .iter()
            .all(|event| event["item"]["details_truncated"] == true)
    );
    assert_eq!(pages.last().unwrap()["item"]["result"]["isError"], true);
    assert_eq!(events.last().unwrap()["type"], "turn.completed");
    assert!(!stdout.contains("PAGE_CONTENT_MARKER_"));

    let native: Value =
        serde_json::from_slice(&std::fs::read(home.join("fixture-conversation.json")).unwrap())
            .unwrap();
    let page = native["turns"][0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "mcpToolCall")
        .unwrap();
    assert_eq!(
        page["result"]["content"][0]["text"].as_str().unwrap().len(),
        350_000
    );
    assert!(
        page["result"]["structuredContent"]["body"]
            .as_str()
            .unwrap()
            .starts_with("PAGE_CONTENT_MARKER_")
    );
}

#[tokio::test]
async fn chat_binary_correlates_native_rpc_and_activity_without_changing_stdout_or_logging_prompts()
{
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    let root = TempDir::new().unwrap();
    let config = config(&root);
    let config_file = root.path().join("config.json");
    std::fs::write(&config_file, serde_json::to_vec(&config).unwrap()).unwrap();
    let home = codex_home(&config);
    let claude_home = root.path().join("claude");
    std::fs::create_dir_all(&claude_home).unwrap();
    std::fs::write(claude_home.join(".credentials.json"), "fixture").unwrap();
    for provider in ["codex", "claude"] {
        let mut output_types = Vec::new();
        for correlated in [false, true] {
            let mut plan = json!({
                "provider": provider,
                "cwd": root.path(),
                "model": "fixture",
                "reasoning": "medium",
                "sandbox": "yolo",
                "output": root.path().join(format!("reply-{provider}-{correlated}.md")),
                "inputDirectory": root.path(),
                "writableRoots": [],
                "execution": {
                    "messageId": "fixture-message",
                    "text": "PRIVATE_PROMPT_MARKER",
                    "attachments": [],
                },
            });
            if correlated {
                plan["runId"] = FIRST_RUN.into();
                plan["attemptId"] = SECOND_RUN.into();
                if provider == "codex" {
                    plan["execution"]["recovery"] = false.into();
                    std::fs::write(home.join("fixture-receipt-timeout"), "").unwrap();
                }
            }
            let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_cairn"))
                .args(["chat", &common::fixture(&format!("{provider}.mjs"))])
                .env("CAIRN_CONFIG", &config_file)
                .env("CODEX_HOME", &home)
                .env("CLAUDE_CONFIG_DIR", root.path().join("claude"))
                .env(
                    "CLAUDE_SECURESTORAGE_CONFIG_DIR",
                    root.path().join("claude"),
                )
                .env("RUST_LOG", "warn,cairn_performance=info")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(plan.to_string().as_bytes()).await.unwrap();
            drop(stdin);
            let output = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
                .await
                .unwrap()
                .unwrap();
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(output.status.success(), "{stderr}");
            if provider == "codex" {
                assert!(stderr.contains("codex_rpc"));
                assert!(stderr.contains("initialize"));
                if correlated {
                    assert_eq!(
                        std::fs::read_to_string(home.join("fixture-receipt-timeout")).unwrap(),
                        "requested"
                    );
                    let receipt: Value = stderr
                        .lines()
                        .find_map(|line| line.split_once(" termination="))
                        .map(|(_, encoded)| serde_json::from_str(encoded).unwrap())
                        .unwrap();
                    assert_eq!(receipt["startup_rpc"]["method"], "initialize");
                    assert_eq!(receipt["startup_rpc"]["disposition"], "succeeded");
                    assert!(!stderr.contains("thread/turns/list"));
                }
            } else {
                assert!(stderr.contains("thread_initialized"));
            }
            assert!(stderr.contains("agent_activity"));
            assert!(stderr.contains("first_message"));
            assert!(!stderr.contains("PRIVATE_PROMPT_MARKER"));
            assert!(!stderr.contains("rg --files src/components"));
            assert!(!stderr.contains(&root.path().to_string_lossy().into_owned()));
            if correlated {
                assert!(stderr.contains(FIRST_RUN));
                assert!(stderr.contains(SECOND_RUN));
            } else {
                assert!(stderr.contains("unknown"));
            }
            let events = String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(events.last().unwrap()["type"], "turn.completed");
            assert!(!events.iter().any(|event| event["type"] == "diagnostic"));
            assert_eq!(
                events
                    .iter()
                    .filter(|event| event["type"] == "chat.delivered")
                    .count(),
                1
            );
            output_types.push(
                events
                    .iter()
                    // Delivery acknowledgement races the turn notification in
                    // the native protocol; compare the ordered output stream.
                    .filter(|event| event["type"] != "chat.delivered")
                    .map(|event| event["type"].clone())
                    .collect::<Vec<_>>(),
            );
        }
        assert_eq!(
            output_types[0], output_types[1],
            "old plans and correlated plans keep the same protocol"
        );
    }
}

/// A service whose Codex binary is the repository fixture.
fn config(root: &TempDir) -> Config {
    Config {
        codex_bin: common::fixture("codex.mjs"),
        ..common::config(root.path())
    }
}

/// Leases a Codex account for `run`; the pool must have one available.
async fn acquire(service: &Service, run: &str, model: &str) -> Lease {
    service
        .accounts
        .acquire(service, run, Provider::Codex, model)
        .await
        .unwrap()
        .unwrap()
}

/// Creates a Codex account holding synthetic credentials and refreshes its usage.
async fn refreshed_account(service: &Service, name: &str, tokens: Value) -> String {
    let account = serde_json::to_value(
        service
            .accounts
            .create(service, Provider::Codex, name)
            .await
            .unwrap(),
    )
    .unwrap();
    let id = account["id"].as_str().unwrap().to_owned();
    service
        .vault
        .set(&format!("codex-account:{id}"), &json!({ "tokens": tokens }))
        .await
        .unwrap();
    service.accounts.refresh(service, &id).await.unwrap();
    id
}

fn codex_home(config: &Config) -> std::path::PathBuf {
    let home = config.home.join(".codex");
    std::fs::create_dir_all(&home).unwrap();
    home
}

#[tokio::test]
async fn codex_sessions_keep_managed_mcp_configuration_without_cloning_native_plugins() {
    let root = TempDir::new().unwrap();
    let config = config(&root);
    let home = codex_home(&config);
    let launch = home.join("fixture-launch-args.json");
    std::fs::write(&launch, "[]").unwrap();
    let managed_mcp = "mcp_servers.fixture.url=\"https://example.invalid/mcp\"";
    let args = ["-c".into(), managed_mcp.into()];
    let session = Session::codex(&config, &home, &args, Some(root.path()))
        .await
        .unwrap();
    session.close().await;

    let launched: Vec<String> = serde_json::from_slice(&std::fs::read(launch).unwrap()).unwrap();
    assert!(launched.windows(2).any(|pair| pair == ["-c", managed_mcp]));
    assert!(
        launched
            .windows(2)
            .any(|pair| pair == ["-c", "features.plugins=false"])
    );
}

/// Uses no account and starts no inference; inspect the real app-server configuration.
#[tokio::test]
#[ignore = "requires CODEX_NATIVE_BIN"]
async fn native_codex_loads_the_requested_context_window_and_compaction_threshold() {
    let root = TempDir::new().unwrap();
    let mut config = config(&root);
    config.codex_bin = std::env::var("CODEX_NATIVE_BIN")
        .expect("Set CODEX_NATIVE_BIN to a native Codex executable");
    let home = codex_home(&config);
    let args = vec![
        "-c".into(),
        "model_context_window=1000000".into(),
        "-c".into(),
        "model_auto_compact_token_limit=900000".into(),
    ];
    let mut session = Session::codex(&config, &home, &args, Some(root.path()))
        .await
        .unwrap();
    let read = session
        .request("config/read", json!({ "includeLayers": false }))
        .await;
    session.close().await;
    let result = read.unwrap();
    assert_eq!(result["config"]["model_context_window"], 1000000);
    assert_eq!(result["config"]["model_auto_compact_token_limit"], 900000);
}

#[tokio::test]
async fn failed_initialization_waits_for_the_codex_process_to_exit() {
    let root = TempDir::new().unwrap();
    let config = config(&root);
    let home = codex_home(&config);
    let marker = home.join("fixture-initialize-error");
    std::fs::write(&marker, "").unwrap();
    let result = Session::codex(&config, &home, &[], Some(root.path())).await;
    assert!(result.is_err());
    let pid: i32 = std::fs::read_to_string(marker).unwrap().parse().unwrap();
    let alive = unsafe { libc::kill(pid, 0) } == 0;
    if alive {
        // Leave no fixture process behind when checking the pre-fix failure.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
    }
    assert!(!alive, "failed initialization returned before Codex exited");
}

/// Native Codex shares the process group of the chat runner that starts it. A
/// stop Cairn requests must reach that runner first: a Codex process that dies
/// from the same signal can disconnect before the runner knows it was stopped,
/// and the runner then reports the disconnect as a failed turn.
#[tokio::test]
async fn supervised_stop_reaches_the_runner_before_its_provider_processes() {
    use std::os::fd::AsRawFd;
    use tokio::io::AsyncWriteExt;

    let root = TempDir::new().unwrap();
    let log = root.path().join("signals.log");
    // The provider records a stop signal it receives directly. The runner
    // records its own stop, then waits for the provider instead of stopping it,
    // so only the supervisor can deliver that signal.
    let runner = r#"
log="$1"
sh -c 'trap "echo provider-signaled >> \"$0\"; exit 0" TERM; echo provider-ready >> "$0"; sleep 30 & wait' "$log" &
provider=$!
trap 'echo runner-stopped >> "$log"; wait "$provider"; exit 0' TERM
echo runner-ready >> "$log"
wait "$provider"
"#;
    let (parent, child_control) = std::os::unix::net::UnixStream::pair().unwrap();
    parent.set_nonblocking(true).unwrap();
    let fd = child_control.as_raw_fd();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cairn"));
    command
        .args(["supervise", "/bin/sh", "-c", runner, "runner"])
        .arg(&log)
        .stdin(std::process::Stdio::null())
        .process_group(0)
        .kill_on_drop(true);
    // The supervisor's private control channel is descriptor 3, as the worker passes it.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(fd, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut supervisor = command.spawn().unwrap();
    drop(child_control);
    let mut control = tokio::net::UnixStream::from_std(parent).unwrap();
    control.write_all(b"start\n").await.unwrap();
    eventually(
        Duration::from_secs(10),
        Duration::from_millis(10),
        async || {
            let signals = std::fs::read_to_string(&log).unwrap_or_default();
            (signals.contains("runner-ready") && signals.contains("provider-ready")).then_some(())
        },
    )
    .await;

    // Stop it as the worker does: close the control channel and signal the supervisor.
    control.shutdown().await.unwrap();
    let pid = i32::try_from(supervisor.id().unwrap()).unwrap();
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    tokio::time::timeout(Duration::from_secs(10), supervisor.wait())
        .await
        .expect("the supervisor settles a stopped runner")
        .unwrap();

    let signals = std::fs::read_to_string(&log).unwrap();
    assert!(signals.contains("runner-stopped"), "{signals}");
    assert!(
        !signals.contains("provider-signaled"),
        "The supervisor signaled the runner's provider directly: {signals}"
    );
}

fn termination_fields(value: &Value, fields: &[&str]) {
    let actual = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    assert_eq!(actual, fields.iter().copied().collect::<HashSet<_>>());
}

/// Exercise the shipped chat -> Session -> initialize RPC path, not an injected
/// Error or an in-memory Rpc. The receipt is a proposed closed diagnostic contract;
/// main currently drops it, so these tests must fail before the implementation.
async fn startup_termination(scenario: &str, attempt: &str) -> Value {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    let root = TempDir::new().unwrap();
    let config = config(&root);
    let config_file = root.path().join("config.json");
    std::fs::write(&config_file, serde_json::to_vec(&config).unwrap()).unwrap();
    let home = codex_home(&config);
    std::fs::write(home.join("fixture-termination-case"), scenario).unwrap();
    let plan = json!({
        "provider": "codex",
        "runId": FIRST_RUN,
        "attemptId": attempt,
        "sessionId": "PRIVATE_RETAINED_THREAD_MARKER",
        "cwd": root.path(),
        "model": "fixture",
        "reasoning": "medium",
        "sandbox": "yolo",
        "output": root.path().join("result.md"),
        "inputDirectory": root.path(),
        "writableRoots": [],
        "execution": {
            "messageId": "fixture-message",
            "text": "PRIVATE_STARTUP_PROMPT_MARKER",
            "attachments": [],
        },
    });
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_cairn"))
        .args(["chat", &common::fixture("codex-startup-termination.mjs")])
        .env_remove("CAIRN_CODEX_SERVICE")
        .env("CAIRN_CONFIG", &config_file)
        .env("CODEX_HOME", &home)
        .env("RUST_LOG", "warn,cairn_performance=info")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(plan.to_string().as_bytes()).await.unwrap();
    drop(stdin);
    let output = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
        .await
        .expect("startup fixture must close promptly, before the 120-second RPC deadline")
        .unwrap();
    assert_eq!(output.status.code(), Some(1));

    let journal = std::fs::read_to_string(home.join("fixture-termination-events.jsonl"))
        .expect("the real child must reach initialize before the diagnostic assertion");
    let lifecycle = journal
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    let requests = lifecycle
        .iter()
        .filter(|event| event["event"] == "request")
        .collect::<Vec<_>>();
    assert_eq!(
        requests.len(),
        1,
        "no thread or turn request may follow initialize"
    );
    assert_eq!(requests[0]["method"], "initialize");
    assert_eq!(requests[0]["request_id"], 1);
    let pid = requests[0]["pid"].as_i64().unwrap() as i32;
    let alive = unsafe { libc::kill(pid, 0) };
    let pid_error = std::io::Error::last_os_error().raw_os_error();
    assert_eq!(alive, -1, "the child must be reaped");
    assert_eq!(pid_error, Some(libc::ESRCH));
    match scenario {
        "exit" => assert!(
            lifecycle
                .iter()
                .any(|event| event["event"] == "self_exit" && event["code"] == 23)
        ),
        "signal" => assert!(
            lifecycle
                .iter()
                .any(|event| event["event"] == "self_signal" && event["signal"] == 9)
        ),
        "reader_eof" => {
            assert_eq!(lifecycle[1]["event"], "stdout_closed");
            assert_eq!(lifecycle[2]["event"], "cleanup_signal");
            assert_eq!(lifecycle[2]["code"], 43);
        }
        _ => unreachable!(),
    }

    let stdout = String::from_utf8(output.stdout).unwrap();
    let events = stdout
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 1, "startup must not submit or deliver a turn");
    assert_eq!(events[0]["type"], "turn.failed");
    assert_eq!(events[0]["error"]["code"], "cairn_startup_connection");
    assert_eq!(events[0]["error"]["recoveryPhase"], "startup");

    let stderr = String::from_utf8(output.stderr).unwrap();
    for private in [
        "PRIVATE_STARTUP_STDERR_MARKER",
        "PRIVATE_STARTUP_PROMPT_MARKER",
        "PRIVATE_RETAINED_THREAD_MARKER",
        &root.path().to_string_lossy(),
    ] {
        assert!(
            !stderr.contains(private),
            "diagnostics must remain content-free"
        );
        assert!(!stdout.contains(private));
    }
    let receipts = stderr
        .lines()
        .filter_map(|line| {
            line.split_once(" termination=")
                .map(|(_, receipt)| (line, receipt))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        receipts.len(),
        1,
        "missing exactly one real Session termination receipt"
    );
    let (line, encoded) = receipts[0];
    assert!(line.contains("cairn_performance:"));
    assert!(line.contains("operation=\"codex_session\""));
    assert!(line.contains("event=\"terminated\""));
    assert!(
        line.contains(&format!(
            "agent_attempt{{run_id=\"{FIRST_RUN}\" attempt_id=\"{attempt}\"}}"
        )),
        "receipt must retain the exact labeled run/attempt span"
    );
    assert!(
        encoded.len() <= 4096,
        "termination metadata must be bounded"
    );
    let receipt: Value = serde_json::from_str(encoded).expect("closed JSON termination record");
    termination_fields(
        &receipt,
        &[
            "schema_version",
            "session_id",
            "initiator",
            "child",
            "reader",
            "writer",
            "cleanup",
            "stderr",
            "startup_rpc",
        ],
    );
    termination_fields(
        &receipt["child"],
        &["observation", "exit_code", "signal", "wait_error_kind"],
    );
    termination_fields(&receipt["reader"], &["outcome", "io_kind"]);
    termination_fields(&receipt["writer"], &["outcome", "io_kind"]);
    termination_fields(&receipt["cleanup"], &["action"]);
    termination_fields(&receipt["stderr"], &["availability", "bytes", "io_kind"]);
    termination_fields(
        &receipt["startup_rpc"],
        &[
            "method",
            "request_id",
            "elapsed_ms",
            "timeout_ms",
            "disposition",
        ],
    );
    assert_eq!(receipt["schema_version"], 1);
    uuid::Uuid::parse_str(receipt["session_id"].as_str().unwrap()).unwrap();
    assert_eq!(receipt["startup_rpc"]["method"], "initialize");
    assert_eq!(receipt["startup_rpc"]["request_id"], 1);
    assert_eq!(receipt["startup_rpc"]["timeout_ms"], 120_000);
    assert!(receipt["startup_rpc"]["elapsed_ms"].as_u64().unwrap() < 15_000);
    assert!(matches!(
        receipt["startup_rpc"]["disposition"].as_str(),
        Some("failed" | "cancelled")
    ));
    assert!(matches!(
        receipt["child"]["observation"].as_str(),
        Some("before_cleanup" | "after_cleanup")
    ));
    assert!(receipt["child"]["wait_error_kind"].is_null());
    assert!(matches!(
        receipt["reader"]["outcome"].as_str(),
        Some("not_observed" | "eof")
    ));
    assert!(receipt["reader"]["io_kind"].is_null());
    assert_eq!(receipt["writer"]["outcome"], "not_observed");
    assert!(receipt["writer"]["io_kind"].is_null());
    assert!(matches!(
        receipt["cleanup"]["action"].as_str(),
        Some("none" | "term")
    ));
    assert!(
        receipt["stderr"]["bytes"].as_u64().unwrap()
            <= "PRIVATE_STARTUP_STDERR_MARKER\n".len() as u64
    );
    assert!(matches!(
        receipt["stderr"]["availability"].as_str(),
        Some("partial" | "eof")
    ));
    assert!(receipt["stderr"]["io_kind"].is_null());
    receipt
}

#[tokio::test]
async fn startup_child_exit_has_an_attempt_bound_termination_receipt() {
    let mut sessions = HashSet::new();
    for attempt in [SECOND_RUN, "33333333-3333-4333-8333-333333333333"] {
        let receipt = startup_termination("exit", attempt).await;
        assert!(matches!(
            receipt["initiator"].as_str(),
            Some("child_exit" | "reader_eof")
        ));
        assert_eq!(receipt["child"]["exit_code"], 23);
        assert!(receipt["child"]["signal"].is_null());
        assert!(sessions.insert(receipt["session_id"].as_str().unwrap().to_owned()));
    }
}

#[tokio::test]
async fn startup_child_signal_is_observed_without_inventing_an_exit_code() {
    let receipt = startup_termination("signal", SECOND_RUN).await;
    assert!(matches!(
        receipt["initiator"].as_str(),
        Some("child_exit" | "reader_eof")
    ));
    assert_eq!(receipt["child"]["signal"], libc::SIGKILL);
    assert!(receipt["child"]["exit_code"].is_null());
}

#[tokio::test]
async fn startup_reader_eof_is_not_replaced_by_the_cleanup_exit() {
    let receipt = startup_termination("reader_eof", SECOND_RUN).await;
    assert_eq!(receipt["initiator"], "reader_eof");
    assert_eq!(receipt["reader"]["outcome"], "eof");
    assert!(receipt["reader"]["io_kind"].is_null());
    assert_eq!(receipt["child"]["observation"], "after_cleanup");
    assert_eq!(receipt["child"]["exit_code"], 43);
    assert!(receipt["child"]["signal"].is_null());
    assert_eq!(receipt["cleanup"]["action"], "term");
}

#[tokio::test]
async fn long_chat_history_preserves_steered_messages_without_repeating_completed_work() {
    let root = TempDir::new().unwrap();
    let config = config(&root);
    let home = codex_home(&config);
    let file = home.join("fixture-conversation.json");
    let command = |id: String| json!({ "id": id, "type": "commandExecution", "aggregatedOutput": "x".repeat(2_100_000) });
    let user = |id: &str, client: &str, text: &str| {
        json!({
            "id": id,
            "type": "userMessage",
            "clientId": client,
            "content": [{ "type": "text", "text": text }],
        })
    };
    let mut items = vec![user("u", "original", "Old request")];
    // Item pagination recovers a large turn without loading all tool output at once,
    // and each request is a guest round trip: a resume reads pages, not single items.
    for index in 0..16 {
        items.push(command(format!("command-{index}")));
        for read in 0..99 {
            items.push(json!({ "id": format!("read-{index}-{read}"), "type": "commandExecution", "aggregatedOutput": "ok" }));
        }
    }
    items.extend([
        command("c".into()),
        user("s", "steered", "Steer request"),
        json!({ "id": "a", "type": "agentMessage", "text": "Completed once" }),
    ]);
    let item_count = items.len();
    let mut turns = (0..101)
        .rev()
        .map(|index| json!({ "id": format!("older-{index}"), "status": "completed", "items": [] }))
        .collect::<Vec<_>>();
    turns.push(json!({ "id": "old", "status": "completed", "items": items }));
    let history = json!({ "id": "fixture-chat", "historyMode": "paginated", "turns": turns });
    std::fs::write(&file, history.to_string()).unwrap();
    for (message_id, expected_turns) in [("steered", 102), ("new-message", 103)] {
        let (events, mut receiver) = tokio::sync::mpsc::channel(64);
        let plan = json!({
            "args": [],
            "cwd": root.path(),
            "model": "fixture",
            "reasoning": "medium",
            "sandbox": "yolo",
            "sessionId": "fixture-chat",
            "output": root.path().join("reply.md"),
            "inputDirectory": root.path(),
            "writableRoots": [],
            "execution": {
                "messageId": message_id,
                "text": "New request",
                "attachments": [],
                "recovery": true,
            },
        });
        chat_process::run(&config, &home, plan, events, CancellationToken::new())
            .await
            .unwrap();
        let mut delivered = false;
        while let Some(event) = receiver.recv().await {
            delivered |= event["type"] == "chat.delivered" && event["messageId"] == message_id;
        }
        assert!(delivered);
        let pages = home.join("fixture-item-pages.jsonl");
        let requests = std::fs::read_to_string(&pages).unwrap();
        assert_eq!(requests.lines().count(), item_count.div_ceil(100));
        std::fs::remove_file(&pages).unwrap();
        let history: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(history["turns"].as_array().unwrap().len(), expected_turns);
        if message_id == "steered" {
            assert_eq!(
                std::fs::read_to_string(root.path().join("reply.md")).unwrap(),
                "Completed once"
            );
        }
    }
}

#[tokio::test]
async fn resume_recovers_items_whose_turn_metadata_is_missing() {
    // Production had one listed in-progress turn and 53 items belonging to an
    // unlisted continuation. Keep the same mismatch without private history.
    for (unlisted_first, listed_status, message_id, recovery, expected_new_turn) in [
        (false, "inProgress", "original", true, true),
        (false, "completed", "original", true, true),
        (false, "completed", "steered", true, true),
        (false, "completed", "steered", false, true),
        (true, "completed", "original", true, false),
        (false, "completed", "new-message", false, true),
    ] {
        let root = TempDir::new().unwrap();
        let config = config(&root);
        let home = codex_home(&config);
        let file = home.join("fixture-conversation.json");

        let listed = json!({
            "id": "listed",
            "status": listed_status,
            "items": [
                {
                    "id": "u",
                    "type": "userMessage",
                    "clientId": "original",
                    "content": [{ "type": "text", "text": "Original request" }],
                },
                { "id": "a", "type": "agentMessage", "text": "Earlier reply" },
            ],
        });
        let unlisted = json!({
            "id": "unlisted",
            "status": "inProgress",
            "items": [
                { "id": "tool", "type": "commandExecution", "aggregatedOutput": "Work already done" },
                {
                    "id": "steer",
                    "type": "userMessage",
                    "clientId": "steered",
                    "content": [{ "type": "text", "text": "Steered request" }],
                },
                { "id": "commentary", "type": "agentMessage", "text": "Still working" },
            ],
        });
        let turns = if unlisted_first {
            vec![unlisted, listed]
        } else {
            vec![listed, unlisted]
        };
        let history = json!({
            "id": "fixture-chat",
            "historyMode": "paginated",
            "fixtureUnlistedTurns": ["unlisted"],
            "turns": turns,
        });
        std::fs::write(&file, history.to_string()).unwrap();

        let (events, mut receiver) = tokio::sync::mpsc::channel(64);
        let mut plan = json!({
            "args": [],
            "cwd": root.path(),
            "model": "fixture",
            "reasoning": "medium",
            "sandbox": "yolo",
            "sessionId": "fixture-chat",
            "output": root.path().join("reply.md"),
            "inputDirectory": root.path(),
            "writableRoots": [],
            "execution": {
                "messageId": message_id,
                "text": "Pending request",
                "attachments": [],
                "recovery": recovery,
            },
        });
        if message_id == "new-message" {
            // Identical history is safe for a new message, but not for a
            // message that was already acknowledged before a planned pause.
            let mut paused = plan.clone();
            paused["backend"] = "native".into();
            paused["execution"]["recovery"] = true.into();
            paused["codexRequireSavedInput"] = true.into();
            let (tx, _rx) = tokio::sync::mpsc::channel(64);
            let error = chat_process::run(&config, &home, paused, tx, CancellationToken::new())
                .await
                .unwrap_err();
            assert!(error.message.contains("does not confirm the paused input"));
            let unchanged: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
            assert_eq!(unchanged["turns"], history["turns"]);
        }
        if listed_status == "inProgress" && recovery {
            // A rejected replacement must not open the native steering gate
            // merely because the previous turn acknowledged the same input.
            let mut refused = plan.clone();
            refused["backend"] = "native".into();
            refused["execution"]["text"] = "fixture:early-plan-rejected".into();
            std::fs::write(home.join("fixture-early-plan-release"), "release").unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::channel(64);
            let error = chat_process::run(&config, &home, refused, tx, CancellationToken::new())
                .await
                .unwrap_err();
            assert_eq!(error.status, 502);
            let rejected: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
            assert_eq!(
                rejected["turns"].as_array().unwrap().last().unwrap()["status"],
                "failed"
            );
            let mut historical = false;
            while let Some(event) = rx.recv().await {
                if event["type"] == "chat.delivered" {
                    assert_ne!(event["messageId"], message_id);
                    historical |= event["messageId"] == "steered";
                }
            }
            assert!(historical);
            std::fs::write(&file, history.to_string()).unwrap();
            plan["backend"] = "native".into();
            plan["planning"] = true.into();
            plan["codexRequireSavedInput"] = true.into();
            plan["execution"]["text"] = "fixture:plan-item Pending request".into();
        }

        chat_process::run(&config, &home, plan, events, CancellationToken::new())
            .await
            .unwrap();

        let mut proposal = None;
        let mut receipts = Vec::new();
        while let Some(event) = receiver.recv().await {
            if event["item"]["type"] == "proposed_plan" && event["type"] == "item.completed" {
                proposal = Some(event["item"]["request_id"].clone());
            }
            if event["type"] == "chat.delivered" {
                receipts.push(event["messageId"].as_str().unwrap().to_owned());
            }
        }
        if listed_status == "inProgress" && recovery {
            assert_eq!(proposal, Some(json!("steered")));
        }
        for id in ["original", "steered", message_id] {
            assert_eq!(receipts.iter().filter(|receipt| *receipt == id).count(), 1);
        }

        let history: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let turns = history["turns"].as_array().unwrap();
        assert_eq!(turns.len(), if expected_new_turn { 3 } else { 2 });
        if !expected_new_turn {
            assert_eq!(
                std::fs::read_to_string(root.path().join("reply.md")).unwrap(),
                "Earlier reply"
            );
            continue;
        }

        // A plan item can precede the input in native history.
        let input = turns.last().unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["type"] == "userMessage")
            .unwrap();
        if message_id == "new-message" {
            assert_eq!(input["clientId"], message_id);
            assert_eq!(input["content"][0]["text"], "Pending request");
            continue;
        }

        assert!(
            input["clientId"].is_null(),
            "do not deliver an accepted user message twice"
        );
        assert!(
            input["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("Continue the interrupted conversation")
        );
    }
}

/// Reconnects a Codex account whose sign-in follows the fixture's `mode`.
async fn sign_in(mode: &str) -> (TempDir, Arc<Service>, String) {
    let root = TempDir::new().unwrap();
    let service = Service::new(config(&root)).await.unwrap();
    service.accounts.initialize(&service).await.unwrap();
    let account = serde_json::to_value(
        service
            .accounts
            .create(&service, Provider::Codex, "Personal")
            .await
            .unwrap(),
    )
    .unwrap();
    let id = account["id"].as_str().unwrap().to_owned();
    let home = service
        .config
        .data_dir
        .join("account-login")
        .join(&id)
        .join(".codex");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("fixture-login.json"),
        json!({ "mode": mode }).to_string(),
    )
    .unwrap();
    let view =
        serde_json::to_value(service.accounts.reconnect(&service, &id).await.unwrap()).unwrap();
    assert_eq!(view["provider"], "codex");
    (root, service, id)
}

/// Waits until the sign-in view satisfies `condition`.
async fn sign_in_until(service: &Service, condition: impl Fn(&Value) -> bool) -> Value {
    eventually(
        Duration::from_secs(10),
        Duration::from_millis(20),
        async || {
            let view = serde_json::to_value(service.accounts.sign_in().await).unwrap();
            condition(&view).then_some(view)
        },
    )
    .await
}

fn is_settled(view: &Value) -> bool {
    view["state"] != "pending"
}

#[tokio::test]
async fn oversized_mcp_frames_report_the_transport_limit_not_an_auth_failure() {
    let limit = 2_000_000;
    let mut command = tokio::process::Command::new("node");
    command.args(["-e", &format!("process.stdin.once('data', () => process.stdout.write(JSON.stringify({{id:1,result:'x'.repeat({limit})}})+'\\n')); setInterval(()=>{{}},1000)")]);
    let session = Session::spawn_with_protocol(command, true).await.unwrap();
    let error = session.rpc.request("large", json!({})).await.unwrap_err();
    assert!(
        error.message.contains(&format!("{limit}-byte limit")),
        "{error:?}"
    );
    session.close().await;
}

#[tokio::test]
async fn codex_accepts_large_responses_and_notifications_and_continues_reading() {
    let mut command = tokio::process::Command::new("node");
    command.args([
        "-e",
        r#"
        require('node:readline').createInterface({input:process.stdin}).on('line', line => {
            const {id, method} = JSON.parse(line);
            const text = method === 'large' ? 'x'.repeat(33_000_000) : 'still connected';
            process.stdout.write(JSON.stringify({id, result:text})+'\n');
            if (method === 'large') {
                process.stdout.write(JSON.stringify({method:'item/completed', params:{text}})+'\n');
            }
        });
    "#,
    ]);
    let mut session = Session::spawn(command).await.unwrap();
    let response = session.rpc.request("large", json!({})).await.unwrap();
    assert_eq!(response.as_str().unwrap(), "x".repeat(33_000_000));
    let notification = tokio::time::timeout(Duration::from_secs(10), session.incoming.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notification.method, "item/completed");
    assert_eq!(notification.params["text"], response);
    assert_eq!(
        session.rpc.request("small", json!({})).await.unwrap(),
        "still connected"
    );
    session.close().await;
}

#[tokio::test]
async fn structured_sign_in_displays_the_code_and_cancelling_removes_the_unfinished_account() {
    let (_root, service, id) = sign_in("hold").await;
    let view = sign_in_until(&service, |v| v["phase"] == "authorizing").await;
    assert_eq!(view["code"], "ABCD-12345");
    assert_eq!(view["url"], "https://auth.openai.com/codex/device");
    assert_eq!(view["state"], "pending");
    assert_eq!(view["accountId"], id.as_str());
    assert!(view["expiresAt"].as_i64().unwrap() > now());
    service.accounts.cancel(&service).await.unwrap();
    assert!(
        serde_json::to_value(service.accounts.sign_in().await)
            .unwrap()
            .is_null()
    );
    assert!(service.store.account_fixture(&id).await.unwrap().is_none());
    assert!(
        service
            .vault
            .get(&format!("codex-account:{id}"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !service
            .config
            .data_dir
            .join("account-login")
            .join(&id)
            .exists()
    );
}

#[tokio::test]
async fn structured_sign_in_handles_completion_before_the_start_reply() {
    let (_root, service, id) = sign_in("immediate").await;
    let view = sign_in_until(&service, is_settled).await;
    assert_eq!(view["state"], "complete", "{view}");
    assert!(view["code"].is_null());
    assert_eq!(
        serde_json::to_value(service.accounts.account(&service, &id).await.unwrap()).unwrap()["state"],
        "ready"
    );
}

#[tokio::test]
async fn structured_sign_in_reports_errors_without_exposing_provider_details() {
    for mode in ["failure", "unsupported", "disconnect"] {
        let (_root, service, id) = sign_in(mode).await;
        let view = sign_in_until(&service, is_settled).await;
        assert_eq!(view["state"], "failed", "{mode}");
        assert!(view["code"].is_null());
        assert!(!view["error"].as_str().unwrap().is_empty());
        assert!(!view.to_string().contains("synthetic secret"));
        if mode == "unsupported" {
            assert!(view["error"].as_str().unwrap().contains("Update Codex"));
        }
        // A failed sign-in keeps the account so it can be retried.
        assert_eq!(
            serde_json::to_value(service.accounts.account(&service, &id).await.unwrap()).unwrap()["state"],
            "pending"
        );
    }
}

#[tokio::test]
async fn completed_sign_in_is_already_cleaned_up_and_available() {
    let root = TempDir::new().unwrap();
    let service = Service::new(config(&root)).await.unwrap();
    let flow = serde_json::to_value(
        service
            .accounts
            .add(&service, Provider::Codex, "Personal")
            .await
            .unwrap(),
    )
    .unwrap();
    let id = flow["accountId"].as_str().unwrap();

    // Observe the publication boundary, rather than allowing a polling delay to
    // hide work that still happens after the UI is told sign-in is complete.
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let view = serde_json::to_value(service.accounts.sign_in().await).unwrap();
            if is_settled(&view) {
                assert_eq!(view["state"], "complete", "{view}");
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    assert!(
        !service
            .config
            .data_dir
            .join("account-login")
            .join(id)
            .exists()
    );
    assert!(!service.accounts.busy(&service, id).await.unwrap());
    assert_eq!(
        common::account_fixture::account_values(service.accounts.list(&service).await.unwrap())[0]
            ["status"],
        "next"
    );

    serde_json::to_value(service.accounts.reconnect(&service, id).await.unwrap()).unwrap();
    service.accounts.cancel(&service).await.unwrap();
}

#[tokio::test]
async fn account_sign_in_verifies_identity_captures_credentials_and_cleans_up() {
    let root = TempDir::new().unwrap();
    let service = Service::new(config(&root)).await.unwrap();
    let view = serde_json::to_value(
        service
            .accounts
            .add(&service, Provider::Codex, "Personal")
            .await
            .unwrap(),
    )
    .unwrap();
    let id = view["accountId"].as_str().unwrap().to_owned();
    assert_eq!(
        sign_in_until(&service, is_settled).await["state"],
        "complete"
    );
    assert_eq!(
        serde_json::to_value(service.accounts.account(&service, &id).await.unwrap()).unwrap()["state"],
        "ready"
    );
    assert!(
        service
            .vault
            .get(&format!("codex-account:{id}"))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        !service
            .config
            .data_dir
            .join("account-login")
            .join(&id)
            .exists()
    );
    assert!(!service.accounts.busy(&service, &id).await.unwrap());
}

#[tokio::test]
async fn models_are_paginated_cached_and_keep_last_known_options_when_codex_is_down() {
    let root = TempDir::new().unwrap();
    let mut configuration = config(&root);
    let executable = root.path().join("codex");
    std::os::unix::fs::symlink(&configuration.codex_bin, &executable).unwrap();
    configuration.codex_bin = executable.to_string_lossy().into_owned();
    let service = Service::new(configuration).await.unwrap();
    let catalog = service.models.list(&service).await.unwrap();
    assert_eq!(catalog["models"].as_array().unwrap().len(), 3);
    assert_eq!(catalog["models"][0]["model"], "fixture-fast");
    assert_eq!(catalog["models"][1]["model"], "fixture-deep");
    assert_eq!(catalog["models"][2]["model"], "fixture-hidden");
    assert_eq!(catalog["stale"], false);
    assert!(
        catalog["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["hidden"] == true)
    );
    assert!(
        catalog["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["supportedReasoningEfforts"][1]["reasoningEffort"] == "ultra")
    );
    std::fs::remove_file(executable).unwrap();
    assert_eq!(service.models.list(&service).await.unwrap(), catalog);
    let mut cache = service.store.kv("codex-models:").await.unwrap().unwrap();
    cache["checkedAt"] = 1.into();
    cache["attemptedAt"] = 1.into();
    service
        .store
        .set("codex-models:", cache, None)
        .await
        .unwrap();
    let stale = service.models.list(&service).await.unwrap();
    // The last known options stay, but an outdated catalog no longer confirms their speeds.
    let mut unconfirmed = stale["models"].clone();
    for model in unconfirmed.as_array_mut().unwrap() {
        for tier in model["serviceTiers"].as_array_mut().unwrap() {
            assert_eq!(tier["limited"], true, "{tier}");
            tier.as_object_mut().unwrap().remove("limited");
        }
    }
    assert_eq!(unconfirmed, catalog["models"]);
    assert_eq!(stale["stale"], true);
    assert!(!stale["error"].as_str().unwrap().is_empty());
}

#[tokio::test]
async fn model_catalog_respects_enabled_accounts_and_routes_to_an_account_with_the_model() {
    let root = TempDir::new().unwrap();
    let service = Service::new(config(&root)).await.unwrap();
    service.accounts.initialize(&service).await.unwrap();
    let mut ids = Vec::new();
    for name in ["fast-only", "all-models"] {
        let tokens = json!({ "access_token": "synthetic", "account_id": name });
        ids.push(refreshed_account(&service, name, tokens).await);
    }
    let catalog = service.models.list(&service).await.unwrap();
    assert_eq!(catalog["models"].as_array().unwrap().len(), 3);
    assert_eq!(
        cached_defaults(&service, &ids[0], "fixture-deep")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        cached_defaults(&service, &ids[1], "fixture-deep")
            .await
            .unwrap(),
        Some(("fixture-deep".into(), "medium".into()))
    );
    assert_eq!(
        cached_defaults(&service, &ids[0], "").await.unwrap(),
        Some(("fixture-fast".into(), "low".into()))
    );
    for id in &ids {
        assert!(
            !service
                .config
                .data_dir
                .join("codex-model-discovery")
                .join(id)
                .exists()
        );
    }
    let lease = acquire(&service, FIRST_RUN, "fixture-deep").await;
    assert_eq!(lease.account_id, ids[1]);
    service.accounts.release(&service, &lease).await.unwrap();
    common::account_fixture::update_account_fixture(
        &service,
        &ids[1],
        &json!({ "enabled": false }),
    )
    .await
    .unwrap();
    let catalog = service.models.list(&service).await.unwrap();
    assert!(
        !catalog["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["model"] == "fixture-deep")
    );
    service.accounts.remove(&service, &ids[0]).await.unwrap();
    assert!(
        service.models.list(&service).await.unwrap()["models"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn speeds_come_from_each_account_and_route_runs_to_an_account_offering_them() {
    let root = TempDir::new().unwrap();
    let service = Service::new(config(&root)).await.unwrap();
    service.accounts.initialize(&service).await.unwrap();
    let mut ids = Vec::new();
    for name in ["fast-only", "all-models"] {
        let tokens = json!({ "access_token": "synthetic", "account_id": name });
        ids.push(refreshed_account(&service, name, tokens).await);
    }

    // Any account's speed is offered; one missing from some accounts is marked limited.
    let catalog = service.models.list(&service).await.unwrap();
    let models = catalog["models"].as_array().unwrap();
    let fast = models
        .iter()
        .find(|m| m["model"] == "fixture-fast")
        .unwrap();
    assert_eq!(fast["serviceTiers"][0]["id"], "priority");
    assert_eq!(fast["serviceTiers"][0]["name"], "Fast");
    assert_eq!(
        fast["serviceTiers"][0]["description"],
        "1.5x speed, increased usage"
    );
    assert!(fast["serviceTiers"][0].get("limited").is_none());
    assert_eq!(fast["serviceTiers"][1]["id"], "ultrafast");
    assert_eq!(fast["serviceTiers"][1]["limited"], true);
    let deep = models
        .iter()
        .find(|m| m["model"] == "fixture-deep")
        .unwrap();
    assert_eq!(deep["serviceTiers"], json!([]));

    // A speed both accounts offer uses either of them.
    let first = service
        .accounts
        .acquire_for(
            &service,
            FIRST_RUN,
            Provider::Codex,
            "fixture-fast",
            "priority",
        )
        .await
        .unwrap()
        .unwrap();
    let second = service
        .accounts
        .acquire_for(
            &service,
            SECOND_RUN,
            Provider::Codex,
            "fixture-fast",
            "priority",
        )
        .await
        .unwrap()
        .unwrap();
    assert_ne!(first.account_id, second.account_id);
    service.accounts.release(&service, &first).await.unwrap();
    service.accounts.release(&service, &second).await.unwrap();

    // A speed one account lacks goes to the account offering it, every time.
    for run in [FIRST_RUN, SECOND_RUN] {
        let lease = service
            .accounts
            .acquire_for(&service, run, Provider::Codex, "fixture-fast", "ultrafast")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lease.account_id, ids[1]);
        service.accounts.release(&service, &lease).await.unwrap();
    }

    // The speed is only preferred: while the account offering it cannot take another run,
    // the run goes to an available account at Standard instead of waiting.
    common::account_fixture::update_account_fixture(
        &service,
        &ids[1],
        &json!({ "maxConcurrentRuns": 1 }),
    )
    .await
    .unwrap();
    let busy = service
        .accounts
        .acquire_for(
            &service,
            FIRST_RUN,
            Provider::Codex,
            "fixture-fast",
            "ultrafast",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(busy.account_id, ids[1]);
    let fallback = service
        .accounts
        .acquire_for(
            &service,
            SECOND_RUN,
            Provider::Codex,
            "fixture-fast",
            "ultrafast",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fallback.account_id, ids[0]);
    service.accounts.release(&service, &busy).await.unwrap();
    service.accounts.release(&service, &fallback).await.unwrap();

    // An account whose catalog confirms the speed comes before one that cannot tell, which
    // Codex could run at Standard without notice.
    for (unknown, confirmed) in [(0, 1), (1, 0)] {
        let key = format!("codex-models:{}", ids[unknown]);
        let catalog = service.store.kv(&key).await.unwrap().unwrap();
        let mut outdated = catalog.clone();
        outdated["checkedAt"] = (now() - 3_600_000).into();
        service.store.set(&key, outdated, None).await.unwrap();
        // Twice, so the least recently used account is the unknown one at least once.
        for _ in 0..2 {
            let lease = service
                .accounts
                .acquire_for(
                    &service,
                    FIRST_RUN,
                    Provider::Codex,
                    "fixture-fast",
                    "priority",
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(lease.account_id, ids[confirmed]);
            service.accounts.release(&service, &lease).await.unwrap();
        }
        service.store.set(&key, catalog, None).await.unwrap();
    }

    // The combined catalog offers Fast, but the account a run lands on cannot confirm it: the
    // picker marks it limited, and the turn itself checks Codex's own list before starting.
    let key = format!("codex-models:{}", ids[0]);
    let catalog = service.store.kv(&key).await.unwrap().unwrap();
    let mut unknown = catalog.clone();
    unknown["checkedAt"] = (now() - 3_600_000).into();
    unknown["attemptedAt"] = now().into();
    service.store.set(&key, unknown, None).await.unwrap();
    let listed = service.models.list(&service).await.unwrap();
    let fast = listed["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model"] == "fixture-fast")
        .unwrap();
    assert_eq!(fast["serviceTiers"][0]["id"], "priority");
    assert_eq!(fast["serviceTiers"][0]["limited"], true, "{fast}");
    let confirming = service
        .accounts
        .acquire_for(
            &service,
            FIRST_RUN,
            Provider::Codex,
            "fixture-fast",
            "ultrafast",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(confirming.account_id, ids[1]);
    let landed = service
        .accounts
        .acquire_for(
            &service,
            SECOND_RUN,
            Provider::Codex,
            "fixture-fast",
            "priority",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(landed.account_id, ids[0]);
    service
        .accounts
        .release(&service, &confirming)
        .await
        .unwrap();
    service.accounts.release(&service, &landed).await.unwrap();
    // An account that needs reconnecting takes no run, so its unknown catalog confirms nothing.
    let record = service
        .store
        .account_fixture(&ids[0])
        .await
        .unwrap()
        .unwrap();
    let mut reconnect = record.clone();
    reconnect["state"] = "error".into();
    service.store.save_account_fixture(reconnect).await.unwrap();
    let listed = service.models.list(&service).await.unwrap();
    let fast = listed["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model"] == "fixture-fast")
        .unwrap();
    assert!(fast["serviceTiers"][0].get("limited").is_none(), "{fast}");
    // Nor does a signed-out account lacking a speed make it limited: Ultrafast, which only
    // the other account lists, is then confirmed by every account a run can land on.
    let mut restored = record.clone();
    restored["state"] = "error".into();
    service
        .store
        .set(&key, catalog.clone(), None)
        .await
        .unwrap();
    service.store.save_account_fixture(restored).await.unwrap();
    let listed = service.models.list(&service).await.unwrap();
    let fast = listed["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model"] == "fixture-fast")
        .unwrap();
    assert_eq!(fast["serviceTiers"][1]["id"], "ultrafast");
    assert!(fast["serviceTiers"][1].get("limited").is_none(), "{fast}");
    service.store.save_account_fixture(record).await.unwrap();
    service.store.set(&key, catalog, None).await.unwrap();
    let listed = service.models.list(&service).await.unwrap();
    let fast = listed["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model"] == "fixture-fast")
        .unwrap();
    assert!(fast["serviceTiers"][0].get("limited").is_none(), "{fast}");

    // Without an enabled account offering it, the run is not held back: it goes to an
    // available account, and the turn's own check says how it runs there.
    common::account_fixture::update_account_fixture(
        &service,
        &ids[1],
        &json!({ "enabled": false }),
    )
    .await
    .unwrap();
    let lease = service
        .accounts
        .acquire_for(
            &service,
            FIRST_RUN,
            Provider::Codex,
            "fixture-fast",
            "ultrafast",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lease.account_id, ids[0]);
    service.accounts.release(&service, &lease).await.unwrap();
}

#[tokio::test]
async fn queued_speed_is_kept_and_planned_as_asked() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let service = Service::new(config(&root)).await.unwrap();
    let chat = service.chat_create(json!({})).await.unwrap();
    let chat_id = chat["id"].as_str().unwrap();
    let message_id = id();
    let mut message = json!({
        "id": message_id,
        "text": "Review this",
        "model": "fixture-deep",
        "speed": "priority",
    });
    let first = service.chat_send(chat_id, message.clone()).await.unwrap();
    assert_eq!(first["speed"], "priority");
    assert_eq!(
        service.chat_send(chat_id, message.clone()).await.unwrap(),
        first
    );
    message["speed"] = "standard".into();
    assert_eq!(
        service
            .chat_send(chat_id, message.clone())
            .await
            .unwrap_err()
            .status,
        409
    );
    let claude =
        json!({ "id": id(), "text": "Review this", "provider": "claude", "speed": "priority" });
    assert_eq!(
        service.chat_send(chat_id, claude).await.unwrap_err().status,
        400
    );

    service.chat_tick(&HashSet::new()).await.unwrap();
    let detail = service.chat_detail(chat_id).await.unwrap();
    let run = detail["execution"].clone();
    assert_eq!(run["snapshot"]["agent"]["speed"], "priority");
    assert_eq!(run["snapshot"]["agent"]["model"], "fixture-deep");
    let steer = json!({ "id": id(), "text": "Faster", "mode": "steer", "speed": "standard" });
    assert_eq!(
        service.chat_send(chat_id, steer).await.unwrap_err().status,
        409
    );

    // Planning asks for the chosen tier; the turn checks it with the Codex process that runs
    // it. Without a chosen speed the turn asks for Standard: Codex's app server neither applies
    // the model's catalog default nor resets a thread that ran at another speed.
    let run_id = run["chatId"].as_str().unwrap().to_owned();
    let configure = async |model: &str, speed: &str| {
        let mut plan = json!({
            "runId": run_id,
            "model": model,
            "reasoning": "medium",
            "speed": speed,
        });
        Provider::Codex
            .adapter()
            .configure_plan(&service, &mut plan, None)
            .await
            .unwrap();
        plan
    };
    for (model, speed, tier) in [
        ("fixture-deep", "priority", "priority"),
        ("fixture-fast", "priority", "priority"),
        ("fixture-deep", "standard", "default"),
        ("fixture-deep", "", "default"),
        ("fixture-fast", "", "default"),
    ] {
        assert_eq!(configure(model, speed).await["serviceTier"], tier);
    }
    // The account's recent catalog goes with a faster plan, so a fallback list in the Codex
    // process cannot confirm a tier on its own, whichever model the turn runs.
    assert!(
        configure("fixture-fast", "priority")
            .await
            .get("accountTiers")
            .is_none()
    );
    service.models.list(&service).await.unwrap();
    let planned = configure("", "priority").await;
    assert_eq!(planned["accountTiers"]["fixture-fast"], json!(["priority"]));
    assert_eq!(planned["accountTiers"]["fixture-deep"], json!([]));
    assert!(
        configure("fixture-fast", "standard")
            .await
            .get("accountTiers")
            .is_none()
    );

    // An edit from an editor predating speeds keeps the queued speed, unless it moves the
    // message to another coding agent.
    let queued_id = id();
    let queued =
        json!({ "id": queued_id, "text": "Next", "provider": "codex", "speed": "priority" });
    service.chat_send(chat_id, queued).await.unwrap();
    let edited = service
        .chat_edit(
            chat_id,
            &queued_id,
            Some(json!({ "text": "Next, reworded", "provider": "codex" })),
        )
        .await
        .unwrap();
    assert_eq!(edited["speed"], "priority");
    let moved = service
        .chat_edit(
            chat_id,
            &queued_id,
            Some(json!({ "text": "Next", "provider": "claude" })),
        )
        .await
        .unwrap();
    assert!(
        moved.get("speed").is_none_or(|speed| speed == ""),
        "{moved}"
    );

    // Turning a queued message into a steer keeps its stored speed, which the running turn's
    // speed must match.
    let slower_id = id();
    let slower =
        json!({ "id": slower_id, "text": "Slower", "provider": "codex", "speed": "standard" });
    service.chat_send(chat_id, slower).await.unwrap();
    let steered = service
        .chat_edit(
            chat_id,
            &slower_id,
            Some(json!({ "text": "Slower", "provider": "codex", "mode": "steer" })),
        )
        .await;
    assert_eq!(steered.unwrap_err().status, 409);
}

#[tokio::test]
async fn native_rpc_runs_a_turn_and_resumes_its_persisted_thread() {
    let root = TempDir::new().unwrap();
    let config = config(&root);
    let home = root.path().join("codex");
    std::fs::create_dir_all(&home).unwrap();
    let mut session = Session::codex(&config, &home, &[], Some(root.path()))
        .await
        .unwrap();
    let started = session
        .request("thread/start", json!({ "cwd": root.path() }))
        .await
        .unwrap();
    assert_eq!(started["thread"]["id"], "fixture-chat");
    let turn = json!({
        "threadId": "fixture-chat",
        "input": [{ "type": "text", "text": "Check the workspace" }],
        "clientUserMessageId": "message-1",
    });
    session.request("turn/start", turn).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let incoming = session.incoming.recv().await.unwrap();
            if incoming.method == "turn/completed" {
                break;
            }
        }
    })
    .await
    .unwrap();
    session.close().await;
    let mut resumed = Session::codex(&config, &home, &[], Some(root.path()))
        .await
        .unwrap();
    resumed
        .request("thread/resume", json!({ "threadId": "fixture-chat" }))
        .await
        .unwrap();
    let turns = resumed
        .request(
            "thread/turns/list",
            json!({ "threadId": "fixture-chat", "limit": 100 }),
        )
        .await
        .unwrap();
    assert_eq!(turns["data"][0]["status"], "completed");
    assert_eq!(turns["data"][0]["items"][0]["clientId"], "message-1");
    resumed.close().await;
}

#[tokio::test]
async fn queued_reasoning_is_idempotent_editable_and_part_of_the_run_snapshot() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let service = Service::new(config(&root)).await.unwrap();
    let chat = service.chat_create(json!({})).await.unwrap();
    let chat_id = chat["id"].as_str().unwrap();
    let message_id = id();
    let mut message = json!({
        "id": message_id,
        "text": "Review this",
        "model": "fixture-deep",
        "reasoning": "ultra",
    });
    let first = service.chat_send(chat_id, message.clone()).await.unwrap();
    assert_eq!(
        service.chat_send(chat_id, message.clone()).await.unwrap(),
        first
    );
    message["reasoning"] = "medium".into();
    assert_eq!(
        service
            .chat_send(chat_id, message.clone())
            .await
            .unwrap_err()
            .status,
        409
    );
    service
        .chat_edit(chat_id, &message_id, Some(message))
        .await
        .unwrap();
    service.chat_tick(&HashSet::new()).await.unwrap();
    let detail = service.chat_detail(chat_id).await.unwrap();
    assert!(
        detail["execution"].is_object(),
        "{:?}",
        service
            .store
            .kv(&format!("chat-error:{chat_id}"))
            .await
            .unwrap()
    );
    assert_eq!(
        detail["execution"]["snapshot"]["agent"]["reasoning"],
        "medium"
    );
    assert_eq!(
        detail["execution"]["snapshot"]["agent"]["model"],
        "fixture-deep"
    );
    let steer = json!({ "id": id(), "text": "More detail", "mode": "steer", "reasoning": "ultra" });
    assert_eq!(
        service.chat_send(chat_id, steer).await.unwrap_err().status,
        409
    );
}

#[tokio::test]
async fn device_login_verifies_identity_then_leases_private_credentials() {
    let root = TempDir::new().unwrap();
    let service = Service::new(config(&root)).await.unwrap();
    let flow = serde_json::to_value(
        service
            .accounts
            .add(&service, Provider::Codex, "Test account")
            .await
            .unwrap(),
    )
    .unwrap();
    let id = flow["accountId"].as_str().unwrap();
    let view = sign_in_until(&service, is_settled).await;
    assert_eq!(view["state"], "complete", "{view}");
    let accounts =
        common::account_fixture::account_values(service.accounts.list(&service).await.unwrap());
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["remainingPercent"], 60.0);
    assert_eq!(accounts[0]["provider"], "codex");
    assert_eq!(accounts[0]["status"], "next");
    assert!(accounts[0].get("identity").is_none());
    let lease = acquire(&service, FIRST_RUN, "").await;
    assert_eq!(lease.account_id, id);
    assert!(!lease.home.join("auth.json").exists());
    assert!(lease.home.join("cairn-managed-auth").exists());
    assert!(service.accounts.remove(&service, id).await.is_err());
    let second = acquire(&service, SECOND_RUN, "").await;
    assert_eq!(second.account_id, lease.account_id);
    service.accounts.release(&service, &lease).await.unwrap();
    assert_eq!(
        service.accounts.active(&service, id).await.unwrap().len(),
        1
    );
    assert!(service.accounts.remove(&service, id).await.is_err());
    service.accounts.release(&service, &second).await.unwrap();
    assert!(!lease.home.join("auth.json").exists());
    service.accounts.remove(&service, id).await.unwrap();
    assert!(
        common::account_fixture::account_values(service.accounts.list(&service).await.unwrap())
            .is_empty()
    );
}

#[test]
fn codex_usage_requires_observed_capacity_and_respects_model_limits() {
    let before = json!({
        "ordinaryUsageAllowed": true,
        "rateLimits": {
            "primary": { "usedPercent": 100, "resetsAt": 1 },
            "secondary": { "usedPercent": 40 },
        },
        "rateLimitsByLimitId": {
            "model": {
                "limitId": "special",
                "normalModelSlug": "model-x",
                "primary": { "usedPercent": 95 },
            },
        },
        "rateLimitResetCredits": { "availableCount": 2 },
    });
    let usage = |limits: &Value| Usage::from_value(&normalize(limits));
    assert_eq!(usage(&before).remaining(""), Some(0.));
    assert_eq!(normalize(&before)["resets"]["available"], 2);
    let mut after = before.clone();
    after["rateLimits"]["primary"]["resetsAt"] = 9_999_999_999_i64.into();
    assert!(!Usage::recovered(&usage(&before), &usage(&after), ""));
    after["rateLimits"]["primary"]["usedPercent"] = 0.into();
    assert!(Usage::recovered(&usage(&before), &usage(&after), ""));
    assert_eq!(usage(&after).remaining(""), Some(60.));
    assert_eq!(usage(&after).remaining("model-x"), Some(5.));
    assert_eq!(usage(&after).remaining("special"), Some(5.));
    after["rateLimitsByLimitId"]["model"]["spendControlReached"] = true.into();
    assert!(usage(&after).blocked("model-x"));
    assert!(!usage(&after).blocked(""));
    after["ordinaryUsageAllowed"] = false.into();
    assert!(usage(&after).blocked(""));
}

/// Two runs share one account: refreshes are serialized and neither run can
/// forge the other's lease.
async fn assert_refreshes_are_shared(
    service: &Service,
    account: &str,
    first: &Lease,
    second: &Lease,
) {
    let mut a = Client::new(&first.home).unwrap();
    let mut b = Client::new(&second.home).unwrap();
    for client in [&mut a, &mut b] {
        assert!(
            client.tokens(false).await.unwrap()["accessToken"] == "synthetic",
            "Expected fixture credentials"
        );
    }
    // Simulate a slow quota monitor owning the rotation lock. Valid token reads
    // still finish, while refresh requests remain serialized behind that owner.
    let monitoring = service.accounts.lock(account).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(500), a.tokens(false))
            .await
            .unwrap()
            .unwrap()["accessToken"]
            == "synthetic",
        "Expected fixture credentials"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(30), b.tokens(true))
            .await
            .is_err()
    );
    let mut forged = first.clone();
    forged.home = second.home.clone();
    assert!(
        service
            .accounts
            .access(service, &forged, &json!({ "refresh": false }))
            .await
            .is_err()
    );
    drop(monitoring);
    let (a_refreshed, b_refreshed) = tokio::join!(a.tokens(true), b.tokens(true));
    assert!(
        a_refreshed.as_ref().unwrap()["accessToken"] == "synthetic-refreshed",
        "Expected refreshed fixture credentials"
    );
    assert!(
        a_refreshed.unwrap() == b_refreshed.unwrap(),
        "Fixture refreshes must match"
    );
    // A run can neither roll credentials back nor inject another identity.
    std::fs::write(
        first.home.join("auth.json"),
        json!({ "tokens": { "access_token": "stale", "account_id": "intruder" } }).to_string(),
    )
    .unwrap();
    service.accounts.release(service, first).await.unwrap();
    assert!(a.tokens(false).await.is_err());
    assert!(
        b.tokens(false).await.unwrap()["accessToken"] == "synthetic-refreshed",
        "Expected refreshed fixture credentials"
    );
}

#[tokio::test]
async fn parallel_runs_share_one_refresh_and_cannot_overwrite_or_reuse_released_credentials() {
    let root = TempDir::new().unwrap();
    let service = Service::new(config(&root)).await.unwrap();
    service.accounts.initialize(&service).await.unwrap();
    let tokens = json!({
        "access_token": "synthetic",
        "refresh_token": "refresh",
        "account_id": "shared",
    });
    let id = refreshed_account(&service, "Shared", tokens).await;
    let first = acquire(&service, FIRST_RUN, "").await;
    let second = acquire(&service, SECOND_RUN, "").await;
    assert_eq!(first.account_id, second.account_id);
    let _first_broker = broker::serve(&service, &first).await.unwrap();
    let _second_broker = broker::serve(&service, &second).await.unwrap();
    assert_refreshes_are_shared(&service, &id, &first, &second).await;
    assert_eq!(
        service.accounts.active(&service, &id).await.unwrap().len(),
        1
    );
    assert!(service.accounts.reconnect(&service, &id).await.is_err());
    assert!(!second.home.join("auth.json").exists());
    let (events, mut receiver) = tokio::sync::mpsc::channel(32);
    let plan = json!({
        "args": [],
        "cwd": root.path(),
        "sandbox": "yolo",
        "output": root.path().join("reply.md"),
        "inputDirectory": root.path(),
        "writableRoots": [],
        "execution": {
            "messageId": "refresh-test",
            "text": "fixture:auth-refresh",
            "attachments": [],
        },
    });
    chat_process::run(
        &service.config,
        &second.home,
        plan,
        events,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    while let Some(event) = receiver.recv().await {
        assert!(!event.to_string().contains("synthetic-refreshed"));
    }
    assert!(root.path().join("reply.md").exists());
    service.accounts.release(&service, &second).await.unwrap();
    assert_eq!(
        service
            .vault
            .get(&format!("codex-account:{id}"))
            .await
            .unwrap()
            .unwrap()["tokens"]["refresh_token"],
        "refresh-rotated-rotated"
    );
}

#[tokio::test]
async fn resident_logs_in_and_releases_managed_account_for_each_native_turn() {
    let root = TempDir::new().unwrap();
    let service = Service::new(config(&root)).await.unwrap();
    service.accounts.initialize(&service).await.unwrap();
    refreshed_account(
        &service,
        "Resident",
        json!({
            "access_token": "synthetic", "refresh_token": "refresh", "account_id": "resident",
        }),
    )
    .await;
    let lease = acquire(&service, FIRST_RUN, "").await;
    let _broker = broker::serve(&service, &lease).await.unwrap();
    let record = lease.home.join("fixture-lifecycle.jsonl");
    std::fs::write(&record, "").unwrap();
    let launch_record = lease.home.join("fixture-launch-args.json");
    std::fs::write(&launch_record, "[]").unwrap();
    let socket = root.path().join("resident/codex.sock");
    let endpoint = socket.clone();
    let stop = CancellationToken::new();
    let stopping = stop.clone();
    let config = service.config.clone();
    let home = lease.home.clone();
    std::fs::create_dir_all(&config.home).unwrap();
    let native = tokio::spawn(async move {
        chat_process::resident::serve(&config, &home, &endpoint, stopping).await
    });
    eventually(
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
    assert!(
        !std::fs::read_to_string(&record)
            .unwrap()
            .contains("account/login/start"),
        "Anonymous initialization never acquires an account"
    );
    for index in 0..4 {
        let plan = json!({
            "args": [], "codexConfig": { "mcp_servers": {} },
            "nativeSettings": if index >= 2 { json!({ "model_context_window": 1000000 }) } else { json!({}) },
            "cwd": root.path(), "sandbox": "yolo", "reasoning": "low",
            "output": root.path().join("reply.md"), "inputDirectory": root.path(),
            "writableRoots": [],
            "execution": { "messageId": format!("message-{index}"), "text": "fixture:auth-refresh", "attachments": [] },
        });
        let (events, mut received) = tokio::sync::mpsc::channel::<Value>(64);
        let output = tokio::spawn(async move {
            while let Some(event) = received.recv().await {
                assert!(!event.to_string().contains("synthetic"));
            }
        });
        chat_process::resident::run(&socket, plan, events, CancellationToken::new())
            .await
            .unwrap();
        output.await.unwrap();
        assert!(!lease.home.join("auth.json").exists());
        let args: Vec<String> =
            serde_json::from_slice(&std::fs::read(&launch_record).unwrap()).unwrap();
        assert_eq!(
            args.iter().any(|arg| arg == "model_context_window=1000000"),
            index >= 2
        );
    }
    stop.cancel();
    native.await.unwrap().unwrap();
    service.accounts.release(&service, &lease).await.unwrap();
    let log: Vec<Value> = std::fs::read_to_string(&record)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for (method, expected) in [
        ("initialize", 2),
        ("account/login/start", 4),
        ("account/logout", 4),
        ("thread/unsubscribe", 4),
    ] {
        assert_eq!(
            log.iter().filter(|entry| entry["method"] == method).count(),
            expected,
            "{method}"
        );
    }
}

#[tokio::test]
async fn parallel_capacity_prefers_usage_and_lowering_limits_does_not_stop_runs() {
    let root = TempDir::new().unwrap();
    let service = Service::new(config(&root)).await.unwrap();
    service.accounts.initialize(&service).await.unwrap();
    let mut ids = Vec::new();
    for name in ["more", "less"] {
        let tokens = json!({ "access_token": "synthetic", "account_id": name });
        let id = refreshed_account(&service, name, tokens).await;
        if name == "less" {
            let mut account =
                serde_json::to_value(service.accounts.account(&service, &id).await.unwrap())
                    .unwrap();
            account["usage"]["windows"][0]["usedPercent"] = 90.into();
            service.store.save_account_fixture(account).await.unwrap();
        }
        ids.push(id);
    }
    let first = acquire(&service, FIRST_RUN, "").await;
    let second = acquire(&service, SECOND_RUN, "").await;
    assert_eq!(first.account_id, ids[0]);
    assert_eq!(second.account_id, ids[0]);
    let limit = |runs: Value| json!({ "maxConcurrentRuns": runs });
    let view = common::account_fixture::update_account_fixture(&service, &ids[0], &limit(json!(1)))
        .await
        .unwrap();
    assert_eq!(view["activeChatIds"].as_array().unwrap().len(), 2);
    let third = acquire(&service, "33333333-3333-4333-8333-333333333333", "").await;
    assert_eq!(third.account_id, ids[1]);
    for invalid in [json!(0), json!(-1), json!(1.5), json!("2"), Value::Null] {
        assert!(
            common::account_fixture::update_account_fixture(&service, &ids[0], &limit(invalid))
                .await
                .is_err()
        );
    }
    for lease in [first, second, third] {
        service.accounts.release(&service, &lease).await.unwrap();
    }
    common::account_fixture::update_account_fixture(&service, &ids[0], &limit(json!(12)))
        .await
        .unwrap();
    let mut leases = Vec::new();
    for _ in 0..12 {
        let lease = acquire(&service, &id(), "").await;
        assert_eq!(lease.account_id, ids[0]);
        leases.push(lease);
    }
    let overflow = acquire(&service, &id(), "").await;
    assert_eq!(overflow.account_id, ids[1]);
    leases.push(overflow);
    for lease in leases {
        service.accounts.release(&service, &lease).await.unwrap();
    }
}

#[tokio::test]
async fn dispatched_native_input_is_reconciled_before_turn_start() {
    for case in [
        "present",
        "recovered-plan",
        "thread/items/list",
        "thread/turns/list",
        "item-revision",
        "empty-turn",
        "conflicting",
        "completed",
        "interrupted-without-sandbox",
        "absent",
        "duplicate",
        "unrelated",
        "unreadable",
        "changed",
        "wrong-thread",
        "acknowledged",
    ] {
        let root = TempDir::new().unwrap();
        let config = config(&root);
        let home = codex_home(&config);
        let file = home.join("fixture-conversation.json");
        let mut history = json!({
            "id": "fixture-chat",
            "historyMode": "paginated",
            "turns": [{
                "id": "earlier", "status": "completed",
                "items": [{ "type": "userMessage", "clientId": "previous" }],
            }],
        });
        let turn = json!({
            "id": "current",
            "status": if case == "completed" { "completed" } else { "interrupted" },
            "items": [
                { "type": "userMessage", "clientId": "input" },
                { "type": "agentMessage", "id": "answer", "text": "Already finished" },
            ],
        });
        match case {
            "thread/items/list" | "thread/turns/list" => {
                history["fixtureMissingCursor"] = case.into();
            }
            "item-revision" => history["fixtureConflictingRevision"] = true.into(),
            "empty-turn" => history["turns"].as_array_mut().unwrap().push(json!({
                "id": "current", "status": "interrupted", "items": [],
            })),
            "conflicting" => {
                history["turns"][0]["items"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({
                        "type": "agentMessage", "clientId": "input",
                    }));
            }
            "recovered-plan" => {
                let mut interrupted = turn;
                interrupted["items"].as_array_mut().unwrap().push(json!({
                    "type": "userMessage", "clientId": "clarification",
                }));
                history["turns"] = json!([interrupted, {
                    "id": "resumed", "status": "completed",
                    "items": [
                        { "type": "plan", "id": "proposal", "text": "Steps" },
                        { "type": "userMessage", "clientId": "cairn-runtime-resume:input:attempt" },
                        { "type": "userMessage", "clientId": "later" },
                    ],
                }]);
            }
            "unrelated" => {
                let later = history["turns"][0].clone();
                history["turns"] = json!([turn, later]);
            }
            "duplicate" => {
                history["turns"][0]["items"][0]["clientId"] = "input".into();
                history["turns"].as_array_mut().unwrap().push(turn);
            }
            "present" | "completed" | "interrupted-without-sandbox" => {
                history["turns"].as_array_mut().unwrap().push(turn);
            }
            "unreadable" => history["turns"][0]["items"][0] = json!({}),
            "changed" => history["fixtureHeaderRevision"] = "changed".into(),
            "wrong-thread" => history["id"] = "unrelated".into(),
            _ => {}
        }
        std::fs::write(&file, history.to_string()).unwrap();
        let mut plan = json!({
            "backend": "native", "args": [], "cwd": root.path(),
            "model": "fixture", "sandbox": "yolo", "sessionId": "fixture-chat",
            "output": root.path().join("reply.md"), "inputDirectory": root.path(),
            "writableRoots": [], "reconcileNativeInput": true,
            "requireNativeInput": case == "acknowledged",
            "nativeHistoryPrompt": "Effective node mode: Native protected. Continue the interrupted conversation.",
            "planning": case == "recovered-plan",
            "execution": {
                "messageId": "input", "text": "Pending request",
                "attachments": [], "recovery": true,
            },
        });
        // The app-server fixture rejects the Codex sandbox command. Reading
        // a completed reply still works. Continuing a turn requires the sandbox.
        if matches!(case, "completed" | "interrupted-without-sandbox") {
            plan["sandbox"] = "workspace-write".into();
        }
        let (events, mut replay) = tokio::sync::mpsc::channel(64);
        let result = chat_process::run(
            &config,
            &home,
            plan.clone(),
            events,
            CancellationToken::new(),
        )
        .await;
        let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let turns = saved["turns"].as_array().unwrap();
        if case == "interrupted-without-sandbox" {
            assert!(result.unwrap_err().message.contains("bubblewrap"));
            assert_eq!(saved["turns"], history["turns"]);
            continue;
        }
        if case == "recovered-plan" {
            result.unwrap();
            assert_eq!(saved["turns"], history["turns"]);
            let mut request = Value::Null;
            while let Some(event) = replay.recv().await {
                if event["item"]["type"] == "proposed_plan" && event["type"] == "item.completed" {
                    request = event["item"]["request_id"].clone();
                }
            }
            assert_eq!(request, "clarification");
            continue;
        }
        if !matches!(case, "present" | "absent" | "completed") {
            assert!(result.is_err(), "{case}");
            assert_eq!(saved["turns"], history["turns"], "{case}");
            continue;
        }
        result.unwrap();
        if case == "completed" {
            assert_eq!(saved["turns"], history["turns"]);
            assert_eq!(
                std::fs::read_to_string(root.path().join("reply.md")).unwrap(),
                "Already finished"
            );
            continue;
        }
        assert_eq!(turns.len(), history["turns"].as_array().unwrap().len() + 1);
        let input = &turns.last().unwrap()["items"][0];
        if case == "present" {
            assert!(
                input["clientId"]
                    .as_str()
                    .unwrap()
                    .starts_with("cairn-runtime-resume:")
            );
            assert_eq!(input["content"][0]["text"], plan["nativeHistoryPrompt"]);
            assert!(
                !input["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("Pending request")
            );

            // The operational request is identifiable on the next recovery.
            plan["execution"]["messageId"] = "later".into();
            let (events, mut receiver) = tokio::sync::mpsc::channel(64);
            chat_process::run(&config, &home, plan, events, CancellationToken::new())
                .await
                .unwrap();
            let mut delivered = 0;
            while let Some(event) = receiver.recv().await {
                if event["type"] == "chat.delivered" {
                    assert_ne!(event["messageId"], input["clientId"]);
                    delivered += usize::from(event["messageId"] == "later");
                }
            }
            assert_eq!(delivered, 1);
        } else {
            assert_eq!(input["clientId"], "input");
            assert_eq!(input["content"][0]["text"], "Pending request");
        }
    }
}
