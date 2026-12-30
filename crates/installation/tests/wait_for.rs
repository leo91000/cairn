use crate::common::run_fixture::DbRunFixture;
use crate::common::run_fixture::RunFixture;
use common::AgentFixture;
use common::ChatRunFixture;

mod blocked_turn;

use crate::common;

mod github_links;
mod groups;
mod pr_checks;

use cairn_installation::{
    chats::wait_for,
    config::{MAIN_AGENT_ID, id, now},
    plugins::{conditions, connections},
    service::Service,
    validation::text,
};
use common::github::{self, Github};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc, time::Duration};
use tempfile::TempDir;

const SHA: &str = "1111111111111111111111111111111111111111";

fn workflow_response(status: &str, conclusion: Option<&str>) -> Value {
    json!({
        "id": 42,
        "head_sha": SHA,
        "status": status,
        "conclusion": conclusion,
        "run_attempt": 1,
    })
}

struct Fixture {
    root: TempDir,
    s: Arc<Service>,
    github: Github,
    instance: String,
    chat: String,
    run: String,
    token: String,
    project: String,
}

impl Fixture {
    async fn new() -> Self {
        Self::with_origin("https://github.com/fixture/repo.git").await
    }

    async fn with_origin(origin: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        common::managed_codex_home(&root.path().join("home"));
        let github = Github::start(root.path()).await;
        let s = Service::new(cairn_installation::config::Config {
            runner_url: "http://unused-runner:4311".into(),
            ..common::config(root.path())
        })
        .await
        .unwrap();
        github.attach(&s);
        s.agent_fixture(
            json!({ "name": "Main agent", "access": { "installation": true, "delegation": true } }),
            Some(MAIN_AGENT_ID),
        )
        .await
        .unwrap();
        let instance =
            github::instance(&s, "Shared", "fixture-shared-token", &[MAIN_AGENT_ID]).await;
        github.clear_calls();
        let project = id();
        let path = root.path().join("project");
        std::fs::create_dir(&path).unwrap();
        let registered = cairn_contracts::Project {
            id: cairn_contracts::ProjectId(uuid::Uuid::parse_str(&project).unwrap()),
            settings: serde_json::from_value(json!({
                "name": "Wait fixture", "path": path,
                "sourceMode": "remote", "baseBranch": "main",
            }))
            .unwrap(),
            origin: origin.to_owned(),
            source: None,
            revision: id(),
            created_at: cairn_installation::config::now(),
        };
        s.store
            .transaction(move |db| db.save_project(&registered, None))
            .await
            .unwrap();
        let chat = s.chat_create(json!({})).await.unwrap();
        let chat = text(&chat, "id").to_owned();
        let message = id();
        s.chat_send(
            &chat,
            json!({ "id": message, "text": "Finish after the result" }),
        )
        .await
        .unwrap();
        s.chat_tick(&HashSet::new()).await.unwrap();
        let run = s.chat_detail(&chat).await.unwrap()["execution"].clone();
        let run_id = text(&run, "chatId").to_owned();
        s.store
            .change_run(
                &run_id,
                cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
            )
            .await
            .unwrap();
        s.chat_acknowledge(&run_id, &message).await.unwrap();
        let config = s.mcps.run_configuration(&s, &run).await.unwrap();
        let token = text(&config["env"], "CAIRN_MCP_RUN_TOKEN").to_owned();
        s.store
            .save_checkpoint_boundary(&run_id, json!({ "completed": true, "launched": true }))
            .await
            .unwrap();
        let f = Self {
            root,
            s,
            github,
            instance,
            chat,
            run: run_id,
            token,
            project,
        };
        f.github_state("in_progress", None);
        f
    }

    /// The same installation after a restart, still talking to the local GitHub.
    async fn restart(&self) -> Arc<Service> {
        let restarted = Service::new(self.s.config.clone()).await.unwrap();
        self.github.attach(&restarted);
        restarted
    }

    fn github_condition(&self) -> Value {
        json!({ "type": "github_workflow", "projectId": self.project, "runId": 42, "headSha": SHA })
    }

    fn github_state(&self, status: &str, conclusion: Option<&str>) {
        self.github
            .state(&json!({ "response": workflow_response(status, conclusion) }));
    }

    fn gate_github_probe(&self, status: &str, conclusion: Option<&str>) {
        self.github.state(&json!({
            "waitForRelease": true,
            "response": workflow_response(status, conclusion),
        }));
    }

    fn release_github_probe(&self) {
        std::fs::write(self.root.path().join("github-release"), "").unwrap();
    }

    async fn wait_for_github_call(&self, count: usize) {
        common::eventually(
            Duration::from_secs(3),
            Duration::from_millis(10),
            || async { (self.calls().len() == count).then_some(()) },
        )
        .await;
    }

    async fn start_old_plan(
        &self,
    ) -> tokio::task::JoinHandle<cairn_installation::error::Result<Value>> {
        self.gate_github_probe("in_progress", None);
        let s = self.s.clone();
        let token = self.token.clone();
        let condition = self.github_condition();
        let request = tokio::spawn(async move {
            wait_for::schedule(
                &s,
                &token,
                &json!({
                    "conditions": [condition],
                    "reason": "Old plan",
                    "timeoutSeconds": 420,
                }),
            )
            .await
        });
        self.wait_for_github_call(1).await;
        request
    }

    fn calls(&self) -> Vec<Value> {
        self.github.calls()
    }

    async fn target(&self) -> Value {
        self.target_for(MAIN_AGENT_ID).await
    }

    async fn target_for(&self, agent_id: &str) -> Value {
        let (_, run) = self
            .s
            .chat_run_fixture(agent_id, None, "Check result")
            .await
            .unwrap();
        let target_id = text(&run, "chatId").to_owned();
        let mut chat = self.s.conversation_boundary(&target_id).await.unwrap();
        chat["requestedBy"] = json!({ "chatId": self.chat });
        self.s.store.save_conversation_boundary(chat).await.unwrap();
        self.s
            .chat_acknowledge(&target_id, text(&run["chatExecution"], "messageId"))
            .await
            .unwrap();
        run
    }

    async fn schedule(&self, condition: Value) -> Value {
        wait_for::schedule(
            &self.s,
            &self.token,
            &json!({ "conditions": [condition], "reason": "Wait for result", "timeoutSeconds": 420 }),
        )
        .await
        .unwrap()
    }

