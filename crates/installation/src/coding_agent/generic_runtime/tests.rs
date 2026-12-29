use super::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn plan() -> Value {
    json!({
        "provider": "acp",
        "backend": "firecracker",
        "sandbox": "yolo",
        "cwd": "/workspace",
        "model": "instance/default",
        "execution": { "messageId": "first", "text": "first request" },
        "acpMcp": [{
            "name": "cairn_workspace",
            "type": "http",
            "url": "http://localhost/mcp",
            "headers": [{ "name": "Authorization", "value": "Bearer synthetic" }],
        }],
    })
}

#[test]
fn a_streamed_key_split_between_deltas_stays_private() {
    let secrets = [
        "private-instance-key".to_owned(),
        "synthetic".to_owned(),
        "éclé".to_owned(),
    ];
    for secret in &secrets {
        for (split, _) in secret.char_indices() {
            let partial = format!("reply {}", &secret[..split]);
            assert_eq!(redact(&partial, &secrets, true), "reply ");
        }
        let complete = format!("reply {secret}");
        assert_eq!(redact(&complete, &secrets, false), "reply [redacted]");
    }
    assert_eq!(redact("reply privately", &secrets, true), "reply privately");
}

#[tokio::test]
async fn gemini_trust_is_scoped_and_excludes_workspace_overrides() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let cwd = root.path().canonicalize().unwrap().join("work");
    std::fs::create_dir(&cwd).unwrap();
    prepare_gemini(&home, &cwd).await.unwrap();
    let folders: Value =
        serde_json::from_slice(&std::fs::read(home.join(".gemini/trustedFolders.json")).unwrap())
            .unwrap();
    assert_eq!(folders, json!({ (cwd.to_string_lossy()): "TRUST_FOLDER" }));
    std::fs::create_dir(cwd.join(".gemini")).unwrap();
    assert!(prepare_gemini(&home, &cwd).await.is_err());
    std::fs::remove_dir(cwd.join(".gemini")).unwrap();
    std::fs::write(root.path().join(".env"), "").unwrap();
    assert!(prepare_gemini(&home, &cwd).await.is_err());
}

#[tokio::test]
async fn vibe_refreshes_tool_descriptors_without_discarding_history() {
    let home = tempfile::tempdir().unwrap();
    let logs = home.path().join(".vibe/logs");
    let cache = logs.join("mcp-descriptors");
    refresh_vibe_tools(home.path()).await.unwrap();
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("old"), "old tool").unwrap();
    std::fs::write(logs.join("history"), "previous").unwrap();
    refresh_vibe_tools(home.path()).await.unwrap();
    assert!(!cache.exists());
    assert!(logs.join("history").is_file());
}

#[test]
fn permissions_are_for_a_single_active_session_action() {
    let mut request = json!({
        "sessionId": "current",
        "toolCall": { "toolCallId": "edit" },
        "options": [
            { "kind": "allow_always", "optionId": "persist" },
            { "kind": "allow_once", "optionId": "once" },
        ],
    });
    let accepted = permission("current", &request);
    assert_eq!(accepted["outcome"]["optionId"], "once");
    assert_eq!(permission("child", &request), cancelled_permission());
    request["options"].as_array_mut().unwrap().pop();
    assert_eq!(permission("current", &request), cancelled_permission());
    let tool = tool_activity(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "edit",
        "kind": "edit",
        "status": "completed",
        "title": "private",
        "rawInput": "private",
        "rawOutput": "private",
    }));
    assert_eq!(tool["rawInput"]["ToolName"], "Edit");
    assert!(!tool.to_string().contains("private"));
}

#[test]
fn unsupported_plans_are_refused_before_any_broker_or_program_request() {
    assert!(validate_turn(&plan()).is_ok());
    for (field, value) in [
        ("backend", json!("native")),
        ("backend", Value::Null),
        ("sandbox", json!("read-only")),
        ("planning", json!(true)),
        ("execution", json!({ "operation": "compact" })),
        ("reasoning", json!("high")),
        ("speed", json!("fast")),
        ("antigravityRetryAuthorized", json!(true)),
        ("acpMcp", Value::Null),
    ] {
        let mut plan = plan();
        plan[field] = value;
        assert!(validate_turn(&plan).is_err(), "{field}");
    }
    for id in ["", "../other", ".", "..", "newline\n", "a/b"] {
        assert!(session_id(id).is_err());
    }
}

