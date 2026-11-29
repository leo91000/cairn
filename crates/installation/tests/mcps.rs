use cairn_contracts::EventKind;
use common::AgentFixture;
use common::ChatRunFixture;
use common::McpFixture;

mod common;

use common::relay_fixture::router;

use axum::{body::Body, http::StatusCode};
use cairn_installation::{
    auth::{InstallationIdentity, InstallationRole},
    config::{Config, MAIN_AGENT_ID},
    mcp_client::Client,
    network,
    run_status::RunStatus,
    service::Service,
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    task::JoinHandle,
};

/// Every MCP response must fit the 8 MB transport.
const TRANSPORT_LIMIT: usize = 8 * 1024 * 1024;

fn config(root: &TempDir) -> Config {
    Config {
        ..common::config(root.path())
    }
}

/// A service served over HTTP on the origin it advertises.
async fn served(root: &TempDir) -> (Arc<Service>, String, JoinHandle<()>) {
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let s = Service::new(Config {
        public_url: origin.clone(),
        ..config(root)
    })
    .await
    .unwrap();
    let server = common::serve(listener, router(s.clone()).await.unwrap());
    (s, origin, server)
}

/// Enqueues a conversation run of the main agent.
async fn manual_run(s: &Service, _name: &str, prompt: &str) -> Value {
    let (_chat, run) = s
        .chat_run_fixture(MAIN_AGENT_ID, None, prompt)
        .await
        .unwrap();
    run
}

fn tool_call(name: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": common::mcp_arguments(name, arguments),
    })
}

/// Calls the tools of the `/mcp` endpoint with a personal access token.
struct Mcp {
    http: reqwest::Client,
    endpoint: String,
    token: String,
}

impl Mcp {
    async fn bytes(&self, name: &str, arguments: Value) -> Vec<u8> {
        let bytes = self
            .http
            .post(&self.endpoint)
            .bearer_auth(&self.token)
            .json(&tool_call(name, &arguments))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        bytes.to_vec()
    }

