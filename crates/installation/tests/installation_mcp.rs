use crate::common::run_fixture::DbRunFixture;
use cairn_contracts::EventKind;
use common::account_fixture::AccountFixtures;
use common::node_fixture::*;
#[allow(unused_imports)]
use common::{PluginServiceFixture as _, PluginStoreFixture as _};

use common::AgentFixture;
use common::McpFixture;
use common::ProjectFixture;
use common::run_fixture::{RunFixture, add_conversation_run_fixture};

mod common;

use axum::{body::Body, http::StatusCode};
use cairn_installation::{
    auth::hex_digest, config::MAIN_AGENT_ID, mcps::channel, run_status::RunStatus,
    service::Service, validation::text,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tempfile::TempDir;

async fn service(root: &TempDir) -> Arc<Service> {
    std::fs::create_dir(root.path().join("home")).unwrap();
    let s = Service::new(common::config(root.path())).await.unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    s
}

async fn main_client(root: &TempDir) -> (Arc<Service>, RunClient) {
    let service = service(root).await;
    let main = enabled_main(&service).await;
    let (_, client) = active_run(&service, &main).await;
    (service, client)
}

async fn active_run(s: &Arc<Service>, agent: &Value) -> (Value, RunClient) {
    let chat = cairn_installation::config::id();
    let mut run = s
        .snapshot(json!({
            "id": chat,
            "name": "Inspect Cairn",
            "prompt": "Inspect runs",
            "agentId": agent["id"],
        }))
        .await
        .unwrap();
    run["status"] = json!(RunStatus::Running);
    add_conversation_run_fixture(&s.store, &mut run).await;
    let run = s.store.run(text(&run, "chatId")).await.unwrap();
    let client = RunClient::new(s, &run).await;
    (run, client)
}

async fn enabled_main(s: &Arc<Service>) -> Value {
    s.agent_fixture(
        json!({ "name": "Main agent", "access": { "installation": true } }),
        Some(MAIN_AGENT_ID),
    )
    .await
    .unwrap()
}

async fn request(
    s: &Arc<Service>,
    token: &str,
    method: &str,
    params: Value,
) -> (StatusCode, Value) {
    let app = cairn_installation::http::router(s.clone()).await.unwrap();
    McpEndpoint::installation(&app, token)
        .request(method, params)
        .await
}

fn create_profile(mut settings: Value) -> Value {
    let mut access = json!({
        "backend": "firecracker",
        "nodes": [],
        "projects": [],
        "skills": [],
        "mcps": [],
        "mcpTools": {},
        "installation": false,
        "delegation": false,
        "sandbox": "read-only",
    });
    if settings["provider"] == "opencode" {
        access["sandbox"] = "yolo".into();
    }
    if let Some(selected) = settings.get("access") {
        cairn_installation::store::merge(&mut access, selected);
    }
    settings["access"] = access;
    if settings.get("exclusiveNodes").is_none() {
        settings["exclusiveNodes"] = json!([]);
    }
    if settings.get("plugins").is_none() {
        settings["plugins"] = json!([]);
    }
    json!({ "settings": settings, "review": {} })
}

async fn replacement(s: &Service, args: Value) -> Value {
    let current = s
        .store
        .agent(args["id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    let mut settings = serde_json::to_value(&current.settings).unwrap();
    let mut patch = args["agent"].clone();
    let review = json!({
        "nativeNodeReviews": patch.as_object_mut().unwrap().remove("nativeNodeReviews").unwrap_or_else(|| json!([])),
        "reapproveDelegations": patch.as_object_mut().unwrap().remove("reapproveDelegations").unwrap_or_else(|| json!([])),
    });
    if let Some(access) = patch.get_mut("access") {
        let mut complete = settings["access"].clone();
        cairn_installation::store::merge(&mut complete, access);
        *access = complete;
    }
    cairn_installation::store::merge(&mut settings, &patch);
    json!({ "agentId": current.id, "revision": current.revision, "settings": settings, "review": review })
}

/// Keep the configuration issued at launch. Revocation tests must keep using
/// that original grant, even when the run or its agent has changed since.
#[derive(Clone)]
struct RunClient {
    service: Arc<Service>,
    config: Value,
}

impl RunClient {
    async fn new(s: &Arc<Service>, run: &Value) -> Self {
        Self {
            service: s.clone(),
            config: s.mcps.run_configuration(s, run).await.unwrap(),
        }
    }

    fn token(&self) -> &str {
        self.config["env"]["CAIRN_MCP_RUN_TOKEN"].as_str().unwrap()
    }

    async fn call(&self, name: &str, args: Value) -> Value {
        let s = &self.service;
        let args = if name == "delete_agent" && args.get("id").is_some() {
            json!({ "agentId": args["id"] })
        } else {
            agent_arguments(s, name, args).await
        };
        let token = self.token();
        let (status, result) =
            request(s, token, "tools/call", common::mcp_arguments(name, &args)).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        finish_resource_call(s, "/mcp-installation", token, name, result).await
    }

    // Some tests spawn the returned future while revoking the grant.
    fn caller(
        &self,
        internal: bool,
        public_scopes: &'static [&'static str],
    ) -> impl Fn(&'static str, Value) -> futures_util::future::BoxFuture<'static, Value> {
        move |name, args| {
            let client = self.clone();
            Box::pin(async move {
                if internal {
                    client.call(name, args).await
                } else {
                    public_call(&client.service, public_scopes, name, args).await
                }
            })
        }
    }
}

async fn agent_arguments(s: &Service, name: &str, args: Value) -> Value {
    match name {
        "save_agent" if args.get("settings").is_none() => create_profile(args),
        "replace_agent" if args.get("settings").is_none() => replacement(s, args).await,
        _ => args,
    }
}

fn result(response: &Value) -> &Value {
    assert_ne!(response["result"]["isError"], true, "{response}");
    &response["result"]["structuredContent"]["result"]
}

/// Raw JSON-RPC on an issued grant, including transport errors and pending operations.
struct McpEndpoint<'a> {
    app: &'a axum::Router,
    path: &'a str,
    token: &'a str,
}

impl<'a> McpEndpoint<'a> {
    fn public(app: &'a axum::Router, token: &'a str) -> Self {
        Self {
            app,
            path: "/mcp",
            token,
        }
    }

    fn installation(app: &'a axum::Router, token: &'a str) -> Self {
        Self {
            app,
            path: "/mcp-installation",
            token,
        }
    }

    fn both(app: &'a axum::Router, public: &'a str, installation: &'a str) -> [Self; 2] {
        [
            Self::public(app, public),
            Self::installation(app, installation),
        ]
    }

    async fn call(&self, name: &str, args: Value) -> (StatusCode, Value) {
        self.request("tools/call", common::mcp_arguments(name, &args))
            .await
    }

    async fn request(&self, method: &str, params: Value) -> (StatusCode, Value) {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        });
        let request = common::request("POST", self.path)
            .header("authorization", format!("Bearer {}", self.token))
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = common::send(self.app, request).await;
        (response.status(), common::read_json(response).await)
    }
}

