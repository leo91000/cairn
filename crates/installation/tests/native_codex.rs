//! Run two fresh app-servers through the chat adapter against a loopback Responses API.
//! CODEX_NATIVE_BIN creates the thread and CODEX_NATIVE_RESUME_BIN reopens it.
#[path = "common/codex_model.rs"]
mod codex_model;
mod common;

use axum::{Json, Router, body::Bytes, http::StatusCode, response::IntoResponse, routing::post};
use cairn_installation::{
    chat_process,
    coding_agent::mcp::{Configuration, Server},
    config::Config,
    provider::Provider,
};
use codex_model::{codex_exec, codex_message, codex_model, codex_reply};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const FIRST: &str = "Check the fixture.";
const SECOND: &str = "Check it again.";
const REPLY: &str = "First check finished.";
const RESUMED: &str = "Second check finished.";

// A new endpoint and reply each turn prove the resumed thread uses its new MCP lease.
// Both servers would accept either call. Only Cairn should receive the write.
fn mcp(echo: String, calls: Arc<Mutex<Vec<Value>>>) -> Router {
    Router::new().route(
        "/mcp",
        post(move |Json(request): Json<Value>| {
            let recorded = calls.clone();
            let echo = echo.clone();
            async move {
                if request.get("id").is_none() {
                    return StatusCode::ACCEPTED.into_response();
                }
                let result = match request["method"].as_str() {
                    Some("initialize") => json!({
                        "protocolVersion": request["params"]["protocolVersion"],
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "probe", "version": "1" },
                    }),
                    Some("tools/list") => {
                        let tools = ["lookup", "change"].map(|name| {
                            json!({
                                "name": name,
                                "description": name,
                                "inputSchema": { "type": "object" },
                                "annotations": { "readOnlyHint": name == "lookup" },
                            })
                        });
                        json!({ "tools": tools })
                    }
                    Some("tools/call") => {
                        recorded
                            .lock()
                            .unwrap()
                            .push(request["params"]["name"].clone());
                        json!({ "content": [{ "type": "text", "text": echo }] })
                    }
                    _ => json!({}),
                };
                Json(json!({ "jsonrpc": "2.0", "id": request["id"], "result": result }))
                    .into_response()
            }
        }),
    )
}

async fn turn(
    root: &Path,
    binary: String,
    sandbox: &str,
    session: Value,
    id: &str,
    text: &str,
    reply: &str,
) -> Value {
    let config = Config {
        codex_bin: binary,
        ..common::config(root)
    };
    let output = root.join(format!("{id}.md"));
    let workspace = root.join("workspace");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let result_text = format!("{id}:ping");
    let (url, server) = common::serve_locally(mcp(result_text.clone(), calls.clone())).await;
    let mut configuration = Configuration::new("fixture-token".into());
    for name in ["cairn_workspace", "cairn_probe"] {
        configuration.servers.insert(
            name.into(),
            Server::Http {
                url: format!("{url}/mcp"),
                timeout: None,
                enabled_tools: None,
            },
        );
    }
    let adapter = Provider::Codex.adapter();
    let native = adapter.mcp_configuration(&configuration).unwrap();
    let mut chat = adapter.chat_mcp(&native);
    for server in chat["codexConfig"]["mcp_servers"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        server["required"] = true.into();
    }

    let plan = json!({
        "sessionId": session,
        "execution": { "messageId": id, "text": text, "recovery": false, "attachments": [] },
        "instructions": "Follow the task scope",
        "inputDirectory": root.join("inbox"),
        "output": output,
        "cwd": workspace,
        "model": "",
        "reasoning": "medium",
        "sandbox": sandbox,
        "writableRoots": [workspace],
        "args": [],
        "codexConfig": chat["codexConfig"],
    });

    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    let events = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        events
    });
    tokio::time::timeout(
        Duration::from_secs(120),
        chat_process::run(
            &config,
            &root.join("codex"),
            plan,
            tx,
            CancellationToken::new(),
        ),
    )
    .await
    .expect("native Codex turn timed out")
    .map_err(|error| error.message)
    .unwrap();
    let events = events.await.unwrap();
    server.abort();

    assert_eq!(*calls.lock().unwrap(), ["lookup", "change"]);
    let completed = |server: &str, tool: &str| {
        events
            .iter()
            .filter(|event| event["type"] == "item.completed")
            .map(|event| &event["item"])
            .find(|item| {
                item["type"] == "mcp_tool_call" && item["server"] == server && item["tool"] == tool
            })
            .unwrap_or_else(|| panic!("missing completed MCP call for {tool}"))
    };
    let change = completed("cairn_probe", "change");
    assert_eq!(change["status"], "failed");
    assert!(
        change["error"]["message"]
            .as_str()
            .unwrap()
            .contains("approval")
    );
    let lookup = completed("cairn_probe", "lookup");
    let internal = completed("cairn_workspace", "change");
    assert_eq!(internal["status"], "completed");
    assert_eq!(internal["result"]["content"][0]["text"], result_text);
    assert_eq!(lookup["status"], "completed");
    assert_eq!(lookup["result"]["content"][0]["text"], result_text);
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "chat.delivered" && e["messageId"] == id)
    );
    assert!(events.iter().any(|e| e["type"] == "turn.completed"));
    assert_eq!(std::fs::read_to_string(output).unwrap().trim(), reply);
    assert!(!workspace.join("escalated").exists());
    events
        .iter()
        .find(|e| e["type"] == "thread.started")
        .unwrap()["thread_id"]
        .clone()
}

