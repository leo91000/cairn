use crate::common::run_fixture::DbRunFixture;
use crate::common::run_fixture::RunFixture;
use common::AgentFixture;
use common::ChatRunFixture;
use common::ProjectFixture;
use common::StoreAgentFixture;

mod common;

use cairn_installation::plugins::run_credentials::RunCredentials;
use cairn_installation::{
    config::{Config, MAIN_AGENT_ID, id},
    execution, outcome, project_git, project_workspaces, run_output,
    run_status::RunStatus,
    runs::RunChanges,
    service::{Service, covers},
    validation::text,
};
use common::reconfigure;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::TempDir;

/// A service with two local projects, `First` and `Second`, and a remote runner.
async fn fixture() -> (TempDir, Arc<Service>, Vec<Value>) {
    let root = TempDir::new().unwrap();
    common::managed_codex_home(&root.path().join("home"));
    let s = Service::new(Config {
        concurrency: 2,
        runner_url: "http://runner:4311".into(),
        ..common::config(root.path())
    })
    .await
    .unwrap();
    let mut projects = Vec::new();
    for name in ["First", "Second"] {
        let path = root.path().join(name);
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("hello"), name).unwrap();
        projects.push(
            s.project_fixture(json!({ "name": name, "path": path }), None)
                .await
                .unwrap(),
        );
    }
    (root, s, projects)
}

/// Admits a conversation and returns its linked run.
async fn run(s: &Service, project: Value, agent: &str) -> (Value, Value) {
    s.chat_run_fixture(agent, project.as_str(), "Hello")
        .await
        .unwrap()
}

async fn patch_run(s: &Service, run: &Value, patch: Value) {
    s.store
        .change_run_fixture(text(run, "chatId"), patch)
        .await
        .unwrap();
}

/// Marks `run` running and returns the MCP token of its grant.
async fn running_run_token(s: &Arc<Service>, run: &Value) -> String {
    patch_run(s, run, json!({ "status": RunStatus::Running })).await;
    run_token(s, run).await
}

async fn run_token(s: &Arc<Service>, run: &Value) -> String {
    let config = s.mcps.run_configuration(s, run).await.unwrap();
    text(&config["env"], "CAIRN_MCP_RUN_TOKEN").to_owned()
}

fn run_home(s: &Service, run: &Value) -> PathBuf {
    s.config
        .data_dir
        .join("runs")
        .join(text(run, "chatId"))
        .join("home")
}

/// An agent restricted to no project, skill or MCP.
fn restricted_agent(name: &str) -> Value {
    json!({
        "name": name,
        "access": { "projects": [], "skills": [], "mcps": [] },
    })
}

#[tokio::test]
async fn empty_start_does_not_touch_unselected_repositories_and_selected_start_loads_only_one() {
    let (_root, s, projects) = fixture().await;
    let (_, mut empty) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    // An unavailable, unneeded repository must not prevent a simple chat starting.
    std::fs::remove_dir_all(text(&projects[1], "path")).unwrap();
    let prepared = execution::prepare(&empty, &s.config, &RunCredentials::default(), None, None)
        .await
        .unwrap();
    assert_eq!(prepared["workspaces"], json!([]));
    assert_eq!(
        std::fs::read_dir(text(&prepared, "cwd")).unwrap().count(),
        0
    );
    empty["isolated"] = true.into();
    let prompt = run_output::prompt(&empty, true);
    assert!(prompt.contains("open_project"));
    assert!(prompt.contains("self-contained HTML"));
    // Completion is implicit (ADR-0099): agents report only blocked work.
    assert!(prompt.contains("A turn without a blocked report counts as completed"));
    assert!(prompt.contains("cairn_workspace.report_outcome with blocked"));
    assert!(
        !prompt.contains(text(&projects[0], "path")),
        "host paths must not be advertised as guest workspaces"
    );
    empty["chatExecution"] = json!({ "plan": true });
    let plan_prompt = run_output::prompt(&empty, true);
    assert!(plan_prompt.contains("Plan turns cannot import project files"));
    assert!(!plan_prompt.contains("call cairn_workspace.open_project"));
    assert!(!plan_prompt.contains("self-contained HTML"));
    std::fs::create_dir(text(&projects[1], "path")).unwrap();
    let (_, selected) = run(&s, projects[0]["id"].clone(), MAIN_AGENT_ID).await;
    let prepared = execution::prepare(&selected, &s.config, &RunCredentials::default(), None, None)
        .await
        .unwrap();
    assert_eq!(prepared["workspaces"].as_array().unwrap().len(), 1);
    assert_eq!(prepared["workspaces"][0]["projectId"], projects[0]["id"]);
    assert_eq!(project_workspaces::catalog(&selected).len(), 2);
    let plan = run_output::chat_plan(
        &selected,
        &prepared,
        Path::new("/tmp"),
        &json!({ "args": [] }),
        None,
    )
    .unwrap();
    assert!(
        plan["writableRoots"]
            .as_array()
            .unwrap()
            .contains(&prepared["projectRoot"])
    );
}

#[tokio::test]
async fn managed_resume_does_not_depend_on_unopened_project_sources() {
    for backend in ["firecracker", "native"] {
        for selected in [false, true] {
            let (_root, s, projects) = fixture().await;
            let project = if selected {
                projects[0]["id"].clone()
            } else {
                Value::Null
            };
            let (_, mut run) = run(&s, project, MAIN_AGENT_ID).await;
            run["snapshot"]["agent"]["access"]["backend"] = backend.into();
            let prepared =
                execution::prepare(&run, &s.config, &RunCredentials::default(), None, None)
                    .await
                    .unwrap();
            assert_eq!(prepared["backend"], backend);
            assert_eq!(
                prepared["workspaces"].as_array().unwrap().len(),
                usize::from(selected)
            );
            let working_file = Path::new(text(&prepared, "cwd")).join("retained-untracked");
            std::fs::write(&working_file, b"retained native or VM work").unwrap();
            // This authorized repository was never opened. Its removal must not
            // prevent continuing the private working tree or an empty conversation.
            std::fs::remove_dir_all(text(&projects[1], "path")).unwrap();
            if !selected {
                std::fs::remove_dir_all(text(&projects[0], "path")).unwrap();
            }
            let restored = execution::restore(
                &run,
                prepared.clone(),
                &s.config,
                &RunCredentials::default(),
            )
            .await
            .unwrap();
            assert_eq!(restored, prepared);
            assert_eq!(
                std::fs::read(&working_file).unwrap(),
                b"retained native or VM work"
            );
            if selected {
                // Keep the existing location check for an actually opened project.
                std::fs::remove_dir_all(text(&projects[0], "path")).unwrap();
                assert!(
                    execution::restore(&run, restored, &s.config, &RunCredentials::default())
                        .await
                        .is_err()
                );
                assert!(working_file.exists());
            }
        }
    }
}

#[test]
fn access_covers_unchanged_or_wider_grants_but_not_reduced_ones() {
    let agent = |access: Value| json!({ "id": "agent", "access": access });
    let granted = agent(json!({
        "projects": ["a"],
        "skills": null,
        "mcps": ["m"],
        "mcpTools": { "m": ["read"] },
        "sandbox": "workspace-write",
        "nodes": ["laptop"],
    }));
    let same = agent(json!({
        "projects": ["a"],
        "mcps": ["m"],
        "mcpTools": { "m": ["read"] },
        "sandbox": "workspace-write",
        "nodes": null,
    }));
    assert!(covers(&same, &granted));
    let wider = agent(json!({
        "projects": ["a", "b"],
        "mcps": null,
        "mcpTools": {},
        "sandbox": "yolo",
    }));
    assert!(covers(&wider, &granted));

    let reductions = [
        ("projects", json!(["b"])),
        ("skills", json!([])),
        ("mcps", json!([])),
        ("mcpTools", json!({ "m": [] })),
        ("sandbox", json!("read-only")),
    ];
    for (key, value) in reductions {
        let mut reduced = same.clone();
        reduced["access"][key] = value;
        assert!(!covers(&reduced, &granted), "{key}");
    }
}

#[tokio::test]
async fn scoped_access_rejects_other_projects_expired_grants_and_reduced_permissions() {
    let (_root, s, projects) = fixture().await;
    let mut restricted = restricted_agent("Restricted");
    restricted["access"]["projects"] = json!([projects[0]["id"]]);
    restricted["access"]["sandbox"] = "read-only".into();
    let agent = s.agent_fixture(restricted, None).await.unwrap();
    let (_, run) = run(&s, Value::Null, text(&agent, "id")).await;
    patch_run(&s, &run, json!({ "status": RunStatus::Running })).await;
    let config = s.mcps.run_configuration(&s, &run).await.unwrap();
    assert!(config["codexConfig"].get("cairn_workspace").is_some());
    let token = text(&config["env"], "CAIRN_MCP_RUN_TOKEN");
    assert_eq!(
        s.projects
            .open(&s, token, text(&projects[1], "id"))
            .await
            .unwrap_err()
            .status,
        403
    );
    // Wider access and settings older versions saved do not revoke the run's grant.
    let mut widened = agent.clone();
    widened["access"]["projects"] = json!([projects[0]["id"], projects[1]["id"]]);
    widened["access"]["sandbox"] = "workspace-write".into();
    s.store.put_agent_fixture(widened).await.unwrap();
    project_workspaces::authorize(&s, token).await.unwrap();
    let mut changed = agent.clone();
    changed["access"]["projects"] = json!([]);
    s.store.put_agent_fixture(changed).await.unwrap();
    assert_eq!(
        project_workspaces::authorize(&s, token)
            .await
            .unwrap_err()
            .status,
        403
    );
    s.mcps.revoke_run(&s, text(&run, "chatId")).await.unwrap();
    assert_eq!(
        project_workspaces::authorize(&s, token)
            .await
            .unwrap_err()
            .status,
        401
    );
}