    async fn finish(&self) {
        self.s
            .store
            .change_run(
                &self.run,
                cairn_installation::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::Succeeded),
                    recovery_pending: Some(false),
                    session_id: Some(Some("saved-session".into())),
                    workspace: Some(Some("/saved/workspace".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }

    async fn tick(&self) -> Value {
        self.s.chat_tick(&HashSet::new()).await.unwrap();
        self.s.chat_detail(&self.chat).await.unwrap()
    }

    async fn resumed_observation(&self) -> String {
        let run = self.run.clone();
        self.s.store.read(move |db| {
            let event: String = db.0.query_row(
                "SELECT payload FROM events WHERE chat_id=? AND type='chat.wakeup' ORDER BY id DESC LIMIT 1",
                [run],
                |row| row.get(0),
            )?;
            let payload: Value = serde_json::from_str(&event)?;
            Ok(payload["observation"].to_string())
        }).await.unwrap()
    }

    async fn due(&self) {
        let mut chat = self.s.conversation_boundary(&self.chat).await.unwrap();
        chat["wakeup"]["wakeAt"] = (now() - 1000).into();
        self.s.store.save_conversation_boundary(chat).await.unwrap();
    }

    async fn next_poll(&self) {
        let mut chat = self.s.conversation_boundary(&self.chat).await.unwrap();
        chat["wakeup"]["nextCheckAt"] = 0.into();
        self.s.store.save_conversation_boundary(chat).await.unwrap();
    }
}

#[tokio::test]
async fn run_wait_survives_restart_and_only_resumes_after_target_completion() {
    let f = Fixture::new().await;
    let target = f.target().await;
    let input = json!({ "type": "task_finished", "chatId": target["chatId"] });
    let wait = f.schedule(input.clone()).await;
    assert_eq!(wait, f.schedule(input).await);
    assert_eq!(wait["deferred"], true);
    f.finish().await;
    assert_eq!(f.tick().await["execution"]["status"], "succeeded");
    let restarted = f.restart().await;
    restarted.chat_tick(&HashSet::new()).await.unwrap();
    assert_eq!(
        restarted.chat_detail(&f.chat).await.unwrap()["wakeup"],
        wait["wakeup"]
    );
    f.set_status(&target, "succeeded").await;
    restarted
        .chat_tick(&HashSet::from([f.run.clone()]))
        .await
        .unwrap();
    assert_eq!(
        restarted.chat_detail(&f.chat).await.unwrap()["execution"]["status"],
        "succeeded"
    );
    restarted.chat_tick(&HashSet::new()).await.unwrap();
    let resumed = restarted.chat_detail(&f.chat).await.unwrap();
    assert_eq!(resumed["execution"]["status"], "queued");
    assert_eq!(resumed["execution"]["sessionId"], "saved-session");
    assert_eq!(resumed["execution"]["workspace"], "/saved/workspace");
    assert!(
        f.resumed_observation()
            .await
            .contains(text(&target, "chatId"))
    );
    assert!(resumed["wakeup"].is_null());
    assert_eq!(resumed["messages"].as_array().unwrap().len(), 1);
    assert_eq!(f.calls().len(), 0, "Internal conditions never query GitHub");
}

#[tokio::test]
async fn reconnect_revalidates_saved_wait_history_after_revoking_the_plugin_instance() {
    verify_wait_history_reconnect(false).await;
}

#[tokio::test]
async fn reconnect_revalidates_saved_wait_history_after_changing_the_project_origin() {
    verify_wait_history_reconnect(true).await;
}

#[tokio::test]
async fn reconnect_revalidates_saved_wait_history_after_purging_a_run_dependency() {
    let f = Fixture::new().await;
    let target = f.target().await;
    let target_chat = text(&target, "chatId");
    f.schedule(json!({ "type": "task_finished", "chatId": target_chat }))
        .await;
    f.finish().await;
    f.set_status(&target, "succeeded").await;
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    let mut purging = f.s.conversation_boundary(target_chat).await.unwrap();
    purging["lifecycle"] = "purging".into();
    f.s.store.save_conversation_boundary(purging).await.unwrap();

    let (cursor, initial) = first_history_batch(&f, "window=1").await;
    let previous = initial["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["type"] == "chat.wakeup")
        .unwrap();
    assert_eq!(previous["payload"]["observation"]["status"], "deleted");
    let event_id = &previous["id"];
    let target_chat = target_chat.to_owned();
    f.s.store
        .transaction(move |db| {
            // The purge removes these rows once its external cleanup has settled.
            db.0.execute(
                "DELETE FROM conversation_executions WHERE chat_id=?",
                [&target_chat],
            )?;
            db.remove_conversation(&target_chat)
        })
        .await
        .unwrap();

    let (refreshed, _) = reconnect_event(&f, cursor, &initial, event_id).await;
    assert_eq!(refreshed["payload"]["observation"]["state"], "unavailable");
}

async fn first_history_batch(f: &Fixture, query: &str) -> (i64, Value) {
    use axum::{body::Body, http::StatusCode};
    use cairn_installation::auth::{InstallationIdentity, InstallationRole};
    use http_body_util::BodyExt;

    let app = cairn_installation::http::router(f.s.clone()).await.unwrap();
    let request = common::request("GET", &format!("/api/chats/{}/stream?{query}", f.chat))
        .extension(InstallationIdentity::trusted(
            InstallationRole::Owner,
            "fixture-owner",
        ))
        .body(Body::empty())
        .unwrap();
    let response = common::send(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut buffer = String::new();
        loop {
            let frame = stream.frame().await.unwrap().unwrap();
            if let Ok(data) = frame.into_data() {
                buffer.push_str(std::str::from_utf8(&data).unwrap());
            }
            while let Some(end) = buffer.find("\n\n") {
                let frame: String = buffer.drain(..end + 2).collect();
                if !frame.lines().any(|line| line == "event: batch") {
                    continue;
                }
                let cursor = frame
                    .lines()
                    .find_map(|line| line.strip_prefix("id: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let payload = frame
                    .lines()
                    .find_map(|line| line.strip_prefix("data: "))
                    .unwrap();
                return (cursor, serde_json::from_str(payload).unwrap());
            }
        }
    })
    .await
    .unwrap()
}

async fn reconnect_event(
    f: &Fixture,
    cursor: i64,
    initial: &Value,
    event_id: &Value,
) -> (Value, Value) {
    let history = initial["history"].as_str().unwrap();
    let (latest_cursor, resumed) =
        first_history_batch(f, &format!("window=1&after={cursor}&history={history}")).await;
    assert_eq!(latest_cursor, cursor);
    assert_eq!(resumed["reset"], true);
    let refreshed = resumed["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| &event["id"] == event_id)
        .unwrap();
    (refreshed.clone(), resumed["history"].clone())
}

async fn verify_wait_history_reconnect(change_origin: bool) {
    let f = Fixture::new().await;
    f.github_state("completed", Some("success"));
    let ready = f.schedule(f.github_condition()).await;
    assert_eq!(ready["deferred"], false);
    assert_eq!(ready["observation"]["state"], "completed");
    let (cursor, initial) = first_history_batch(&f, "window=1").await;
    let previous = initial["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["type"] == "chat.wait_ready")
        .unwrap();
    assert_eq!(previous["payload"]["state"], "completed");
    let event_id = &previous["id"];

    if change_origin {
        let project = f.project.clone();
        f.s.store
            .transaction(move |db| {
                db.0.execute(
                    "UPDATE projects SET origin=? WHERE id=?",
                    ["https://github.com/fixture/different.git", &project],
                )?;
                Ok(())
            })
            .await
            .unwrap();
    } else {
        let mut instance = connections::get(&f.s, "github", &f.instance).await.unwrap();
        instance.enabled = false;
        instance.revision = id();
        f.s.store
            .transaction(move |db| db.save_plugin_instance(&instance))
            .await
            .unwrap();
    }

    let (refreshed, history) = reconnect_event(&f, cursor, &initial, event_id).await;
    assert_ne!(history, initial["history"]);
    assert_eq!(refreshed["payload"]["state"], "unavailable");
    assert!(refreshed["payload"]["pluginResult"].is_null());
}

#[tokio::test]
async fn installation_access_can_wait_for_another_agents_run() {
    let f = Fixture::new().await;
    let agent =
        f.s.agent_fixture(json!({ "name": "Delegated worker" }), None)
            .await
            .unwrap();
    let target = f.target_for(text(&agent, "id")).await;
    let wait = f
        .schedule(json!({ "type": "task_finished", "chatId": target["chatId"] }))
        .await;
    assert_eq!(wait["deferred"], true);
    f.finish().await;
    f.s.store
        .change_run(
            text(&target, "chatId"),
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Succeeded),
        )
        .await
        .unwrap();
    let resumed = f.tick().await;
    assert_eq!(resumed["execution"]["status"], "queued");
    assert!(
        f.resumed_observation()
            .await
            .contains(text(&target, "chatId"))
    );
}

#[tokio::test]
async fn already_finished_sources_return_results_without_scheduling_or_ending_the_turn() {
    for status in ["succeeded", "failed", "cancelled", "interrupted"] {
        let f = Fixture::new().await;
        let target = f.target().await;
        f.s.store
            .change_run(
                text(&target, "chatId"),
                cairn_installation::runs::RunChanges::status(
                    cairn_contracts::RunStatus::parse(status).unwrap(),
                ),
            )
            .await
            .unwrap();
        wait_for::schedule(
            &f.s,
            &f.token,
            &json!({ "conditions": [{ "type": "delay", "seconds": 420 }], "reason": "Old delay" }),
        )
        .await
        .unwrap();
        let result = f
            .schedule(json!({ "type": "task_finished", "chatId": target["chatId"] }))
            .await;
        assert_eq!(result["deferred"], false);
        assert_eq!(result["observation"]["status"], status);
        assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
        assert_eq!(f.s.store.run(&f.run).await.unwrap()["status"], "running");
    }
    let f = Fixture::new().await;
    f.github_state("completed", Some("failure"));
    let result = f.schedule(f.github_condition()).await;
    assert_eq!(result["deferred"], false);
    assert_eq!(
        result["observation"]["pluginResult"]["conclusion"],
        "failure"
    );
    assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
    // The additive marker and reason live on the event; the public observation is unchanged.
    assert!(result["observation"].get("immediate").is_none());
    assert!(result["observation"].get("reason").is_none());
    let run = f.run.clone();
    let ready =
        f.s.store
            .read(move |db| {
                Ok(db
                    .events_fixture(&run, 0, 100)?
                    .into_iter()
                    .filter(|event| event["type"] == "chat.wait_ready")
                    .map(|event| (event["text"].clone(), event["payload"].clone()))
                    .collect::<Vec<_>>())
            })
            .await
            .unwrap();
    let mut announced = result["observation"].clone();
    announced["immediate"] = json!(true);
    announced["reason"] = json!("Wait for result");
    assert_eq!(
        ready,
        [(json!("Wait condition already completed"), announced)]
    );
}

async fn github_delivery_request(
    f: &Fixture,
    repo: &'static str,
    provider: &'static str,
) -> impl Fn(&str, &str, Value, i64) -> axum::http::Request<axum::body::Body> {
    use axum::{body::Body, extract::ConnectInfo, http::Request};
    use cairn_installation::auth::{InstallationIdentity, InstallationRole};
    use cairn_protocol::provider_webhooks::{DELIVERY_PATH, Provider, Source};
    use sha2::{Digest, Sha256};

    let secret = "fixture-signing-secret";
    common::relay_fixture::claimed(&f.s).await.unwrap();
    let mut instance = connections::get(&f.s, "github", &f.instance).await.unwrap();
    instance.settings["watchRepositories"] = json!([repo]);
    let owner_access_id = "fixture-owner".to_owned();
    instance.owner_access_id = Some(owner_access_id.clone());
    f.s.store
        .transaction(move |db| db.save_plugin_instance(&instance))
        .await
        .unwrap();
    f.s.vault
        .set(
            &format!("github-webhook-secret:{}", f.instance),
            &json!({"ownerAccessId":owner_access_id,"secrets":{repo:secret}}),
        )
        .await
        .unwrap();
    let source_hash = Sha256::digest(format!("github-webhook:{}:{repo}", f.instance));
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&source_hash[..16]);
    let source = Source {
        source_id: uuid::Builder::from_custom_bytes(bytes)
            .into_uuid()
            .to_string(),
        connection_id: f.instance.clone(),
        owner_access_id,
        provider: Provider::Github {
            secret: secret.into(),
            repository: repo.into(),
        },
    };
    let fingerprint = hex::encode(Sha256::digest(serde_json::to_string(&source).unwrap()));

    move |name: &str, id: &str, payload: Value, expires_at: i64| {
        let delivery = json!({
            "provider": provider,
            "sourceId": source.source_id,
            "connectionId": source.connection_id,
            "configurationDigest": fingerprint,
            "expiresAt": expires_at,
            "id": id,
            "name": name,
            "repository": repo,
            "payload": payload,
        });
        Request::post(DELIVERY_PATH)
            .header("host", "localhost")
            .header("content-type", "application/json")
            .extension(ConnectInfo(
                "127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .extension(InstallationIdentity::trusted(InstallationRole::Owner, ""))
            .body(Body::from(delivery.to_string()))
            .unwrap()
    }
}

#[tokio::test]
async fn duplicate_follow_hints_recheck_only_the_linked_repository_once() {
    use axum::http::StatusCode;
    use tower::ServiceExt;

    for repo in ["other/repo", "fixture/repo"] {
        let f = Fixture::new().await;
        let request = github_delivery_request(&f, repo, "github").await;
        let mut issue = pr_checks::follow_issue();
        f.github.state(&json!({"issue": issue}));
        let mut condition = json!({
            "type": "github_follow",
            "kind": "issue",
            "number": 7,
            "projectId": f.project,
        });
        let snapshot = f.schedule(condition.clone()).await;
        condition["events"] = json!(["closed"]);
        condition["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
        assert_eq!(f.schedule(condition).await["deferred"], true);
        f.finish().await;
        conditions::poll_once(&f.s).await.unwrap();
        let waiting = f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].clone();
        assert!(waiting["nextCheckAt"].as_i64().is_some_and(|at| at > now()));
        let router = cairn_installation::http::router(f.s.clone()).await.unwrap();
        let expires_at = now() + 600_000;
        for _ in 0..10 {
            let hint = request(
                "issue_comment",
                "github:duplicate",
                json!({"action": "created", "issue": {"number": 7}}),
                expires_at,
            );
            assert_eq!(
                router.clone().oneshot(hint).await.unwrap().status(),
                StatusCode::OK
            );
        }
        let hinted = f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].clone();
        assert!(hinted["observation"].is_null());
        if repo == "other/repo" {
            assert_eq!(hinted["nextCheckAt"], waiting["nextCheckAt"]);
            continue;
        }
        assert!(hinted["nextCheckAt"].as_i64().is_some_and(|at| at <= now()));
        issue["state"] = "CLOSED".into();
        f.github.state(&json!({"issue": issue}));
        f.github.clear_calls();
        conditions::poll_once(&f.s).await.unwrap();
        conditions::poll_once(&f.s).await.unwrap();
        assert_eq!(f.calls().len(), 1);
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        assert_eq!(
            ready["wakeup"]["observation"]["pluginResult"]["triggered"],
            json!(["closed"])
        );
        assert!(f.tick().await["wakeup"].is_null());
    }
}

#[tokio::test]
async fn paired_workflow_hint_and_hook_schedule_only_one_pending_read() {
    use axum::http::StatusCode;
    use tower::ServiceExt;

    let f = Fixture::new().await;
    let hint = github_delivery_request(&f, "fixture/repo", "github_hint").await;
    let hook = github_delivery_request(&f, "fixture/repo", "github").await;
    f.schedule(f.github_condition()).await;
    f.finish().await;
    conditions::poll_once(&f.s).await.unwrap();
    f.github.clear_calls();

    let router = cairn_installation::http::router(f.s.clone()).await.unwrap();
    let expires_at = now() + 600_000;
    let payload = json!({"workflow_run": {"id": 42, "head_sha": SHA}});
    let delivery = hint(
        "workflow_run",
        "github:paired:ci",
        payload.clone(),
        expires_at,
    );
    assert_eq!(
        router.clone().oneshot(delivery).await.unwrap().status(),
        StatusCode::OK
    );
    conditions::poll_once(&f.s).await.unwrap();
    let pending = f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].clone();
    assert!(pending["nextCheckAt"].as_i64().is_some_and(|at| at > now()));
    assert_eq!(f.calls().len(), 1);

    let mut payload = payload;
    payload["action"] = json!("completed");
    payload["workflow_run"]["conclusion"] = json!("success");
    let delivery = hook("workflow_run", "github:paired", payload, expires_at);
    assert_eq!(
        router.oneshot(delivery).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"], pending);
    conditions::poll_once(&f.s).await.unwrap();
    assert_eq!(f.calls().len(), 1);
}

#[tokio::test]
async fn signed_workflow_hint_advances_a_saved_wait_and_still_requires_the_live_check() {
    use axum::http::StatusCode;
    use tower::ServiceExt;

    let f = Fixture::new().await;
    let request = github_delivery_request(&f, "fixture/repo", "github_hint").await;
    f.schedule(f.github_condition()).await;
    f.finish().await;
    conditions::poll_once(&f.s).await.unwrap();
    let waiting = f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].clone();
    assert!(waiting["nextCheckAt"].as_i64().is_some_and(|at| at > now()));
    assert!(waiting["observation"].is_null());
    let router = cairn_installation::http::router(f.s.clone()).await.unwrap();
    let expired = request(
        "workflow_run",
        "github:expired",
        json!({"workflow_run":{"id":42,"head_sha":SHA}}),
        now() - 1,
    );
    assert_eq!(
        router.clone().oneshot(expired).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        f.s.chat_detail(&f.chat).await.unwrap()["wakeup"]["nextCheckAt"],
        waiting["nextCheckAt"]
    );
    let expires_at = now() + 600_000;
    let instance = f.instance.clone();
    let revision =
        f.s.store
            .plugin_instance(&instance)
            .await
            .unwrap()
            .unwrap()
            .revision;
    f.s.store
        .transaction(move |db| {
            for number in 0..128 {
                db.save_plugin_event(&cairn_installation::plugins::queues::Event {
                    id: format!("full-{number}"),
                    instance_id: instance.clone(),
                    revision: revision.clone(),
                    name: "timer".into(),
                    payload: Value::Null,
                    author_id: None,
                    attempts: 0,
                    created_at: now(),
                    next_attempt_at: now(),
                })?;
            }
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(
        router
            .clone()
            .oneshot(request(
                "check_suite",
                "github:checks",
                json!({"check_suite":{"head_sha":SHA}}),
                expires_at
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let workflow = request(
        "workflow_run",
        "github:fixture",
        json!({"workflow_run":{"id":42,"head_sha":SHA,"conclusion":"success"}}),
        expires_at,
    );
    assert_eq!(
        router.clone().oneshot(workflow).await.unwrap().status(),
        StatusCode::OK
    );
    let hinted = f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].clone();
    assert!(hinted["nextCheckAt"].as_i64().is_some_and(|at| at <= now()));
    assert!(hinted["observation"].is_null());

    let poll_with_hint = async |response: Value, hint_id: &str, payload: Value| {
        let started = f.root.path().join("probe-started");
        let released = f.root.path().join("probe-released");
        f.github.state(&json!({
            "gate": {
                "path": "repos/fixture/repo/actions/runs/42",
                "started": started,
                "released": released,
            },
            "response": response,
        }));
        let service = f.s.clone();
        let probe = tokio::spawn(async move { conditions::poll_once(&service).await });
        common::eventually(
            Duration::from_secs(10),
            Duration::from_millis(10),
            || async { started.exists().then_some(()) },
        )
        .await;

        let later = request("workflow_run", hint_id, payload, expires_at);
        assert_eq!(
            router.clone().oneshot(later).await.unwrap().status(),
            StatusCode::OK
        );
        std::fs::write(&released, b"").unwrap();
        probe.await.unwrap().unwrap();
        std::fs::remove_file(started).unwrap();
        std::fs::remove_file(released).unwrap();
    };

    poll_with_hint(
        workflow_response("in_progress", None),
        "github:in-flight",
        json!({ "workflow_run": { "id": 42, "head_sha": SHA } }),
    )
    .await;
    let still_due = f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].clone();
    assert!(
        still_due["nextCheckAt"]
            .as_i64()
            .is_some_and(|at| at <= now())
    );
    assert!(still_due["observation"].is_null());

    poll_with_hint(
        workflow_response("completed", Some("cancelled")),
        "github:in-flight-terminal",
        json!({ "workflow_run": { "id": 42, "head_sha": SHA, "conclusion": "success" } }),
    )
    .await;
    let observed = f.s.chat_detail(&f.chat).await.unwrap()["wakeup"]["observation"].clone();
    assert_eq!(observed["pluginResult"]["conclusion"], "cancelled");
}

#[tokio::test]
async fn github_wait_targets_reach_both_chat_readers() {
    let f = Fixture::new().await;
    f.github.state(&json!({
        "response": {
            "id": 42,
            "head_sha": SHA,
            "status": "in_progress",
            "repository": { "id": 3 },
            "pull_requests": [{ "number": 7, "base": { "repo": { "id": 3 } } }],
        },
    }));
    let wait = f.schedule(f.github_condition()).await;
    let details = &wait["wakeup"]["display"]["details"];
    assert_eq!(details[2], "fixture/repo");
    assert_eq!(details[3], "PR #7");

    let public = common::relay_fixture::grant(&f.s, &["read"]).await;
    let app = common::relay_fixture::router(f.s.clone()).await.unwrap();
    for (endpoint, token) in [
        ("/mcp", public.as_str()),
        ("/mcp-installation", f.token.as_str()),
    ] {
        let response = common::mcp_tool(
            &app,
            endpoint,
            token,
            "get_chat",
            json!({ "chatId": f.chat }),
        )
        .await;
        let output = &response["result"]["structuredContent"]["result"];
        let wakeup = &output["chat"]["execution"]["wakeup"];
        assert_eq!(&wakeup["display"]["details"], details, "{endpoint}");
        assert_eq!(wakeup["condition"]["input"]["runId"], 42);
    }
}

#[tokio::test]
async fn github_monitor_pins_identity_and_wakes_on_failure_without_polling_the_llm() {
    let f = Fixture::new().await;
    let wait = f.schedule(f.github_condition()).await;
    let repeated = wait_for::schedule(&f.s, &f.token, &json!({
        "conditions": [{ "type": "github_workflow", "projectId": f.project, "runId": 42.0, "headSha": SHA }],
        "timeoutSeconds": 420.0, "reason": "Wait for result",
    })).await.unwrap();
    assert_eq!(wait, repeated);
    assert_eq!(f.calls().len(), 1);
    f.finish().await;
    conditions::poll_once(&f.s).await.unwrap();
    assert_eq!(f.calls().len(), 2);
    assert_eq!(f.tick().await["execution"]["status"], "succeeded");
    conditions::poll_once(&f.s).await.unwrap();
    assert_eq!(
        f.calls().len(),
        2,
        "Polling respects the persisted interval"
    );
    f.github_state("completed", Some("cancelled"));
    f.next_poll().await;
    let restarted = f.restart().await;
    conditions::poll_once(&restarted).await.unwrap();
    let result = restarted.chat_detail(&f.chat).await.unwrap()["wakeup"]["observation"].clone();
    assert_eq!(result["pluginResult"]["conclusion"], "cancelled");
    assert_eq!(result["pluginResult"]["headSha"], SHA);
    restarted.chat_tick(&HashSet::new()).await.unwrap();
    assert!(f.resumed_observation().await.contains("cancelled"));
    assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
    for call in f.calls() {
        assert_eq!(call["path"], "repos/fixture/repo/actions/runs/42");
        assert_eq!(call["token"], "fixture-shared-token");
    }
    assert_eq!(wait["wakeup"]["display"]["short"], "GitHub workflow");
    assert_eq!(wait["wakeup"]["display"]["details"][2], "fixture/repo");
    assert_eq!(result["display"]["tone"], "warning");
    assert_eq!(result["pluginResult"]["pluginId"], "github");
}

#[tokio::test]
async fn github_monitor_only_probes_resumable_wakeups() {
    let f = Fixture::new().await;
    f.schedule(f.github_condition()).await;
    f.finish().await;
    let chat = f.s.conversation_boundary(&f.chat).await.unwrap();
    let run = f.s.store.run(&f.run).await.unwrap();

    for (field, value) in [("paused", json!(true)), ("lifecycle", json!("deleted"))] {
        let mut blocked = chat.clone();
        blocked[field] = value;
        blocked["revision"] = f.s.conversation_boundary(&f.chat).await.unwrap()["revision"].clone();
        let blocked = f.s.store.save_conversation_boundary(blocked).await.unwrap();
        conditions::poll_once(&f.s).await.unwrap();
        assert_eq!(f.calls().len(), 1, "chat guard: {field}");
        assert_eq!(f.s.conversation_boundary(&f.chat).await.unwrap(), blocked);
    }
    let mut chat = chat;
    chat["revision"] = f.s.conversation_boundary(&f.chat).await.unwrap()["revision"].clone();
    let chat = f.s.store.save_conversation_boundary(chat).await.unwrap();

    for (field, value) in [
        ("status", json!("running")),
        ("recoveryPending", json!(true)),
        ("cancelRequestedAt", json!(1)),
        ("chatExecution", json!({ "messageId": "another-turn" })),
    ] {
        f.s.store
            .change_run_fixture(&f.run, json!({ (field): value }))
            .await
            .unwrap();
        conditions::poll_once(&f.s).await.unwrap();
        assert_eq!(f.calls().len(), 1, "run guard: {field}");
        assert_eq!(f.s.conversation_boundary(&f.chat).await.unwrap(), chat);
        f.s.store
            .change_run_fixture(&f.run, json!({ (field): run[field] }))
            .await
            .unwrap();
    }

    // The original, still-resumable wait remains observable after the guards clear.
    f.github_state("completed", Some("success"));
    conditions::poll_once(&f.s).await.unwrap();
    assert_eq!(f.calls().len(), 2);
    assert_eq!(
        f.s.conversation_boundary(&f.chat).await.unwrap()["wakeup"]["observation"]["pluginResult"]
            ["conclusion"],
        "success"
    );
}

#[tokio::test]
async fn github_monitor_rechecks_a_pause_after_the_probe() {
    let f = Fixture::new().await;
    f.schedule(f.github_condition()).await;
    f.finish().await;
    f.gate_github_probe("completed", Some("success"));
    let s = f.s.clone();
    let observer = tokio::spawn(async move { conditions::poll_once(&s).await });
    f.wait_for_github_call(2).await;

    // Pause the stored conversation directly, keeping its wakeup, to isolate
    // the eligibility guard from a pause request's own wakeup handling.
    let mut chat = f.s.conversation_boundary(&f.chat).await.unwrap();
    chat["paused"] = true.into();
    let chat = f.s.store.save_conversation_boundary(chat).await.unwrap();
    f.release_github_probe();
    observer.await.unwrap().unwrap();
    assert_eq!(f.s.conversation_boundary(&f.chat).await.unwrap(), chat);
    assert_eq!(f.calls().len(), 2);
}

#[tokio::test]
async fn pending_conditions_time_out_and_pause_holds_the_same_deadline() {
    for github in [false, true] {
        let f = Fixture::new().await;
        let condition = if github {
            f.github_condition()
        } else {
            json!({ "type": "task_finished", "chatId": f.target().await["chatId"] })
        };
        f.schedule(condition).await;
        f.finish().await;
        f.s.chat_pause(&f.chat, true).await.unwrap();
        f.due().await;
        assert_eq!(f.tick().await["execution"]["status"], "succeeded");
        f.s.chat_pause(&f.chat, false).await.unwrap();
        let result = f.tick().await;
        assert_eq!(result["execution"]["status"], "queued");
        assert!(f.resumed_observation().await.contains("timed_out"));
        assert!(result["wakeup"].is_null());
    }
}

#[tokio::test]
async fn late_github_results_cannot_restore_a_wait_replaced_by_user_input() {
    let f = Fixture::new().await;
    f.schedule(f.github_condition()).await;
    f.finish().await;
    f.gate_github_probe("completed", Some("success"));
    let s = f.s.clone();
    let observer = tokio::spawn(async move { conditions::poll_once(&s).await });
    f.wait_for_github_call(2).await;
    f.s.chat_send(&f.chat, json!({ "id": id(), "text": "Change the plan" }))
        .await
        .unwrap();
    f.release_github_probe();
    observer.await.unwrap().unwrap();
    assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
    let detail = f.tick().await;
    assert_eq!(
        detail["execution"]["chatExecution"]["text"],
        "Change the plan"
    );
}

#[tokio::test]
async fn transient_github_errors_preserve_the_wait_and_never_expose_cli_output() {
    let f = Fixture::new().await;
    f.schedule(f.github_condition()).await;
    f.finish().await;
    std::fs::write(f.root.path().join("github-state.json"), "{\"error\":true}").unwrap();
    conditions::poll_once(&f.s).await.unwrap();
    let failed = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(failed["wakeup"].is_object());
    assert!(failed["wakeup"]["lastError"].is_string());
    assert!(!failed.to_string().contains("fixture-secret"));
    assert_eq!(f.tick().await["execution"]["status"], "succeeded");
    // GitHub answers again, without a result yet: the conversation no longer reports an outage.
    f.github_state("in_progress", None);
    f.next_poll().await;
    conditions::poll_once(&f.s).await.unwrap();
    let recovered = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(recovered["wakeup"].is_object());
    assert!(recovered["wakeup"].get("lastError").is_none());
    f.github_state("completed", Some("success"));
    f.next_poll().await;
    conditions::poll_once(&f.s).await.unwrap();
    assert_eq!(f.tick().await["execution"]["status"], "queued");
}

#[tokio::test]
async fn permissions_origins_and_workflow_commit_mismatches_are_rechecked() {
    let f = Fixture::new().await;
    let mut invalid = f.github_condition();
    invalid["headSha"] = "2222222222222222222222222222222222222222".into();
    assert!(
        wait_for::schedule(
            &f.s,
            &f.token,
            &json!({ "conditions": [invalid], "timeoutSeconds": 420, "reason": "Wrong commit" })
        )
        .await
        .is_err()
    );
    assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
    f.schedule(f.github_condition()).await;
    f.finish().await;
    let calls = f.calls().len();
    let mut project = f.s.get_project(&f.project).await.unwrap();
    project.origin = "https://github.com/another/repository.git".into();
    f.s.store
        .transaction(move |db| db.save_project(&project, Some(&project.revision)))
        .await
        .unwrap();
    conditions::poll_once(&f.s).await.unwrap();
    assert_eq!(f.calls().len(), calls);
    assert_eq!(
        f.s.chat_detail(&f.chat).await.unwrap()["wakeup"]["observation"]["state"],
        "unavailable"
    );

    // Plugin grants are live: withdrawing the instance ends the wait without a query.
    let f = Fixture::new().await;
    f.schedule(f.github_condition()).await;
    f.finish().await;
    common::enable_plugin(&f.s, "github", &f.instance, &json!({ "enabled": false }))
        .await
        .unwrap();
    conditions::poll_once(&f.s).await.unwrap();
    assert_eq!(f.calls().len(), 1);
    assert_eq!(
        f.s.chat_detail(&f.chat).await.unwrap()["wakeup"]["observation"]["state"],
        "unavailable"
    );
    let resumed = f.tick().await;
    assert_eq!(resumed["execution"]["status"], "queued");
    assert!(f.resumed_observation().await.contains("unavailable"));
}

#[tokio::test]
async fn delay_replaces_condition_waits_and_private_tokens_follow_agent_identity() {
    let f = Fixture::new().await;
    connections::remove(&f.s, "github", &f.instance)
        .await
        .unwrap();
    github::instance(&f.s, "Main's own", "fixture-only-token", &[MAIN_AGENT_ID]).await;
    f.github.clear_calls();
    let wait = f.schedule(f.github_condition()).await;
    assert_eq!(f.calls()[0]["token"], "fixture-only-token");
    let replaced = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({ "conditions": [{ "type": "delay", "seconds": 420 }], "reason": "Wait for result" }),
    )
    .await
    .unwrap()["wakeup"]
        .clone();
    assert!(replaced["condition"].is_null());
    assert_ne!(replaced["id"], wait["wakeup"]["id"]);

    let target = f.target().await;
    let mut other = target.clone();
    other["snapshot"]["agent"]["id"] = id().into();
    f.s.store
        .change_run(
            text(&target, "chatId"),
            cairn_installation::runs::RunChanges::snapshot(
                serde_json::from_value(other["snapshot"].clone()).unwrap(),
            ),
        )
        .await
        .unwrap();
    let result = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({
            "conditions": [{ "type": "task_finished", "chatId": target["chatId"] }],
            "timeoutSeconds": 420,
            "reason": "Observe another agent",
        }),
    )
    .await;
    assert_eq!(result.unwrap()["deferred"], true);
}

#[tokio::test]
async fn deferred_target_conversations_are_not_finished_and_cycles_are_rejected() {
    let f = Fixture::new().await;
    let target = f.target().await;
    let mut other =
        f.s.conversation_boundary(text(&target, "chatId"))
            .await
            .unwrap();
    other["wakeup"] = json!({
        "id": id(), "messageId": target["chatExecution"]["messageId"],
        "reason": "Dependency fixture", "seconds": 420, "createdAt": now(),
        "condition": { "type": "task_finished", "chatId": f.chat },
        "wakeAt": now() + 420000,
    });
    let mut other = f.s.store.save_conversation_boundary(other).await.unwrap();
    f.s.store
        .change_run(
            text(&target, "chatId"),
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Succeeded),
        )
        .await
        .unwrap();
    let input = json!({
        "conditions": [{ "type": "task_finished", "chatId": target["chatId"] }],
        "timeoutSeconds": 420,
        "reason": "Join other work",
    });
    assert_eq!(
        wait_for::schedule(&f.s, &f.token, &input)
            .await
            .unwrap_err()
            .status,
        409
    );
    other["wakeup"]["condition"] = Value::Null;
    f.s.store.save_conversation_boundary(other).await.unwrap();
    assert_eq!(
        wait_for::schedule(&f.s, &f.token, &input).await.unwrap()["deferred"],
        true
    );
}

#[tokio::test]
async fn input_validation_self_waits_and_pending_steering_cannot_register_wakeups() {
    let f = Fixture::new().await;
    for condition in [
        json!({ "type": "http", "url": "http://localhost/" }),
        json!({ "type": "run_finished", "runId": f.run }),
        json!({ "type": "task_finished", "chatId": f.chat }),
        json!({ "type": "task_finished", "chatId": "not-a-uuid" }),
        json!({ "type": "github_workflow", "projectId": id(), "runId": 42, "headSha": SHA }),
        json!({ "type": "github_workflow", "projectId": f.project, "runId": 42, "headSha": "main" }),
    ] {
        assert!(
            wait_for::schedule(
                &f.s,
                &f.token,
                &json!({ "conditions": [condition], "reason": "Wait", "timeoutSeconds": 420 })
            )
            .await
            .is_err()
        );
    }
    for seconds in [json!(0), json!(86401), json!(1.5), json!("420")] {
        assert!(wait_for::schedule(&f.s, &f.token, &json!({ "conditions": [f.github_condition()], "reason": "Wait", "timeoutSeconds": seconds })).await.is_err());
    }
    f.s.chat_send(
        &f.chat,
        json!({ "id": id(), "text": "Fresh input", "mode": "steer" }),
    )
    .await
    .unwrap();
    assert!(
        wait_for::schedule(
            &f.s,
            &f.token,
            &json!({ "conditions": [f.github_condition()], "reason": "Wait", "timeoutSeconds": 420 })
        )
        .await
        .is_err()
    );
    assert_eq!(f.calls().len(), 0);
    assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
}

#[tokio::test]
async fn queued_follow_ups_do_not_prevent_registering_a_wait() {
    let f = Fixture::new().await;
    f.s.chat_send(
        &f.chat,
        json!({ "id": id(), "text": "Afterwards, tidy up" }),
    )
    .await
    .unwrap();
    let result = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({ "conditions": [f.github_condition()], "reason": "Wait for CI", "timeoutSeconds": 420 }),
    )
    .await
    .unwrap();
    assert_eq!(result["deferred"], true);
    f.finish().await;

    let held = f.tick().await;
    assert_eq!(held["execution"]["status"], "succeeded");
    assert!(held["wakeup"]["condition"].is_object());
}

#[tokio::test]
async fn newly_queued_input_during_the_initial_probe_cannot_be_held_by_a_wait() {
    for replacing_wakeup in [false, true] {
        let f = Fixture::new().await;
        let earlier = id();
        f.s.chat_send(
            &f.chat,
            json!({ "id": earlier, "text": "Earlier follow-up" }),
        )
        .await
        .unwrap();
        if replacing_wakeup {
            wait_for::schedule(
                &f.s,
                &f.token,
                &json!({ "conditions": [{ "type": "delay", "seconds": 420 }], "reason": "Earlier wait" }),
            )
            .await
            .unwrap();
        }
        let request = f.start_old_plan().await;
        f.s.chat_send(
            &f.chat,
            json!({ "id": id(), "text": "New instruction during the probe" }),
        )
        .await
        .unwrap();
        f.release_github_probe();

        assert_eq!(request.await.unwrap().unwrap_err().status, 409);
        assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
        f.finish().await;
        assert_eq!(
            f.tick().await["execution"]["chatExecution"]["messageId"],
            earlier
        );
    }
}

#[tokio::test]
async fn delivered_steering_input_during_the_initial_probe_cannot_be_overwritten() {
    let f = Fixture::new().await;
    let request = f.start_old_plan().await;
    let message = id();
    f.s.chat_send(
        &f.chat,
        json!({ "id": message, "text": "Change the plan", "mode": "steer" }),
    )
    .await
    .unwrap();
    f.s.chat_acknowledge(&f.run, &message).await.unwrap();
    f.release_github_probe();
    assert_eq!(request.await.unwrap().unwrap_err().status, 409);
    assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
}

#[tokio::test]
async fn watchers_share_requests_only_for_the_same_granted_project_origin() {
    for origin_changed in [false, true] {
        let f = Fixture::new().await;
        f.schedule(f.github_condition()).await;
        f.finish().await;
        if origin_changed {
            let mut project = f.s.get_project(&f.project).await.unwrap();
            project.origin = "git@github.com:fixture/repo.git".into();
            f.s.store
                .transaction(move |db| db.save_project(&project, Some(&project.revision)))
                .await
                .unwrap();
        }
        let second = f.s.chat_create(json!({})).await.unwrap();
        let chat = text(&second, "id");
        let message = id();
        f.s.chat_send(
            chat,
            json!({ "id": message, "text": "Another conversation" }),
        )
        .await
        .unwrap();
        f.s.chat_tick(&HashSet::from([f.run.clone()]))
            .await
            .unwrap();
        let mut run = f.s.chat_detail(chat).await.unwrap()["execution"].clone();
        f.s.store
            .change_run(
                text(&run, "chatId"),
                cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
            )
            .await
            .unwrap();
        run = f.s.store.run(text(&run, "chatId")).await.unwrap();
        f.s.chat_acknowledge(text(&run, "chatId"), &message)
            .await
            .unwrap();
        let config = f.s.mcps.run_configuration(&f.s, &run).await.unwrap();
        let second_wait = wait_for::schedule(
            &f.s,
            text(&config["env"], "CAIRN_MCP_RUN_TOKEN"),
            &json!({
                "conditions": [f.github_condition()], "reason": "Also waiting", "timeoutSeconds": 600,
            }),
        )
        .await
        .unwrap();
        f.s.store
            .change_run(
                text(&run, "chatId"),
                cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Succeeded),
            )
            .await
            .unwrap();
        assert_eq!(f.calls().len(), 2);
        f.github_state("completed", Some("success"));
        conditions::poll_once(&f.s).await.unwrap();
        assert_eq!(f.calls().len(), 3);
        let first = f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].clone();
        let second = f.s.chat_detail(chat).await.unwrap()["wakeup"].clone();
        if origin_changed {
            assert_eq!(first["observation"]["state"], "unavailable");
            assert_eq!(second["observation"]["state"], "completed");
        } else {
            assert_eq!(first["observation"], second["observation"]);
        }
        assert_ne!(first["id"], second["id"]);
        assert_eq!(second["wakeAt"], second_wait["wakeup"]["wakeAt"]);
    }
}

#[tokio::test]
async fn all_existing_cancellation_paths_also_invalidate_condition_waits() {
    for action in ["message", "cancel", "delete", "failure"] {
        let f = Fixture::new().await;
        f.schedule(f.github_condition()).await;
        f.finish().await;
        match action {
            "message" => {
                f.s.chat_send(&f.chat, json!({ "id": id(), "text": "Change of plan" }))
                    .await
                    .unwrap();
            }
            "cancel" => f.s.worker.cancel(&f.s, &f.run).await.unwrap(),
            "delete" => {
                f.s.chat_delete(&f.chat, true).await.unwrap();
            }
            "failure" => {
                f.s.chat_pause(&f.chat, true).await.unwrap();
                f.s.store
                    .change_run(
                        &f.run,
                        cairn_installation::runs::RunChanges::status(
                            cairn_contracts::RunStatus::Failed,
                        ),
                    )
                    .await
                    .unwrap();
            }
            _ => unreachable!(),
        }
        conditions::poll_once(&f.s).await.unwrap();
        assert!(f.tick().await["wakeup"].is_null(), "{action}");
        assert_eq!(
            f.calls().len(),
            1,
            "{action}: a cancelled wait must not query GitHub"
        );
    }
}

#[tokio::test]
async fn git_suffixes_and_installation_grant_flags_cannot_change_the_target_scope() {
    let f = Fixture::with_origin("https://github.com/fixture/repo.git.git").await;
    f.schedule(f.github_condition()).await;
    assert_eq!(
        f.calls()[0]["path"],
        "repos/fixture/repo.git/actions/runs/42"
    );
    let target = f.target().await;
    let key = cairn_installation::auth::hex_digest(&f.token);
    let mut grant = f.s.store.mcp_run_grant(&key).await.unwrap().unwrap();
    grant.workspace = false;
    f.s.store
        .transaction(move |db| db.save_mcp_run_grant(&key, &grant, None))
        .await
        .unwrap();
    let result = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({
            "conditions": [{ "type": "task_finished", "chatId": target["chatId"] }],
            "reason": "Narrower grant", "timeoutSeconds": 420,
        }),
    )
    .await;
    assert_eq!(result.unwrap_err().status, 401);
}