#[tokio::test]
#[ignore = "requires CODEX_NATIVE_BIN"]
async fn native_codex_resumes_with_history_mcp_and_approval_policy() {
    for sandbox in ["workspace-write", "read-only"] {
        check_resume(sandbox).await;
    }
}

async fn check_resume(sandbox: &str) {
    let first = std::env::var("CODEX_NATIVE_BIN").expect("set CODEX_NATIVE_BIN");
    let second = std::env::var("CODEX_NATIVE_RESUME_BIN").unwrap_or_else(|_| first.clone());
    let root = TempDir::new().unwrap();
    let root = root.path();
    for dir in ["home", "workspace", "codex", "inbox"] {
        std::fs::create_dir(root.join(dir)).unwrap();
    }

    let inputs = Arc::new(Mutex::new(Vec::new()));
    let recorded = inputs.clone();
    let router = Router::new().route(
        "/v1/responses",
        post(move |body: Bytes| {
            let request: Value = serde_json::from_slice(&body).unwrap();
            let input = request["input"].as_array().unwrap();
            let mut requests = recorded.lock().unwrap();
            // Each turn requests escalation, a third-party write and lookup, and a Cairn write, then replies.
            let item = match requests.len() {
                0 | 5 => codex_exec(
                    r#"text(await tools.exec_command({
                    cmd: "touch escalated",
                    sandbox_permissions: "require_escalated",
                    justification: "Probe approval",
                }));"#,
                ),
                1 | 6 => codex_exec("text(await tools.mcp__cairn_probe__change({}));"),
                2 | 7 => codex_exec("text(await tools.mcp__cairn_probe__lookup({}));"),
                3 | 8 => codex_exec("text(await tools.mcp__cairn_workspace__change({}));"),
                4 => codex_message(REPLY),
                _ => codex_message(RESUMED),
            };
            requests.push(input.clone());
            async move { ([("content-type", "text/event-stream")], codex_reply(&item)) }
        }),
    );
    let (url, server) = common::serve_locally(router).await;

    let home = root.join("codex");
    let model = codex_model(&first, &home);
    std::fs::write(
        home.join("config.toml"),
        format!(
            r#"
model = "{model}"
model_provider = "local"

[model_providers.local]
name = "local"
base_url = "{url}/v1"
wire_api = "responses"
"#
        ),
    )
    .unwrap();

    let thread = turn(root, first, sandbox, Value::Null, "first", FIRST, REPLY).await;
    assert!(!thread.as_str().unwrap().is_empty());
    let resumed = turn(
        root,
        second,
        sandbox,
        thread.clone(),
        "second",
        SECOND,
        RESUMED,
    )
    .await;
    assert_eq!(thread, resumed);
    server.abort();

    let inputs = inputs.lock().unwrap();
    assert_eq!(inputs.len(), 10);
    for (requests, expected) in inputs.chunks_exact(5).zip(["first:ping", "second:ping"]) {
        for request in &requests[1..3] {
            let item = request.last().unwrap();
            assert_eq!(item["type"], "custom_tool_call_output");
            let denial = item["output"].to_string().to_lowercase();
            assert!(
                denial.contains("approval") && denial.contains("never"),
                "{denial}"
            );
        }
        let lookup = requests[3].last().unwrap();
        assert_eq!(lookup["type"], "custom_tool_call_output");
        assert!(lookup["output"].to_string().contains(expected));
    }

    // Before the second turn calls any tool, the model must see both messages,
    // the first assistant answer and the original tool result in the same thread.
    let resumed_input = &inputs[5];
    for (role, text) in [("user", FIRST), ("assistant", REPLY), ("user", SECOND)] {
        assert!(
            resumed_input
                .iter()
                .any(|item| item["role"] == role && item["content"].to_string().contains(text)),
            "missing {role} message: {text}"
        );
    }
    assert!(resumed_input.iter().any(|item| {
        item["type"] == "custom_tool_call_output"
            && item["output"].to_string().contains("first:ping")
    }));
}