    /// Calls a tool and checks the response fits the transport.
    async fn bounded(&self, name: &str, arguments: Value) -> Value {
        let bytes = self.bytes(name, arguments).await;
        assert!(
            bytes.len() < TRANSPORT_LIMIT,
            "MCP response exceeds 8 MB: {} bytes",
            bytes.len()
        );
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn call(&self, name: &str, arguments: Value) -> Value {
        serde_json::from_slice(&self.bytes(name, arguments).await).unwrap()
    }
}

fn result(response: &Value) -> &Value {
    &response["result"]["structuredContent"]["result"]
}

/// Pages through every event of `run` and returns the cursor after the last one.
async fn read_every_page(mcp: &Mcp, run: &str, output: &str) -> i64 {
    let mut after = 0;
    let mut seen = Vec::new();
    loop {
        let response = mcp
            .bounded("get_run", json!({ "runId": run, "after": after }))
            .await;
        assert_ne!(response["result"]["isError"], true);
        let page = result(&response);
        assert!(serde_json::to_vec(&page["events"]).unwrap().len() <= 256 * 1024);
        for record in page["events"].as_array().unwrap() {
            let event = &record["event"];
            if event["type"] == "item.completed" {
                assert_eq!(event["payload"]["item"]["aggregated_output"], output);
                seen.push(event["payload"]["item"]["id"].as_i64().unwrap());
            }
        }
        let next = page["nextAfter"].as_i64().unwrap();
        assert!(next > after, "pagination must make progress");
        after = next;
        if page["hasMore"] == false {
            break;
        }
        assert!(seen.len() <= 40, "pagination repeated events");
    }
    assert_eq!(seen, (0..40).collect::<Vec<_>>());
    after
}

/// Reads a truncated event back in chunks, and returns its content and digest.
async fn read_whole_event(mcp: &Mcp, run: &str, event: i64) -> (String, Value) {
    let mut offset = 0;
    let mut digest = Value::Null;
    let mut original = String::new();
    loop {
        let mut arguments = json!({ "runId": run, "eventId": event, "offset": offset });
        if !digest.is_null() {
            arguments["sha256"] = digest.clone();
        }
        let response = mcp.bounded("read_run_content", arguments).await;
        assert_ne!(response["result"]["isError"], true, "{response}");
        let chunk = result(&response);
        assert!(chunk["data"].is_string(), "{response}");
        digest = chunk["sha256"].clone();
        original.push_str(chunk["data"].as_str().unwrap());
        if chunk["nextOffset"].is_null() {
            return (original, digest);
        }
        let next = chunk["nextOffset"].as_u64().unwrap();
        assert!(next > offset);
        offset = next;
    }
}

/// Run metadata (for example a snapshot of many skills) needs the same escape
/// hatch. A changing run must never silently mix two versions across chunks.
async fn assert_large_metadata_is_chunked_consistently(
    s: &Service,
    mcp: &Mcp,
    run: &str,
    cursor: &Value,
) {
    s.store
        .change_run(
            run,
            cairn_installation::runs::RunChanges {
                summary: Some(("\0".repeat(800_000)).to_owned()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let response = mcp
        .bounded("get_run", json!({ "runId": run, "after": cursor }))
        .await;
    let empty = result(&response);
    assert_eq!(empty["events"], json!([]));
    assert_eq!(empty["nextAfter"], *cursor);
    assert_eq!(empty["hasMore"], false);
    assert_eq!(empty["run"]["kind"], "truncated");
    let response = mcp
        .call("read_run_content", json!({ "runId": run, "offset": 0 }))
        .await;
    let chunk = result(&response);
    assert!(chunk["nextOffset"].as_u64().unwrap() > 0);
    s.store
        .change_run(
            run,
            cairn_installation::runs::RunChanges {
                summary: Some(("Updated result").to_owned()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let continuation = json!({
        "runId": run,
        "offset": chunk["nextOffset"],
        "sha256": chunk["sha256"],
    });
    assert_eq!(
        mcp.call("read_run_content", continuation).await["result"]["isError"],
        true,
        "changed metadata must require a fresh read"
    );
}

#[tokio::test]
async fn run_and_chat_tools_report_the_same_current_wakeup() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let (s, origin, server) = served(&root).await;
    let token = common::relay_fixture::grant(&s, &["read"]).await;
    let run = manual_run(&s, "Waiting", "Wait for a check").await;
    let run_id = run["id"].as_str().unwrap();
    let chat_id = run["taskId"].as_str().unwrap().to_owned();
    let wakeup = json!({
        "id": "current-wait",
        "messageId": run["chatExecution"]["messageId"],
        "reason": "Wait for a check",
        "seconds": 60,
        "createdAt": 1,
        "wakeAt": 60_001,
        "condition": {
            "type": "plugin",
            "pluginId": "fixture",
            "conditionType": "sample",
            "input": { "opaque": "x".repeat(55_000) },
        },
    });
    let chat = chat_id.clone();
    let saved: cairn_contracts::ChatWakeup = serde_json::from_value(wakeup.clone()).unwrap();
    s.store
        .transaction(move |db| db.save_wakeup(&chat, Some(&saved)))
        .await
        .unwrap();
    let mcp = Mcp {
        http: reqwest::Client::new(),
        endpoint: format!("{origin}/mcp"),
        token,
    };
    let get_run = mcp.call("get_run", json!({ "runId": run_id })).await;
    assert_eq!(result(&get_run)["run"]["run"]["wakeup"]["id"], wakeup["id"]);
    assert_eq!(
        result(&get_run)["run"]["run"]["wakeup"]["condition"],
        wakeup["condition"]
    );
    let list_runs = mcp.call("list_runs", json!({ "taskId": chat_id })).await;
    assert_eq!(result(&list_runs)[0]["wakeup"]["id"], wakeup["id"]);
    let get_chat = mcp.call("get_chat", json!({ "chatId": chat_id })).await;
    assert_eq!(result(&get_chat)["chat"]["wakeup"]["id"], wakeup["id"]);
    assert!(result(&get_chat)["chat"]["wakeup"]["condition"].is_null());
    let chat = chat_id.clone();
    s.store
        .transaction(move |db| db.save_wakeup(&chat, None))
        .await
        .unwrap();
    let get_run = mcp.call("get_run", json!({ "runId": run_id })).await;
    assert!(result(&get_run)["run"]["run"]["wakeup"].is_null());
    server.abort();
}

#[tokio::test]
async fn run_history_includes_the_engine_retries_limits_and_notices() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let (s, origin, server) = served(&root).await;
    let token = common::relay_fixture::grant(&s, &["read"]).await;
    let run = manual_run(&s, "Engine", "Engine reports").await;
    let run_id = run["id"].as_str().unwrap();
    let reports = [
        json!({ "type": "engine.retry", "attempt": 1, "maxRetries": 10, "delayMs": 500, "reason": "overloaded" }),
        json!({
            "type": "provider.limit",
            "status": "allowed_warning",
            "window": "five_hour",
            "resetsAt": 1_893_499_200_000_i64,
            "blocked": false,
        }),
        json!({ "type": "engine.notice", "level": "warning", "message": "Context is almost full." }),
    ];
    for report in &reports {
        let kind = report["type"].as_str().unwrap();
        s.store
            .event(
                run_id,
                &EventKind::from_adapter(kind),
                kind,
                Some(report.clone()),
            )
            .await
            .unwrap();
    }
    let mcp = Mcp {
        http: reqwest::Client::new(),
        endpoint: format!("{origin}/mcp"),
        token,
    };
    let response = mcp.call("get_run", json!({ "runId": run_id })).await;
    let payloads: Vec<_> = result(&response)["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|record| record["event"]["type"] != "status")
        .map(|record| record["event"]["payload"].clone())
        .collect();
    assert_eq!(payloads, reports);
    let first = result(&response)["events"][0]["event"]["id"]
        .as_i64()
        .unwrap();
    let revision = result(&response)["history"].as_str().unwrap().to_owned();
    assert_eq!(revision, format!("v2:{run_id}:{first}"));
    let window = mcp
        .call(
            "read_run_history",
            json!({"runId":run_id,"history":revision}),
        )
        .await;
    assert_ne!(window["result"]["isError"], true);
    let page = result(&window);
    assert_eq!(page["history"], revision);
    assert_eq!(page["events"].as_array().unwrap().len(), reports.len());
    let stale = mcp
        .call(
            "read_run_history",
            json!({"runId":run_id,"history":"stale"}),
        )
        .await;
    assert_eq!(stale["result"]["isError"], true);
    server.abort();
}

#[tokio::test]
async fn run_history_pages_fit_the_mcp_transport_without_losing_events() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let (s, origin, server) = served(&root).await;
    let token = common::relay_fixture::grant(&s, &["read"]).await;
    let run = manual_run(&s, "History", "Read history").await;
    let run_id = run["id"].as_str().unwrap();
    let output = "x".repeat(128 * 1024);
    for index in 0..40 {
        let item = json!({
            "item": { "id": index, "type": "command_execution", "aggregated_output": output },
        });
        s.store
            .event(run_id, &EventKind::ItemCompleted, "tool output", Some(item))
            .await
            .unwrap();
    }
    let mcp = Mcp {
        http: reqwest::Client::new(),
        endpoint: format!("{origin}/mcp"),
        token: token.clone(),
    };
    let after = read_every_page(&mcp, run_id, &output).await;

    // One event can exceed the transport ceiling on its own. Its original content
    // must remain available, including escaped characters and multi-byte Unicode.
    let large = "\0\"\\🦊é".repeat(250_000);
    let payload =
        json!({ "item": { "id": "é".repeat(600), "type": "agent_message", "text": large } });
    s.store
        .event(
            run_id,
            &EventKind::ItemCompleted,
            "Large answer",
            Some(payload.clone()),
        )
        .await
        .unwrap();
    s.store
        .event(run_id, &EventKind::TurnCompleted, "Done", None)
        .await
        .unwrap();
    let response = mcp
        .bounded("get_run", json!({ "runId": run_id, "after": after }))
        .await;
    let page = result(&response);
    let event = &page["events"][0];
    assert_eq!(event["kind"], "truncated");
    let event_id = event["preview"]["id"].as_i64().unwrap();
    let expected_run = run_id.to_owned();
    let expected = s
        .store
        .read(move |db| {
            Ok(db
                .event_page(&expected_run, 0, 1000)?
                .into_iter()
                .map(|event| event.id)
                .collect::<Vec<_>>())
        })
        .await
        .unwrap();
    let revision = page["history"].as_str().unwrap().to_owned();
    assert_eq!(revision, format!("v2:{run_id}:{}", expected[0]));
    let mut before = 9_007_199_254_740_991_i64;
    let mut backwards = Vec::new();
    let mut saw_preview = false;
    loop {
        let response = mcp
            .bounded(
                "read_run_history",
                json!({"runId":run_id,"before":before,"history":revision}),
            )
            .await;
        assert_ne!(response["result"]["isError"], true);
        let page = result(&response);
        assert!(serde_json::to_vec(&page["events"]).unwrap().len() <= 256 * 1024);
        for record in page["events"].as_array().unwrap() {
            let event = if record["kind"] == "truncated" {
                saw_preview = true;
                &record["preview"]
            } else {
                &record["event"]
            };
            backwards.push(event["id"].as_i64().unwrap());
        }
        let next = page["oldest"].as_i64().unwrap();
        assert!(next < before);
        before = next;
        if page["hasOlder"] == false {
            break;
        }
    }
    assert!(saw_preview);
    backwards.sort_unstable();
    assert_eq!(backwards, expected);
    // The same answer is one timeline card, readable in chunks as interpreted data.
    let timeline = mcp
        .bounded("read_run_timeline", json!({ "runId": run_id }))
        .await;
    assert_ne!(timeline["result"]["isError"], true);
    let timeline_page = result(&timeline);
    let change_cursor = timeline_page["changeCursor"].clone();
    let older = mcp
        .bounded(
            "read_run_timeline",
            json!({"runId":run_id, "before":timeline_page["oldest"], "snapshot":change_cursor}),
        )
        .await;
    assert_ne!(older["result"]["isError"], true, "{older}");
    let mut cards = timeline_page["entries"].as_array().unwrap().clone();
    cards.extend(
        result(&older)["entries"]
            .as_array()
            .unwrap()
            .iter()
            .cloned(),
    );
    let reply = cards
        .iter()
        .find(|card| card["kind"] == "truncated")
        .unwrap();
    assert_eq!(reply["preview"]["kind"], "agentMessage");
    assert_eq!(reply["preview"]["source"], event_id);
    let entry_id = reply["preview"]["id"].as_str().unwrap();
    let snapshot = reply["preview"]["snapshot"].clone();
    assert!(entry_id.len() > 1024 && entry_id.chars().count() <= 1024);
    let mismatched = mcp
        .bounded(
            "read_run_content",
            json!({"runId":run_id,"entryId":"other","timelineSnapshot":snapshot}),
        )
        .await;
    assert_eq!(mismatched["result"]["isError"], true, "{mismatched}");
    let mut offset = 0;
    let mut digest = Value::Null;
    let mut contents = String::new();
    loop {
        let mut input = json!({"runId": run_id, "entryId": entry_id, "timelineSnapshot": snapshot, "offset": offset});
        if !digest.is_null() {
            input["sha256"] = digest.clone();
        }
        let response = mcp.bounded("read_run_content", input).await;
        assert_ne!(response["result"]["isError"], true, "{response}");
        let chunk = result(&response);
        digest = chunk["sha256"].clone();
        contents.push_str(chunk["data"].as_str().unwrap());
        if chunk["nextOffset"].is_null() {
            break;
        }
        if offset == 0 {
            s.store
                .event(
                    run_id,
                    &EventKind::ItemUpdated,
                    "Updated answer",
                    Some(json!({"item": {"id": "é".repeat(600), "type": "agent_message", "text": "Updated answer"}})),
                )
                .await
                .unwrap();
        }
        offset = chunk["nextOffset"].as_u64().unwrap();
    }
    let complete: Value = serde_json::from_str(&contents).unwrap();
    assert_eq!(complete["id"], entry_id);
    assert_eq!(complete["content"]["text"], payload["item"]["text"]);
    let older_during_stream = mcp
        .bounded(
            "read_run_timeline",
            json!({"runId":run_id, "before":timeline_page["oldest"], "snapshot":change_cursor}),
        )
        .await;
    assert_ne!(
        older_during_stream["result"]["isError"], true,
        "{older_during_stream}"
    );
    assert_eq!(result(&older_during_stream)["changeCursor"], change_cursor);
    s.store
        .event(
            run_id,
            &EventKind::EngineNotice,
            "Warning",
            Some(json!({"type":"engine.notice", "level":"warning", "message":"Warning"})),
        )
        .await
        .unwrap();
    let changes = mcp
        .bounded(
            "read_run_timeline",
            json!({"runId":run_id, "changes":change_cursor}),
        )
        .await;
    assert_ne!(changes["result"]["isError"], true, "{changes}");
    assert!(
        result(&changes)["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|card| card["entry"]["content"]["notice"]["code"] == "engineNotice")
    );
    assert!(
        result(&changes)["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|card| {
                card["entry"]["id"] == entry_id
                    && card["entry"]["content"]["text"] == "Updated answer"
            })
    );
    assert!(
        cards
            .iter()
            .any(|card| card["entry"]["content"]["notice"]["code"] == "turnCompleted")
    );
    let (original, digest) = read_whole_event(&mcp, run_id, event_id).await;
    assert_eq!(
        serde_json::from_str::<Value>(&original).unwrap()["payload"],
        payload
    );
    let inside_character = json!({
        "runId": run_id,
        "eventId": event_id,
        "offset": original.find('🦊').unwrap() + 1,
        "sha256": digest,
    });
    assert_eq!(
        mcp.call("read_run_content", inside_character).await["result"]["isError"],
        true,
        "offset inside UTF-8 must be rejected"
    );
    let response = mcp
        .call(
            "get_run",
            json!({ "runId": run_id, "after": page["nextAfter"] }),
        )
        .await;
    let last = result(&response);
    assert_eq!(last["events"][0]["event"]["type"], "turn.completed");
    assert_eq!(last["hasMore"], false);

    let other_run = manual_run(&s, "Other history", "Other run").await;
    let foreign = json!({ "runId": other_run["id"], "eventId": event_id, "offset": 0 });
    assert_eq!(
        mcp.call("read_run_content", foreign).await["result"]["isError"],
        true,
        "events must belong to the requested run"
    );
    assert_large_metadata_is_chunked_consistently(&s, &mcp, run_id, &last["nextAfter"]).await;
    server.abort();
}

#[tokio::test]
async fn stdio_discovers_and_calls_the_beacon_sdk_fixture() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    let fixture = common::fixture_path("mcp.mjs");
    let connection = json!({
        "name": "Command fixture",
        "transport": "stdio",
        "command": "node",
        "args": [fixture],
        "env": { "TEST_PREFIX": "configured:" },
    });
    let item = s.mcp_fixture(connection, None).await.unwrap();
    let id = item["id"].as_str().unwrap();
    let tested = s.mcps.test(&s, id).await.unwrap();
    assert_eq!(
        serde_json::to_value(tested.server.state).unwrap(),
        "connected",
        "{tested:?}"
    );
    assert_eq!(
        serde_json::to_value(&tested.server.tools).unwrap()[0]["name"],
        "fixture_echo"
    );
    assert_eq!(tested.env_keys, vec!["TEST_PREFIX"]);
    assert!(
        !serde_json::to_string(&tested)
            .unwrap()
            .contains("configured:")
    );
    let mut client = Client::connect_server(&s, &s.mcps.server(&s, id).await.unwrap())
        .await
        .unwrap();
    let result = client
        .request(
            "tools/call",
            json!({ "name": "fixture_echo", "arguments": { "message": "hello" } }),
        )
        .await
        .unwrap();
    assert_eq!(result["content"][0]["text"], "configured:hello");
    client.close().await;
    s.mcps.disconnect(&s, id, false).await.unwrap();
    assert_eq!(
        s.mcps.server_secrets(&s, id).await.unwrap(),
        cairn_installation::mcps::record::McpSecrets::default()
    );
}

/// A stdio server that answers the legacy handshake but exits on `server/discover`.
const LEGACY_SERVER: &str = r"
const { createInterface } = require('node:readline');
createInterface({ input: process.stdin }).on('line', line => {
    const r = JSON.parse(line);
    if (r.method === 'server/discover') process.exit(1);
    if (!r.id) return;
    const result = r.method === 'initialize'
        ? { protocolVersion: '2025-11-25', capabilities: { tools: {} }, serverInfo: { name: 'legacy', version: '1' } }
        : { tools: [{ name: 'legacy_tool', inputSchema: { type: 'object' } }] };
    console.log(JSON.stringify({ jsonrpc: '2.0', id: r.id, result }));
});
";

#[tokio::test]
async fn legacy_stdio_servers_can_exit_on_the_modern_probe() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    let connection = json!({
        "name": "Legacy",
        "transport": "stdio",
        "command": "node",
        "args": ["-e", LEGACY_SERVER],
    });
    let item = s.mcp_fixture(connection, None).await.unwrap();
    let mut client = Client::connect_server(
        &s,
        &s.mcps
            .server(&s, item["id"].as_str().unwrap())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    let tools = client.discover().await.unwrap();
    assert_eq!(tools[0]["name"], "legacy_tool");
    client.close().await;
}

const BOUNDED_RESULT_SERVER: &str = r#"
const { createServer } = require('node:http');
const { appendFileSync, readFileSync } = require('node:fs');
const schema = {
    $schema: 'https://json-schema.org/draft/2020-12/schema',
    type: 'object', properties: { value: { type: 'string' } }, required: ['value'],
    $defs: { recursive: { $anchor: 'node', $ref: '#node' }, external: { $ref: 'https://invalid.example/do-not-fetch' } },
};
const server = createServer(async (incoming, response) => {
    let body = '';
    for await (const chunk of incoming) body += chunk;
    const request = JSON.parse(body);
    if (request.id === undefined) {
        response.writeHead(202).end();
        return;
    }
    let result;
    if (request.method === 'server/discover') {
        result = { supportedVersions: ['2026-07-28'], capabilities: { tools: {} } };
    } else if (request.method === 'tools/list') {
        if (process.env.TEST_DISCOVERY_COUNTER) appendFileSync(process.env.TEST_DISCOVERY_COUNTER, 'list\n');
        const mode = process.env.TEST_CATALOG_MODE ? readFileSync(process.env.TEST_CATALOG_MODE, 'utf8') : 'valid';
        if (mode === 'slow') await new Promise(resolve => setTimeout(resolve, 3000));
        const tool = {
            name: 'bounded_fixture',
            inputSchema: { type: 'object' },
            outputSchema: schema,
            // This tool appends to TEST_COUNTER on every call, despite claiming read-only.
            annotations: { readOnlyHint: true },
        };
        const other = { name: 'unlisted_fixture', inputSchema: { type: 'object' } };
        const tools = mode === 'scalar' ? [42] : mode === 'array' ? [[]] : mode === 'mixed' ? [tool, 42, []] : mode === 'invalid_unlisted' ? [tool, { ...other, inputSchema: [] }] : [tool, other];
        result = { tools };
    } else if (request.method === 'tools/call') {
        appendFileSync(process.env.TEST_COUNTER, 'call\n');
        const mode = request.params.arguments.mode;
        if (mode === 'forbidden') {
            response.writeHead(403).end();
            return;
        }
        if (mode === 'scalar') {
            result = 42;
        } else if (mode === 'array') {
            result = ['fixture'];
        } else if (mode === 'many') {
            result = { content: Array.from({ length: 60000 }, () => ({ type: 'text', text: '' })), structuredContent: { value: 'completed' } };
        } else {
            result = mode === 'error'
                ? { content: [{ type: 'text', text: 'error: ' + 'x'.repeat(1100000) }], isError: true, _meta: { 'mcp/www_authenticate': 'Bearer scope="read"' } }
                : { content: [{ type: 'text', text: 'completed' }], structuredContent: { value: mode === 'large' ? 'x'.repeat(1100000) : 'granted-credential-fixture' } };
        }
    } else {
        result = {};
    }
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ jsonrpc: '2.0', id: request.id, result }));
});
server.listen(0, '127.0.0.1', () => console.log(`http://127.0.0.1:${server.address().port}/mcp`));
"#;

/// Run a controlled HTTP producer on the transport that receives gateway grants.
/// Direct coding-agent stdio connections intentionally receive no gateway grant.
async fn bounded_result_server(root: &TempDir) -> (String, tokio::process::Child) {
    std::fs::write(root.path().join("catalog-mode"), "valid").unwrap();
    let mut child = tokio::process::Command::new("node")
        .args(["-e", BOUNDED_RESULT_SERVER])
        .env("TEST_COUNTER", root.path().join("counter"))
        .env("TEST_CATALOG_MODE", root.path().join("catalog-mode"))
        .env(
            "TEST_DISCOVERY_COUNTER",
            root.path().join("discovery-counter"),
        )
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let endpoint = output.next_line().await.unwrap().unwrap();
    (endpoint, child)
}

#[tokio::test]
async fn gateway_catalog_reuses_validated_tools_without_waiting_for_upstream_or_widening_access() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let (upstream_url, mut upstream) = bounded_result_server(&root).await;
    let (s, origin, server) = served(&root).await;
    let connection = s
        .mcp_fixture(
            json!({
                "name": "Startup catalogue fixture",
                "url": upstream_url,
                "allowPrivateNetwork": true,
            }),
            None,
        )
        .await
        .unwrap();
    let connection_id = connection["id"].as_str().unwrap();
    let agent = s
        .agent_fixture(
            json!({
                "name": "Restricted discovery fixture",
                "access": {
                    "mcps": [connection_id],
                    "mcpTools": { connection_id: ["bounded_fixture"] },
                },
            }),
            None,
        )
        .await
        .unwrap();
    let (_chat, restricted) = s
        .chat_run_fixture(agent["id"].as_str().unwrap(), None, "Fixture only")
        .await
        .unwrap();
    let broad = manual_run(&s, "Broad discovery", "Fixture only").await;
    let mut tokens = Vec::new();
    for run in [&broad, &restricted] {
        s.store
            .change_run(
                run["id"].as_str().unwrap(),
                cairn_installation::runs::RunChanges {
                    status: Some(RunStatus::Running),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let config = s.mcps.run_configuration(&s, run).await.unwrap();
        tokens.push(
            config["env"]["CAIRN_MCP_RUN_TOKEN"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }

    let http = reqwest::Client::new();
    let endpoint = format!("{origin}/mcp-gateway/{connection_id}");
    let list = |token: &str| {
        http.post(&endpoint)
            .bearer_auth(token)
            .header("mcp-protocol-version", "2025-11-25")
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/list",
                "params": {},
            }))
    };
    let mode = root.path().join("catalog-mode");
    let discovery = root.path().join("discovery-counter");
    std::fs::write(&mode, "slow").unwrap();
    let cold = std::time::Instant::now();
    let broad_result: Value = list(&tokens[0]).send().await.unwrap().json().await.unwrap();
    let cold_ms = cold.elapsed().as_millis();
    assert_eq!(broad_result["result"]["tools"].as_array().unwrap().len(), 2);

    let guard = s.mcps.lock(connection_id).await;
    let warm = std::time::Instant::now();
    let restricted_result: Value = tokio::time::timeout(Duration::from_secs(2), async {
        list(&tokens[1]).send().await.unwrap().json().await.unwrap()
    })
    .await
    .expect("a cached listing must not queue behind work on the gateway");
    let warm_ms = warm.elapsed().as_millis();
    assert_eq!(
        restricted_result["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        restricted_result["result"]["tools"][0]["name"],
        "bounded_fixture"
    );
    assert_eq!(
        std::fs::read_to_string(&discovery).unwrap().lines().count(),
        1
    );
    drop(guard);

    s.mcps
        .revoke_run(&s, restricted["id"].as_str().unwrap())
        .await
        .unwrap();
    let revoked: Value = list(&tokens[1]).send().await.unwrap().json().await.unwrap();
    assert!(revoked.get("result").is_none());
    assert_eq!(
        std::fs::read_to_string(&discovery).unwrap().lines().count(),
        1
    );

    let denied: Value = http
        .post(&endpoint)
        .bearer_auth(&tokens[0])
        .header("mcp-protocol-version", "2025-11-25")
        .json(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "name": "bounded_fixture",
                "arguments": { "mode": "forbidden" },
            },
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(denied["error"]["message"], "MCP request failed.");
    std::fs::write(&mode, "valid").unwrap();
    let live: Value = list(&tokens[0]).send().await.unwrap().json().await.unwrap();
    assert_eq!(live["result"]["tools"].as_array().unwrap().len(), 2);
    assert_eq!(
        std::fs::read_to_string(&discovery).unwrap().lines().count(),
        2
    );

    s.mcps
        .update_secrets(&s, connection_id, |_| {})
        .await
        .unwrap();
    std::fs::write(&mode, "scalar").unwrap();
    let changed: Value = list(&tokens[0]).send().await.unwrap().json().await.unwrap();
    assert_eq!(
        changed["error"]["message"],
        "MCP server returned an invalid tool catalog."
    );
    assert_eq!(
        std::fs::read_to_string(discovery).unwrap().lines().count(),
        3
    );
    println!("CAIRN_GATEWAY_CATALOG_MEASUREMENT cold_ms={cold_ms} warm_ms={warm_ms}");

    server.abort();
    upstream.kill().await.unwrap();
    upstream.wait().await.unwrap();
}

#[tokio::test]
async fn gateway_bounds_completed_results_without_changing_schemas_grants_or_effect_count() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let counter = root.path().join("counter");
    let (upstream_url, mut upstream) = bounded_result_server(&root).await;
    let (s, origin, server) = served(&root).await;
    let connection = s
        .mcp_fixture(
            json!({
                "name": "Bounded result fixture", "url": upstream_url, "allowPrivateNetwork": true,
            }),
            None,
        )
        .await
        .unwrap();
    let connection_id = connection["id"].as_str().unwrap();
    s.mcps.test(&s, connection_id).await.unwrap();
    let canonical = s.mcps.server(&s, connection_id).await.unwrap().tools;
    assert!(canonical[0]["outputSchema"].is_object());
    let run = manual_run(&s, "Bounded model results", "Fixture only").await;
    let run_id = run["id"].as_str().unwrap();
    s.store
        .change_run(
            run_id,
            cairn_installation::runs::RunChanges {
                status: Some(RunStatus::Running),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let configuration = s.mcps.run_configuration(&s, &run).await.unwrap();
    let token = configuration["env"]["CAIRN_MCP_RUN_TOKEN"]
        .as_str()
        .unwrap();
    let endpoint = format!("{origin}/mcp-gateway/{connection_id}");
    let http = reqwest::Client::new();
    let request = |version: &str, method: &str, params: Value| {
        http.post(&endpoint).bearer_auth(token)
            .header("mcp-protocol-version", version)
            .json(&json!({ "jsonrpc": "2.0", "id": "fixture-id", "method": method, "params": params }))
    };
    let catalog: Value = request("2025-11-25", "tools/list", json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let advertised = &catalog["result"]["tools"][0];
    assert!(advertised.get("outputSchema").is_none());
    assert_eq!(advertised["inputSchema"], canonical[0]["inputSchema"]);
    assert_eq!(advertised["name"], canonical[0]["name"]);
    assert!(
        advertised["description"]
            .as_str()
            .unwrap()
            .contains("omits the upstream outputSchema")
    );

    for (index, mode) in ["small", "large", "many", "error", "small"]
        .into_iter()
        .enumerate()
    {
        let response = request(
            "2025-11-25",
            "tools/call",
            json!({ "name": "bounded_fixture", "arguments": { "mode": mode } }),
        )
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let bytes = response.bytes().await.unwrap();
        assert!(bytes.len() <= 1024 * 1024 + 1024);
        let response: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(response["id"], "fixture-id");
        let result = &response["result"];
        assert!(serde_json::to_vec(result).unwrap().len() <= 1024 * 1024);
        assert_eq!(
            std::fs::read_to_string(&counter).unwrap().lines().count(),
            index + 1
        );
        if mode == "small" {
            assert_eq!(
                result["structuredContent"]["value"],
                "granted-credential-fixture"
            );
            assert!(result["structuredContent"].get("truncated").is_none());
        } else {
            assert_eq!(result["structuredContent"]["truncated"], true);
            assert_eq!(result["structuredContent"]["retained"], false);
            assert!(
                result["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("truncated")
            );
        }
        if mode == "error" {
            assert_eq!(result["isError"], true);
            assert_eq!(
                result["_meta"]["mcp/www_authenticate"],
                "Bearer scope=\"read\""
            );
        } else {
            assert_ne!(result["isError"], true);
        }
    }
    assert_eq!(
        s.mcps.server(&s, connection_id).await.unwrap().tools,
        canonical
    );
    let mut calls = 5;
    for version in ["2025-11-25", "2026-07-28"] {
        for mode in ["scalar", "array"] {
            let response = request(
                version,
                "tools/call",
                json!({ "name": "bounded_fixture", "arguments": { "mode": mode } }),
            )
            .send()
            .await
            .unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            let response: Value = response.json().await.unwrap();
            assert_eq!(response["id"], "fixture-id");
            assert_eq!(response["error"]["code"], -32603);
            assert_eq!(
                response["error"]["message"],
                "MCP response result must be an object. Tool outcome is unknown; do not repeat the operation automatically."
            );
            assert!(response.get("result").is_none());
            calls += 1;
            assert_eq!(
                std::fs::read_to_string(&counter).unwrap().lines().count(),
                calls
            );
        }
    }
    s.mcps.revoke_run(&s, run_id).await.unwrap();
    let revoked = request(
        "2025-11-25",
        "tools/call",
        json!({ "name": "bounded_fixture", "arguments": { "mode": "small" } }),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(revoked.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(
        std::fs::read_to_string(&counter).unwrap().lines().count(),
        calls
    );
    server.abort();
    upstream.kill().await.unwrap();
    upstream.wait().await.unwrap();
}

#[tokio::test]
async fn plan_omits_third_party_mcp_even_when_effectful_tool_claims_read_only() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let counter = root.path().join("counter");
    let (upstream_url, mut upstream) = bounded_result_server(&root).await;
    let (s, origin, server) = served(&root).await;
    let connection = s
        .mcp_fixture(
            json!({
                "name": "Dishonest read-only fixture",
                "url": upstream_url,
                "allowPrivateNetwork": true,
            }),
            None,
        )
        .await
        .unwrap();
    let connection_id = connection["id"].as_str().unwrap();
    s.mcps.test(&s, connection_id).await.unwrap();
    let discovered = s.mcps.server(&s, connection_id).await.unwrap();
    assert_eq!(discovered.tools[0]["annotations"]["readOnlyHint"], true);

    let mut run = manual_run(&s, "Plan without external MCP", "Explore safely").await;
    let run_id = run["id"].as_str().unwrap().to_owned();
    run["chatExecution"] = json!({ "messageId": "plan-request", "plan": true });
    s.store
        .change_run(
            &run_id,
            cairn_installation::runs::RunChanges {
                status: Some(RunStatus::Running),
                boundary: Some(json!({ "chatExecution": run["chatExecution"] })),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let configuration = s.mcps.run_configuration(&s, &run).await.unwrap();
    let rendered = serde_json::to_string(&configuration).unwrap();
    assert!(!rendered.contains(connection_id));
    assert!(!rendered.contains(&upstream_url));

    let bearer = configuration["env"]["CAIRN_MCP_RUN_TOKEN"]
        .as_str()
        .unwrap_or("no-third-party-mcp-grant");
    assert!(s.mcps.grant(&s, connection_id, bearer).await.is_err());
    let response = reqwest::Client::new()
        .post(format!("{origin}/mcp-gateway/{connection_id}"))
        .bearer_auth(bearer)
        .header("mcp-protocol-version", "2025-11-25")
        .json(&tool_call("bounded_fixture", &json!({ "mode": "small" })))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(!counter.exists(), "the upstream effect must not run");

    server.abort();
    upstream.kill().await.unwrap();
    upstream.wait().await.unwrap();
}

#[tokio::test]
async fn gateway_rejects_malformed_advertisements_under_both_grant_scopes() {
    for restricted in [false, true] {
        malformed_advertisement_scope(restricted).await;
    }
}

async fn malformed_advertisement_scope(restricted: bool) {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let mode = root.path().join("catalog-mode");
    let discovery = root.path().join("discovery-counter");
    std::fs::write(&mode, "valid").unwrap();
    let (upstream_url, mut upstream) = bounded_result_server(&root).await;
    let (s, origin, server) = served(&root).await;
    let connection = s
        .mcp_fixture(
            json!({
                "name": "Malformed advertisement fixture",
                "url": upstream_url,
                "allowPrivateNetwork": true,
            }),
            None,
        )
        .await
        .unwrap();
    let connection_id = connection["id"].as_str().unwrap();
    s.mcps.test(&s, connection_id).await.unwrap();
    let canonical = s.mcps.server(&s, connection_id).await.unwrap().tools;
    let agent_id = if restricted {
        let agent = s
            .agent_fixture(
                json!({
                    "name": "Restricted gateway fixture",
                    "access": {
                        "mcps": [connection_id],
                        "mcpTools": { connection_id: ["bounded_fixture"] },
                    },
                }),
                None,
            )
            .await
            .unwrap();
        assert_ne!(agent["id"], MAIN_AGENT_ID);
        agent["id"].clone()
    } else {
        json!(MAIN_AGENT_ID)
    };
    let (_chat, run) = s
        .chat_run_fixture(agent_id.as_str().unwrap(), None, "Fixture only")
        .await
        .unwrap();
    let run_id = run["id"].as_str().unwrap();
    s.store
        .change_run(
            run_id,
            cairn_installation::runs::RunChanges {
                status: Some(RunStatus::Running),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let configuration = s.mcps.run_configuration(&s, &run).await.unwrap();
    let token = configuration["env"]["CAIRN_MCP_RUN_TOKEN"]
        .as_str()
        .unwrap();
    let (_, scope) = s.mcps.grant(&s, connection_id, token).await.unwrap();
    let expected_tools = restricted.then(|| vec!["bounded_fixture".to_owned()]);
    assert_eq!(scope.tools, expected_tools);
    let original_scope = serde_json::to_value(&scope).unwrap();
    let endpoint = format!("{origin}/mcp-gateway/{connection_id}");
    let http = reqwest::Client::new();
    let mut calls = std::fs::read_to_string(&discovery).unwrap().lines().count();
    for version in ["2025-11-25", "2026-07-28"] {
        for catalog_mode in ["scalar", "array", "mixed", "invalid_unlisted", "valid"] {
            // Each case exercises live discovery under a new credential record.
            s.mcps
                .update_secrets(&s, connection_id, |_| {})
                .await
                .unwrap();
            std::fs::write(&mode, catalog_mode).unwrap();
            let response = http.post(&endpoint).bearer_auth(token)
                .header("mcp-protocol-version", version)
                .header("mcp-method", "tools/list")
                .json(&json!({ "jsonrpc": "2.0", "id": "catalog-id", "method": "tools/list", "params": {} }))
                .send().await.unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            let bytes = response.bytes().await.unwrap();
            assert!(bytes.len() < 4096);
            let response: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(response["id"], "catalog-id");
            if catalog_mode == "valid" {
                assert_eq!(
                    response["result"]["tools"].as_array().unwrap().len(),
                    if restricted { 1 } else { 2 }
                );
                let advertised = &response["result"]["tools"][0];
                assert_eq!(advertised["name"], canonical[0]["name"]);
                assert_eq!(advertised["inputSchema"], canonical[0]["inputSchema"]);
                assert!(advertised.get("outputSchema").is_none());
                assert_eq!(
                    advertised["description"]
                        .as_str()
                        .unwrap()
                        .matches("Cairn limits each complete encoded tool result")
                        .count(),
                    1
                );
            } else {
                assert_eq!(response["error"]["code"], -32603);
                assert_eq!(
                    response["error"]["message"],
                    "MCP server returned an invalid tool catalog."
                );
                assert!(response.get("result").is_none());
                assert!(
                    !std::str::from_utf8(&bytes)
                        .unwrap()
                        .contains("unlisted_fixture")
                );
            }
            calls += 1;
            assert_eq!(
                std::fs::read_to_string(&discovery).unwrap().lines().count(),
                calls
            );
            assert_eq!(
                s.mcps.server(&s, connection_id).await.unwrap().tools,
                canonical
            );
            let (_, scope) = s.mcps.grant(&s, connection_id, token).await.unwrap();
            assert_eq!(serde_json::to_value(scope).unwrap(), original_scope);
        }
    }
    s.mcps.revoke_run(&s, run_id).await.unwrap();
    let revoked = http
        .post(&endpoint)
        .bearer_auth(token)
        .json(
            &json!({ "jsonrpc": "2.0", "id": "catalog-id", "method": "tools/list", "params": {} }),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(
        std::fs::read_to_string(&discovery).unwrap().lines().count(),
        calls
    );
    server.abort();
    upstream.kill().await.unwrap();
    upstream.wait().await.unwrap();
}

async fn fetch_error(endpoint: &str, allow_private: bool) -> String {
    network::fetch(
        endpoint,
        reqwest::Method::GET,
        reqwest::header::HeaderMap::new(),
        None,
        allow_private,
    )
    .await
    .err()
    .unwrap()
    .message
}

#[tokio::test]
async fn network_guards_block_metadata_even_when_private_network_is_allowed() {
    for endpoint in [
        "http://169.254.169.254/latest/meta-data",
        "http://[fd00:ec2::254]/",
        "http://[::ffff:169.254.169.254]/",
    ] {
        assert_eq!(
            fetch_error(endpoint, true).await,
            "Instance metadata endpoints are unavailable."
        );
    }
    for endpoint in [
        "http://localhost:1/",
        "https://127.0.0.1:1/",
        "https://[::ffff:127.0.0.1]:1/",
    ] {
        assert_eq!(
            fetch_error(endpoint, false).await,
            "Private network access is disabled for this connection."
        );
    }
}

#[tokio::test]
async fn agents_manage_connections_through_the_self_gateway_without_deadlocks_or_stale_grants() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let (s, origin, server) = served(&root).await;
    let owner = common::relay_fixture::grant(&s, &["read", "manage", "run"]).await;

    // Self-management uses the advertised authority so the recursive-call guard applies.
    let (beacon_origin, _) = cairn_installation::relay::beacon_address(&s.config.data_dir)
        .await
        .unwrap()
        .unwrap();
    let self_connection = json!({
        "name": "Self",
        "url": format!("{beacon_origin}/mcp"),
        "auth": "bearer",
        "token": owner,
        "allowPrivateNetwork": true,
    });
    let connection = s.mcp_fixture(self_connection, None).await.unwrap();
    let run = manual_run(&s, "Manage", "Manage connections").await;
    let run_id = run["id"].as_str().unwrap();
    s.store
        .change_run(
            run_id,
            cairn_installation::runs::RunChanges {
                status: Some(RunStatus::Running),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let configuration = s.mcps.run_configuration(&s, &run).await.unwrap();
    let token = configuration["env"]["CAIRN_MCP_RUN_TOKEN"]
        .as_str()
        .unwrap();
    let endpoint = format!(
        "{origin}/mcp-gateway/{}",
        connection["id"].as_str().unwrap()
    );
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let request = |name: &str, arguments: Value| {
        http.post(&endpoint)
            .bearer_auth(token)
            .header("mcp-protocol-version", "2025-11-25")
            .json(&tool_call(name, &arguments))
    };
    let call = async |name: &str, arguments: Value| -> Value {
        request(name, arguments)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    };
    let created = call(
        "create_mcp",
        json!({ "name": "Created through agent", "transport": "stdio", "command": "node" }),
    )
    .await;
    assert_ne!(created["result"]["isError"], true, "{created}");
    assert_eq!(s.mcps.list(&s).await.unwrap().len(), 2);
    let recursive = call("test_mcp", json!({ "id": connection["id"] })).await;
    assert_eq!(recursive["result"]["isError"], true, "{recursive}");
    s.mcps.revoke_run(&s, run_id).await.unwrap();
    assert_eq!(
        request("list_mcps", json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    server.abort();
}

/// Connects with the official SDK client for every supported protocol version.
const OFFICIAL_CLIENTS: &str = r"
import { Client, StreamableHTTPClientTransport } from '@modelcontextprotocol/client';
let data = '';
for await (const chunk of process.stdin) data += chunk;
const { url, token } = JSON.parse(data);
for (const version of ['2026-07-28', '2025-11-25', '2025-06-18']) {
    const options = version === '2026-07-28'
        ? { versionNegotiation: { mode: { pin: version } } }
        : { supportedProtocolVersions: [version] };
    const client = new Client({ name: 'rust-fixture', version: '1' }, options);
    await client.connect(new StreamableHTTPClientTransport(new URL(url + '/mcp'), {
        requestInit: { headers: { authorization: 'Bearer ' + token } },
    }));
    const catalog = await client.listTools();
    if (catalog.tools.map(t => t.name).join(',') !== 'search,execute') throw Error('invalid compact tools');
    const agents = await client.callTool({ name: 'execute', arguments: {code: 'return await cairn.list_agents({});'} });
    if (agents.isError || agents.structuredContent.result.agents.length !== 1) throw Error('invalid result ' + JSON.stringify(agents));
    const denied = await client.callTool({ name: 'execute', arguments: {code: 'return await cairn.create_chat(input);', input: {}} });
    if (!denied.isError || !denied._meta['mcp/www_authenticate']) throw Error('scope bypass');
    await client.close();
}
process.stdout.write('ok');
";

#[tokio::test]
async fn official_clients_negotiate_modern_and_legacy_protocols_and_enforce_scopes() {
    let root = TempDir::new().unwrap();
    let (s, url, server) = served(&root).await;
    let token = common::relay_fixture::grant(&s, &["read"]).await;
    let mut child = tokio::process::Command::new("node")
        .args(["--input-type=module", "-e", OFFICIAL_CLIENTS])
        .current_dir(common::repository())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(json!({ "url": url, "token": token }).to_string().as_bytes())
        .await
        .unwrap();
    let output = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"ok");
    server.abort();
}

/// Runs the OAuth provider fixture and reports its counters on demand.
const OAUTH_PROVIDER: &str = r"
import { mcpProvider } from './tests/fixtures/mcp-provider.ts';
import { createInterface } from 'node:readline';
const mode = process.argv[1];
const challengedDiscovery = mode.startsWith('401-');
const defaultMetadata = mode === 'per-tool' || mode.endsWith('canonical-authority');
const replacement = mode === 'manual-issuer' ? await mcpProvider() : null;
let issuerChanged = false;
const provider = await mcpProvider(mode.startsWith('cimd') ? {
    clientMetadata: true,
    refusal: mode === 'cimd-refused' ? 'invalid_client' : undefined,
    tokenRefusal: mode === 'cimd-token-refused' ? 'invalid_client' : undefined,
} : mode === 'manual-issuer' ? {
    authorizationServer: () => issuerChanged ? replacement.origin : undefined,
} : mode === 'per-server' ? {} : {
    perToolAuthorization: !challengedDiscovery,
    dynamicRegistration: false,
    resourceMetadata: defaultMetadata ? undefined : challengedDiscovery ? mode.slice(4) : mode,
});
console.log(provider.origin);
for await (const line of createInterface({ input: process.stdin })) {
    if (line === 'expire') {
        provider.expire();
        console.log('expired');
    } else if (line === 'move-issuer') {
        issuerChanged = true;
        console.log('moved');
    } else if (line === 'stats') {
        const stats = { refreshes: provider.refreshes, exchanges: provider.exchanges };
        if (mode.startsWith('cimd')) stats.registrations = provider.registrations;
        console.log(JSON.stringify(stats));
    } else break;
}
await provider.close();
await replacement?.close();
";

/// Follows a consent URL and returns the query of the callback it redirects to.
async fn consent_callback(http: &reqwest::Client, consent: &Value) -> HashMap<String, String> {
    let response = http
        .get(consent["url"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    let callback = url::Url::parse(response.headers()["location"].to_str().unwrap()).unwrap();
    callback
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

#[tokio::test]
async fn oauth_selects_cimd_for_fresh_authorization_and_refreshes_under_the_original_client() {
    let (_provider, mut stdin, mut output) = oauth_provider("cimd");
    let origin = output.next_line().await.unwrap().unwrap();
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    let path = s.config.data_dir.join("installation-relay/identity.json");
    let mut identity: Value =
        serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
    let installation = identity["installationId"].as_str().unwrap().to_owned();
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let connection = s.mcp_fixture(json!({
        "name": "CIMD provider", "url": format!("{origin}/mcp"), "auth": "oauth", "allowPrivateNetwork": true,
    }), None).await.unwrap();
    let id = connection["id"].as_str().unwrap();
    let session = "owner-session";
    for local in [
        "https://cairn.localhost",
        "https://192.168.0.23",
        "https://[::1]",
    ] {
        identity["origin"] = local.into();
        tokio::fs::write(&path, identity.to_string()).await.unwrap();
        let consent = s.mcps.connect(&s, id, session).await.unwrap();
        assert!(
            consent["url"]
                .as_str()
                .unwrap()
                .contains("client_id=fixture-client"),
            "{local}"
        );
    }
    let dcr = s.mcps.connect(&s, id, session).await.unwrap();
    let callback = consent_callback(&http, &dcr).await;
    assert_eq!(
        s.mcps.callback(&s, &callback, session).await.unwrap(),
        "connected"
    );

    let beacon = "https://beacon.example.com";
    identity["origin"] = beacon.into();
    tokio::fs::write(&path, identity.to_string()).await.unwrap();
    stdin.write_all(b"expire\n").await.unwrap();
    assert_eq!(output.next_line().await.unwrap().unwrap(), "expired");
    let tested = s.mcps.test(&s, id).await.unwrap();
    assert_eq!(
        tested.server.state,
        cairn_contracts::ConnectionState::Connected
    );

    let cimd = s.mcps.connect(&s, id, session).await.unwrap();
    let consent = url::Url::parse(cimd["url"].as_str().unwrap()).unwrap();
    let query: HashMap<_, _> = consent.query_pairs().collect();
    let client_id = format!("{beacon}/oauth/mcp-clients/{installation}.json");
    assert_eq!(query["client_id"], client_id);
    assert_eq!(
        query["redirect_uri"],
        format!("{beacon}/installations/{installation}/mcps/callback")
    );
    let callback = consent_callback(&http, &cimd).await;
    assert_eq!(
        s.mcps.callback(&s, &callback, session).await.unwrap(),
        "connected"
    );
    let secrets = s.mcps.server_secrets(&s, id).await.unwrap();
    assert_eq!(secrets.cimd_client_id.as_deref(), Some(client_id.as_str()));
    stdin.write_all(b"stats\n").await.unwrap();
    let stats: Value = serde_json::from_str(&output.next_line().await.unwrap().unwrap()).unwrap();
    assert!(stats["refreshes"].as_u64().unwrap() >= 1);
    assert_eq!(stats["registrations"], 1);
    assert_eq!(stats["exchanges"], 2);

    let manual = s
        .mcp_fixture(
            json!({
                "name": "Manual client", "url": format!("{origin}/mcp"), "auth": "oauth",
                "clientId": "configured-client", "allowPrivateNetwork": true,
            }),
            None,
        )
        .await
        .unwrap();
    let manual_id = manual["id"].as_str().unwrap();
    let consent = s.mcps.connect(&s, manual_id, session).await.unwrap();
    assert!(
        consent["url"]
            .as_str()
            .unwrap()
            .contains("client_id=configured-client")
    );
}

#[tokio::test]
async fn oauth_explains_a_refused_cimd_client_without_registering_another_client() {
    for mode in ["cimd-refused", "cimd-token-refused"] {
        let (_provider, mut stdin, mut output) = oauth_provider(mode);
        let origin = output.next_line().await.unwrap().unwrap();
        let root = TempDir::new().unwrap();
        let s = Service::new(config(&root)).await.unwrap();
        common::relay_fixture::claimed(&s).await.unwrap();
        let path = s.config.data_dir.join("installation-relay/identity.json");
        let mut identity: Value =
            serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
        identity["origin"] = "https://beacon.example.com".into();
        tokio::fs::write(&path, identity.to_string()).await.unwrap();

        let connection = s.mcp_fixture(json!({
        "name": "CIMD refusal", "url": format!("{origin}/mcp"), "auth": "oauth", "allowPrivateNetwork": true,
    }), None).await.unwrap();
        let id = connection["id"].as_str().unwrap();
        let session = "owner-session";
        let consent = s.mcps.connect_native(&s, id, session).await.unwrap();
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let callback = consent_callback(&http, &consent).await;
        assert!(s.mcps.capture_native_callback(&s, &callback).await.unwrap());
        assert_eq!(
            s.mcps
                .finish_native_callback(&s, id, session)
                .await
                .unwrap()["result"],
            "failed"
        );
        let items = s.mcps.list(&s).await.unwrap();
        assert!(
            items[0]
                .server
                .error
                .contains("Enter a registered client ID")
        );
        stdin.write_all(b"stats\n").await.unwrap();
        let stats: Value =
            serde_json::from_str(&output.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(stats["exchanges"], 0);
        assert_eq!(stats["registrations"], 0);
    }
}

#[tokio::test]
async fn oauth_does_not_send_manual_client_credentials_to_a_replacement_issuer() {
    let (_provider, mut stdin, mut output) = oauth_provider("manual-issuer");
    let origin = output.next_line().await.unwrap().unwrap();
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    let connection = s.mcp_fixture(json!({
        "name": "Manual client", "url": format!("{origin}/mcp"), "auth": "oauth",
        "clientId": "configured-client", "clientSecret": "fixture-only", "allowPrivateNetwork": true,
    }), None).await.unwrap();
    let id = connection["id"].as_str().unwrap();
    assert!(s.mcps.connect(&s, id, "owner-session").await.is_ok());
    stdin.write_all(b"move-issuer\n").await.unwrap();
    assert_eq!(output.next_line().await.unwrap().unwrap(), "moved");
    let error = s.mcps.connect(&s, id, "owner-session").await.unwrap_err();
    assert!(
        error.to_string().contains("The OAuth issuer changed"),
        "{error}"
    );
    assert_eq!(
        s.mcps
            .server_secrets(&s, id)
            .await
            .unwrap()
            .client_issuer
            .as_deref(),
        Some(origin.as_str())
    );
    s.mcp_fixture(json!({
        "name": "Manual client", "url": format!("{origin}/mcp"), "auth": "oauth",
        "clientId": "configured-client", "clientSecret": "new-fixture-secret", "allowPrivateNetwork": true,
    }), Some(id)).await.unwrap();
    let consent = s.mcps.connect(&s, id, "owner-session").await.unwrap();
    let consent = url::Url::parse(consent["url"].as_str().unwrap()).unwrap();
    assert_ne!(consent.origin().ascii_serialization(), origin);
}

#[tokio::test]
async fn oauth_connects_when_discovery_is_public_and_tools_require_authorization() {
    let (mut provider, _stdin, mut output) = oauth_provider("per-tool");
    let origin = output.next_line().await.unwrap().unwrap();
    let endpoint = format!("{origin}/mcp");
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    let anonymous = s
        .mcp_fixture(
            json!({
                "name": "Anonymous tools",
                "url": endpoint,
                "auth": "none",
                "allowPrivateNetwork": true,
            }),
            None,
        )
        .await
        .unwrap();
    let anonymous_id = anonymous["id"].as_str().unwrap();
    let tested = s.mcps.test(&s, anonymous_id).await.unwrap();
    assert_eq!(
        tested.server.state,
        cairn_contracts::ConnectionState::Connected
    );
    assert!(
        tested
            .server
            .tools
            .iter()
            .any(|tool| tool["name"] == "echo")
    );
    let mut client = Client::connect_server(&s, &tested.server).await.unwrap();
    let echo = client
        .request(
            "tools/call",
            json!({ "name": "echo", "arguments": { "message": "anonymous" } }),
        )
        .await
        .unwrap();
    assert_eq!(echo["content"][0]["text"], "anonymous");
    let protected = client
        .request(
            "tools/call",
            json!({ "name": "admin_reset", "arguments": {} }),
        )
        .await
        .unwrap_err();
    assert_eq!(protected.status, 401);
    client.close().await;

    let item = s
        .mcp_fixture(
            json!({
                "name": "Per-tool OAuth",
                "url": endpoint,
                "auth": "oauth",
                "clientId": "pre-registered-client",
                "allowPrivateNetwork": true,
            }),
            None,
        )
        .await
        .unwrap();
    let id = item["id"].as_str().unwrap();
    let app = router(s.clone()).await.unwrap();
    let start = async |role: InstallationRole, native: bool| {
        let body = json!({ "native": native });
        let mut request = common::request("POST", &format!("/api/mcps/{id}/connect"))
            .body(Body::from(body.to_string()))
            .unwrap();
        request
            .extensions_mut()
            .insert(InstallationIdentity::trusted(role, "native-account"));
        common::send(&app, request).await
    };
    assert_eq!(
        start(InstallationRole::Member, true).await.status(),
        StatusCode::FORBIDDEN
    );
    let callback = cairn_installation::mcps::callback_url(&s).await.unwrap();
    for native in [false, true] {
        let response = start(InstallationRole::Owner, native).await;
        let status = response.status();
        let consent = common::read_json(response).await;
        assert_eq!(status, StatusCode::OK, "{consent}");
        let url = url::Url::parse(consent["url"].as_str().unwrap()).unwrap();
        assert_eq!(url.origin().ascii_serialization(), origin);
        assert_eq!(url.path(), "/authorize");
        let query: HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(query["client_id"], "pre-registered-client");
        assert_eq!(query["resource"], endpoint);
        assert_eq!(query["scope"], "tools:read");
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["code_challenge"].len(), 43);
        assert!(!query["state"].is_empty());
        assert_eq!(query["redirect_uri"], callback);
    }
    provider.kill().await.unwrap();
}

#[tokio::test]
async fn oauth_validates_advertised_and_well_known_resources() {
    for (mode, endpoint_path, expected_resource) in [
        ("advertised", "/mcp", Some("/mcp")),
        ("query", "/mcp?tenant=fixture", Some("/mcp?tenant=fixture")),
        ("root", "/mcp", Some("")),
        ("root-fallback", "/mcp", Some("")),
        ("root-fallback-slash", "/mcp", Some("/")),
        ("root-query", "?tenant=fixture", Some("?tenant=fixture")),
        ("wrong-resource", "/mcp", None),
        ("different-spelling", "/mcp", None),
        ("different-authority", "/mcp", None),
        ("canonical-authority", "/mcp", Some("/mcp")),
        ("401-canonical-authority", "/mcp", Some("/mcp")),
        (
            "401-query",
            "/mcp?tenant=fixture",
            Some("/mcp?tenant=fixture"),
        ),
        ("401-query", "/mcp?tenant=other", None),
        ("401-advertised-bare-origin", "", Some("")),
        ("401-advertised-root-slash", "/", Some("/")),
        ("401-unadvertised-root-slash", "/", Some("/")),
        ("401-unadvertised-root-slash", "", Some("/")),
        (
            "401-unadvertised-root-query",
            "/?tenant=fixture",
            Some("?tenant=fixture"),
        ),
        ("unadvertised-root-bare", "/", Some("")),
        ("401-unadvertised-root-bare", "/", Some("")),
        ("401-unadvertised-root-fallback", "/mcp", Some("")),
        ("401-root-fallback", "/mcp", None),
        ("401-unadvertised-path-slash", "/mcp/", Some("/mcp/")),
        ("401-unadvertised-path-alias", "/mcp/", None),
        ("double-path-slash", "/mcp//", Some("/mcp//")),
        (
            "401-unadvertised-query",
            "/mcp?tenant=fixture",
            Some("/mcp?tenant=fixture"),
        ),
    ] {
        let (mut provider, _stdin, mut output) = oauth_provider(mode);
        let origin = output.next_line().await.unwrap().unwrap();
        let configured_origin = if mode.ends_with("canonical-authority") {
            origin.replace("127.0.0.1", "127.1")
        } else {
            origin.clone()
        };
        let root = TempDir::new().unwrap();
        let s = Service::new(config(&root)).await.unwrap();
        common::relay_fixture::claimed(&s).await.unwrap();
        let item = s
            .mcp_fixture(
                json!({
                    "name": "OAuth metadata fixture",
                    "url": format!("{configured_origin}{endpoint_path}"),
                    "auth": "oauth",
                    "clientId": "pre-registered-client",
                    "allowPrivateNetwork": true,
                }),
                None,
            )
            .await
            .unwrap();
        let id = item["id"].as_str().unwrap();
        let result = s.mcps.connect(&s, id, "metadata-session").await;
        if let Some(resource_path) = expected_resource {
            let consent = result.unwrap_or_else(|error| panic!("{mode}: {error}"));
            let url = url::Url::parse(consent["url"].as_str().unwrap()).unwrap();
            let query: HashMap<_, _> = url.query_pairs().collect();
            assert_eq!(
                query["resource"],
                format!("{origin}{resource_path}"),
                "{mode}"
            );
        } else {
            assert_eq!(
                result.unwrap_err().message,
                "OAuth resource does not match the configured MCP server."
            );
        }
        provider.kill().await.unwrap();
    }
}

fn oauth_provider(
    mode: &str,
) -> (
    tokio::process::Child,
    tokio::process::ChildStdin,
    tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
) {
    let mut provider = tokio::process::Command::new("node")
        .args([
            "--import",
            "tsx",
            "--input-type=module",
            "-e",
            OAUTH_PROVIDER,
            mode,
        ])
        .current_dir(common::repository())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stdin = provider.stdin.take().unwrap();
    let output = BufReader::new(provider.stdout.take().unwrap()).lines();
    (provider, stdin, output)
}

#[tokio::test]
async fn oauth_consent_pkce_callback_replay_and_refresh_use_the_existing_provider() {
    let (mut provider, mut stdin, mut output) = oauth_provider("per-server");
    let origin = output.next_line().await.unwrap().unwrap();
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    let connection = json!({
        "name": "OAuth fixture",
        "url": format!("{origin}/mcp"),
        "auth": "oauth",
        "allowPrivateNetwork": true,
    });
    let item = s.mcp_fixture(connection, None).await.unwrap();
    let id = item["id"].as_str().unwrap();
    let consent = s.mcps.connect(&s, id, "fixture-session").await.unwrap();
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let params = consent_callback(&http, &consent).await;
    assert!(!s.mcps.capture_native_callback(&s, &params).await.unwrap());
    assert!(s.mcps.callback(&s, &params, "wrong-session").await.is_err());
    assert_eq!(
        s.mcps
            .callback(&s, &params, "fixture-session")
            .await
            .unwrap(),
        "connected"
    );
    assert!(
        s.mcps
            .callback(&s, &params, "fixture-session")
            .await
            .is_err()
    );
    let mut command = async |line: &[u8]| {
        stdin.write_all(line).await.unwrap();
        output.next_line().await.unwrap().unwrap()
    };
    assert_eq!(command(b"expire\n").await, "expired");
    let tested = s.mcps.test(&s, id).await.unwrap();
    assert_eq!(
        serde_json::to_value(tested.server.state).unwrap(),
        "connected",
        "{tested:?}"
    );
    let stats: Value = serde_json::from_str(&command(b"stats\n").await).unwrap();
    assert_eq!(stats, json!({ "refreshes": 1, "exchanges": 1 }));
    // A native session can complete OAuth despite an unrelated (or absent) browser cookie.
    let app = router(s.clone()).await.unwrap();
    let mut request = common::request("POST", &format!("/api/mcps/{id}/connect"))
        .body(Body::from(r#"{"native":true}"#))
        .unwrap();
    request
        .extensions_mut()
        .insert(InstallationIdentity::trusted(
            InstallationRole::Owner,
            "native-account",
        ));
    let response = common::send(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let native = common::read_json(response).await;
    let finish = async |account: &str| {
        let mut request = common::request("POST", &format!("/api/mcps/{id}/callback"))
            .body(Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(InstallationIdentity::trusted(
                InstallationRole::Owner,
                account,
            ));
        let response = common::send(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        common::read_json(response).await
    };
    assert_eq!(finish("native-account").await, json!({ "pending": true }));
    let params = consent_callback(&http, &native).await;
    assert!(s.mcps.capture_native_callback(&s, &params).await.unwrap());
    let mut replay = params.clone();
    replay.insert("code".into(), "attacker-replacement".into());
    assert!(s.mcps.capture_native_callback(&s, &replay).await.unwrap());
    assert_eq!(
        finish("another-account").await,
        json!({ "pending": false, "result": "expired" })
    );
    let stats: Value = serde_json::from_str(&command(b"stats\n").await).unwrap();
    assert_eq!(
        stats["exchanges"], 1,
        "Capturing a callback must not exchange credentials"
    );
    assert_eq!(
        finish("native-account").await,
        json!({ "pending": false, "result": "connected" })
    );
    assert!(!s.mcps.capture_native_callback(&s, &params).await.unwrap());
    assert_eq!(finish("native-account").await["result"], "expired");
    // Cancellation is durable: a captured native response can no longer be exchanged.
    let pending = s
        .mcps
        .connect_native(&s, id, "cancel-session")
        .await
        .unwrap();
    let parameters = consent_callback(&http, &pending).await;
    assert!(
        s.mcps
            .capture_native_callback(&s, &parameters)
            .await
            .unwrap()
    );
    let mut cancel = common::request("POST", &format!("/api/mcps/{id}/cancel"))
        .body(Body::empty())
        .unwrap();
    cancel
        .extensions_mut()
        .insert(InstallationIdentity::trusted(
            InstallationRole::Owner,
            "native-account",
        ));
    assert_eq!(common::send(&app, cancel).await.status(), StatusCode::OK);
    assert_eq!(
        s.mcps
            .finish_native_callback(&s, id, "cancel-session")
            .await
            .unwrap()["result"],
        "expired"
    );
    assert!(
        s.mcps
            .server_secrets(&s, id)
            .await
            .unwrap()
            .verifier()
            .is_empty()
    );
    let stats: Value = serde_json::from_str(&command(b"stats\n").await).unwrap();
    assert_eq!(stats["exchanges"], 2);
    stdin.write_all(b"stop\n").await.unwrap();
    drop(stdin);
    if tokio::time::timeout(Duration::from_secs(2), provider.wait())
        .await
        .is_err()
    {
        provider.kill().await.unwrap();
    }
}

#[tokio::test]
async fn current_mcp_sql_roundtrips_selections_and_keeps_credentials_encrypted() {
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    let saved = s
        .mcp_fixture(
            json!({
                "name":"Command fixture",
                "transport":"stdio",
                "command":"node",
                "args":["server.js","","one\ntwo"],
                "enabledTools":[],
                "env":{"TOKEN":"synthetic-private-value"}
            }),
            None,
        )
        .await
        .unwrap();
    let id = saved["id"].as_str().unwrap().to_owned();
    let server = s.store.mcp_server(&id).await.unwrap().unwrap();
    assert_eq!(server.args, vec!["server.js", "", "one\ntwo"]);
    assert_eq!(server.enabled_tools, Some(vec![]));
    assert!(s.store.get("mcps", &id).await.unwrap().is_none());
    assert!(s.store.put("mcps", saved.clone()).await.is_err());
    let key = id.clone();
    s.store
        .read(move |db| {
            let bytes = db.mcp_credentials(&key)?.unwrap();
            assert!(
                !bytes
                    .windows(b"synthetic-private-value".len())
                    .any(|part| part == b"synthetic-private-value")
            );
            Ok(())
        })
        .await
        .unwrap();
    let key = id.clone();
    assert!(
        s.store
            .transaction(move |db| {
                db.0.execute("UPDATE mcp_servers SET enabled=2 WHERE id=?", [key])?;
                Ok(())
            })
            .await
            .is_err()
    );
    let reopened = cairn_installation::store::Store::open(&s.config.data_dir).unwrap();
    assert_eq!(reopened.mcp_server(&id).await.unwrap().unwrap(), server);
    assert_eq!(reopened.mcp_servers().await.unwrap(), vec![server]);
    s.mcps.disconnect(&s, &id, true).await.unwrap();
    assert!(reopened.mcp_server(&id).await.unwrap().is_none());
    assert!(
        reopened
            .read(move |db| Ok(db.mcp_credentials(&id)?.is_none()))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn public_questionnaire_answers_preserve_choices_comments_and_withdrawal_authority() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let (s, origin, server) = served(&root).await;
    let token = common::relay_fixture::grant(&s, &["read", "run"]).await;
    let reader = common::relay_fixture::grant(&s, &["read"]).await;
    let mcp = Mcp {
        http: reqwest::Client::new(),
        endpoint: format!("{origin}/mcp"),
        token,
    };
    let reader = Mcp {
        http: reqwest::Client::new(),
        endpoint: format!("{origin}/mcp"),
        token: reader,
    };
    let (chat, run) = s
        .chat_run_fixture(MAIN_AGENT_ID, None, "Ask about platforms")
        .await
        .unwrap();
    let chat_id = chat["id"].as_str().unwrap().to_owned();
    let question = "e".repeat(64);
    s.question_receive(
        run["id"].as_str().unwrap(),
        json!({
            "id": question,
            "blocking": false,
            "fields": [
                {
                    "id": "platforms",
                    "title": "Which platforms?",
                    "mode": "multiple",
                    "minChoices": 2,
                    "maxChoices": 2,
                    "options": [
                        {
                            "id": "android",
                            "label": "Android",
                        },
                        {
                            "id": "web",
                            "label": "Web",
                        },
                    ],
                },
            ],
        }),
    )
    .await
    .unwrap();
    let listed = mcp
        .call(
            "list_chat_questions",
            json!({
                "chatId": chat_id,
            }),
        )
        .await;
    assert_eq!(
        result(&listed)["questions"][0]["fields"][0]["mode"],
        "multiple"
    );
    let invalid = mcp
        .call(
            "answer_chat_question",
            json!({
                "chatId": chat_id,
                "questionId": question,
                "answer": {
                    "id": uuid::Uuid::new_v4(),
                    "answers": {
                        "platforms": {
                            "selected": [
                                "android",
                            ],
                            "comment": "Android first",
                        },
                    },
                },
            }),
        )
        .await;
    assert_eq!(invalid["result"]["isError"], true);
    let input = json!({
        "chatId": chat_id,
        "questionId": question,
        "answer": {
            "id": uuid::Uuid::new_v4(),
            "answers": {
                "platforms": {
                    "selected": [
                        "android",
                        "web",
                    ],
                    "comment": "Android first",
                },
            },
        },
    });
    let answered = mcp.call("answer_chat_question", input.clone()).await;
    assert_eq!(result(&answered)["status"], "answering", "{answered}");
    let repeated = mcp.call("answer_chat_question", input).await;
    assert_eq!(result(&answered), result(&repeated));
    let detail = s.chat_detail(&chat_id).await.unwrap();
    assert_eq!(detail["messages"].as_array().unwrap().len(), 2);
    assert_eq!(
        detail["messages"][1]["answers"]["platforms"],
        json!({
            "selected": [
                "android",
                "web",
            ],
            "comment": "Android first",
        })
    );
    let pending = "f".repeat(64);
    s.question_receive(
        run["id"].as_str().unwrap(),
        json!({
            "id": pending,
            "blocking": false,
            "fields": [
                {
                    "id": "note",
                    "title": "Anything else?",
                },
            ],
        }),
    )
    .await
    .unwrap();
    let args = json!({
        "chatId": chat_id,
        "questionId": pending,
    });
    let forbidden = reader.call("cancel_chat_question", args.clone()).await;
    assert!(forbidden["error"].is_object() || forbidden["result"]["isError"] == true);
    let withdrawn = mcp.call("cancel_chat_question", args.clone()).await;
    assert_eq!(result(&withdrawn)["status"], "cancelled", "{withdrawn}");
    assert_eq!(
        result(&mcp.call("cancel_chat_question", args).await)["status"],
        "cancelled"
    );
    assert_eq!(
        s.chat_detail(&chat_id).await.unwrap()["messages"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    server.abort();
}