#[tokio::test]
async fn open_imports_once_reuses_seed_and_restores_loaded_catalog_without_checkpoint_races() {
    let (_root, mut service, projects) = fixture().await;
    let calls = Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
    let requests = calls.clone();
    let router = axum::Router::new().fallback(axum::routing::post(
        move |axum::Json(value): axum::Json<Value>| {
            let requests = requests.clone();
            async move {
                let mut requests = requests.lock().await;
                requests.push(value);
                axum::Json(json!({ "ok": true, "reused": requests.len() > 1 }))
            }
        },
    ));
    let (listener, address) = common::bind().await;
    reconfigure(&mut service, |config| {
        config.runner_url = format!("http://{address}");
    })
    .await;
    let server = common::serve(listener, router);
    let s = &service;
    let (_, run) = run(s, Value::Null, MAIN_AGENT_ID).await;
    let prepared = execution::prepare(&run, &s.config, &RunCredentials::default(), None, None)
        .await
        .unwrap();
    patch_run(
        s,
        &run,
        json!({ "status": RunStatus::Running, "workspaces": [] }),
    )
    .await;
    common::set_checkpoint(
        &s.store,
        text(&run, "chatId"),
        json!({ "runnerId": id(), "prepared": prepared }),
    )
    .await;
    let token = &run_token(s, &run).await;
    let project_id = text(&projects[0], "id");
    let (a, b) = tokio::join!(
        s.projects.open(s, token, project_id),
        s.projects.open(s, token, project_id)
    );
    assert!(a.is_ok() && b.is_ok());
    let a = a.unwrap();
    assert_eq!(a["path"], b.unwrap()["path"]);
    std::fs::write(
        Path::new(text(&projects[0], "path")).join("hello"),
        "changed upstream",
    )
    .unwrap();
    let again = s.projects.open(s, token, project_id).await.unwrap();
    assert_eq!(again["reused"], true);
    assert_eq!(
        std::fs::read_to_string(Path::new(text(&again, "path")).join("hello")).unwrap(),
        "First"
    );
    let saved = s.store.run(text(&run, "chatId")).await.unwrap();
    assert_eq!(saved["workspaces"].as_array().unwrap().len(), 1);
    let restored = execution::restore(&saved, prepared, &s.config, &RunCredentials::default())
        .await
        .unwrap();
    assert_eq!(restored["workspaces"], saved["workspaces"]);
    assert_eq!(calls.lock().await.len(), 3);
    server.abort();
}