#[tokio::test]
async fn projects_registered_with_ssh_remotes_can_wait_for_their_ci() {
    // Cairn stores SSH remotes without their user: `git@github.com:o/r.git` becomes
    // `github.com:o/r.git` and `ssh://git@github.com/…` becomes `ssh://github.com/…`.
    for origin in [
        "github.com:fixture/repo.git",
        "ssh://github.com/fixture/repo.git",
        "git@github.com:fixture/repo.git",
    ] {
        let f = Fixture::with_origin(origin).await;
        let wait = f.schedule(f.github_condition()).await;
        assert_eq!(wait["deferred"], true, "{origin}: {wait}");
        assert_eq!(
            f.calls()[0]["path"],
            "repos/fixture/repo/actions/runs/42",
            "{origin}"
        );
    }
    let f = Fixture::with_origin("https://gitlab.com/fixture/repo.git").await;
    let result = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({ "conditions": [f.github_condition()], "reason": "Elsewhere", "timeoutSeconds": 420 }),
    )
    .await;
    assert_eq!(result.unwrap_err().status, 409);
    assert!(f.calls().is_empty());
}

#[tokio::test]
async fn scoped_agent_token_removal_never_falls_back_to_shared_credentials() {
    let f = Fixture::new().await;
    let agent =
        f.s.agent_fixture(
            json!({
                "name": "Scoped watcher",
                "access": { "projects": [f.project], "installation": true },
            }),
            None,
        )
        .await
        .unwrap();
    let dedicated =
        github::instance(&f.s, "Scoped", "fixture-only-token", &[text(&agent, "id")]).await;
    f.github.clear_calls();
    let chat =
        f.s.chat_create(json!({ "agentId": agent["id"] }))
            .await
            .unwrap();
    let chat_id = text(&chat, "id");
    let message = id();
    f.s.chat_send(
        chat_id,
        json!({ "id": message, "text": "Wait for allowed CI" }),
    )
    .await
    .unwrap();
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    let run = f.s.chat_detail(chat_id).await.unwrap()["execution"].clone();
    f.s.store
        .change_run(
            text(&run, "chatId"),
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
        )
        .await
        .unwrap();
    f.s.chat_acknowledge(text(&run, "chatId"), &message)
        .await
        .unwrap();
    let config = f.s.mcps.run_configuration(&f.s, &run).await.unwrap();
    let result = wait_for::schedule(
        &f.s,
        text(&config["env"], "CAIRN_MCP_RUN_TOKEN"),
        &json!({
            "conditions": [f.github_condition()], "reason": "Scoped CI", "timeoutSeconds": 420,
        }),
    )
    .await
    .unwrap();
    assert_eq!(result["deferred"], true);
    assert_eq!(f.calls()[0]["token"], "fixture-only-token");
    assert!(!result.to_string().contains("fixture-only-token"));
    f.s.store
        .change_run(
            text(&run, "chatId"),
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Succeeded),
        )
        .await
        .unwrap();
    connections::remove(&f.s, "github", &dedicated)
        .await
        .unwrap();
    conditions::poll_once(&f.s).await.unwrap();
    assert_eq!(f.calls().len(), 1);
    assert_eq!(
        f.s.chat_detail(chat_id).await.unwrap()["wakeup"]["observation"]["state"],
        "unavailable"
    );
}

