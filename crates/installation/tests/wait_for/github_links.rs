use super::*;
use axum::{body::Body, http::StatusCode};
use cairn_installation::{
    auth::{InstallationIdentity, InstallationRole},
    chats::github::poll_once,
};

fn item(f: &Fixture, action: &str) -> Value {
    json!({
        "action": action,
        "chatId": f.chat,
        "projectId": f.project,
        "number": 7,
        "kind": "pull",
    })
}

async fn http(
    s: &Arc<Service>,
    account: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let app = cairn_installation::http::router(s.clone()).await.unwrap();
    let request = common::request(if body.is_some() { "POST" } else { "GET" }, path)
        .extension(InstallationIdentity::trusted(
            InstallationRole::Owner,
            account,
        ))
        .header("content-type", "application/json")
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = common::send(&app, request).await;
    (response.status(), common::read_json(response).await)
}

async fn change(f: &Fixture, account: &str, input: Value) -> Value {
    let path = format!("/api/chats/{}/github-links", f.chat);
    let (status, result) = http(&f.s, account, &path, Some(input)).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    result
}

async fn list(s: &Arc<Service>, account: &str, query: &str) -> Value {
    let (status, result) = http(s, account, &format!("/api/github-links?{query}"), None).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    result
}

#[tokio::test]
async fn five_links_survive_restart_and_reverse_lookup_never_crosses_repositories() {
    let f = Fixture::new().await;
    let (first, chat, second) = (f.project.clone(), f.chat.clone(), id());
    let other = second.clone();
    f.s.store
        .transaction(move |db| {
            let mut project = db.project(&first)?.unwrap();
            project.id = cairn_contracts::ProjectId(uuid::Uuid::parse_str(&other).unwrap());
            project.origin = "git@github.com:Elsewhere/Repo.git".into();
            project.settings.name = "Another".into();
            project.settings.path.push_str("-other");
            db.save_project(&project, None)?;
            let mut available = db.run(&chat)?.unwrap()["snapshot"]["availableProjects"].clone();
            let mut entry = available[0].clone();
            entry["id"] = other.into();
            entry["origin"] = project.origin.into();
            available.as_array_mut().unwrap().push(entry);
            db.update_run_boundary_fixture(
                &chat,
                &json!({"snapshot": {"availableProjects": available}}),
            )?;
            Ok(())
        })
        .await
        .unwrap();
    for (project, kind, number) in [
        (&f.project, "pull", 7),
        (&second, "pull", 7),
        (&second, "pull", 8),
        (&f.project, "issue", 9),
        (&second, "issue", 9),
    ] {
        let input = json!({
            "projectId":project,
            "kind":kind,
            "number":number,
            "action":"link",
        });
        change(&f, "owner", input.clone()).await;
        change(&f, "owner", input).await;
    }
    let s = f.restart().await;
    let saved = list(&s, "owner", &format!("chatId={}", f.chat)).await;
    assert_eq!(saved["links"].as_array().unwrap().len(), 5);
    assert_eq!(saved["projects"].as_array().unwrap().len(), 2);
    let reverse = list(&s, "owner", "repository=Elsewhere%2FRepo&number=7").await;
    assert_eq!(reverse["links"].as_array().unwrap().len(), 1);
    assert_eq!(reverse["links"][0]["projectId"], second);
    assert_eq!(reverse["links"][0]["chatId"], f.chat);
}

#[tokio::test]
async fn inferred_wait_links_can_be_removed_and_explicitly_restored() {
    let f = Fixture::new().await;
    let mut follow = item(&f, "link");
    let query = format!("chatId={}", f.chat);
    f.github.state(&json!({"pr":pr_checks::follow_pr()}));
    let condition = json!({
        "type":"github_follow",
        "projectId":f.project,
        "number":7,
        "kind":"pull",
    });
    f.schedule(condition.clone()).await;
    assert_eq!(list(&f.s, "owner", &query).await["links"][0]["number"], 7);
    change(&f, "owner", item(&f, "unlink")).await;
    f.schedule(condition).await;
    assert_eq!(list(&f.s, "owner", &query).await["links"], json!([]));
    assert_eq!(
        change(&f, "owner", follow.clone()).await["links"][0]["number"],
        7
    );
    follow["action"] = "unlink".into();
    assert_eq!(change(&f, "owner", follow).await["links"], json!([]));
}

async fn conflict(f: &Fixture) {
    let mut pr = pr_checks::follow_pr();
    pr["mergeable"] = "CONFLICTING".into();
    f.github.state(&json!({"pr":pr}));
    change(f, "alice", item(f, "link")).await;
    poll_once(&f.s).await.unwrap();
    let view = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
    assert_eq!(view["links"][0]["headSha"], SHA, "{view}");
    assert_eq!(view["links"][0]["mergeable"], "conflicting");
}