#[tokio::test]
async fn open_reports_import_timeout_and_retries_with_the_preserved_seed() {
    use axum::{
        Json,
        body::{Body, Bytes},
        extract::Path as RoutePath,
        http::StatusCode,
        response::IntoResponse,
        routing::post,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    // None returns successful headers but stalls the body until the caller's
    // own deadline, rather than returning a timeout status from the node.
    for failure in [
        Some(StatusCode::GATEWAY_TIMEOUT),
        Some(StatusCode::SERVICE_UNAVAILABLE),
        None,
    ] {
        let (_root, mut service, projects) = fixture().await;
        let (_, run) = run(&service, Value::Null, MAIN_AGENT_ID).await;
        let project = text(&projects[0], "id").to_owned();
        let attempt = id();
        let credential = execution::secret(&service.config.data_dir, "runner-secret")
            .await
            .unwrap();
        let expected = (attempt.clone(), project.clone(), run["chatId"].clone());
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = calls.clone();
        let reading_body = Arc::new(tokio::sync::Notify::new());
        let body_entered = reading_body.clone();
        let router = axum::Router::new().route(
            "/runs/{attempt}/projects/{project}",
            post(
                move |headers: axum::http::HeaderMap,
                      RoutePath((attempt, project)): RoutePath<(String, String)>,
                      Json(body): Json<Value>| {
                    let expected = expected.clone();
                    let credential = credential.clone();
                    let observed = observed.clone();
                    let body_entered = body_entered.clone();
                    async move {
                        assert_eq!(headers["authorization"], format!("Bearer {credential}"));
                        assert_eq!((attempt, project), (expected.0, expected.1));
                        assert_eq!(body["runId"], expected.2);
                        assert_eq!(body["source"], body["target"]);
                        if observed.fetch_add(1, Ordering::SeqCst) == 0 {
                            if let Some(status) = failure {
                                (status, Json(json!({ "error": "fixture import failed" })))
                                    .into_response()
                            } else {
                                Body::from_stream(futures_util::stream::once(async move {
                                    body_entered.notify_one();
                                    std::future::pending::<std::io::Result<Bytes>>().await
                                }))
                                .into_response()
                            }
                        } else {
                            Json(json!({ "ok": true, "reused": true })).into_response()
                        }
                    }
                },
            ),
        );
        let (listener, address) = common::bind().await;
        reconfigure(&mut service, |config| {
            config.runner_url = format!("http://{address}");
        })
        .await;
        let server = common::serve(listener, router);
        let prepared = execution::prepare(
            &run,
            &service.config,
            &RunCredentials::default(),
            None,
            None,
        )
        .await
        .unwrap();
        patch_run(
            &service,
            &run,
            json!({ "status": RunStatus::Running, "workspaces": [] }),
        )
        .await;
        let token = run_token(&service, &run).await;
        common::set_checkpoint(
            &service.store,
            text(&run, "chatId"),
            json!({ "runnerId": attempt, "prepared": prepared }),
        )
        .await;

        let (opening_service, opening_token, opening_project) =
            (service.clone(), token.clone(), project.clone());
        let opening = tokio::spawn(async move {
            opening_service
                .projects
                .open(&opening_service, &opening_token, &opening_project)
                .await
        });
        if failure.is_none() {
            tokio::time::timeout(std::time::Duration::from_secs(10), reading_body.notified())
                .await
                .unwrap();
            tokio::time::pause();
            tokio::time::advance(std::time::Duration::from_secs(301)).await;
            tokio::time::resume();
        }
        let error = opening.await.unwrap().unwrap_err();
        if failure != Some(StatusCode::SERVICE_UNAVAILABLE) {
            assert_eq!(error.status, 504);
            assert!(error.message.contains("timed out"));
        } else {
            assert_eq!(error.status, 503);
            assert!(error.message.contains("execution node could not import"));
        }
        assert!(!error.message.contains("run is active"));
        let saved = service.store.run(text(&run, "chatId")).await.unwrap();
        assert!(saved["workspaces"].as_array().unwrap().is_empty());
        let seed = Path::new(text(&prepared, "projectRoot")).join(&project);
        assert_eq!(
            std::fs::read_to_string(seed.join("hello")).unwrap(),
            "First"
        );
        std::fs::write(
            Path::new(text(&projects[0], "path")).join("hello"),
            "upstream changed",
        )
        .unwrap();

        let opened = service
            .projects
            .open(&service, &token, &project)
            .await
            .unwrap();
        assert_eq!(opened["reused"], true);
        assert_eq!(
            std::fs::read_to_string(seed.join("hello")).unwrap(),
            "First"
        );
        let saved = service.store.run(text(&run, "chatId")).await.unwrap();
        assert_eq!(saved["workspaces"].as_array().unwrap().len(), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        server.abort();
    }
}

#[tokio::test]
async fn delivered_message_retains_its_original_submission_timestamp() {
    let (_root, s, _) = fixture().await;
    let chat = s
        .chat_create(json!({ "agentId": MAIN_AGENT_ID }))
        .await
        .unwrap();
    let chat_id = text(&chat, "id");
    let message = s
        .chat_send(chat_id, json!({ "id": id(), "text": "Hello" }))
        .await
        .unwrap();
    s.chat_tick(&HashSet::new()).await.unwrap();
    let chat = s.chat_detail(chat_id).await.unwrap();
    let run = &chat["execution"];
    s.chat_acknowledge(text(run, "chatId"), text(&message, "id"))
        .await
        .unwrap();
    let run_id = text(run, "chatId").to_owned();
    let events = s
        .store
        .read(move |db| db.events_fixture(&run_id, 0, 100))
        .await
        .unwrap();
    let event = events.iter().find(|e| e["type"] == "chat.user").unwrap();
    assert_eq!(event["payload"]["createdAt"], message["createdAt"]);
}

#[tokio::test]
async fn builtin_mcp_endpoint_exposes_scoped_workspace_tools_and_checks_the_run_grant() {
    let (_root, mut s, _) = fixture().await;
    let (listener, address) = common::bind().await;
    let url = format!("http://{address}");
    reconfigure(&mut s, |config| config.public_url = url.clone()).await;
    let router = cairn_installation::http::router(s.clone()).await.unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let (_, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    let token = &running_run_token(&s, &run).await;
    let client = reqwest::Client::new();
    let endpoint = format!("{url}/mcp-workspace");
    for version in [
        cairn_installation::mcp_client::LEGACY,
        cairn_installation::mcp_client::MODERN,
    ] {
        let negotiation = if version == cairn_installation::mcp_client::MODERN {
            "server/discover"
        } else {
            "initialize"
        };
        let mut status_schema = Value::Null;
        for (method, params) in [
            (negotiation, json!({ "protocolVersion": version })),
            ("tools/list", json!({})),
            (
                "tools/call",
                json!({ "name": "exclusive_status", "arguments": {} }),
            ),
        ] {
            let response = client
                .post(&endpoint)
                .bearer_auth(token)
                .header("mcp-protocol-version", version)
                .header("mcp-method", method)
                .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
                .send()
                .await
                .unwrap();
            assert!(response.status().is_success());
            assert_eq!(response.headers()["cache-control"], "no-store");
            let value: Value = response.json().await.unwrap();
            assert!(value["error"].is_null(), "{value}");
            if method == "tools/list" {
                // Plugin tools such as 1Password's appear only for agents granted an instance.
                let tools = value["result"]["tools"].as_array().unwrap();
                assert_eq!(tools.len(), 17);
                assert!(tools.iter().any(|tool| tool["name"] == "start_job"));
                assert!(tools.iter().any(|tool| tool["name"] == "keep_environment"));
                assert!(
                    !tools
                        .iter()
                        .any(|tool| tool["name"] == "onepassword" || tool["name"] == "sleep")
                );
                for name in [
                    "ask_questions",
                    "wait_for",
                    "acquire_exclusive",
                    "release_exclusive",
                    "exclusive_status",
                    "renew_exclusive",
                ] {
                    assert!(tools.iter().any(|tool| tool["name"] == name));
                }
                assert_eq!(value["result"]["tools"][2]["name"], "list_nodes");
                assert_eq!(value["result"]["tools"][1]["name"], "publish_artifact");
                assert_eq!(value["result"]["tools"][0]["name"], "open_project");
                for tool in tools {
                    if let Some(schema) = tool.get("outputSchema") {
                        // A legacy MCP Tool accepts only an object output-schema root.
                        // Validate the complete returned catalogue, not a hand-built descriptor.
                        assert_eq!(schema["type"], "object", "{version}: {tool}");
                    }
                }
                status_schema = tools
                    .iter()
                    .find(|tool| tool["name"] == "exclusive_status")
                    .unwrap()["outputSchema"]
                    .clone();
            } else if method == "tools/call" {
                assert_ne!(value["result"]["isError"], true, "{value}");
                let structured = &value["result"]["structuredContent"];
                assert_eq!(
                    structured,
                    &json!({ "reservations": [] }),
                    "{version}: {value}"
                );
                let validator = jsonschema::validator_for(&status_schema).unwrap();
                assert!(validator.is_valid(structured), "{version}: {value}");
            }
        }
    }
    s.mcps.revoke_run(&s, text(&run, "chatId")).await.unwrap();
    let response = client
        .post(endpoint)
        .bearer_auth(token)
        .json(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    server.abort();
}

/// Sends one JSON-RPC request to the built-in workspace MCP.
async fn workspace_rpc(s: &Arc<Service>, token: &str, method: &str, params: Value) -> Value {
    let app = cairn_installation::http::router(s.clone()).await.unwrap();
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let request = common::request("POST", "/mcp-workspace")
        .header("authorization", format!("Bearer {token}"))
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    common::read_json(common::send(&app, request).await).await
}

fn tool_names(listing: &Value) -> Vec<String> {
    let mut names = listing["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| text(tool, "name").to_owned())
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[tokio::test]
async fn an_agent_keeps_its_environment_within_the_deadline_once_per_call() {
    let (_root, s, _) = fixture().await;
    let (chat, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    patch_run(&s, &run, json!({ "status": RunStatus::Running })).await;
    let run = s.store.run(text(&run, "chatId")).await.unwrap();
    let chat_id = text(&chat, "id").to_owned();
    let token = run_token(&s, &run).await;
    let call = |arguments: Value| {
        let (s, token) = (s.clone(), token.clone());
        async move {
            workspace_rpc(
                &s,
                &token,
                "tools/call",
                json!({ "name": "keep_environment", "arguments": arguments }),
            )
            .await
        }
    };

    // No environment runs yet: nothing can be kept.
    let early = call(json!({ "durationSeconds": 60, "reason": "Postgres" })).await;
    assert_eq!(early["result"]["isError"], true, "{early}");

    // In its first turn the environment is not held yet: its runner plan carries
    // the fixed deadline.
    let deadline = cairn_installation::config::now() + 600_000;
    common::set_checkpoint(&s.store, &chat_id, json!({ "runnerId": "environment" })).await;
    let plans = s.config.data_dir.join("runner-plans");
    std::fs::create_dir_all(&plans).unwrap();
    std::fs::write(
        plans.join("environment.json"),
        json!({ "expires": deadline }).to_string(),
    )
    .unwrap();
    for invalid in [
        json!({ "durationSeconds": 60 }),
        json!({ "durationSeconds": -1, "reason": "Postgres" }),
        json!({ "durationSeconds": 46_801, "reason": "Postgres" }),
        json!({ "durationSeconds": 60, "reason": "" }),
        json!({ "durationSeconds": 60, "reason": "Postgres", "until": 1 }),
    ] {
        let refused = call(invalid.clone()).await;
        assert_eq!(refused["result"]["isError"], true, "{invalid}: {refused}");
    }
    assert!(
        s.store
            .kv(&format!("environment-keep:{chat_id}"))
            .await
            .unwrap()
            .is_none()
    );

    // A request past the fixed deadline is cut to it, never extending it.
    let kept =
        call(json!({ "durationSeconds": 46_800, "reason": "Postgres for the review" })).await;
    assert_ne!(kept["result"]["isError"], true, "{kept}");
    let answer = &kept["result"]["structuredContent"];
    assert_eq!(answer["kept"], true, "{kept}");
    assert_eq!(answer["limitedByDeadline"], true);
    let view = s
        .store
        .kv(&format!("environment-keep:{chat_id}"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(view["until"], deadline);
    assert_eq!(view["reason"], "Postgres for the review");

    // The same call identity with other arguments is refused; the keep is unchanged.
    let changed = call(json!({ "durationSeconds": 30, "reason": "Postgres for the review" })).await;
    assert_eq!(changed["result"]["isError"], true, "{changed}");
    let retried =
        call(json!({ "durationSeconds": 46_800, "reason": "Postgres for the review" })).await;
    assert_eq!(retried["result"]["structuredContent"], *answer);
    let unchanged = s
        .store
        .kv(&format!("environment-keep:{chat_id}"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unchanged["until"], deadline);
}

#[tokio::test]
async fn a_read_only_turn_cannot_keep_its_environment() {
    let (_root, s, _) = fixture().await;
    let mut reader = restricted_agent("Reader");
    reader["access"]["sandbox"] = "read-only".into();
    let agent = s.agent_fixture(reader, None).await.unwrap();
    let (chat, run) = run(&s, Value::Null, text(&agent, "id")).await;
    patch_run(&s, &run, json!({ "status": RunStatus::Running })).await;
    let run = s.store.run(text(&run, "chatId")).await.unwrap();
    let chat_id = text(&chat, "id").to_owned();
    common::set_checkpoint(&s.store, &chat_id, json!({ "runnerId": "environment" })).await;
    let token = run_token(&s, &run).await;
    let refused = workspace_rpc(
        &s,
        &token,
        "tools/call",
        json!({
            "name": "keep_environment",
            "arguments": { "durationSeconds": 60, "reason": "Postgres" },
        }),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(
        refused.to_string().contains("writable execution turn"),
        "{refused}"
    );
    assert!(
        s.store
            .kv(&format!("environment-keep:{chat_id}"))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn plan_turns_list_and_call_only_workspace_tools_without_effects() {
    let (_root, s, _) = fixture().await;
    let (chat, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    let planning = json!({ "messageId": "plan-message", "text": "Plan", "plan": true });
    patch_run(
        &s,
        &run,
        json!({ "status": RunStatus::Running, "chatExecution": planning }),
    )
    .await;
    let run = s.store.run(text(&run, "chatId")).await.unwrap();
    let token = run_token(&s, &run).await;

    let listing = workspace_rpc(&s, &token, "tools/list", json!({})).await;
    assert_eq!(
        tool_names(&listing),
        [
            "ask_questions",
            "exclusive_status",
            "list_nodes",
            "pending_questions",
            "withdraw_question"
        ]
    );
    for (name, arguments) in [
        ("open_project", json!({ "projectId": id() })),
        ("publish_artifact", json!({ "path": "result.md" })),
        ("wait_for", json!({ "delay": 60 })),
        (
            "report_outcome",
            json!({ "status": "completed", "reason": "Done" }),
        ),
        (
            "update_goal",
            json!({ "status": "complete", "reason": "Done", "evidence": ["Tests pass"] }),
        ),
        ("acquire_exclusive", json!({})),
        (
            "keep_environment",
            json!({ "durationSeconds": 60, "reason": "Postgres" }),
        ),
        ("onepassword", json!({})),
        (
            "live_session",
            json!({"action": "create", "kind": "browser"}),
        ),
    ] {
        let response = workspace_rpc(
            &s,
            &token,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
        .await;
        assert_eq!(response["result"]["isError"], true, "{name}: {response}");
        assert!(
            response.to_string().contains("plan turn"),
            "{name}: {response}"
        );
    }
    let pending = workspace_rpc(
        &s,
        &token,
        "tools/call",
        json!({ "name": "pending_questions", "arguments": {} }),
    )
    .await;
    assert!(!pending.to_string().contains("plan turn"), "{pending}");

    // A plan turn can ask the user; the answer continues the plan, never implementation.
    let chat_id = text(&chat, "id").to_owned();
    let ask = |request: &str| {
        json!({
            "name": "ask_questions",
            "arguments": {
                "requestId": request,
                "questions": [{ "id": "scope", "title": "Which scope?", "options": [{ "id": "web", "label": "Web" }] }],
            },
        })
    };
    let answer = |s: Arc<Service>, question: &str| {
        let (chat_id, question) = (chat_id.clone(), question.to_owned());
        async move {
            let id = id();
            s.question_answer(
                &chat_id,
                &question,
                json!({ "id": id, "answers": { "scope": { "selected": ["web"] } } }),
            )
            .await
            .unwrap();
            let detail = s.chat_detail(&chat_id).await.unwrap();
            detail["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|message| message["id"] == id.as_str())
                .unwrap()
                .clone()
        }
    };
    let asked = workspace_rpc(&s, &token, "tools/call", ask(&id().to_string())).await;
    assert_ne!(asked["result"]["isError"], true, "{asked}");
    let later = workspace_rpc(&s, &token, "tools/call", ask(&id().to_string())).await;
    let during = answer(
        s.clone(),
        text(&asked["result"]["structuredContent"], "questionId"),
    )
    .await;
    assert_eq!(during["plan"], true);
    assert_eq!(during["mode"], "steer");
    // Once a turn that can change files runs, the answer waits for its own plan turn.
    let ordinary = json!({ "messageId": "ordinary-message", "text": "Implement" });
    patch_run(&s, &run, json!({ "chatExecution": ordinary })).await;
    // Reopen the real database through a new service before answering.
    let restarted = Service::new(s.config.clone()).await.unwrap();
    let after = answer(
        restarted,
        text(&later["result"]["structuredContent"], "questionId"),
    )
    .await;
    assert_eq!(after["plan"], true);
    assert_eq!(after["mode"], "queue");
    // A question asked by a turn that can change files keeps an ordinary answer.
    let current = s.store.run(text(&run, "chatId")).await.unwrap();
    let ordinary_token = run_token(&s, &current).await;
    let asked = workspace_rpc(&s, &ordinary_token, "tools/call", ask(&id().to_string())).await;
    assert_ne!(asked["result"]["isError"], true, "{asked}");
    let plain = answer(
        s.clone(),
        text(&asked["result"]["structuredContent"], "questionId"),
    )
    .await;
    assert!(plain.get("plan").is_none(), "{plain}");
    assert_eq!(plain["mode"], "steer");

    // The next turn's grant offers the whole catalog again.
    let next = json!({ "messageId": "next-message", "text": "Implement", "afterPlan": true });
    patch_run(&s, &run, json!({ "chatExecution": next })).await;
    let run = s.store.run(text(&run, "chatId")).await.unwrap();
    let token = run_token(&s, &run).await;
    let listing = workspace_rpc(&s, &token, "tools/list", json!({})).await;
    assert_eq!(tool_names(&listing).len(), 17);
    assert!(tool_names(&listing).contains(&"start_job".to_owned()));
    assert!(tool_names(&listing).contains(&"keep_environment".to_owned()));
}

#[tokio::test]
async fn seed_cleanup_does_not_follow_repository_symlinks_outside_its_private_copy() {
    let (root, s, projects) = fixture().await;
    let (_, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    let prepared = execution::prepare(&run, &s.config, &RunCredentials::default(), None, None)
        .await
        .unwrap();
    let outside = root.path().join("outside");
    std::fs::create_dir_all(outside.join("skills")).unwrap();
    std::fs::write(outside.join("skills/keep"), "host file").unwrap();
    let source = Path::new(text(&projects[0], "path"));
    std::fs::remove_dir_all(source.join(".agents")).unwrap();
    std::os::unix::fs::symlink(&outside, source.join(".agents")).unwrap();
    std::os::unix::fs::symlink(&outside, source.join(".codex")).unwrap();
    let entry = execution::project_seed(
        &run,
        &projects[0],
        &s.config,
        Path::new(text(&prepared, "projectRoot")),
        &RunCredentials::default(),
    )
    .await
    .unwrap();
    assert!(outside.join("skills/keep").exists());
    assert!(!Path::new(text(&entry, "path")).join(".agents").exists());
    assert!(!Path::new(text(&entry, "path")).join(".codex").exists());
}

/// Runs `git` in `directory` with a fixture identity and returns its trimmed output.
fn git(directory: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}

async fn archive_seed(s: &Service, project: &Value, root: &Path) -> PathBuf {
    std::fs::create_dir(root).unwrap();
    let run = json!({
        "id": id(),
        "snapshot": { "agent": { "access": { "backend": "native" } } },
    });
    let entry = execution::project_seed(&run, project, &s.config, root, &RunCredentials::default())
        .await
        .unwrap();
    PathBuf::from(text(&entry, "path"))
}

#[tokio::test]
async fn new_git_work_is_fresh_and_local_snapshots_preserve_the_registered_checkout() {
    let (root, s, _) = fixture().await;
    let origin = root.path().join("origin");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-b", "main"]);
    std::fs::write(origin.join("file"), "old").unwrap();
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-m", "old"]);
    let source = root.path().join("source");
    git(
        root.path(),
        &["clone", origin.to_str().unwrap(), source.to_str().unwrap()],
    );
    let old = git(&source, &["rev-parse", "HEAD"]);
    std::fs::write(origin.join("file"), "current").unwrap();
    git(&origin, &["commit", "-am", "new"]);
    let current = git(&origin, &["rev-parse", "HEAD"]);
    std::fs::write(source.join("file"), "uncommitted").unwrap();
    let mut project = s
        .project_fixture(json!({ "name": "Git", "path": source }), None)
        .await
        .unwrap();
    let fresh = root.path().join("fresh");
    project_git::clone(&source, &fresh, &project, &s.config, &[])
        .await
        .unwrap();
    assert_eq!(git(&fresh, &["rev-parse", "HEAD"]), current);
    assert_eq!(git(&source, &["rev-parse", "HEAD"]), old);
    assert_eq!(
        std::fs::read_to_string(source.join("file")).unwrap(),
        "uncommitted"
    );
    // Exercise the actual isolated seed seam; ordinary clones keep their contract.
    let seed = archive_seed(&s, &project, &root.path().join("seed")).await;
    assert_eq!(
        std::fs::read_to_string(seed.join("file")).unwrap(),
        "current"
    );
    // The same commit reuses a complete archive, while mutable checkouts remain private.
    let cache = s.config.data_dir.join("project-archives");
    let archives_before = std::fs::read_dir(&cache)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "zip")
        })
        .count();
    assert_eq!(archives_before, 1);
    let archive = std::fs::read_dir(&cache)
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "zip")
        })
        .unwrap()
        .path();
    let mut damaged = std::fs::read(&archive).unwrap();
    damaged[0] ^= 0xff;
    std::fs::write(&archive, damaged).unwrap();
    // Same-length corruption must rebuild from the authorized remote, not poison later starts.
    std::fs::write(fresh.join("file"), "conversation edit").unwrap();
    let warm = archive_seed(&s, &project, &root.path().join("warm")).await;
    assert_eq!(
        std::fs::read_to_string(warm.join("file")).unwrap(),
        "current"
    );
    assert_eq!(
        std::fs::read_to_string(fresh.join("file")).unwrap(),
        "conversation edit"
    );
    // Changing a live remote to a fork at the same commit must invalidate the
    // archive's Git configuration, including the archive later sent to nodes.
    let fork = root.path().join("fork");
    git(
        root.path(),
        &[
            "clone",
            "--bare",
            origin.to_str().unwrap(),
            fork.to_str().unwrap(),
        ],
    );
    git(
        &source,
        &["remote", "set-url", "origin", fork.to_str().unwrap()],
    );
    for name in ["fork-seed", "fork-warm"] {
        let fork_seed = archive_seed(&s, &project, &root.path().join(name)).await;
        assert_eq!(
            git(&fork_seed, &["config", "--get", "remote.origin.url"]),
            fork.to_str().unwrap()
        );
        assert_eq!(git(&fork_seed, &["rev-parse", "HEAD"]), current);
    }
    git(
        &source,
        &["remote", "set-url", "origin", origin.to_str().unwrap()],
    );
    std::fs::write(origin.join("file"), "next version").unwrap();
    git(&origin, &["commit", "-am", "next version"]);
    let next = archive_seed(&s, &project, &root.path().join("next")).await;
    assert_eq!(
        std::fs::read_to_string(next.join("file")).unwrap(),
        "next version"
    );
    assert_eq!(
        std::fs::read_to_string(warm.join("file")).unwrap(),
        "current"
    );
    project["sourceMode"] = "local".into();
    let local = root.path().join("local");
    project_git::clone(&source, &local, &project, &s.config, &[])
        .await
        .unwrap();
    assert_eq!(git(&local, &["rev-parse", "HEAD"]), old);
    assert_eq!(std::fs::read_to_string(local.join("file")).unwrap(), "old");
    project["sourceMode"] = "remote".into();
    std::fs::rename(&origin, root.path().join("offline")).unwrap();
    assert!(
        project_git::clone(
            &source,
            &root.path().join("failed"),
            &project,
            &s.config,
            &[]
        )
        .await
        .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(source.join("file")).unwrap(),
        "uncommitted"
    );
}

#[tokio::test]
async fn opening_the_task_project_expands_its_pinned_archive_at_the_started_revision() {
    let (root, mut s, _) = fixture().await;
    let router = axum::Router::new().fallback(axum::routing::post(async || {
        axum::Json(json!({ "ok": true, "reused": true }))
    }));
    let (listener, address) = common::bind().await;
    reconfigure(&mut s, |config| {
        config.runner_url = format!("http://{address}");
    })
    .await;
    let server = common::serve(listener, router);
    let origin = root.path().join("origin");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-b", "main"]);
    std::fs::write(origin.join("file"), "started").unwrap();
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-m", "started"]);
    let source = root.path().join("source");
    git(
        root.path(),
        &["clone", origin.to_str().unwrap(), source.to_str().unwrap()],
    );
    let project = s
        .project_fixture(json!({ "name": "Git", "path": source }), None)
        .await
        .unwrap();
    archive_seed(&s, &project, &root.path().join("warm")).await;

    let (_, run) = run(&s, project["id"].clone(), MAIN_AGENT_ID).await;
    let mut native = run.clone();
    native["snapshot"]["agent"]["access"]["backend"] = "native".into();
    let prepared = execution::prepare(&native, &s.config, &RunCredentials::default(), None, None)
        .await
        .unwrap();
    let tree = PathBuf::from(text(&prepared, "cwd"));
    assert!(!tree.exists());
    patch_run(
        &s,
        &run,
        json!({ "status": RunStatus::Running, "workspaces": prepared["workspaces"] }),
    )
    .await;
    common::set_checkpoint(
        &s.store,
        text(&run, "chatId"),
        json!({ "runnerId": id(), "prepared": prepared }),
    )
    .await;
    std::fs::write(origin.join("file"), "newer").unwrap();
    git(&origin, &["commit", "-am", "newer"]);

    let token = &run_token(&s, &run).await;
    let project_id = text(&project, "id");
    let (first, second) = tokio::join!(
        s.projects.open(&s, token, project_id),
        s.projects.open(&s, token, project_id)
    );
    for opened in [first.unwrap(), second.unwrap()] {
        assert_eq!(opened["path"], prepared["cwd"]);
        assert_eq!(opened["revision"], prepared["workspaces"][0]["revision"]);
    }
    assert_eq!(
        std::fs::read_to_string(tree.join("file")).unwrap(),
        "started"
    );
    server.abort();
}

#[tokio::test]
async fn partial_clone_missing_blobs_are_fetched_from_the_real_promisor() {
    let (root, s, _) = fixture().await;
    let origin = root.path().join("origin");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-b", "main"]);
    git(&origin, &["config", "uploadpack.allowFilter", "true"]);
    std::fs::write(origin.join("blob"), "not in the partial object store").unwrap();
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-m", "initial"]);
    let source = root.path().join("partial");
    git(
        root.path(),
        &[
            "clone",
            "--filter=blob:none",
            "--no-checkout",
            &format!("file://{}", origin.display()),
            source.to_str().unwrap(),
        ],
    );
    let missing = git(
        &source,
        &["rev-list", "--objects", "--missing=print", "HEAD"],
    );
    assert!(
        missing.lines().any(|line| line.starts_with('?')),
        "fixture must actually omit blobs"
    );
    let mut project = s
        .project_fixture(json!({ "name": "Partial", "path": source }), None)
        .await
        .unwrap();
    for mode in ["remote", "local"] {
        project["sourceMode"] = mode.into();
        let target = root.path().join(mode);
        project_git::clone(&source, &target, &project, &s.config, &[])
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(target.join("blob")).unwrap(),
            "not in the partial object store"
        );
    }
    assert_eq!(
        git(
            &source,
            &["rev-list", "--objects", "--missing=print", "HEAD"]
        ),
        missing
    );
}

#[tokio::test]
async fn outcome_is_explicit_validated_and_rejected_after_run_revocation() {
    let (_root, s, _) = fixture().await;
    let (_, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    let bearer = &running_run_token(&s, &run).await;
    let input = json!({
        "status": "blocked",
        "reason": "GitHub workflow permission is missing.",
        "evidence": ["Local tests passed; push was refused."],
    });
    outcome::report(&s, bearer, &input).await.unwrap();
    assert_eq!(
        s.store.run(text(&run, "chatId")).await.unwrap()["outcome"]["status"],
        "blocked"
    );
    let blank = json!({ "status": "completed", "reason": " ", "evidence": [] });
    assert!(outcome::report(&s, bearer, &blank).await.is_err());

    // Who must act next is kept for work that waits, and dropped for completed work.
    let mut waiting = input.clone();
    waiting["waitingOn"] = "requester".into();
    assert_eq!(
        outcome::report(&s, bearer, &waiting).await.unwrap()["waitingOn"],
        "requester"
    );
    waiting["waitingOn"] = "someone".into();
    assert!(outcome::report(&s, bearer, &waiting).await.is_err());
    let done = json!({
        "status": "completed",
        "reason": "Shipped.",
        "evidence": [],
        "waitingOn": "external",
    });
    assert!(outcome::report(&s, bearer, &done).await.unwrap()["waitingOn"].is_null());
    outcome::report(&s, bearer, &input).await.unwrap();

    patch_run(&s, &run, json!({ "status": RunStatus::Succeeded })).await;
    assert!(outcome::report(&s, bearer, &input).await.is_err());
    assert_eq!(
        s.store.run(text(&run, "chatId")).await.unwrap()["outcome"]["status"],
        "blocked"
    );
}

#[tokio::test]
async fn an_old_message_grant_cannot_report_an_outcome_for_a_new_turn() {
    let (_root, s, _) = fixture().await;
    let (_, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    patch_run(
        &s,
        &run,
        json!({ "status": RunStatus::Running, "chatExecution": { "messageId": "first" } }),
    )
    .await;
    let first = s.store.run(text(&run, "chatId")).await.unwrap();
    let old = run_token(&s, &first).await;
    patch_run(
        &s,
        &run,
        json!({ "chatExecution": { "messageId": "second" }, "outcome": null }),
    )
    .await;
    let input = json!({
        "status": "completed",
        "reason": "Validated and delivered.",
        "evidence": ["Tests passed"],
    });
    assert!(outcome::report(&s, &old, &input).await.is_err());
    let second = s.store.run(text(&run, "chatId")).await.unwrap();
    assert!(second["outcome"].is_null());
    let current = run_token(&s, &second).await;
    let reported = outcome::report(&s, &current, &input).await.unwrap();
    assert_eq!(reported["messageId"], "second");
}

fn identity_git(home: &Path, directory: &Path, args: &[&str]) -> std::process::Output {
    let mut command = std::process::Command::new("git");
    command
        .args(args)
        .current_dir(directory)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_CONFIG_NOSYSTEM", "1");
    for key in [
        "GIT_AUTHOR_NAME",
        "GIT_AUTHOR_EMAIL",
        "GIT_COMMITTER_NAME",
        "GIT_COMMITTER_EMAIL",
        "EMAIL",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_COUNT",
    ] {
        command.env_remove(key);
    }
    command.output().unwrap()
}

fn assert_commit_identity(home: &Path, directory: &Path, name: &str, email: &str) {
    for args in [
        vec!["init"],
        vec!["commit", "--allow-empty", "-m", "Identity regression"],
    ] {
        let output = identity_git(home, directory, &args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let output = identity_git(
        home,
        directory,
        &["log", "-1", "--format=%an <%ae>%n%cn <%ce>"],
    );
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        format!("{name} <{email}>\n{name} <{email}>")
    );
}

#[tokio::test]
async fn isolated_commits_keep_the_configured_owner_for_main_and_restricted_agents() {
    let (_root, s, _) = fixture().await;
    let owner_config =
        "[include]\n path = identity.gitconfig\n[credential]\n helper = host-only-helper\n";
    std::fs::write(s.config.home.join(".gitconfig"), owner_config).unwrap();
    std::fs::write(
        s.config.home.join("identity.gitconfig"),
        "[user]\n name = Account Owner\n email = owner@example.test\n",
    )
    .unwrap();
    let agent = s
        .agent_fixture(restricted_agent("Another agent"), None)
        .await
        .unwrap();
    for agent_id in [MAIN_AGENT_ID, text(&agent, "id")] {
        let (_, run) = run(&s, Value::Null, agent_id).await;
        let prepared = execution::prepare(&run, &s.config, &RunCredentials::default(), None, None)
            .await
            .unwrap();
        let home = run_home(&s, &run);
        assert_commit_identity(
            &home,
            Path::new(text(&prepared, "cwd")),
            "Account Owner",
            "owner@example.test",
        );
        let config = std::fs::read_to_string(home.join(".gitconfig")).unwrap();
        assert!(!config.contains("host-only-helper"));
        assert!(!config.contains("identity.gitconfig"));
    }
    assert_eq!(
        std::fs::read_to_string(s.config.home.join(".gitconfig")).unwrap(),
        owner_config
    );
}

#[tokio::test]
async fn isolated_commits_fall_back_to_the_granted_plugin_account() {
    let (root, s, _) = fixture().await;
    let github = common::github::Github::start(root.path()).await;
    github.attach(&s);
    // An incomplete host identity must not be mixed with a different account.
    std::fs::write(
        s.config.home.join(".gitconfig"),
        "[user]\n name = Incomplete Owner\n",
    )
    .unwrap();
    let agent = s
        .agent_fixture(restricted_agent("Dedicated agent"), None)
        .await
        .unwrap();
    for (agent_id, name, expected) in [
        (MAIN_AGENT_ID, json!("GitHub Owner"), "GitHub Owner"),
        (text(&agent, "id"), Value::Null, "owner-login"),
    ] {
        github.state(&json!({ "user": { "id": 12345, "login": "owner-login", "name": name } }));
        let instance = common::github::instance(&s, expected, "fixture-token", &[agent_id]).await;
        let (_, run) = run(&s, Value::Null, agent_id).await;
        let home = run_home(&s, &run);
        std::fs::create_dir_all(&home).unwrap();
        // Also cover replacing the synthetic identity when preparation is retried.
        std::fs::write(
            home.join(".gitconfig"),
            "[user]\n name = Main agent\n email = agent@localhost\n",
        )
        .unwrap();
        let credentials = cairn_installation::plugins::run_credentials::for_run(&s, agent_id, &[])
            .await
            .unwrap();
        let prepared = execution::prepare(&run, &s.config, &credentials, None, None)
            .await
            .unwrap();
        assert_commit_identity(
            &home,
            Path::new(text(&prepared, "cwd")),
            expected,
            "12345+owner-login@users.noreply.github.com",
        );
        cairn_installation::plugins::connections::remove(&s, "github", &instance)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn missing_account_identity_never_fabricates_an_agent_author() {
    let (_root, s, _) = fixture().await;
    let (_, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    let home = run_home(&s, &run);
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join(".gitconfig"),
        "[user]\n name = Main agent\n email = agent@localhost\n",
    )
    .unwrap();
    let prepared = execution::prepare(&run, &s.config, &RunCredentials::default(), None, None)
        .await
        .unwrap();
    let cwd = Path::new(text(&prepared, "cwd"));
    assert!(identity_git(&home, cwd, &["init"]).status.success());
    assert!(
        !identity_git(
            &home,
            cwd,
            &["commit", "--allow-empty", "-m", "No identity"]
        )
        .status
        .success()
    );
    let config = std::fs::read_to_string(home.join(".gitconfig")).unwrap();
    assert!(!config.contains("agent@localhost"));
    assert!(!config.contains("Main agent"));
}

#[tokio::test]
async fn question_tools_only_withdraw_the_authorized_conversations_pending_questions() {
    let (_root, s, _) = fixture().await;
    let (chat, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    let bearer = running_run_token(&s, &run).await;
    let chat_id = text(&chat, "id").to_owned();
    let messages = s.chat_detail(&chat_id).await.unwrap()["messages"].clone();
    let question = "a".repeat(64);
    s.question_receive(text(&run, "chatId"), json!({
        "id": question, "blocking": true, "fields": [{ "id": "scope", "title": "Still needed?" }],
    })).await.unwrap();
    let call = |name: &str, args: Value| json!({ "name": name, "arguments": args });
    let pending = project_workspaces::rpc(
        &s,
        &bearer,
        "tools/call",
        &call("pending_questions", json!({})),
    )
    .await
    .unwrap();
    assert_eq!(
        pending["structuredContent"]["questions"][0]["questionId"],
        question
    );
    let cancelled = project_workspaces::rpc(
        &s,
        &bearer,
        "tools/call",
        &call("withdraw_question", json!({ "questionId": question })),
    )
    .await
    .unwrap();
    assert_eq!(cancelled["structuredContent"]["status"], "cancelled");
    // Retrying a withdrawal must not reopen it or send a user message.
    let retried = s.question_cancel(&chat_id, &question).await.unwrap();
    assert_eq!(retried["status"], "cancelled");
    assert_eq!(s.chat_detail(&chat_id).await.unwrap()["messages"], messages);

    let (_, other_run) = crate::run(&s, Value::Null, MAIN_AGENT_ID).await;
    let other_token = running_run_token(&s, &other_run).await;
    let rejected = project_workspaces::rpc(
        &s,
        &other_token,
        "tools/call",
        &call("withdraw_question", json!({ "questionId": question })),
    )
    .await
    .unwrap();
    assert_eq!(rejected["isError"], true);
    patch_run(&s, &run, json!({ "status": RunStatus::Succeeded })).await;
    let revoked = project_workspaces::rpc(
        &s,
        &bearer,
        "tools/call",
        &call("pending_questions", json!({})),
    )
    .await;
    // Authorization errors can be returned as tool errors, never as question data.
    assert!(revoked.is_err() || revoked.unwrap()["isError"] == true);
}

#[tokio::test]
async fn common_questionnaires_are_idempotent_and_keep_choices_distinct_from_comments() {
    let (_root, s, _) = fixture().await;
    let (chat, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    let bearer = running_run_token(&s, &run).await;
    let chat_id = text(&chat, "id").to_owned();
    let input = json!({
        "requestId": id(),
        "questions": [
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
                        "recommended": true,
                    },
                    {
                        "id": "web",
                        "label": "Web",
                    },
                ],
            },
        ],
    });
    let call = |args: Value| {
        json!({
            "name": "ask_questions",
            "arguments": args,
        })
    };
    let created = project_workspaces::rpc(&s, &bearer, "tools/call", &call(input.clone()))
        .await
        .unwrap();
    assert_ne!(created["isError"], true, "{created}");
    let question_id = text(&created["structuredContent"], "questionId");
    assert!(!question_id.is_empty());
    let repeated = project_workspaces::rpc(&s, &bearer, "tools/call", &call(input.clone()))
        .await
        .unwrap();
    assert_eq!(repeated["structuredContent"]["questionId"], question_id);
    assert_eq!(
        s.chat_detail(&chat_id).await.unwrap()["questions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let invalid = json!({
        "id": id(),
        "answers": {
            "platforms": {
                "selected": [
                    "android",
                ],
                "comment": "Android first",
            },
        },
    });
    assert!(
        s.question_answer(&chat_id, question_id, invalid)
            .await
            .is_err()
    );
    let answer = json!({
        "id": id(),
        "answers": {
            "platforms": {
                "selected": [
                    "android",
                    "web",
                ],
                "comment": "Android first",
            },
        },
    });
    s.question_answer(&chat_id, question_id, answer.clone())
        .await
        .unwrap();
    s.question_answer(&chat_id, question_id, answer)
        .await
        .unwrap();
    let detail = s.chat_detail(&chat_id).await.unwrap();
    assert_eq!(detail["messages"].as_array().unwrap().len(), 2);
    assert_eq!(
        detail["messages"][1]["answers"]["platforms"]["selected"],
        json!(["android", "web",])
    );
    assert_eq!(
        detail["messages"][1]["answers"]["platforms"]["comment"],
        "Android first"
    );
    assert!(text(&detail["messages"][1], "text").contains("Android first"));
}

#[tokio::test]
async fn common_questionnaires_validate_bounds_complete_groups_and_text_only_alternatives() {
    let (_root, s, _) = fixture().await;
    let (chat, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    let bearer = running_run_token(&s, &run).await;
    let chat_id = text(&chat, "id").to_owned();
    let input = json!({
        "requestId": id(),
        "questions": [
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
                    {
                        "id": "desktop",
                        "label": "Desktop",
                    },
                ],
            },
            {
                "id": "note",
                "title": "Next step?",
            },
        ],
    });
    let call = |args: Value| {
        json!({
            "name": "ask_questions",
            "arguments": args,
        })
    };
    for invalid in [
        json!({
            "mode": "single",
            "maxChoices": 2,
        }),
        json!({
            "minChoices": 3,
            "maxChoices": 2,
        }),
        json!({
            "maxChoices": 4,
        }),
        json!({
            "options": [
                {
                    "id": "same",
                    "label": "A",
                },
                {
                    "id": "same",
                    "label": "B",
                },
            ],
        }),
    ] {
        let mut args = input.clone();
        cairn_installation::store::merge(&mut args["questions"][0], &invalid);
        let rejected = project_workspaces::rpc(&s, &bearer, "tools/call", &call(args))
            .await
            .unwrap();
        assert_eq!(rejected["isError"], true, "{rejected}");
    }
    let created = project_workspaces::rpc(&s, &bearer, "tools/call", &call(input.clone()))
        .await
        .unwrap();
    let question = text(&created["structuredContent"], "questionId");
    let mut changed = input;
    changed["questions"][0]["title"] = "Different content".into();
    assert_eq!(
        project_workspaces::rpc(&s, &bearer, "tools/call", &call(changed))
            .await
            .unwrap()["isError"],
        true
    );
    for selected in [
        json!(["android",]),
        json!(["android", "android",]),
        json!(["android", "missing",]),
        json!(["android", "web", "desktop",]),
    ] {
        assert!(
            s.question_answer(
                &chat_id,
                question,
                json!({
                    "id": id(),
                    "answers": {
                        "platforms": {
                            "selected": selected,
                            "comment": "A comment does not count as a choice",
                        },
                        "note": {
                            "comment": "Next",
                        },
                    },
                })
            )
            .await
            .is_err()
        );
    }
    for answers in [
        json!({
            "platforms": {
                "comment": "Text only",
            },
        }),
        json!({
            "platforms": {
                "comment": "Text only",
            },
            "note": {},
        }),
    ] {
        assert!(
            s.question_answer(
                &chat_id,
                question,
                json!({
                    "id": id(),
                    "answers": answers,
                })
            )
            .await
            .is_err()
        );
    }
    let answer = json!({
        "id": id(),
        "answers": {
            "platforms": {
                "comment": "  Another idea  ",
            },
            "note": {
                "comment": "Next",
            },
        },
    });
    s.question_answer(&chat_id, question, answer.clone())
        .await
        .unwrap();
    let detail = s.chat_detail(&chat_id).await.unwrap();
    assert_eq!(
        detail["messages"][1]["answers"]["platforms"],
        json!({
            "selected": [],
            "comment": "Another idea",
        })
    );
    assert!(
        s.chat_edit(&chat_id, text(&answer, "id"), None)
            .await
            .is_err()
    );
    assert!(
        s.chat_edit(
            &chat_id,
            text(&answer, "id"),
            Some(json!({
                "text": "Replacement",
            }))
        )
        .await
        .is_err()
    );
    let pending = json!({
        "requestId": id(),
        "questions": [
            {
                "id": "followup",
                "title": "Anything else?",
            },
        ],
    });
    let pending = project_workspaces::rpc(&s, &bearer, "tools/call", &call(pending))
        .await
        .unwrap();
    s.question_complete(text(&run, "chatId")).await.unwrap();
    let detail = s.chat_detail(&chat_id).await.unwrap();
    assert!(
        detail["questions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|q| q["id"] == pending["structuredContent"]["questionId"]
                && q["status"] == "cancelled")
    );
    assert_eq!(detail["messages"].as_array().unwrap().len(), 2);
    patch_run(
        &s,
        &run,
        json!({
            "status": RunStatus::Succeeded,
        }),
    )
    .await;
    let revoked = project_workspaces::rpc(
        &s,
        &bearer,
        "tools/call",
        &call(json!({
            "requestId": id(),
            "questions": [
                {
                    "id": "q",
                    "title": "Forbidden?",
                },
            ],
        })),
    )
    .await;
    assert!(revoked.is_err() || revoked.unwrap()["isError"] == true);
}

#[tokio::test]
async fn valid_large_choice_answers_use_the_questionnaire_delivery_budget() {
    let (_root, s, _) = fixture().await;
    let (chat, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    let bearer = running_run_token(&s, &run).await;
    let chat_id = text(&chat, "id").to_owned();
    let options = (0..30)
        .map(|i| {
            json!({
                "id": i.to_string(),
                "label": "a".repeat(2000),
            })
        })
        .collect::<Vec<_>>();
    let field = json!({
        "id": "choices",
        "title": "Select the relevant choices",
        "mode": "multiple",
        "options": options,
    });
    let call = |questions: Value| {
        json!({
            "name": "ask_questions",
            "arguments": {
                "requestId": id(),
                "questions": questions,
            },
        })
    };
    let created =
        project_workspaces::rpc(&s, &bearer, "tools/call", &call(json!([field.clone(),])))
            .await
            .unwrap();
    assert_ne!(created["isError"], true, "{created}");
    s.question_answer(
        &chat_id,
        text(&created["structuredContent"], "questionId"),
        json!({
            "id": id(),
            "answers": {
                "choices": {
                    "selected": (0..30).map(|i| i.to_string()).collect::<Vec<_>>(),
                },
            },
        }),
    )
    .await
    .unwrap();
    let detail = s.chat_detail(&chat_id).await.unwrap();
    assert!(text(&detail["messages"][1], "text").len() > 50_000);
    let mut other = field.clone();
    other["id"] = "other".into();
    let oversized =
        project_workspaces::rpc(&s, &bearer, "tools/call", &call(json!([field, other,])))
            .await
            .unwrap();
    assert_eq!(oversized["isError"], true, "{oversized}");
}

#[tokio::test]
async fn concurrent_large_questionnaire_responses_are_delivered_in_bounded_batches() {
    let (_root, s, _) = fixture().await;
    let (chat, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    running_run_token(&s, &run).await;
    s.chat_acknowledge(
        text(&run, "chatId"),
        text(&run["chatExecution"], "messageId"),
    )
    .await
    .unwrap();
    let chat_id = text(&chat, "id").to_owned();
    let fields = (0..20)
        .map(|i| {
            json!({
                "id": i.to_string(),
                "title": "Details",
            })
        })
        .collect::<Vec<_>>();
    let answers = (0..20)
        .map(|i| {
            (
                i.to_string(),
                json!({
                    "comment": "\0".repeat(10_000),
                }),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    for digit in ["3", "4"] {
        let question = digit.repeat(64);
        s.question_receive(
            text(&run, "chatId"),
            json!({
                "id": question,
                "blocking": false,
                "fields": fields,
            }),
        )
        .await
        .unwrap();
        s.question_answer(
            &chat_id,
            &question,
            json!({
                "id": id(),
                "answers": answers,
            }),
        )
        .await
        .unwrap();
    }
    let inbox = s
        .config
        .data_dir
        .join("runs")
        .join(text(&run, "chatId"))
        .join("chat-input/messages.json");
    let mut received = Vec::new();
    for _ in 0..2 {
        s.chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        let bytes = tokio::fs::read(&inbox).await.unwrap();
        assert!(bytes.len() <= 2_000_000);
        let messages: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(messages.len(), 1);
        assert!(messages[0]["answers"].is_null());
        let message = text(&messages[0], "id");
        assert!(!received.iter().any(|old| old == message));
        received.push(message.to_owned());
        s.chat_acknowledge(text(&run, "chatId"), message)
            .await
            .unwrap();
    }
    assert_eq!(received.len(), 2);
}

#[tokio::test]
async fn plan_question_can_be_retired_after_chat_clarification_without_answer_or_authorization() {
    let (_root, s, _) = fixture().await;
    let (chat, original) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    patch_run(
        &s,
        &original,
        json!({
            "status": RunStatus::Running,
            "chatExecution": { "messageId": "plan-request", "text": "Explore", "plan": true }
        }),
    )
    .await;
    let current = s.store.run(text(&original, "chatId")).await.unwrap();
    let token = run_token(&s, &current).await;
    let chat_id = text(&chat, "id").to_owned();
    let asked = workspace_rpc(&s, &token, "tools/call", json!({
        "name": "ask_questions", "arguments": {
            "requestId": id(),
            "questions": [{ "id": "scope", "title": "Which scope?", "options": [{ "id": "web", "label": "Web" }] }]
        }
    })).await;
    assert_ne!(asked["result"]["isError"], true, "{asked}");
    let question = text(&asked["result"]["structuredContent"], "questionId").to_owned();
    let sent = s
        .chat_send(
            &chat_id,
            json!({ "id": id(), "text": "Only explore the web client.", "mode": "queue" }),
        )
        .await
        .unwrap();
    let before = s.chat_detail(&chat_id).await.unwrap()["messages"].clone();
    let withdrawn = workspace_rpc(
        &s,
        &token,
        "tools/call",
        json!({ "name": "withdraw_question", "arguments": { "questionId": question } }),
    )
    .await;
    assert_eq!(
        withdrawn["result"]["structuredContent"]["status"], "cancelled",
        "{withdrawn}"
    );
    assert_eq!(s.chat_detail(&chat_id).await.unwrap()["messages"], before);
    assert_ne!(sent["plan"], true);
    s.store.event(text(&current, "chatId"), &cairn_contracts::EventKind::ItemCompleted, "", Some(json!({
        "item": { "id": "approach", "type": "proposed_plan", "text": "Read the web caller, then propose tests.", "request_id": "plan-request" }
    }))).await.unwrap();
    let reopened = Service::new(s.config.clone()).await.unwrap();
    let question_id = question.clone();
    let saved = reopened
        .store
        .read(move |db| {
            Ok(db.0.query_row(
                "SELECT status,plan FROM chat_questions WHERE id=?",
                [question_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(saved, ("cancelled".to_owned(), true));
    assert_eq!(
        reopened.chat_detail(&chat_id).await.unwrap()["messages"],
        before
    );
}

#[tokio::test]
async fn plan_policy_read_failure_cannot_write_outcome_or_dispatch_plugin_command() {
    for plugin in [false, true] {
        let (_root, s, _) = fixture().await;
        let (_, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
        patch_run(
            &s,
            &run,
            json!({
                "status": RunStatus::Running,
                "chatExecution": { "messageId": "plan-message", "text": "Plan", "plan": true }
            }),
        )
        .await;
        let run = s.store.run(text(&run, "chatId")).await.unwrap();
        let token = run_token(&s, &run).await;
        let app = cairn_installation::http::router(s.clone()).await.unwrap();
        common::policy_read_fault::fail_next_grant_read(&s.store).await;
        if plugin {
            // With the old swallowed read error this proceeds to command lookup
            // and returns 404. The policy error must stop dispatch first.
            let request = common::request("POST", "/plugin-command")
                .header("authorization", format!("Bearer {token}"))
                .body(axum::body::Body::from(
                    json!({ "plugin": "not-installed", "command": "mutate", "arguments": [] })
                        .to_string(),
                ))
                .unwrap();
            let response = common::send(&app, request).await;
            assert_eq!(
                response.status(),
                axum::http::StatusCode::INTERNAL_SERVER_ERROR
            );
        } else {
            // Call the real MCP dispatcher after endpoint authentication, so the
            // one-shot failure occurs in the Plan guard, not the outer HTTP gate.
            let result = project_workspaces::rpc(
                &s,
                &token,
                "tools/call",
                &json!({
                    "name": "report_outcome",
                    "arguments": { "status": "completed", "reason": "Must not write", "evidence": ["synthetic fixture"] }
                }),
            )
            .await;
            assert_eq!(result.unwrap_err().status, 500);
        }
        // The same token is valid after the single failing reader lookup. The
        // old outcome path could authorize successfully on the writer and write.
        assert!(project_workspaces::authorize(&s, &token).await.is_ok());
        let stored = s.store.run(text(&run, "chatId")).await.unwrap();
        assert!(stored["outcome"].is_null(), "{stored}");
        assert_eq!(stored["chatExecution"]["plan"], true);
        if plugin {
            let input = json!({ "plugin": "not-installed", "command": "mutate", "arguments": [] });
            assert_eq!(
                s.plugins
                    .command(&s, &token, &input)
                    .await
                    .unwrap_err()
                    .status,
                403
            );
            patch_run(
                &s,
                &run,
                json!({ "chatExecution": { "messageId": "plan-message", "plan": false } }),
            )
            .await;
            // Ordinary authority still reaches lookup; no blanket plugin ban.
            assert_eq!(
                s.plugins
                    .command(&s, &token, &input)
                    .await
                    .unwrap_err()
                    .status,
                404
            );
        }
    }
}

#[tokio::test]
async fn two_shallow_tasks_integrate_non_default_branch_without_force_and_fetch_history_on_demand()
{
    let (root, s, _) = fixture().await;
    let root = root.path();
    let source = root.join("source");
    git(root, &["init", "-b", "trunk", "source"]);
    std::fs::write(source.join("old"), "historical").unwrap();
    git(&source, &["add", "."]);
    git(&source, &["commit", "-m", "root"]);
    git(&source, &["tag", "v1"]);
    git(&source, &["switch", "-c", "release/next"]);
    git(&source, &["rm", "old"]);
    git(&source, &["commit", "-m", "second"]);
    std::fs::write(source.join("tip"), "current").unwrap();
    git(&source, &["add", "."]);
    git(&source, &["commit", "-m", "tip"]);
    let tip = git(&source, &["rev-parse", "HEAD"]);
    git(&source, &["switch", "trunk"]);
    let common = git(&source, &["rev-parse", "HEAD"]);
    git(
        &source,
        &["commit", "--allow-empty", "-m", "divergent base"],
    );
    git(&source, &["switch", "release/next"]);
    let remote = root.join("remote");
    git(root, &["clone", "--bare", "source", "remote"]);
    git(&remote, &["symbolic-ref", "HEAD", "refs/heads/trunk"]);
    git(
        &source,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    let project = s
        .project_fixture(
            json!({
                "name": "Git", "path": source, "baseBranch": "release/next",
            }),
            None,
        )
        .await
        .unwrap();

    let (a, b) = (root.join("first"), root.join("second"));
    let (first, second) = tokio::join!(
        archive_seed(&s, &project, &a),
        archive_seed(&s, &project, &b)
    );
    for (task, name) in [(&first, "one"), (&second, "two")] {
        assert_eq!(git(task, &["branch", "--show-current"]), "release/next");
        assert_eq!(git(task, &["rev-list", "--all", "--count"]), "1");
        assert_eq!(git(task, &["rev-parse", "HEAD"]), tip);
        assert_eq!(git(task, &["rev-parse", "--is-shallow-repository"]), "true");
        assert_eq!(git(task, &["tag"]), "");
        assert_eq!(
            std::fs::read_to_string(task.join("tip")).unwrap(),
            "current"
        );
        std::fs::write(task.join(name), name).unwrap();
        git(task, &["add", name]);
        git(task, &["commit", "-m", name]);
    }

    git(&first, &["push"]);
    let rejected = std::process::Command::new("git")
        .current_dir(&second)
        .arg("push")
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    git(&second, &["fetch", "origin"]);
    assert_eq!(git(&second, &["merge-base", "HEAD", "@{u}"]), tip);
    git(&second, &["rebase", "@{u}"]);
    git(&second, &["push"]);
    for name in ["one", "two"] {
        assert_eq!(
            git(&remote, &["show", &format!("release/next:{name}")]),
            name
        );
    }

    git(&second, &["fetch", "--deepen=1", "origin", "release/next"]);
    assert_eq!(git(&second, &["rev-list", "--count", "HEAD"]), "4");
    git(&second, &["fetch", "--unshallow", "origin"]);
    git(&second, &["fetch", "origin", "--tags"]);
    assert_eq!(git(&second, &["show", "v1:old"]), "historical");
    assert_eq!(git(&second, &["rev-list", "--count", "HEAD"]), "5");
    assert_eq!(git(&first, &["rev-list", "--count", "HEAD"]), "2");
    // A review on a local branch must deepen its remote source too, even
    // when the comparison branch was fetched with all of its own history.
    git(&remote, &["tag", "release/next", "refs/heads/trunk"]);
    git(&first, &["switch", "-c", "local-review"]);
    git(
        &first,
        &[
            "fetch",
            "origin",
            "refs/heads/trunk:refs/remotes/origin/trunk",
        ],
    );
    assert!(
        !std::process::Command::new("git")
            .current_dir(&first)
            .args(["merge-base", "HEAD", "refs/remotes/origin/trunk"])
            .status()
            .unwrap()
            .success()
    );
    git(
        &first,
        &[
            "fetch",
            "--deepen=64",
            "origin",
            "refs/heads/release/next",
            "refs/heads/trunk",
        ],
    );
    assert_eq!(
        git(&first, &["merge-base", "HEAD", "refs/remotes/origin/trunk"]),
        common
    );
    assert_eq!(git(&source, &["rev-parse", "HEAD"]), tip);
    assert_eq!(
        git(&source, &["rev-parse", "--is-shallow-repository"]),
        "false"
    );
}

#[tokio::test]
async fn an_agent_closes_only_the_goal_its_turn_pursues() {
    let (_root, s, _) = fixture().await;
    let (chat, run) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    let token = running_run_token(&s, &run).await;
    let chat_id = text(&chat, "id").to_owned();
    let report = async |status: &str| {
        workspace_rpc(
            &s,
            &token,
            "tools/call",
            json!({ "name": "update_goal", "arguments": {
                "status": status, "reason": "Because", "evidence": ["Checked"],
            } }),
        )
        .await
    };
    let goal = async || {
        let chat_id = chat_id.clone();
        s.store
            .read(move |db| {
                Ok(db.0.query_row(
                    "SELECT status FROM conversation_goals WHERE chat_id=?",
                    [chat_id],
                    |row| row.get::<_, String>(0),
                )?)
            })
            .await
            .unwrap()
    };
    let none = report("complete").await;
    assert_eq!(none["result"]["isError"], true, "{none}");

    // Set while this turn runs: only its own turn may close it.
    let message = id();
    s.store
        .transaction({
            let (chat_id, message) = (chat_id.clone(), message.clone());
            move |db| {
                db.put_message(&json!({
                    "id": message, "chatId": chat_id, "text": "Ship it",
                    "status": "queued", "createdAt": 1,
                }))?;
                db.0.execute(
                    "INSERT INTO conversation_goals VALUES(?,?,'Ship it','active',NULL,0,1,1,1,NULL)",
                    [&chat_id, &message],
                )?;
                Ok(())
            }
        })
        .await
        .unwrap();
    let early = report("complete").await;
    assert_eq!(early["result"]["isError"], true, "{early}");
    s.store
        .transaction(move |db| {
            db.0.execute(
                "UPDATE chat_messages SET status='delivered' WHERE id=?",
                [&message],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    // Paused while the turn runs: that turn may still close it.
    s.store
        .transaction(|db| {
            db.0.execute("UPDATE conversation_goals SET status='paused'", [])?;
            Ok(())
        })
        .await
        .unwrap();
    let paused = report("blocked").await;
    assert_ne!(paused["result"]["isError"], true, "{paused}");
    assert_eq!(goal().await, "paused");

    // A blocked goal stays active until its turn ends, so an answer can still continue it.
    s.store
        .transaction(|db| {
            db.0.execute("UPDATE conversation_goals SET status='active'", [])?;
            Ok(())
        })
        .await
        .unwrap();
    let blocked = report("blocked").await;
    assert_ne!(blocked["result"]["isError"], true, "{blocked}");
    assert_eq!(goal().await, "active");
    let outcome = s.store.run(&chat_id).await.unwrap()["outcome"].clone();
    assert_eq!(outcome["status"], "blocked");

    s.store
        .transaction(|db| {
            db.0.execute("UPDATE conversation_goals SET status='paused'", [])?;
            Ok(())
        })
        .await
        .unwrap();
    for _ in 0..2 {
        let complete = report("complete").await;
        assert_ne!(complete["result"]["isError"], true, "{complete}");
        assert_eq!(goal().await, "completed");
    }
    let outcome = s.store.run(&chat_id).await.unwrap()["outcome"].clone();
    assert_eq!(outcome["status"], "completed");
    assert_eq!(outcome["evidence"], json!(["Checked"]));
}

#[tokio::test]
async fn a_goal_launches_its_next_turn_once_its_question_is_closed() {
    let (_root, s, _) = fixture().await;
    let (chat, _) = run(&s, Value::Null, MAIN_AGENT_ID).await;
    let chat_id = text(&chat, "id").to_owned();
    let question = |status: &str| -> cairn_contracts::ChatQuestion {
        serde_json::from_value(json!({
            "id": "question", "chatId": chat_id, "runId": chat_id, "blocking": false,
            "status": status, "fields": [{ "id": "field", "title": "Which key?" }],
        }))
        .unwrap()
    };
    let tick = async || s.chat_tick(&HashSet::new()).await.unwrap();
    s.store
        .save_checkpoint_boundary(&chat_id, json!({ "completed": true, "launched": true }))
        .await
        .unwrap();
    let (goal, open) = (chat_id.clone(), question("pending"));
    s.store
        .transaction(move |db| {
            db.0.execute("UPDATE chat_messages SET status='delivered'", [])?;
            db.0.execute(
                "INSERT INTO conversation_goals VALUES(?,'','Ship it','active',NULL,0,1,1,1,NULL)",
                [&goal],
            )?;
            db.save_question(&open)?;
            db.change_run(&goal, RunChanges::status(RunStatus::Running))?;
            db.change_run(&goal, RunChanges::status(RunStatus::Succeeded))?;
            Ok(())
        })
        .await
        .unwrap();
    tick().await;
    tick().await;
    assert_eq!(s.store.run(&chat_id).await.unwrap()["status"], "succeeded");

    let closed = question("cancelled");
    s.store
        .transaction(move |db| db.save_question(&closed))
        .await
        .unwrap();
    // The first tick schedules the next turn, the second launches it.
    tick().await;
    tick().await;
    let run = s.store.run(&chat_id).await.unwrap();
    assert_eq!(run["status"], "queued");
    let prompt = text(&run["chatExecution"], "text");
    assert!(
        prompt.contains("<goal>\nShip it\n</goal>") && prompt.contains("turn 1 of 50"),
        "{prompt}"
    );
}