fn capabilities() -> Value {
    json!({
        "protocolVersion": 1,
        "agentCapabilities": {
            "loadSession": true,
            "mcpCapabilities": { "http": true },
        },
        "authMethods": [{ "id": "gemini-api-key" }],
    })
}

async fn negotiate(
    profile: &str,
    model: &str,
    saved: &str,
    frames: Vec<(&str, Value)>,
) -> Result<String> {
    let (client, agent) = tokio::io::duplex(16 * 1024);
    let (input, output) = tokio::io::split(client);
    let (requests, mut responses) = tokio::io::split(agent);
    let mut client = Client::new(output, input, |_, _| async { Ok(cancelled_permission()) });
    let plan = plan();
    let fixture = async {
        let mut lines = BufReader::new(requests).lines();
        for (expected, result) in frames {
            let frame: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(frame["method"], expected);
            let params = &frame["params"];
            match expected {
                "initialize" => {
                    assert!(params["clientInfo"]["version"].is_string());
                    assert_eq!(params["clientCapabilities"], json!({}));
                }
                "authenticate" => assert_eq!(params, &json!({ "methodId": "gemini-api-key" })),
                "session/new" | "session/load" | "session/resume" => {
                    assert_eq!(params["cwd"], plan["cwd"]);
                    assert_eq!(params["mcpServers"], plan["acpMcp"]);
                    if expected != "session/new" {
                        assert_eq!(params["sessionId"], saved);
                    }
                }
                "session/set_model" => assert_eq!(params["modelId"], model),
                "session/set_config_option" => {
                    assert_eq!(params["configId"], "chosen-model");
                    assert_eq!(params["value"], model);
                }
                _ => panic!("unexpected ACP request"),
            }
            let mut result = result;
            if let Some(update) = result.get_mut("fixtureUpdate") {
                let event = json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": { "sessionId": saved, "update": update.take() },
                });
                responses
                    .write_all(format!("{event}\n").as_bytes())
                    .await
                    .unwrap();
                result = json!({});
            }
            let response = json!({ "jsonrpc": "2.0", "id": frame["id"], "result": result });
            responses
                .write_all(format!("{response}\n").as_bytes())
                .await
                .unwrap();
        }
        // A failed load, model choice or authentication must never fall back
        // to opening another session or delivering a prompt.
        assert!(lines.next_line().await.unwrap().is_none());
    };
    let negotiation = async {
        let models = if profile == "kiro" {
            vec!["default".to_owned()]
        } else {
            vec!["large".to_owned(), "small".to_owned(), "default".to_owned()]
        };
        let result = configure(&mut client, &plan, profile, model, &models, saved).await;
        drop(client);
        result
    };
    let ((), result) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(fixture, negotiation)
    })
    .await
    .unwrap();
    result
}