async fn enroll_management_node(app: &axum::Router, invitation: &Value) -> Value {
    let backend = invitation["backend"].as_str().unwrap();
    let body = json!({
        "code": invitation["code"],
        "name": "Desk",
        "runtimeId": "development",
        "capabilities": {
            "os": "linux",
            "arch": "x86_64",
            "backend": backend,
            "kvm": backend == "firecracker",
            "cpu": 8,
            "memoryMiB": 16384,
            "diskMiB": 65536,
            "diskTotalMiB": 65536,
        },
    });
    let request = common::request("POST", "/internal/nodes/enroll")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = common::send(app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let identity = common::read_json(response).await;
    assert_eq!(identity["nodeId"], invitation["nodeId"]);
    identity
}

async fn public_call(s: &Arc<Service>, scopes: &[&str], name: &str, args: Value) -> Value {
    let args = agent_arguments(s, name, args).await;
    let token = common::relay_fixture::grant(s, scopes).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let (status, response) = McpEndpoint::public(&app, &token).call(name, args).await;
    assert_eq!(status, StatusCode::OK);
    finish_resource_call(s, "/mcp", &token, name, response).await
}

async fn saved_run(s: &Arc<Service>, agent: &Value) -> Value {
    let (run, _) = active_run(s, agent).await;
    let id = text(&run, "chatId");
    common::set_checkpoint(
        &s.store,
        id,
        json!({
            "launched": true,
            "prepared": { "cwd": "/saved/workspace", "marker": "retained" },
            "generation": "retained-generation",
            "remainingMs": 0,
        }),
    )
    .await;
    s.store
        .change_run(
            id,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Failed),
                session_id: Some(Some("saved-provider-session".into())),
                workspace: Some(Some("/saved/workspace".into())),
                resume_available: Some(true),
                retry: Some(Some(serde_json::from_value(
                    serde_json::json!({ "attempt": 5, "limit": 5, "cause": {"kind":"timeout", "message":"Temporary timeout"} }),
                ).unwrap())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    s.store.run(id).await.unwrap()
}

async fn account_http(
    app: &axum::Router,
    owner: &common::RelayContext,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let request = owner
        .authorize(common::request(method, path))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = common::send(app, request).await;
    (response.status(), common::read_json(response).await)
}

async fn finish_resource_call(
    s: &Arc<Service>,
    endpoint: &str,
    token: &str,
    name: &str,
    response: Value,
) -> Value {
    if !matches!(
        name,
        "import_project"
            | "list_source_projects"
            | "import_skill"
            | "get_skill_source_status"
            | "update_skill_source"
    ) {
        return response;
    }
    finish_operation(s, endpoint, token, response, Operation::Preparation).await
}

async fn finish_plugin_resource_call(
    s: &Arc<Service>,
    endpoint: &str,
    token: &str,
    response: Value,
) -> Value {
    finish_operation(s, endpoint, token, response, Operation::ResourceRead).await
}

enum Operation {
    Preparation,
    ResourceRead,
}

async fn finish_operation(
    s: &Arc<Service>,
    endpoint: &str,
    token: &str,
    mut response: Value,
    operation: Operation,
) -> Value {
    if response["result"]["isError"] == true {
        return response;
    }

    let id = result(&response)["operation"]
        .as_str()
        .expect("operation id")
        .to_owned();
    let (method, interval) = match operation {
        Operation::Preparation => ("get_plugin_operation", 5),
        Operation::ResourceRead => ("get_plugin_resource_operation", 100),
    };
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let rpc = McpEndpoint {
        app: &app,
        path: endpoint,
        token,
    };
    tokio::time::timeout(std::time::Duration::from_secs(90), async {
        loop {
            let (status, polled) = rpc.call(method, json!({ "operationId": id })).await;
            let tool_error = polled["result"]["isError"] == true;
            match operation {
                Operation::Preparation if tool_error => return polled,
                Operation::ResourceRead
                    if !status.is_success() || polled["error"].is_object() || tool_error =>
                {
                    response["result"]["isError"] = true.into();
                    response["result"]["content"][0]["text"] = polled.to_string().into();
                    return response;
                }
                _ => {}
            }
            let state = result(&polled);
            match text(state, "state") {
                "completed" => {
                    let value = match operation {
                        Operation::Preparation => common::resource_output(&state["result"]),
                        Operation::ResourceRead => resource_read_output(&state["result"]),
                    };
                    response["result"]["structuredContent"]["result"] = value.clone();
                    response["result"]["content"][0]["text"] = value.to_string().into();
                    return response;
                }
                "failed" | "cancelled" => {
                    response["result"]["isError"] = true.into();
                    response["result"]["content"][0]["text"] = state["error"].clone();
                    return response;
                }
                _ => tokio::time::sleep(std::time::Duration::from_millis(interval)).await,
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{method} did not finish"))
}

fn resource_read_output(value: &Value) -> Value {
    match text(value, "kind") {
        "resourcePage" => value["page"].clone(),
        "resourceAncestry" => value["resolution"].clone(),
        other => panic!("Unexpected resource read result {other}"),
    }
}

async fn poll_resource_http(app: &axum::Router, id: &str) -> Value {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let response = common::send(
                app,
                common::request("GET", &format!("/api/plugins/resources/operations/{id}"))
                    .extension(cairn_installation::auth::InstallationIdentity::trusted(
                        cairn_installation::auth::InstallationRole::Owner,
                        "fixture-owner",
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let state = common::read_json(response).await;
            match text(&state, "state") {
                "completed" => return resource_read_output(&state["result"]),
                "failed" | "cancelled" => panic!("{state}"),
                _ => tokio::time::sleep(std::time::Duration::from_millis(5)).await,
            }
        }
    })
    .await
    .expect("HTTP resource operation did not finish")
}

#[path = "installation_mcp/accounts_and_plugins.rs"]
mod accounts_and_plugins;
#[path = "installation_mcp/chats_and_plugins.rs"]
mod chats_and_plugins;
#[path = "installation_mcp/code_mode_and_missions.rs"]
mod code_mode_and_missions;
#[path = "installation_mcp/nodes_and_agents.rs"]
mod nodes_and_agents;
#[path = "installation_mcp/repository_skills.rs"]
mod repository_skills;
#[path = "installation_mcp/skills_and_resources.rs"]
mod skills_and_resources;