fn milliseconds(samples: &mut [f64]) -> Value {
    samples.sort_by(f64::total_cmp);
    json!({
        "meanMs": samples.iter().sum::<f64>() / samples.len() as f64,
        "medianMs": samples[samples.len() / 2],
        "p95Ms": samples[(samples.len() * 95).div_ceil(100) - 1],
        "samples": samples.len(),
    })
}

fn child_cpu_ms() -> f64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    assert_eq!(
        unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, &mut usage) },
        0
    );
    let millis = |time: libc::timeval| time.tv_sec as f64 * 1000.0 + time.tv_usec as f64 / 1000.0;
    millis(usage.ru_utime) + millis(usage.ru_stime)
}

#[tokio::test]
#[ignore = "reproducible local metadata measurements; run explicitly without other tests"]
async fn measure_wait_metadata() {
    for mode in ["delay", "at", "task_finished", "github_pr_checks"] {
        let f = Fixture::new().await;
        let target = f.target().await;
        if mode == "github_pr_checks" {
            pr_checks::pending(&f);
        }
        let mut writes = Vec::new();
        let cpu_start = common::process_cpu_ms();
        let child_cpu_start = child_cpu_ms();
        for i in 0..100 {
            let reason = format!("Measurement {i}");
            let started = std::time::Instant::now();
            if !matches!(mode, "delay" | "at") {
                let condition = if mode == "task_finished" {
                    json!({ "type": "task_finished", "chatId": target["chatId"] })
                } else {
                    json!({ "type": "github_pr_checks", "projectId": f.project, "prNumber": 7, "headSha": SHA })
                };
                wait_for::schedule(
                    &f.s,
                    &f.token,
                    &json!({
                        "conditions": [condition],
                        "reason": reason,
                        "timeoutSeconds": 420,
                    }),
                )
                .await
                .unwrap();
            } else {
                let condition = if mode == "delay" {
                    json!({ "type": "delay", "seconds": 420 })
                } else {
                    json!({
                        "type": "at",
                        "date": chrono::DateTime::from_timestamp_millis(now() + 420_000).unwrap().to_rfc3339(),
                    })
                };
                wait_for::schedule(
                    &f.s,
                    &f.token,
                    &json!({ "conditions": [condition], "reason": reason }),
                )
                .await
                .unwrap();
            }
            writes.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        let write_cpu_ms = common::process_cpu_ms() - cpu_start;
        let child_cpu_ms = child_cpu_ms() - child_cpu_start;
        let chat = f.s.conversation_boundary(&f.chat).await.unwrap();
        let mut warm = Vec::new();
        for _ in 0..500 {
            let started = std::time::Instant::now();
            std::hint::black_box(f.s.conversation_boundary(&f.chat).await.unwrap());
            warm.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        let mut reopened = Vec::new();
        let mut pool_open = Vec::new();
        for _ in 0..20 {
            let started = std::time::Instant::now();
            let store = cairn_installation::store::Store::open(&f.s.config.data_dir).unwrap();
            pool_open.push(started.elapsed().as_secs_f64() * 1000.0);
            let started = std::time::Instant::now();
            std::hint::black_box(store.conversation_boundary(&f.chat).await.unwrap());
            reopened.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        let index_bytes =
            f.s.store
                .read(|db| {
                    Ok(db
                        .0
                        .query_row(
                            "SELECT SUM(pgsize) FROM dbstat WHERE name='events_user_input'",
                            [],
                            |row| row.get::<_, Option<i64>>(0),
                        )
                        .ok()
                        .flatten())
                })
                .await
                .unwrap();
        println!(
            "WAIT_FOR_MEASUREMENT {}",
            json!({
                "mode": mode,
                "chatEncodedBytes": serde_json::to_vec(&chat).unwrap().len(),
                "wakeupEncodedBytes": serde_json::to_vec(&chat["wakeup"]).unwrap().len(),
                "write": milliseconds(&mut writes),
                "writeProcessCpuMs": write_cpu_ms,
                "writeChildCpuMs": child_cpu_ms,
                "externalProbeRequests": f.calls().len(),
                "warmRead": milliseconds(&mut warm),
                "firstReadFreshPool": milliseconds(&mut reopened),
                "freshPoolOpen": milliseconds(&mut pool_open),
                "userInputIndexBytes": index_bytes,
                "availableCpuThreads": std::thread::available_parallelism().unwrap().get(),
            })
        );
    }
}