#[tokio::test]
async fn gemini_authenticates_the_leased_key_and_selects_an_offered_legacy_model() {
    let id = negotiate("gemini", "flash", "", vec![
        ("initialize", capabilities()),
        ("authenticate", json!({})),
        ("session/new", json!({
            "sessionId": "session-1",
            "models": { "currentModelId": "auto", "availableModels": [{ "modelId": "flash" }] },
        })),
        ("session/set_model", json!({})),
    ]).await.unwrap();
    assert_eq!(id, "session-1");

    let mut no_key = capabilities();
    no_key["authMethods"] = json!([{ "id": "oauth-personal" }]);
    assert!(
        negotiate("gemini", "default", "", vec![("initialize", no_key)])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn vibe_resumes_without_browser_sign_in_and_requires_effective_model_confirmation() {
    let mut agent = capabilities();
    agent["agentCapabilities"]["sessionCapabilities"] = json!({ "resume": {} });
    let option = |current: &str| {
        json!({
            "configOptions": [{
                "type": "select", "id": "chosen-model", "category": "model",
                "currentValue": current, "options": [{ "value": "large" }, { "value": "small" }],
            }],
        })
    };
    for effective in ["large", "small"] {
        let result = negotiate(
            "vibe",
            "large",
            "saved",
            vec![
                ("initialize", agent.clone()),
                ("session/resume", option("small")),
                ("session/set_config_option", option(effective)),
            ],
        )
        .await;
        assert_eq!(result.is_ok(), effective == "large");
        if let Err(error) = result {
            assert!(error.message.contains("small"));
        }
    }
}

#[tokio::test]
async fn kiro_loads_the_exact_session_and_fails_closed_on_missing_capabilities() {
    for returned in ["saved", "substitute"] {
        let result = negotiate(
            "kiro",
            "default",
            "saved",
            vec![
                ("initialize", capabilities()),
                ("session/load", json!({ "sessionId": returned })),
            ],
        )
        .await;
        assert_eq!(result.is_ok(), returned == "saved");
    }
    for absent in ["mcpCapabilities", "loadSession"] {
        let mut agent = capabilities();
        agent["agentCapabilities"][absent] = Value::Null;
        assert!(
            negotiate("kiro", "default", "", vec![("initialize", agent)])
                .await
                .is_err()
        );
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod process {
    use super::*;
    use crate::{provider::Provider, service::Service};
    use sha2::{Digest, Sha256};

    // Test the production preparation, broker and subprocess code with no
    // external model traffic. Only the closed fixture understands these prompts.
    const PROGRAM: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys
from pathlib import Path
assert sys.argv[1:] == ["literal $HOME"]
assert os.environ["ACP_TEST"] == "literal"
assert os.environ["ACP_SECRET"] == "private-instance-key"
assert "GEMINI_API_KEY" not in os.environ
assert "CAIRN_ANTIGRAVITY_HOME" not in os.environ
guest = Path.home().parent
assert Path.home() == guest / ".acp"
assert Path(os.environ["CARGO_HOME"]) == guest / ".cargo"
assert Path(os.environ["RUSTUP_HOME"]) == guest / ".rustup"
assert Path(os.environ["GH_CONFIG_DIR"]) == guest / ".config/gh"
assert (Path.home() / ".config/cairn").resolve() == guest / ".config/cairn"
assert subprocess.check_output(["git", "config", "--global", "--includes", "--get", "user.name"]).strip() == b"ACP fixture"
def send(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)
def update(session, **fields):
    send(method="session/update", params={"sessionId":session, "update":fields})
def text(value):
    update("saved", sessionUpdate="agent_message_chunk", content={"type":"text","text":value})
for line in sys.stdin:
    frame = json.loads(line)
    method, params = frame["method"], frame["params"]
    with Path("calls").open("a") as out:
        print(method, file=out)
    if method == "initialize":
        result = {"protocolVersion":1, "agentCapabilities":{"loadSession":True,"mcpCapabilities":{"http":True}}}
    elif method in ("session/new", "session/load"):
        grant = params["mcpServers"][0]["headers"][0]["value"]
        if grant == "Bearer abc123":
            send(id=frame["id"], result={"sessionId":"sid-abc123-test", "models":{"currentModelId":"large"}})
            continue
        assert grant == "Bearer synthetic"
        if method == "session/load":
            assert params["sessionId"] == "saved"
            if Path("refuse").exists():
                send(id=frame["id"], error={"code":-32002, "message":"private-instance-key"})
                continue
            text("old answer")
        result = {"sessionId":"saved", "models":{"currentModelId":"large"}}
    elif method == "session/prompt":
        assert params["sessionId"] == "saved"
        prompt = params["prompt"][0]["text"]
        assert "manager instructions" in prompt
        if prompt.endswith("uncertain"):
            break
        update("child", sessionUpdate="agent_message_chunk", content={"type":"text","text":"late child"})
        text("partial")
        if prompt.endswith("replace"):
            update("saved", sessionUpdate="agent_message_chunk", content={"type":"text","text":"corrected"}, _meta={"retry":True, "reset":True})
            result = {"stopReason":"end_turn"}
        elif prompt.endswith("flags"):
            text(" 10 files xy")
            text("z private-command-value synthetic")
            result = {"stopReason":"end_turn"}
        elif prompt.endswith("switch"):
            update("saved", sessionUpdate="current_model_update", currentModelId="small")
            result = {"stopReason":"end_turn"}
        elif prompt.endswith(("refusal", "max_tokens", "max_turn_requests", "cancelled")):
            text(" tail: " + os.environ["ACP_SECRET"][:-1])
            result = {"stopReason":prompt.split()[-1]}
        elif prompt.endswith("ordinary-boundary"):
            text(" checking files")
            update("saved", sessionUpdate="tool_call", toolCallId="id", kind="edit", status="in_progress")
            update("saved", sessionUpdate="tool_call_update", toolCallId="id", status="completed")
            text("y")
            text("our answer")
            result = {"stopReason":"end_turn"}
        elif prompt.endswith(("split-tool", "split-disconnect")):
            text(" before: " + os.environ["ACP_SECRET"][:10])
            update("saved", sessionUpdate="tool_call", toolCallId="id", kind="edit", status="in_progress")
            if prompt.endswith("split-disconnect"):
                break
            text(os.environ["ACP_SECRET"][10:12])
            update("saved", sessionUpdate="tool_call", toolCallId="id2", kind="edit", status="in_progress")
            text(os.environ["ACP_SECRET"][12:] + " after")
            result = {"stopReason":"end_turn"}
        elif prompt.endswith("truncated"):
            text(" tail: " + os.environ["ACP_SECRET"][:-1])
            break
        elif prompt.endswith("stop"):
            cancel = json.loads(sys.stdin.readline())
            assert cancel["method"] == "session/cancel"
            Path("cancelled").touch()
            text(" tail" + os.environ["ACP_SECRET"][:-1])
            result = {"stopReason":"cancelled"}
        elif prompt.endswith("lost"):
            text(" tail")
            break
        else:
            update("saved", sessionUpdate="tool_call", toolCallId="id", kind="edit", title="private", status="in_progress")
            update("saved", sessionUpdate="tool_call_update", toolCallId="id", rawOutput="private", status="completed")
            text("reply " + os.environ["ACP_SECRET"][:10])
            text(os.environ["ACP_SECRET"][10:])
            result = {"stopReason":"end_turn"}
    else:
        raise AssertionError(method)
    send(id=frame["id"], result=result)
    if method == "session/prompt":
        text("late answer")
"#;

    struct Fixture {
        root: tempfile::TempDir,
        config: Config,
        plan: Value,
        _broker: broker::Broker,
    }

    impl Fixture {
        async fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let service = Service::new(Config::for_test(root.path())).await.unwrap();
            let program = root.path().join("agent.py");
            std::fs::write(&program, PROGRAM).unwrap();
            let manifest = json!({
                "name": "local", "version": "1", "license": "MIT", "program": program,
                "sha256": format!("{:x}", Sha256::digest(PROGRAM.as_bytes())),
                "args": ["literal $HOME"], "env": { "ACP_TEST": "literal" },
                "keyEnv": "ACP_SECRET", "models": ["large", "small"],
            });
            std::fs::write(
                service.config.data_dir.join("acp-policy.json"),
                json!({ "allow": [], "local": [manifest] }).to_string(),
            )
            .unwrap();

            let profile = catalog::profiles(&service).await.unwrap().pop().unwrap();
            let account = service
                .accounts
                .connect_api_key(
                    &service,
                    Provider::Acp,
                    "Local",
                    &profile.id,
                    "private-instance-key",
                    None,
                )
                .await
                .unwrap();
            let model = format!("{}/large", account.id);
            let lease = service
                .accounts
                .acquire(&service, &crate::config::id(), Provider::Acp, &model)
                .await
                .unwrap()
                .unwrap();
            let broker = broker::serve(&service, &lease).await.unwrap();
            let mut config = service.config.clone();
            config.home = lease.home.parent().unwrap().to_owned();
            std::fs::create_dir_all(config.home.join(".config/cairn")).unwrap();
            std::fs::write(
                config.home.join(".gitconfig"),
                "[include]\npath = .config/cairn/gitconfig\n",
            )
            .unwrap();
            std::fs::write(
                config.home.join(".config/cairn/gitconfig"),
                "[user]\nname = ACP fixture\n",
            )
            .unwrap();
            let mut plan = plan();
            plan["model"] = model.into();
            plan["acpProfile"] = profile.id.into();
            plan["instructions"] = "manager instructions".into();
            plan["cwd"] = json!(root.path());
            plan["output"] = json!(root.path().join("result"));
            plan["inputDirectory"] = json!(root.path().join("inbox"));
            plan["attemptId"] = "test".into();
            Self {
                root,
                config,
                plan,
                _broker: broker,
            }
        }

        fn calls(&self) -> String {
            std::fs::read_to_string(self.root.path().join("calls")).unwrap()
        }

        async fn execute(&self, stop: bool) -> (Result<()>, Vec<Value>) {
            let token = CancellationToken::new();
            let (tx, mut rx) = mpsc::channel(64);
            let operation = Box::pin(run(&self.config, self.plan.clone(), tx, token.clone()));
            let observe = async {
                let mut events = Vec::new();
                while let Some(event) = rx.recv().await {
                    if stop && event["type"] == "item.started" {
                        token.cancel();
                    }
                    assert!(!event.to_string().contains("private"));
                    events.push(event);
                }
                events
            };
            tokio::time::timeout(Duration::from_secs(10), async {
                tokio::join!(operation, observe)
            })
            .await
            .unwrap()
        }
    }

    #[tokio::test]
    async fn local_profile_runs_through_the_broker_and_replays_a_completed_answer_only_once() {
        let mut fixture = Fixture::new().await;
        let (result, events) = fixture.execute(false).await;
        result.unwrap();
        assert!(events.iter().any(|e| e["type"] == "chat.delivered"));
        assert!(events.iter().any(|e| e["item"]["text"] == "partial"));
        assert!(
            events
                .iter()
                .any(|e| e["item"]["tool"] == "Edit" && e["item"]["status"] == "completed")
        );
        assert!(!events.iter().any(|e| e.to_string().contains("late")));
        assert_eq!(events.last().unwrap()["type"], "turn.completed");
        let answer = std::fs::read_to_string(fixture.root.path().join("result")).unwrap();
        assert_eq!(answer, "reply [redacted]");
        let before = fixture.calls();
        fixture.plan["execution"]["recovery"] = true.into();
        let (result, replay) = fixture.execute(false).await;
        result.unwrap();
        assert!(
            replay
                .iter()
                .any(|e| e["item"]["text"] == "reply [redacted]")
        );
        assert_eq!(fixture.calls(), before);

        fixture.plan["execution"] = json!({ "messageId": "second", "text": "next" });
        fixture.plan["sessionId"] = "saved".into();
        let (result, events) = fixture.execute(false).await;
        result.unwrap();
        assert!(!events.iter().any(|e| e["item"]["text"] == "old answer"));
        assert!(fixture.calls().ends_with("session/load\nsession/prompt\n"));
        fixture.plan["execution"] = json!({ "messageId": "third", "text": "another" });
        std::fs::write(fixture.root.path().join("refuse"), "").unwrap();
        let error = fixture.execute(false).await.0.unwrap_err();
        assert!(!error.message.contains("private"));
        assert!(fixture.calls().ends_with("session/load\n"));
    }

    #[tokio::test]
    async fn a_session_identity_containing_a_short_grant_is_never_published() {
        let mut fixture = Fixture::new().await;
        fixture.plan["acpMcp"][0]["headers"][0]["value"] = "Bearer abc123".into();
        let (result, events) = fixture.execute(false).await;
        let error = result.unwrap_err();
        assert!(!error.message.contains("abc123"));
        assert!(!events.iter().any(|event| event["type"] == "thread.started"));
        assert!(!json!(events).to_string().contains("abc123"));
        assert!(fixture.calls().ends_with("session/new\n"));
        assert!(!fixture.root.path().join("result").exists());
    }

    #[tokio::test]
    async fn command_flags_preserve_numbers_and_credentials_stay_private_on_replay() {
        let mut fixture = Fixture::new().await;
        fixture.plan["execution"]["text"] = "flags".into();
        fixture.plan["acpMcp"].as_array_mut().unwrap().push(json!({
            "name": "fixture",
            "command": "fixture",
            "args": [],
            "env": [
                { "name": "DEBUG", "value": "1" },
                { "name": "CI", "value": "0" },
                { "name": "API_TOKEN", "value": "xyz" },
                { "name": "CUSTOM", "value": "private-command-value" },
            ],
        }));
        let expected = "partial 10 files [redacted] [redacted] [redacted]";
        for recovery in [false, true] {
            fixture.plan["execution"]["recovery"] = recovery.into();
            let (result, events) = fixture.execute(false).await;
            result.unwrap();
            assert!(events.iter().any(|e| e["item"]["text"] == expected));
            for event in events {
                let output = event.to_string();
                assert!(!output.contains("files xy"));
                assert!(!output.contains("synthetic"));
            }
        }
        let answer = std::fs::read_to_string(fixture.root.path().join("result")).unwrap();
        assert_eq!(answer, expected);
    }

    #[tokio::test]
    async fn replacement_chunk_replaces_the_draft_in_events_and_recovery() {
        let mut fixture = Fixture::new().await;
        fixture.plan["execution"]["text"] = "replace".into();
        for recovery in [false, true] {
            fixture.plan["execution"]["recovery"] = recovery.into();
            let (result, events) = fixture.execute(false).await;
            result.unwrap();
            assert!(events.iter().any(|e| e["item"]["text"] == "corrected"));
            assert!(
                !events
                    .iter()
                    .any(|e| e.to_string().contains("partialcorrected"))
            );
        }
        let answer = std::fs::read_to_string(fixture.root.path().join("result")).unwrap();
        assert_eq!(answer, "corrected");
        assert_eq!(fixture.calls().matches("session/prompt").count(), 1);
    }

    #[tokio::test]
    async fn model_change_after_delivery_stops_before_success_and_disallows_replay() {
        let mut fixture = Fixture::new().await;
        fixture.plan["execution"]["text"] = "switch".into();
        let (result, events) = fixture.execute(false).await;
        assert!(result.unwrap_err().message.contains("small"));
        assert!(!events.iter().any(|e| e["type"] == "turn.completed"));
        fixture.plan["execution"]["recovery"] = true.into();
        assert!(fixture.execute(false).await.0.is_err());
        assert_eq!(fixture.calls().matches("session/prompt").count(), 1);
    }

    #[tokio::test]
    async fn a_provider_stop_redacts_the_unfinished_answer_and_reports_the_reason() {
        for (reason, diagnostic) in [
            ("max_tokens", "output limit"),
            ("max_turn_requests", "turn request limit"),
            ("refusal", "refused"),
            ("cancelled", "cancelled"),
        ] {
            let mut fixture = Fixture::new().await;
            fixture.plan["execution"]["text"] = format!("test {reason}").into();
            let (result, events) = fixture.execute(false).await;
            assert!(result.unwrap_err().message.contains(diagnostic));
            assert!(
                events
                    .iter()
                    .any(|e| e["error"]["requiresFreshInput"] == true)
            );
            assert!(
                events
                    .iter()
                    .any(|e| text(&e["item"], "text").trim_end() == "partial tail:")
            );
            assert!(
                !events
                    .iter()
                    .any(|e| e.to_string().contains("private-instance"))
            );
            assert_eq!(fixture.calls().matches("session/prompt").count(), 1);
        }
    }

    #[tokio::test]
    async fn a_possible_secret_across_a_tool_keeps_distinct_replies_and_replays_only_the_last() {
        let mut fixture = Fixture::new().await;
        fixture.plan["execution"]["text"] = "ordinary-boundary".into();
        let (result, events) = fixture.execute(false).await;
        result.unwrap();
        let completed = events
            .iter()
            .filter(|e| e["type"] == "item.completed")
            .map(|e| &e["item"])
            .collect::<Vec<_>>();
        let commentary = completed
            .iter()
            .find(|e| e["text"] == "partial checking files")
            .unwrap();
        let answer = completed.last().unwrap();
        assert_eq!(answer["text"], "your answer");
        assert_ne!(commentary["id"], answer["id"]);
        assert!(completed.iter().any(|e| e["tool"] == "Edit"));
        assert_eq!(
            std::fs::read_to_string(fixture.root.path().join("result")).unwrap(),
            "your answer"
        );

        fixture.plan["execution"]["recovery"] = true.into();
        let (result, replay) = fixture.execute(false).await;
        result.unwrap();
        assert!(
            replay
                .iter()
                .any(|e| e["item"]["id"] == answer["id"] && e["item"]["text"] == "your answer")
        );
        assert!(
            !replay
                .iter()
                .any(|e| e.to_string().contains("checking files"))
        );
        assert_eq!(fixture.calls().matches("session/prompt").count(), 1);
    }

    #[tokio::test]
    async fn secrets_remain_private_across_tool_boundaries_and_disconnection() {
        for (message, expected) in [
            ("split-tool", "partial before: [redacted] after"),
            ("split-disconnect", "partial before:"),
        ] {
            let mut fixture = Fixture::new().await;
            fixture.plan["execution"]["text"] = message.into();
            let (result, events) = fixture.execute(false).await;
            assert_eq!(result.is_ok(), message == "split-tool");
            assert!(
                events
                    .iter()
                    .any(|e| text(&e["item"], "error").contains("ACP agent ended this tool"))
            );
            assert!(!events.iter().any(|e| e.to_string().contains("Antigravity")));
            assert!(
                events
                    .iter()
                    .any(|e| text(&e["item"], "text").trim_end() == expected)
            );
            assert!(!events.iter().any(|e| e.to_string().contains("stance-key")));
        }
    }

    #[tokio::test]
    async fn interrupted_answer_never_releases_an_unfinished_secret() {
        let mut fixture = Fixture::new().await;
        fixture.plan["execution"]["text"] = "truncated".into();
        let (result, events) = fixture.execute(false).await;
        assert!(result.is_err());
        assert!(
            events
                .iter()
                .any(|e| text(&e["item"], "text").trim_end() == "partial tail:")
        );
    }

    #[tokio::test]
    async fn a_dropped_stream_never_resubmits_even_when_an_answer_was_partial() {
        for message in ["uncertain", "lost"] {
            let mut fixture = Fixture::new().await;
            fixture.plan["execution"]["text"] = message.into();
            let (result, events) = fixture.execute(false).await;
            assert!(result.is_err());
            assert!(
                events
                    .iter()
                    .any(|e| e["error"]["requiresFreshInput"] == true)
            );
            if message == "lost" {
                assert!(events.iter().any(|e| e["item"]["text"] == "partial tail"));
            }
            let before = fixture.calls();
            fixture.plan["sessionId"] = "saved".into();
            fixture.plan["execution"]["recovery"] = true.into();
            assert!(fixture.execute(false).await.0.is_err());
            assert_eq!(fixture.calls(), before);
        }
    }

    #[tokio::test]
    async fn cancellation_before_launch_preserves_the_original_input() {
        let mut fixture = Fixture::new().await;
        let token = CancellationToken::new();
        token.cancel();
        let (tx, mut rx) = mpsc::channel(64);
        assert!(
            run(&fixture.config, fixture.plan.clone(), tx, token)
                .await
                .is_err()
        );
        let mut disposition = Value::Null;
        while let Some(event) = rx.recv().await {
            disposition = event;
        }
        assert_eq!(disposition["type"], "antigravity.stop_disposition");
        assert_eq!(disposition["requiresFreshInput"], false);
        assert_eq!(disposition["inputNeverStarted"], true);
        assert!(!fixture.root.path().join("calls").exists());
        fixture.plan["execution"]["recovery"] = true.into();
        fixture.plan["antigravityInputNeverStarted"] = true.into();
        fixture.execute(false).await.0.unwrap();
        assert_eq!(fixture.calls().matches("session/prompt").count(), 1);
    }

    #[tokio::test]
    async fn cancellation_reaches_the_agent_and_keeps_drained_text() {
        let mut fixture = Fixture::new().await;
        fixture.plan["execution"]["text"] = "stop".into();
        let (result, events) = fixture.execute(true).await;
        assert!(result.is_err());
        assert!(fixture.root.path().join("cancelled").exists());
        assert!(events.iter().any(|e| e["item"]["text"] == "partial tail"));
        let disposition = events.last().unwrap();
        assert_eq!(disposition["type"], "antigravity.stop_disposition");
        assert_eq!(disposition["requiresFreshInput"], false);
        assert_eq!(disposition["inputNeverStarted"], false);
    }
}

#[tokio::test]
async fn explicit_default_on_reopen_cannot_silently_keep_the_previous_model() {
    for effective in ["large", "default"] {
        let selection = negotiate(
            "local",
            "default",
            "saved",
            vec![
                ("initialize", capabilities()),
                (
                    "session/load",
                    json!({
                        "models": {
                            "currentModelId": "large",
                            "availableModels": [{ "modelId": "default" }],
                        },
                    }),
                ),
                (
                    "session/set_model",
                    json!({
                        "fixtureUpdate": {
                            "sessionUpdate": "current_model_update",
                            "currentModelId": effective,
                        },
                    }),
                ),
            ],
        )
        .await;
        assert_eq!(selection.is_ok(), effective == "default");
        if let Err(error) = selection {
            assert!(error.message.contains("large"));
        }
    }
}

#[test]
fn gemini_model_usage_and_configuration_reports_must_match_an_explicit_choice() {
    let mut guard = ModelGuard {
        expected: "large".into(),
        approved: vec!["large".into(), "small".into()],
        gemini: true,
        visible_answer: false,
        final_usage: false,
    };
    for update in [
        json!({"_meta":{"quota":{"model_usage":[{"model":"small"}]}}}),
        json!({"configOptions":[{"category":"model","currentValue":"small"}]}),
        json!({"modelId":"small"}),
    ] {
        guard.expected = "large".into();
        assert!(guard.check(&update).unwrap_err().message.contains("small"));
        guard.expected = "auto".into();
        guard.check(&update).unwrap();
    }
}

#[test]
fn gemini_does_not_confirm_a_failed_stream_with_an_empty_usage_report() {
    let mut report = json!({
        "stopReason": "end_turn",
        "usage": {"inputTokens": 0, "outputTokens": 0, "totalTokens": 0},
        "_meta": {"quota": {"model_usage": []}},
    });
    let mut guard = ModelGuard {
        approved: vec!["auto".into()],
        expected: "auto".into(),
        gemini: true,
        visible_answer: false,
        final_usage: false,
    };
    assert!(guard.check(&report).is_err());
    report["usage"] = json!({"inputTokens": 1, "outputTokens": 2, "totalTokens": 3});
    assert!(guard.check(&report).is_err());
    report["_meta"]["quota"]["model_usage"] = json!([{"model": "native"}]);
    let finished = json!({"sessionUpdate": "usage_update", "used": 3});
    let answer = json!({
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": "Visible reply"},
    });
    let whitespace = json!({
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": "  "},
    });
    guard.observe(&finished).unwrap();
    assert!(guard.check(&report).is_err());
    guard.observe(&answer).unwrap();
    assert!(guard.check(&report).is_err());
    guard.observe(&finished).unwrap();
    guard.check(&report).unwrap();

    // A SAFETY response can still finish with positive input usage and
    // cumulative output from before a tool or a replacement stream.
    for boundary in [
        "tool_call",
        "tool_call_update",
        "agent_thought_chunk",
        "retry",
    ] {
        if boundary == "retry" {
            guard.begin_stream();
        } else {
            guard.observe(&json!({"sessionUpdate": boundary})).unwrap();
        }
        guard.observe(&whitespace).unwrap();
        guard.observe(&finished).unwrap();
        assert!(guard.check(&report).is_err());
        guard.observe(&answer).unwrap();
        guard.observe(&whitespace).unwrap();
        assert!(guard.check(&report).is_err());
        guard.observe(&finished).unwrap();
        guard.check(&report).unwrap();
    }
    report["usage"] = json!({"inputTokens": 10, "outputTokens": 0, "totalTokens": 10});
    assert!(guard.check(&report).is_err());
}

#[test]
fn keeps_the_managed_cache_launcher_ahead_of_toolchain_shims() {
    let guest = tempfile::tempdir().unwrap();
    let home = guest.path().join(".acp");
    let path = "/usr/local/lib/cairn-mbx/bin:/home/node/.cargo/bin:/usr/bin";
    let inherited = Environment::from([
        ("PATH".into(), path.into()),
        ("CAIRN_BUILD_CACHE".into(), "fixture".into()),
        ("CARGO_BUILD_JOBS".into(), "4".into()),
        ("GEMINI_API_KEY".into(), "unrelated".into()),
    ]);
    let env = environment(guest.path(), &home, inherited.into_iter());
    assert_eq!(env["PATH"], path);
    assert_eq!(env["CAIRN_BUILD_CACHE"], "fixture");
    assert_eq!(env["CARGO_BUILD_JOBS"], "4");
    assert!(!env.contains_key("GEMINI_API_KEY"));
}