#[tokio::test]
async fn reminders_never_touch_the_chat_or_another_account_and_do_not_repeat() {
    let f = Fixture::new().await;
    f.finish().await;
    let before = f.s.chat_detail(&f.chat).await.unwrap();
    conflict(&f).await;
    let mut remind = item(&f, "remind");
    remind["events"] = json!(["conflicts", "comments"]);
    let first = change(&f, "alice", remind.clone()).await;
    assert_eq!(first["links"][0]["alerts"], json!(["conflicts"]));
    assert_eq!(
        list(&f.s, "bob", "alertsOnly=true").await["links"],
        json!([])
    );
    change(&f, "bob", remind.clone()).await;
    change(&f, "alice", item(&f, "ack")).await;
    change(&f, "alice", remind).await;
    poll_once(&f.s).await.unwrap();
    assert_eq!(
        list(&f.s, "alice", "alertsOnly=true").await["links"],
        json!([])
    );
    assert_eq!(
        list(&f.s, "bob", "alertsOnly=true").await["links"][0]["alerts"],
        json!(["conflicts"])
    );
    let mut pr = pr_checks::follow_pr();
    pr["comments"]["nodes"] = json!([{
        "id":"a",
        "createdAt":"2026-01-01T00:00:00Z",
        "author":{"__typename":"User"},
    }]);
    f.github.state(&json!({"pr":pr}));
    change(&f, "alice", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    assert_eq!(
        list(&f.s, "alice", "alertsOnly=true").await["links"][0]["alerts"],
        json!(["comments"])
    );
    assert_eq!(f.s.chat_detail(&f.chat).await.unwrap(), before);
}

fn wait(f: &Fixture) -> Value {
    let mut input = item(f, "wait");
    input["headSha"] = SHA.into();
    input["timeoutSeconds"] = 600.into();
    input["events"] = json!(["conflicts"]);
    input
}

#[tokio::test]
async fn pinned_wait_survives_restart_rejects_stale_heads_and_resumes_once() {
    let f = Fixture::new().await;
    f.finish().await;
    conflict(&f).await;
    let mut stale = wait(&f);
    stale["headSha"] = "2".repeat(40).into();
    let path = format!("/api/chats/{}/github-links", f.chat);
    assert_eq!(
        http(&f.s, "alice", &path, Some(stale)).await.0,
        StatusCode::CONFLICT
    );
    change(&f, "alice", wait(&f)).await;
    let restarted = f.restart().await;
    conditions::poll_once(&restarted).await.unwrap();
    conditions::poll_once(&restarted).await.unwrap();
    let ready = restarted.chat_detail(&f.chat).await.unwrap();
    assert_eq!(
        ready["wakeup"]["observation"]["pluginResult"]["triggered"],
        json!(["conflicts"]),
        "{ready}"
    );
    restarted.chat_tick(&HashSet::new()).await.unwrap();
    let resumed = restarted.chat_detail(&f.chat).await.unwrap();
    assert!(resumed["wakeup"].is_null());
    assert_eq!(resumed["messages"].as_array().unwrap().len(), 1);
    assert_eq!(resumed["execution"]["sessionId"], "saved-session");
}

#[tokio::test]
async fn revoked_source_prevents_reads_and_continuation_even_after_a_confirmed_result() {
    let f = Fixture::new().await;
    f.finish().await;
    conflict(&f).await;
    change(&f, "alice", wait(&f)).await;
    conditions::poll_once(&f.s).await.unwrap();
    common::enable_plugin(&f.s, "github", &f.instance, &json!({"enabled":false})).await;
    let before = f.calls().len();
    conditions::poll_once(&f.s).await.unwrap();
    let current = f.tick().await;
    assert_eq!(current["execution"]["status"], "succeeded");
    let view = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
    assert_eq!(view["links"][0]["unavailable"], true);
    assert!(view["links"][0]["headSha"].is_null());
    assert_eq!(f.calls().len(), before);
}

#[tokio::test]
async fn both_mcp_tools_share_links_and_only_a_delegating_person_can_set_alerts() {
    let f = Fixture::new().await;
    let token = common::relay_fixture::grant(&f.s, &["read", "run"]).await;
    let read = common::relay_fixture::grant(&f.s, &["read"]).await;
    let app = common::relay_fixture::router(f.s.clone()).await.unwrap();
    let denied =
        common::mcp_tool(&app, "/mcp", &read, "update_github_links", item(&f, "link")).await;
    assert_eq!(denied["result"]["isError"], true);
    conflict(&f).await;
    let mut remind = item(&f, "remind");
    remind["events"] = json!(["conflicts"]);
    for (path, bearer, person) in [
        ("/mcp", &token, true),
        ("/mcp-installation", &f.token, false),
    ] {
        let result =
            common::mcp_tool(&app, path, bearer, "update_github_links", remind.clone()).await;
        assert_eq!(result["result"]["isError"] == true, !person, "{result}");
        let links = common::mcp_tool(
            &app,
            path,
            bearer,
            "list_github_links",
            json!({"chatId":f.chat}),
        )
        .await;
        let item = &links["result"]["structuredContent"]["result"]["links"][0];
        assert_eq!(item["repository"], "fixture/repo", "{links}");
        assert_eq!(
            item["alerts"],
            if person {
                json!(["conflicts"])
            } else {
                json!([])
            }
        );
    }
}
