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

async fn add_project(f: &Fixture, origin: &'static str) -> String {
    let (first, chat, second) = (f.project.clone(), f.chat.clone(), id());
    let other = second.clone();
    f.s.store
        .transaction(move |db| {
            let mut project = db.project(&first)?.unwrap();
            project.id = cairn_contracts::ProjectId(uuid::Uuid::parse_str(&other).unwrap());
            project.origin = origin.into();
            project.settings.name = "Another".into();
            project.settings.path.push_str("-other");
            std::fs::create_dir(&project.settings.path).unwrap();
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
    second
}

#[tokio::test]
async fn five_links_survive_restart_and_reverse_lookup_never_crosses_repositories() {
    let f = Fixture::new().await;
    let second = add_project(&f, "git@github.com:Elsewhere/Repo.git").await;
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
async fn reverse_lookup_after_restart_keeps_each_conversation_independent() {
    let f = Fixture::new().await;
    change(&f, "alice", item(&f, "link")).await;
    let (other, _) =
        f.s.chat_run_fixture(MAIN_AGENT_ID, None, "Track the same PR")
            .await
            .unwrap();
    let mut second = item(&f, "link");
    second["chatId"] = other["id"].clone();
    let path = format!("/api/chats/{}/github-links", text(&other, "id"));
    let (status, response) = http(&f.s, "alice", &path, Some(second)).await;
    assert_eq!(status, StatusCode::OK, "{response}");

    let s = f.restart().await;
    let query = "repository=Fixture%2FRepo&number=7";
    let both = list(&s, "alice", query).await;
    let links = both["links"].as_array().unwrap();
    assert_eq!(links.len(), 2);
    assert!(links.iter().any(|link| link["chatId"] == f.chat));
    assert!(links.iter().any(|link| link["chatId"] == other["id"]));

    let path = format!("/api/chats/{}/github-links", f.chat);
    let (status, _) = http(&s, "alice", &path, Some(item(&f, "unlink"))).await;
    assert_eq!(status, StatusCode::OK);
    let remaining = list(&s, "alice", query).await;
    assert_eq!(remaining["links"].as_array().unwrap().len(), 1);
    assert_eq!(remaining["links"][0]["chatId"], other["id"]);
}

#[tokio::test]
async fn comparison_trials_do_not_offer_the_agents_github_grants() {
    let f = Fixture::new().await;
    let chat = f.chat.clone();
    f.s.store
        .transaction(move |db| {
            db.update_run_boundary_fixture(
                &chat,
                &json!({
                    "snapshot": {"delegation": "comparison"},
                }),
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let query = format!("chatId={}", f.chat);
    let links = list(&f.s, "alice", &query).await;
    assert_eq!(links["projects"], json!([]));
    let path = format!("/api/chats/{}/github-links", f.chat);
    let (status, _) = http(&f.s, "alice", &path, Some(item(&f, "link"))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(list(&f.s, "alice", &query).await["links"], json!([]));
    assert!(f.calls().is_empty());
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

#[tokio::test]
async fn changing_a_project_origin_scopes_retained_and_hidden_links_to_their_repository() {
    for hidden in [false, true] {
        let f = Fixture::new().await;
        f.github.state(&json!({"pr": pr_checks::follow_pr()}));
        let input = json!({
            "type": "github_follow",
            "kind": "pull",
            "number": 7,
            "projectId": f.project,
        });
        f.schedule(input.clone()).await;
        let mut unlink = item(&f, "unlink");
        unlink["repository"] = "FiXtUrE/RePo".into();
        if hidden {
            change(&f, "alice", unlink.clone()).await;
        }

        // A later turn receives the updated catalog for the same project.
        let (id, chat) = (f.project.clone(), f.chat.clone());
        f.s.store
            .transaction(move |db| {
                let mut project = db.project(&id)?.unwrap();
                project.origin = "https://github.com/team/next.git".into();
                db.save_project(&project, Some(&project.revision))?;
                let mut catalog = db.run(&chat)?.unwrap()["snapshot"]["availableProjects"].clone();
                let entry = catalog
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|p| p["id"] == id)
                    .unwrap();
                entry["origin"] = project.origin.into();
                db.update_run_boundary_fixture(
                    &chat,
                    &json!({
                        "snapshot": {"availableProjects": catalog},
                    }),
                )?;
                Ok(())
            })
            .await
            .unwrap();
        f.schedule(input).await;
        let s = f.restart().await;
        let path = format!("/api/chats/{}/github-links", f.chat);
        let query = format!("chatId={}", f.chat);
        let saved = list(&s, "alice", &query).await;
        let links = saved["links"].as_array().unwrap();
        assert_eq!(links.len(), if hidden { 1 } else { 2 }, "{saved}");
        if !hidden {
            assert!(links.iter().any(|link| link["repository"] == "fixture/repo" && link["unavailable"] == true));
        }
        let current = list(&s, "alice", "repository=team%2Fnext&number=7").await;
        assert_eq!(current["links"].as_array().unwrap().len(), 1, "{current}");
        let mut stale = unlink.clone();
        stale["action"] = "link".into();
        for unsafe_change in [stale, item(&f, "unlink")] {
            assert_eq!(
                http(&s, "alice", &path, Some(unsafe_change)).await.0,
                StatusCode::CONFLICT
            );
        }
        let (status, remaining) = http(&s, "alice", &path, Some(unlink)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(remaining["links"], current["links"]);
    }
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
async fn stale_reminder_edits_preserve_terminal_alerts_but_allow_opt_out_and_closed_issues() {
    for state in ["CLOSED", "MERGED"] {
        let f = Fixture::new().await;
        f.finish().await;
        let mut pr = pr_checks::follow_pr();
        f.github.state(&json!({"pr": pr}));
        change(&f, "alice", item(&f, "link")).await;
        poll_once(&f.s).await.unwrap();
        let mut remind = item(&f, "remind");
        remind["events"] = json!(["closed", "merged"]);
        change(&f, "alice", remind.clone()).await;
        pr["state"] = state.into();
        f.github.state(&json!({"pr": pr}));
        poll_once(&f.s).await.unwrap();

        remind["events"] = json!(["comments"]);
        let path = format!("/api/chats/{}/github-links", f.chat);
        let (status, _) = http(&f.s, "alice", &path, Some(remind.clone())).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let inbox = list(&f.s, "alice", "alertsOnly=true").await;
        assert_eq!(inbox["links"][0]["alerts"], json!([state.to_lowercase()]));
        assert_eq!(inbox["links"][0]["events"], json!([]));
        remind["events"] = json!([]);
        change(&f, "alice", remind).await;
        assert_eq!(
            list(&f.s, "alice", "alertsOnly=true").await["links"],
            json!([])
        );
    }

    let f = Fixture::new().await;
    f.finish().await;
    let mut issue = pr_checks::follow_issue();
    issue["state"] = "CLOSED".into();
    f.github.state(&json!({"issue": issue}));
    let mut link = item(&f, "link");
    link["kind"] = "issue".into();
    change(&f, "alice", link.clone()).await;
    poll_once(&f.s).await.unwrap();
    link["action"] = "remind".into();
    link["events"] = json!(["reopened"]);
    let view = change(&f, "alice", link).await;
    assert_eq!(view["links"][0]["events"], json!(["reopened"]));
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

async fn wait(f: &Fixture) -> Value {
    let mut input = item(f, "wait");
    input["expectedRevision"] = f.s.chat_detail(&f.chat).await.unwrap()["revision"].clone();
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
    let mut stale = wait(&f).await;
    stale["headSha"] = "2".repeat(40).into();
    let path = format!("/api/chats/{}/github-links", f.chat);
    assert_eq!(
        http(&f.s, "alice", &path, Some(stale)).await.0,
        StatusCode::CONFLICT
    );
    let request = wait(&f).await;
    change(&f, "alice", request.clone()).await;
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
    let (status, error) = http(&restarted, "alice", &path, Some(request)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        error.to_string().contains("Conversation changed"),
        "{error}"
    );
}

#[tokio::test]
async fn revoked_source_prevents_reads_and_continuation_even_after_a_confirmed_result() {
    let f = Fixture::new().await;
    f.finish().await;
    conflict(&f).await;
    change(&f, "alice", wait(&f).await).await;
    conditions::poll_once(&f.s).await.unwrap();
    common::enable_plugin(&f.s, "github", &f.instance, &json!({"enabled":false}))
        .await
        .unwrap();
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

#[tokio::test]
async fn revoking_a_member_drops_their_subscription_before_the_next_read() {
    for (action, move_head) in [
        ("link", false),
        ("refresh", false),
        ("remind", false),
        ("wait", true),
        ("wait", false),
    ] {
        let f = Fixture::new().await;
        common::relay_fixture::claimed(&f.s).await.unwrap();
        common::relay_fixture::allow_member(&f.s, "member", MAIN_AGENT_ID).await;
        let app = cairn_installation::http::router(f.s.clone()).await.unwrap();
        let mut remind = item(&f, action);
        if action != "link" {
            conflict(&f).await;
        }
        if action == "remind" {
            remind["events"] = json!(["conflicts"]);
        } else if action == "wait" {
            f.finish().await;
            remind = wait(&f).await;
        }
        let request = common::request("POST", &format!("/api/chats/{}/github-links", f.chat))
            .extension(InstallationIdentity::trusted(
                InstallationRole::Member,
                "member",
            ))
            .header("content-type", "application/json")
            .body(Body::from(remind.to_string()))
            .unwrap();
        let response = common::send(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        if action == "wait" {
            if move_head {
                let mut node = pr_checks::follow_pr();
                node["headRefOid"] = "2".repeat(40).into();
                f.github.state(&json!({"pr":node}));
            }
            conditions::poll_once(&f.s).await.unwrap();
            let ready = f.s.chat_detail(&f.chat).await.unwrap();
            let state = if move_head { "superseded" } else { "completed" };
            assert_eq!(ready["wakeup"]["observation"]["state"], state);
        }
        let request = common::request(
            "DELETE",
            &format!("/api/agents/{MAIN_AGENT_ID}/accounts/member"),
        )
        .extension(InstallationIdentity::trusted(
            InstallationRole::Owner,
            "fixture-owner",
        ))
        .header("content-type", "application/json")
        .body(Body::from("null"))
        .unwrap();
        let response = common::send(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let count = f.calls().len();
        poll_once(&f.s).await.unwrap();
        assert_eq!(f.calls().len(), count);
        if action == "wait" && !move_head {
            // The first observation never reached an agent. The owner must
            // still be able to receive this unchanged conflict.
            assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
            change(&f, "fixture-owner", wait(&f).await).await;
            conditions::poll_once(&f.s).await.unwrap();
            let ready = f.s.chat_detail(&f.chat).await.unwrap();
            assert_eq!(
                ready["wakeup"]["observation"]["pluginResult"]["triggered"],
                json!(["conflicts"])
            );
        }
        common::relay_fixture::allow_member(&f.s, "member", MAIN_AGENT_ID).await;
        assert_eq!(
            list(&f.s, "member", "alertsOnly=true").await["links"],
            json!([])
        );
    }
}

#[tokio::test]
async fn direct_workspace_wait_cannot_resume_after_source_revocation() {
    for completed in [false, true] {
        let f = Fixture::new().await;
        let mut pr = pr_checks::follow_pr();
        f.github.state(&json!({"pr":pr}));
        let mut input = json!({
            "projectId": f.project,
            "type": "github_follow",
            "kind": "pull",
            "number": 7,
        });
        let result = f.schedule(input.clone()).await;
        input["baseline"] = result["observation"]["pluginResult"]["baseline"].clone();
        input["events"] = json!(["merged"]);
        input["headSha"] = SHA.into();
        assert_eq!(f.schedule(input).await["deferred"], true);
        f.finish().await;
        if completed {
            pr["state"] = "MERGED".into();
            f.github.state(&json!({"pr":pr}));
            conditions::poll_once(&f.s).await.unwrap();
            assert_eq!(
                f.s.chat_detail(&f.chat).await.unwrap()["wakeup"]["observation"]["state"],
                "closed"
            );
        }
        common::enable_plugin(&f.s, "github", &f.instance, &json!({"enabled":false}))
            .await
            .unwrap();
        let count = f.calls().len();
        conditions::poll_once(&f.s).await.unwrap();
        assert_eq!(f.tick().await["execution"]["status"], "succeeded");
        assert_eq!(f.calls().len(), count);
    }
}

#[tokio::test]
async fn intermediate_reopening_survives_restart_and_a_second_closure_updates_the_link() {
    let f = Fixture::new().await;
    let mut issue = pr_checks::follow_issue();
    issue["state"] = "CLOSED".into();
    f.github.state(&json!({"issue":issue}));
    let mut input = json!({
        "projectId": f.project,
        "type": "github_follow",
        "kind": "issue",
        "number": 7,
    });
    let result = f.schedule(input.clone()).await;
    input["baseline"] = result["observation"]["pluginResult"]["baseline"].clone();
    input["events"] = json!(["closed"]);
    assert_eq!(f.schedule(input).await["deferred"], true);
    f.finish().await;
    issue["state"] = "OPEN".into();
    f.github.state(&json!({"issue":issue}));
    conditions::poll_once(&f.s).await.unwrap();
    let query = format!("chatId={}", f.chat);
    assert_eq!(
        list(&f.s, "owner", &query).await["links"][0]["status"],
        "open"
    );
    let s = f.restart().await;
    let chat = f.chat.clone();
    s.store
        .transaction(move |db| {
            let mut wakeup = db.wakeup(&chat)?.unwrap();
            wakeup.progress.next_check_at = Some(0);
            db.save_wakeup(&chat, Some(&wakeup))
        })
        .await
        .unwrap();
    issue["state"] = "CLOSED".into();
    f.github.state(&json!({"issue":issue}));
    conditions::poll_once(&s).await.unwrap();
    let ready = s.chat_detail(&f.chat).await.unwrap();
    assert_eq!(
        ready["wakeup"]["observation"]["pluginResult"]["triggered"],
        json!(["closed"])
    );
    assert_eq!(
        list(&s, "owner", &query).await["links"][0]["status"],
        "closed"
    );
}

#[tokio::test]
async fn an_existing_conflict_triggers_at_activation_but_not_when_rearmed() {
    let f = Fixture::new().await;
    let mut pr = pr_checks::follow_pr();
    pr["mergeable"] = "CONFLICTING".into();
    f.github.state(&json!({"pr":pr}));
    let mut input = json!({
        "projectId": f.project,
        "type": "github_follow",
        "kind": "pull",
        "number": 7,
    });
    let snapshot = f.schedule(input.clone()).await;
    input["headSha"] = SHA.into();
    input["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
    input["events"] = json!(["conflicts"]);
    let result = f.schedule(input.clone()).await;
    assert_eq!(
        result["observation"]["pluginResult"]["triggered"],
        json!(["conflicts"])
    );
    input["baseline"] = result["observation"]["pluginResult"]["baseline"].clone();
    assert_eq!(f.schedule(input).await["deferred"], true);
}

#[tokio::test]
async fn unreadable_checks_hide_success_until_reconfirmed_only_for_unacknowledged_readers() {
    let f = Fixture::new().await;
    conflict(&f).await;
    let mut remind = item(&f, "remind");
    remind["events"] = json!(["success"]);
    for reader in ["alice", "bob"] {
        change(&f, reader, remind.clone()).await;
    }

    let mut node = pr_checks::follow_pr();
    let check = pr_checks::check("CI", "COMPLETED", Some("SUCCESS"), true);
    node["commits"] = pr_checks::pr(&[check], &["CI"])["commits"].clone();
    for (index, rules) in [json!([]), json!([{"type":"workflows"}]), json!([])]
        .into_iter()
        .enumerate()
    {
        f.github.state(&json!({"pr":node,"rules":rules}));
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        let current = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
        let expected = if index == 1 { "unknown" } else { "success" };
        assert_eq!(current["links"][0]["checks"], expected);
        for reader in ["alice", "bob"] {
            let inbox = list(&f.s, reader, "alertsOnly=true").await;
            if index == 1 || (index == 2 && reader == "bob") {
                assert_eq!(inbox["links"], json!([]));
            } else {
                assert_eq!(inbox["links"][0]["alerts"], json!(["success"]));
            }
        }
        if index == 0 {
            change(&f, "bob", item(&f, "ack")).await;
        }
    }
}

#[tokio::test]
async fn a_failed_rerun_withdraws_an_unread_success() {
    let f = Fixture::new().await;
    conflict(&f).await;
    let mut remind = item(&f, "remind");
    remind["events"] = json!(["success"]);
    change(&f, "alice", remind).await;
    for (outcome, count) in [("SUCCESS", 1), ("FAILURE", 0)] {
        let mut node = pr_checks::follow_pr();
        let mut check = pr_checks::check("CI", "COMPLETED", Some(outcome), true);
        check["id"] = format!("run-{outcome}").into();
        node["commits"] = pr_checks::pr(&[check], &["CI"])["commits"].clone();
        f.github.state(&json!({"pr":node}));
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        let current = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
        assert_eq!(current["links"][0]["unavailable"], false);
        assert_eq!(current["links"][0]["checks"], outcome.to_ascii_lowercase());
        assert_eq!(
            list(&f.s, "alice", "alertsOnly=true").await["links"]
                .as_array()
                .unwrap()
                .len(),
            count
        );
    }
}

#[tokio::test]
async fn a_workspace_cursor_cannot_suppress_another_readers_comments() {
    let f = Fixture::new().await;
    conflict(&f).await;
    let input = json!({
        "type":"github_follow",
        "projectId":f.project,
        "kind":"pull",
        "number":7,
        "baseline":{"comments":{"at":"2099-01-01T00:00:00Z", "ids":[]}},
    });
    let _ = f.schedule(input).await;
    let mut remind = item(&f, "remind");
    remind["events"] = json!(["comments"]);
    change(&f, "alice", remind).await;
    let mut node = pr_checks::follow_pr();
    node["comments"]["nodes"] = json!([{
        "id":"a", "createdAt":"2026-02-01T00:00:00Z",
        "author":{"__typename":"User"},
    }]);
    f.github.state(&json!({"pr":node}));
    poll_once(&f.s).await.unwrap();
    let inbox = list(&f.s, "alice", "alertsOnly=true").await;
    assert_eq!(inbox["links"][0]["alerts"], json!(["comments"]));
}

#[tokio::test]
async fn linked_wait_does_not_repeat_a_conflict_after_an_independent_refresh() {
    let f = Fixture::new().await;
    f.finish().await;
    conflict(&f).await;
    change(&f, "alice", wait(&f).await).await;
    conditions::poll_once(&f.s).await.unwrap();
    let chat = f.s.chat_detail(&f.chat).await.unwrap();
    assert_eq!(
        chat["wakeup"]["observation"]["pluginResult"]["triggered"],
        json!(["conflicts"])
    );
    assert!(f.tick().await["wakeup"].is_null());
    f.finish().await;
    change(&f, "alice", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    change(&f, "alice", wait(&f).await).await;
    conditions::poll_once(&f.s).await.unwrap();
    let chat = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(
        chat["wakeup"]["observation"].is_null(),
        "{}",
        chat["wakeup"]
    );
    assert!(chat["wakeup"]["display"].is_object());
}

#[tokio::test]
async fn a_new_selection_detects_a_conflict_after_a_comments_only_watch() {
    let f = Fixture::new().await;
    let mut pr = pr_checks::follow_pr();
    pr["mergeable"] = "CONFLICTING".into();
    f.github.state(&json!({"pr":pr}));
    let mut input = json!({
        "projectId": f.project,
        "type": "github_follow",
        "kind": "pull",
        "number": 7,
    });
    let snapshot = f.schedule(input.clone()).await;
    input["headSha"] = SHA.into();
    input["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
    input["events"] = json!(["comments"]);
    pr["comments"]["nodes"] = json!([{
        "id": "hello", "createdAt":"2026-02-01T00:00:00Z",
        "author":{"__typename":"User"},
    }]);
    f.github.state(&json!({"pr":pr}));
    let result = f.schedule(input.clone()).await;
    assert_eq!(
        result["observation"]["pluginResult"]["triggered"],
        json!(["comments"])
    );
    input["events"] = json!(["comments", "conflicts"]);
    input["baseline"] = result["observation"]["pluginResult"]["baseline"].clone();
    let result = f.schedule(input).await;
    assert_eq!(
        result["observation"]["pluginResult"]["triggered"],
        json!(["conflicts"])
    );
}

#[tokio::test]
async fn opting_out_does_not_cancel_another_accounts_initial_read_or_refresh() {
    let f = Fixture::new().await;
    let mut disable = item(&f, "remind");
    disable["events"] = json!([]);
    for (action, state) in [("link", "OPEN"), ("refresh", "MERGED")] {
        let mut node = pr_checks::follow_pr();
        node["state"] = state.into();
        f.github.state(&json!({"pr":node}));
        change(&f, "alice", item(&f, action)).await;
        change(&f, "bob", disable.clone()).await;
        poll_once(&f.s).await.unwrap();
        let view = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
        assert_eq!(view["links"][0]["status"], state.to_ascii_lowercase());
    }
}

#[tokio::test]
async fn selecting_approval_does_not_replay_an_ordinary_failure() {
    let f = Fixture::new().await;
    f.finish().await;
    let mut node = pr_checks::follow_pr();
    let mut check = pr_checks::check("CI", "COMPLETED", Some("FAILURE"), true);
    check["id"] = "run-1".into();
    node["commits"] = pr_checks::pr(&[check], &["CI"])["commits"].clone();
    f.github.state(&json!({"pr":node}));
    change(&f, "alice", item(&f, "link")).await;
    poll_once(&f.s).await.unwrap();
    for first in [true, false] {
        let mut request = wait(&f).await;
        request["events"] = json!(["failures", "approval_required"]);
        change(&f, "alice", request).await;
        conditions::poll_once(&f.s).await.unwrap();
        let chat = f.s.chat_detail(&f.chat).await.unwrap();
        let wake = &chat["wakeup"];
        if first {
            assert_eq!(
                wake["observation"]["pluginResult"]["triggered"],
                json!(["failures"])
            );
            assert!(f.tick().await["wakeup"].is_null());
            f.finish().await;
        } else {
            assert!(wake["observation"].is_null(), "{wake}");
            assert!(wake["display"].is_object());
        }
    }
}

#[tokio::test]
async fn a_refresh_that_confirms_a_new_head_supersedes_even_an_in_flight_or_ready_result() {
    for completed in [false, true] {
        let f = Fixture::new().await;
        f.finish().await;
        conflict(&f).await;
        change(&f, "alice", wait(&f).await).await;
        let started = f.root.path().join("probe-started");
        let released = f.root.path().join("probe-released");
        let observer = if completed {
            conditions::poll_once(&f.s).await.unwrap();
            let ready = f.s.chat_detail(&f.chat).await.unwrap();
            assert_eq!(ready["wakeup"]["observation"]["state"], "completed");
            None
        } else {
            let mut original = pr_checks::follow_pr();
            original["mergeable"] = "CONFLICTING".into();
            f.github.state(&json!({
                "pr":original,
                "gate":{"started":started,"released":released,"path":"graphql"},
            }));
            let service = f.s.clone();
            let task = tokio::spawn(async move { conditions::poll_once(&service).await });
            common::eventually(
                Duration::from_secs(10),
                Duration::from_millis(10),
                || async { started.exists().then_some(()) },
            )
            .await;
            Some(task)
        };
        let other = "2".repeat(40);
        let mut current = pr_checks::follow_pr();
        current["headRefOid"] = other.clone().into();
        current["commits"]["nodes"][0]["commit"]["oid"] = other.clone().into();
        f.github.state(&json!({"pr":current}));
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        if let Some(task) = observer {
            std::fs::write(&released, b"").unwrap();
            task.await.unwrap().unwrap();
        }
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        let observed = &ready["wakeup"]["observation"];
        assert_eq!(observed["state"], "superseded", "{observed}");
        assert_eq!(observed["pluginResult"]["currentHeadSha"], other);
        assert_eq!(observed["display"]["tone"], "warning");
        assert_eq!(observed["display"]["title"], "PR #7 has a new head");
        let view = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
        assert_eq!(view["links"][0]["headSha"], other);
        f.tick().await;
        assert!(f.resumed_observation().await.contains("superseded"));
    }
}

#[tokio::test]
async fn stopping_the_agent_keeps_independent_personal_reads_available() {
    use cairn_installation::runs::RunChanges;
    let f = Fixture::new().await;
    f.s.store
        .change_run(&f.run, RunChanges::cancel_requested_at(Some(now())))
        .await
        .unwrap();
    f.s.store
        .change_run(
            &f.run,
            RunChanges::status(cairn_contracts::RunStatus::Cancelled),
        )
        .await
        .unwrap();
    conflict(&f).await;
    let mut remind = item(&f, "remind");
    remind["events"] = json!(["conflicts"]);
    change(&f, "alice", remind).await;
    poll_once(&f.s).await.unwrap();
    let inbox = list(&f.s, "alice", "alertsOnly=true").await;
    assert_eq!(inbox["links"][0]["alerts"], json!(["conflicts"]));
    assert_eq!(f.tick().await["execution"]["status"], "cancelled");
}

fn mixed_blockers(second: bool) -> Value {
    let mut node = pr_checks::follow_pr();
    let mut a = pr_checks::check("A", "COMPLETED", Some("ACTION_REQUIRED"), true);
    let outcome = if second { "ACTION_REQUIRED" } else { "SUCCESS" };
    let mut b = pr_checks::check("B", "COMPLETED", Some(outcome), true);
    a["id"] = "run-a".into();
    b["id"] = "run-b".into();
    node["commits"] = pr_checks::pr(&[a, b], &["A", "B"])["commits"].clone();

    let mut reviews = vec![json!({
        "id": "review-a", "state": "CHANGES_REQUESTED", "commit": { "oid": SHA },
    })];
    if second {
        reviews.push(json!({
            "id": "review-b", "state": "CHANGES_REQUESTED", "commit": { "oid": SHA },
        }));
    }
    node["latestOpinionatedReviews"]["nodes"] = json!(reviews);
    json!({"pr": node})
}

async fn rearm_with_new_blockers(f: &Fixture, events: &Value) {
    f.finish().await;
    f.github.state(&mixed_blockers(false));
    change(f, "alice", item(f, "link")).await;
    poll_once(&f.s).await.unwrap();
    let mut request = wait(f).await;
    request["events"] = events.clone();
    change(f, "alice", request).await;
    conditions::poll_once(&f.s).await.unwrap();
    let ready = f.s.chat_detail(&f.chat).await.unwrap();
    let triggered = &ready["wakeup"]["observation"]["pluginResult"]["triggered"];
    for event in events.as_array().unwrap() {
        assert!(triggered.as_array().unwrap().contains(event), "{triggered}");
    }
    assert!(f.tick().await["wakeup"].is_null());
    f.finish().await;

    f.github.state(&mixed_blockers(true));
    change(f, "alice", item(f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    let mut request = wait(f).await;
    request["events"] = events.clone();
    change(f, "alice", request).await;
}

#[tokio::test]
async fn rearming_does_not_repeat_a_delivered_blocker_when_a_new_one_recovers() {
    for shared in [false, true] {
        let f = Fixture::new().await;
        let events = json!(["failures", "approval_required", "reviews"]);
        rearm_with_new_blockers(&f, &events).await;
        f.github.state(&mixed_blockers(false));
        if shared {
            change(&f, "alice", item(&f, "refresh")).await;
            poll_once(&f.s).await.unwrap();
        } else {
            conditions::poll_once(&f.s).await.unwrap();
        }
        let chat = f.s.chat_detail(&f.chat).await.unwrap();
        assert!(chat["wakeup"].is_object());
        assert!(chat["wakeup"]["observation"].is_null(), "{chat}");

        f.github.state(&mixed_blockers(true));
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        let triggered = &ready["wakeup"]["observation"]["pluginResult"]["triggered"];
        for event in events.as_array().unwrap() {
            assert!(triggered.as_array().unwrap().contains(event), "{triggered}");
        }
    }
}

#[tokio::test]
async fn rearming_approval_requests_keeps_their_own_check_identities_through_unknown_reads() {
    for shared in [false, true] {
        let f = Fixture::new().await;
        rearm_with_new_blockers(&f, &json!(["approval_required"])).await;
        let mut unknown = mixed_blockers(true);
        unknown["rules"] = json!([{"type":"workflows"}]);
        f.github.state(&unknown);
        conditions::poll_once(&f.s).await.unwrap();
        let pending = f.s.chat_detail(&f.chat).await.unwrap();
        assert!(pending["wakeup"]["observation"].is_null());
        f.github.state(&mixed_blockers(true));
        if shared {
            change(&f, "alice", item(&f, "refresh")).await;
            poll_once(&f.s).await.unwrap();
        } else {
            f.next_poll().await;
            conditions::poll_once(&f.s).await.unwrap();
        }
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        let triggered = &ready["wakeup"]["observation"]["pluginResult"]["triggered"];
        assert_eq!(triggered, &json!(["approval_required"]));
    }
}

#[tokio::test]
async fn rearming_after_a_launched_turn_does_not_repeat_a_conflict_across_an_outage() {
    let f = Fixture::new().await;
    f.finish().await;
    conflict(&f).await;
    change(&f, "alice", wait(&f).await).await;
    conditions::poll_once(&f.s).await.unwrap();
    let turn = f.tick().await;
    let wakeup = &turn["execution"]["chatExecution"]["messageId"];
    assert!(wakeup.is_string());
    f.s.store
        .save_checkpoint_boundary(
            &f.run,
            json!({"launched": true, "launchedTurn": wakeup, "completed": false}),
        )
        .await
        .unwrap();
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
        )
        .await
        .unwrap();

    let mut node = pr_checks::follow_pr();
    node["mergeable"] = "CONFLICTING".into();
    for outage in [true, false] {
        f.github.state(&json!({"pr": node, "graphqlError": outage}));
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        if outage {
            let staged =
                f.s.store
                    .kv(&format!("github-staged:{}", f.chat))
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(staged["observation"]["state"], "unavailable");
            f.finish().await;
        }
    }
    change(&f, "alice", wait(&f).await).await;
    conditions::poll_once(&f.s).await.unwrap();
    let again = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(again["wakeup"]["observation"].is_null());
}

#[tokio::test]
async fn acknowledging_a_review_preserves_unconfirmed_check_actions_for_new_subscribers() {
    for still_blocked in [false, true] {
        let f = Fixture::new().await;
        f.finish().await;
        let mut state = mixed_blockers(false);
        state["pr"]["latestOpinionatedReviews"]["nodes"] = json!([]);
        f.github.state(&state);
        change(&f, "alice", item(&f, "link")).await;
        poll_once(&f.s).await.unwrap();
        let mut remind = item(&f, "remind");
        remind["events"] = json!(["approval_required"]);
        let first = change(&f, "alice", remind.clone()).await;
        assert_eq!(first["links"][0]["alerts"], json!(["approval_required"]));
        change(&f, "alice", item(&f, "ack")).await;

        state["pr"]["reviewDecision"] = "REVIEW_REQUIRED".into();
        state["rules"] = json!([{"type":"workflows"}]);
        f.github.state(&state);
        poll_once(&f.s).await.unwrap();
        change(&f, "bob", remind).await;
        for account in ["alice", "bob"] {
            let alert = list(&f.s, account, "alertsOnly=true").await;
            assert_eq!(alert["links"][0]["alerts"], json!(["approval_required"]));
            change(&f, account, item(&f, "ack")).await;
        }
        // A second unreadable observation cannot consume Bob's activation.
        poll_once(&f.s).await.unwrap();
        assert_eq!(
            list(&f.s, "bob", "alertsOnly=true").await["links"],
            json!([])
        );

        if still_blocked {
            state["pr"]["reviewDecision"] = Value::Null;
        } else {
            // The existing human review requirement alone must stay quiet.
            state["pr"]["commits"] = pr_checks::follow_pr()["commits"].clone();
        }
        state["rules"] = json!([]);
        f.github.state(&state);
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        assert_eq!(
            list(&f.s, "alice", "alertsOnly=true").await["links"],
            json!([])
        );
        let bob = list(&f.s, "bob", "alertsOnly=true").await;
        if still_blocked {
            assert_eq!(bob["links"][0]["alerts"], json!(["approval_required"]));
        } else {
            assert_eq!(bob["links"], json!([]));
        }
    }
}

#[tokio::test]
async fn rearming_after_a_human_review_requirement_only_reports_undelivered_actions() {
    for shared in [false, true] {
        for already_delivered in [false, true] {
            let f = Fixture::new().await;
            f.finish().await;
            let mut state = mixed_blockers(false);
            state["pr"]["latestOpinionatedReviews"]["nodes"] = json!([]);
            f.github.state(&state);
            change(&f, "alice", item(&f, "link")).await;
            poll_once(&f.s).await.unwrap();

            if already_delivered {
                let mut request = wait(&f).await;
                request["events"] = json!(["approval_required"]);
                change(&f, "alice", request).await;
                conditions::poll_once(&f.s).await.unwrap();
                let ready = f.s.chat_detail(&f.chat).await.unwrap();
                assert_eq!(
                    ready["wakeup"]["observation"]["pluginResult"]["triggered"],
                    json!(["approval_required"])
                );
                assert!(f.tick().await["wakeup"].is_null());
                f.finish().await;
            }
            state["pr"]["reviewDecision"] = "REVIEW_REQUIRED".into();
            for unknown in [true, false] {
                state["rules"] = if unknown {
                    json!([{"type":"workflows"}])
                } else {
                    json!([])
                };
                f.github.state(&state);
                let mut request = wait(&f).await;
                request["events"] = json!(["approval_required"]);
                change(&f, "alice", request).await;
                if shared {
                    change(&f, "alice", item(&f, "refresh")).await;
                    poll_once(&f.s).await.unwrap();
                } else {
                    conditions::poll_once(&f.s).await.unwrap();
                }
                let ready = f.s.chat_detail(&f.chat).await.unwrap();
                if !unknown && already_delivered {
                    assert!(ready["wakeup"].is_object());
                    assert!(ready["wakeup"]["observation"].is_null(), "{ready}");
                    continue;
                }
                let result = &ready["wakeup"]["observation"]["pluginResult"];
                assert_eq!(
                    result["triggered"],
                    json!(["approval_required"]),
                    "{result}"
                );
                assert_eq!(
                    result["checks"],
                    if unknown { "unknown" } else { "failure" }
                );
                assert!(f.tick().await["wakeup"].is_null());
                f.finish().await;
            }
        }
    }
}

#[tokio::test]
async fn a_refresh_with_partial_recovery_does_not_repeat_the_other_failures() {
    let f = Fixture::new().await;
    f.finish().await;
    let mut node = pr_checks::follow_pr();
    for first in [true, false] {
        let mut a = pr_checks::check(
            "A",
            "COMPLETED",
            Some(if first { "FAILURE" } else { "SUCCESS" }),
            true,
        );
        let mut b = pr_checks::check("B", "COMPLETED", Some("FAILURE"), true);
        a["id"] = "run-a".into();
        b["id"] = "run-b".into();
        node["commits"] = pr_checks::pr(&[a, b], &["A", "B"])["commits"].clone();
        f.github.state(&json!({"pr":node}));
        change(
            &f,
            "alice",
            item(&f, if first { "link" } else { "refresh" }),
        )
        .await;
        poll_once(&f.s).await.unwrap();
        let mut request = wait(&f).await;
        request["events"] = json!(["failures"]);
        change(&f, "alice", request).await;
        conditions::poll_once(&f.s).await.unwrap();
        let chat = f.s.chat_detail(&f.chat).await.unwrap();
        let wake = &chat["wakeup"];
        if first {
            assert_eq!(
                wake["observation"]["pluginResult"]["baseline"]["failures"]
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
            assert!(f.tick().await["wakeup"].is_null());
            f.finish().await;
        } else {
            assert!(wake["observation"].is_null(), "{wake}");
            assert!(wake["display"].is_object());
        }
    }
}

#[tokio::test]
async fn a_terminal_pull_wait_withdraws_stale_evidence_and_recovers_before_dispatch() {
    for terminal in ["MERGED", "CLOSED"] {
        let f = Fixture::new().await;
        f.finish().await;
        conflict(&f).await;
        let mut request = wait(&f).await;
        request["events"] = json!(["reviews", "merged", "closed"]);
        change(&f, "alice", request).await;

        let mut node = pr_checks::follow_pr();
        node["reviewDecision"] = "APPROVED".into();
        node["latestOpinionatedReviews"]["nodes"] = json!([{
            "id": "approval", "state": "APPROVED", "commit": { "oid": SHA },
        }]);
        if terminal == "CLOSED" {
            node["state"] = terminal.into();
        }
        f.github.state(&json!({ "pr": node }));
        conditions::poll_once(&f.s).await.unwrap();
        let before = f.s.chat_detail(&f.chat).await.unwrap();
        let observed = &before["wakeup"]["observation"];
        assert_eq!(
            observed["state"],
            if terminal == "CLOSED" {
                "closed"
            } else {
                "completed"
            }
        );
        assert_eq!(observed["pluginResult"]["review"], "approved");

        node["state"] = terminal.into();
        for unavailable in [false, true, false] {
            if unavailable {
                node["latestOpinionatedReviews"]["nodes"][0]["state"] = "DISMISSED".into();
            }
            f.github
                .state(&json!({ "pr": node, "graphqlError": unavailable }));
            change(&f, "alice", item(&f, "refresh")).await;
            poll_once(&f.s).await.unwrap();
            let ready = f.s.chat_detail(&f.chat).await.unwrap();
            let observation = &ready["wakeup"]["observation"];
            let result = &observation["pluginResult"];
            if unavailable {
                assert_eq!(observation["state"], "unavailable", "{observation}");
                assert!(result["baseline"].is_null());
                assert!(result["review"].is_null());
            } else {
                assert_eq!(observation["state"], "closed", "{observation}");
                assert_eq!(result["status"], terminal.to_ascii_lowercase());
            }
        }

        assert!(f.tick().await["wakeup"].is_null());
        let resumed = f.resumed_observation().await;
        assert!(
            resumed.contains(&terminal.to_ascii_lowercase()),
            "{resumed}"
        );
        assert!(!resumed.contains("approved"), "{resumed}");
    }
}

#[tokio::test]
async fn a_refresh_withdraws_approval_while_a_ready_wait_is_held() {
    for unavailable in [false, true] {
        let f = Fixture::new().await;
        f.finish().await;
        conflict(&f).await;
        let mut request = wait(&f).await;
        request["events"] = json!(["reviews"]);
        change(&f, "alice", request).await;
        let mut pr = pr_checks::follow_pr();
        pr["reviewDecision"] = "APPROVED".into();
        pr["latestOpinionatedReviews"]["nodes"] = json!([{
            "id":"approval",
            "state":"APPROVED",
            "commit":{"oid":SHA},
        }]);
        f.github.state(&json!({"pr":pr}));
        conditions::poll_once(&f.s).await.unwrap();
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        assert_eq!(
            ready["wakeup"]["observation"]["pluginResult"]["review"],
            "approved"
        );
        pr["latestOpinionatedReviews"]["nodes"][0]["state"] = "DISMISSED".into();
        f.github.state(&json!({"pr":pr,"graphqlError":unavailable}));
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        let current = f.s.chat_detail(&f.chat).await.unwrap();
        let result = &current["wakeup"]["observation"]["pluginResult"];
        if unavailable {
            assert_eq!(current["wakeup"]["observation"]["state"], "unavailable");
        } else {
            assert_eq!(result["review"], "unknown");
            assert_eq!(result["previouslyTriggered"], json!(["reviews"]));
        }
        assert!(f.tick().await["wakeup"].is_null());
        let resume = f.resumed_observation().await;
        assert!(!resume.contains("approved"), "{resume}");
        assert!(
            resume.contains(if unavailable {
                "could no longer"
            } else {
                "invalidated"
            }),
            "{resume}"
        );
    }
}

#[tokio::test]
async fn a_new_head_and_revocation_leave_the_winning_task_and_null_github_slot_intact() {
    let f = Fixture::new().await;
    let first = f.target().await;
    let mut node = pr_checks::follow_pr();
    f.github.state(&json!({"pr":node}));
    let mut request = json!({
        "type":"github_follow","projectId":f.project,"kind":"pull","number":7
    });
    let snapshot = f.schedule(request.clone()).await;
    request["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
    request["headSha"] = SHA.into();
    request["events"] = json!(["conflicts"]);
    let group = f
        .group(
            "any",
            vec![
                request,
                json!({"type":"task_finished","chatId":first["chatId"]}),
            ],
        )
        .await
        .unwrap();
    assert_eq!(group["deferred"], true);
    f.finish().await;
    f.set_status(&first, "succeeded").await;
    wait_for::tick_groups(&f.s, &HashSet::new()).await.unwrap();
    node["headRefOid"] = "2".repeat(40).into();
    f.github.state(&json!({"pr":node}));
    change(&f, "alice", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    let ready = f.s.chat_detail(&f.chat).await.unwrap();
    let members = &ready["wakeup"]["observation"]["members"];
    assert!(members[1]["result"].is_object(), "{ready}");
    assert!(members[0]["result"].is_null(), "{members}");

    f.disable_github().await;
    poll_once(&f.s).await.unwrap();
    assert!(f.tick().await["wakeup"].is_null());
    let resumed = f.resumed_observation().await;
    assert!(resumed.contains(r#""result":null"#), "{resumed}");
    assert!(resumed.contains(r#""status":"succeeded""#), "{resumed}");
    assert!(!resumed.contains("unavailable"), "{resumed}");
}

#[tokio::test]
async fn deferred_member_reads_and_deadlines_reconcile_even_without_a_revocation_push() {
    for action in ["remind", "wait", "timeout"] {
        let f = Fixture::new().await;
        common::relay_fixture::claimed(&f.s).await.unwrap();
        common::relay_fixture::allow_member(&f.s, "member", MAIN_AGENT_ID).await;
        let app = cairn_installation::http::router(f.s.clone()).await.unwrap();
        conflict(&f).await;
        f.finish().await;
        let mut input = if action == "remind" {
            item(&f, action)
        } else {
            wait(&f).await
        };
        input["events"] = json!(["conflicts"]);
        let request = common::request("POST", &format!("/api/chats/{}/github-links", f.chat))
            .extension(InstallationIdentity::trusted(
                InstallationRole::Member,
                "member",
            ))
            .header("content-type", "application/json")
            .body(Body::from(input.to_string()))
            .unwrap();
        assert_eq!(common::send(&app, request).await.status(), StatusCode::OK);
        let count = f.calls().len();
        if action == "timeout" {
            f.due().await;
            common::relay_fixture::authority_unavailable(&f.s, true).await;
            assert_eq!(f.tick().await["execution"]["status"], "succeeded");
            common::relay_fixture::authority_unavailable(&f.s, false).await;
        }
        common::relay_fixture::remove_member(&f.s, "member").await;
        if action == "wait" {
            conditions::poll_once(&f.s).await.unwrap();
        }
        poll_once(&f.s).await.unwrap();
        assert_eq!(f.tick().await["execution"]["status"], "succeeded");
        assert_eq!(f.calls().len(), count);
    }
}

#[tokio::test]
async fn a_push_after_the_deadline_cannot_replace_a_queued_timeout() {
    let f = Fixture::new().await;
    f.finish().await;
    conflict(&f).await;
    let mut request = wait(&f).await;
    request["events"] = json!(["comments"]);
    change(&f, "alice", request).await;
    f.due().await;
    assert!(f.tick().await["wakeup"].is_null());
    assert!(f.resumed_observation().await.contains("timed_out"));
    let mut node = pr_checks::follow_pr();
    node["headRefOid"] = "2".repeat(40).into();
    f.github.state(&json!({"pr":node}));
    change(&f, "alice", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    let staged =
        f.s.store
            .kv(&format!("github-staged:{}", f.chat))
            .await
            .unwrap();
    assert!(staged.is_none(), "{staged:?}");
}

#[tokio::test]
async fn queued_prompts_use_the_new_head_without_emitting_a_second_wakeup() {
    let f = Fixture::new().await;
    f.finish().await;
    conflict(&f).await;
    change(&f, "alice", wait(&f).await).await;
    conditions::poll_once(&f.s).await.unwrap();
    let queued = f.tick().await;
    assert!(queued["wakeup"].is_null());
    let other = "2".repeat(40);
    let mut node = pr_checks::follow_pr();
    node["headRefOid"] = other.clone().into();
    f.github.state(&json!({"pr":node}));
    change(&f, "alice", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    let input =
        f.s.store
            .kv(&format!("github-staged:{}", f.chat))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(
        input["id"],
        f.s.store.run(&f.chat).await.unwrap()["waitInputId"]
    );
    assert_eq!(input["observation"]["state"], "superseded");
    assert_eq!(
        input["observation"]["pluginResult"]["currentHeadSha"],
        other
    );
    assert!(!f.resumed_observation().await.contains("superseded"));
}

#[tokio::test]
async fn an_initial_workspace_read_cannot_overwrite_a_newer_refresh() {
    let f = Fixture::new().await;
    conflict(&f).await;
    let started = f.root.path().join("initial-started");
    let released = f.root.path().join("initial-released");
    f.github.state(&json!({
        "pr":pr_checks::follow_pr(),
        "gate":{"started":started,"released":released,"path":"graphql"},
    }));
    let service = f.s.clone();
    let token = f.token.clone();
    let input = json!({
        "conditions":[{"type":"github_follow","projectId":f.project,"kind":"pull","number":7}],
        "timeoutSeconds":420,
        "reason":"Read the current PR",
    });
    let observer = tokio::spawn(async move { wait_for::schedule(&service, &token, &input).await });
    common::eventually(
        Duration::from_secs(10),
        Duration::from_millis(10),
        || async { started.exists().then_some(()) },
    )
    .await;
    let other = "2".repeat(40);
    let mut node = pr_checks::follow_pr();
    node["headRefOid"] = other.clone().into();
    node["commits"]["nodes"][0]["commit"]["oid"] = other.clone().into();
    f.github.state(&json!({"pr":node}));
    change(&f, "alice", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    std::fs::write(&released, b"").unwrap();
    assert_eq!(observer.await.unwrap().unwrap_err().status, 409);
    let view = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
    assert_eq!(view["links"][0]["headSha"], other);
}

#[tokio::test]
async fn a_new_subscriber_sees_closure_after_an_agent_observed_reopening() {
    let f = Fixture::new().await;
    let mut issue = pr_checks::follow_issue();
    issue["state"] = "CLOSED".into();
    f.github.state(&json!({"issue":issue}));
    let read = json!({"type":"github_follow","projectId":f.project,"kind":"issue","number":7});
    f.schedule(read.clone()).await;
    let mut remind = item(&f, "remind");
    remind["kind"] = "issue".into();
    remind["events"] = json!(["closed", "reopened"]);
    change(&f, "alice", remind.clone()).await;
    issue["state"] = "OPEN".into();
    f.github.state(&json!({"issue":issue}));
    f.schedule(read).await;
    change(&f, "bob", remind).await;
    issue["state"] = "CLOSED".into();
    f.github.state(&json!({"issue":issue}));
    poll_once(&f.s).await.unwrap();
    assert_eq!(
        list(&f.s, "bob", "alertsOnly=true").await["links"][0]["alerts"],
        json!(["closed"])
    );
    assert_eq!(
        list(&f.s, "alice", "alertsOnly=true").await["links"][0]["alerts"],
        json!(["reopened", "closed"])
    );
}

#[tokio::test]
async fn subscriptions_begin_at_each_persons_last_observed_event() {
    let f = Fixture::new().await;
    conflict(&f).await;
    let mut input = json!({
        "type":"github_follow","projectId":f.project,"kind":"pull","number":7
    });
    let snapshot = f.schedule(input.clone()).await;
    input["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
    input["events"] = json!(["comments"]);
    input["headSha"] = SHA.into();
    let mut remind = item(&f, "remind");
    remind["events"] = json!(["comments"]);
    change(&f, "alice", remind.clone()).await;
    let mut node = pr_checks::follow_pr();
    node["comments"]["nodes"] = json!([{
        "id":"a","createdAt":"2026-03-01T00:00:00Z","author":{"__typename":"User"},
    }]);
    f.github.state(&json!({"pr":node}));
    let observed = f.schedule(input).await;
    assert_eq!(
        observed["observation"]["pluginResult"]["triggered"],
        json!(["comments"])
    );
    change(&f, "bob", remind).await;
    poll_once(&f.s).await.unwrap();
    assert_eq!(
        list(&f.s, "alice", "alertsOnly=true").await["links"][0]["alerts"],
        json!(["comments"])
    );
    assert_eq!(
        list(&f.s, "bob", "alertsOnly=true").await["links"],
        json!([])
    );
    node["comments"]["nodes"][0]["id"] = "b".into();
    f.github.state(&json!({"pr":node}));
    change(&f, "bob", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    assert_eq!(
        list(&f.s, "bob", "alertsOnly=true").await["links"][0]["alerts"],
        json!(["comments"])
    );
}

#[tokio::test]
async fn each_person_waits_for_confirmed_blockers_when_enabling_reminders() {
    let f = Fixture::new().await;
    conflict(&f).await;
    let mut remind = item(&f, "remind");
    remind["events"] = json!(["conflicts"]);
    change(&f, "alice", remind.clone()).await;
    change(&f, "alice", item(&f, "ack")).await;
    let mut node = pr_checks::follow_pr();
    node["mergeable"] = "UNKNOWN".into();
    f.github.state(&json!({"pr":node}));
    poll_once(&f.s).await.unwrap();
    change(&f, "bob", remind).await;
    poll_once(&f.s).await.unwrap();
    assert_eq!(
        list(&f.s, "bob", "alertsOnly=true").await["links"],
        json!([])
    );
    node["mergeable"] = "CONFLICTING".into();
    f.github.state(&json!({"pr":node}));
    change(&f, "alice", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    assert_eq!(
        list(&f.s, "bob", "alertsOnly=true").await["links"][0]["alerts"],
        json!(["conflicts"])
    );
    assert_eq!(
        list(&f.s, "alice", "alertsOnly=true").await["links"],
        json!([])
    );
}

#[tokio::test]
async fn separate_observers_cannot_settle_one_group_on_contradictory_heads() {
    let f = Fixture::new().await;
    f.github.state(&json!({"pr":pr_checks::follow_pr()}));
    let mut input = json!({
        "type":"github_follow","projectId":f.project,"kind":"pull","number":7
    });
    let snapshot = f.schedule(input.clone()).await;
    input["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
    input["events"] = json!(["comments"]);
    input["headSha"] = SHA.into();
    let mut reviews = input.clone();
    reviews["events"] = json!(["reviews"]);
    let calls = f.calls().len();
    assert_eq!(f.group("all", vec![input, reviews]).await.unwrap_err(), 400);
    assert_eq!(f.calls().len(), calls);
}

#[tokio::test]
async fn both_management_tools_can_link_find_and_schedule_only_the_verified_head() {
    for path in ["/mcp", "/mcp-installation"] {
        let f = Fixture::new().await;
        f.finish().await;
        let public = common::relay_fixture::grant(&f.s, &["read", "run"]).await;
        let token = if path == "/mcp" {
            public
        } else {
            common::bearer_for_agent(&f.s, MAIN_AGENT_ID, "Manage linked items").await
        };
        let app = common::relay_fixture::router(f.s.clone()).await.unwrap();
        let mut node = pr_checks::follow_pr();
        node["mergeable"] = "CONFLICTING".into();
        f.github.state(&json!({"pr":node}));
        let linked =
            common::mcp_tool(&app, path, &token, "update_github_links", item(&f, "link")).await;
        assert_eq!(
            linked["result"]["structuredContent"]["result"]["links"][0]["number"], 7,
            "{path} {linked}"
        );
        poll_once(&f.s).await.unwrap();
        let lookup = common::mcp_tool(
            &app,
            path,
            &token,
            "list_github_links",
            json!({
                "repository":"FIXTURE/repo","number":7
            }),
        )
        .await;
        let found = &lookup["result"]["structuredContent"]["result"]["links"][0];
        assert_eq!(found["chatId"], f.chat);
        assert_eq!(found["headSha"], SHA);
        let mut request = wait(&f).await;
        request["headSha"] = "b".repeat(40).into();
        let denied = common::mcp_tool(&app, path, &token, "update_github_links", request).await;
        assert_eq!(denied["result"]["isError"], true);
        let result =
            common::mcp_tool(&app, path, &token, "update_github_links", wait(&f).await).await;
        assert_ne!(result["result"]["isError"], true, "{path} {result}");
        conditions::poll_once(&f.s).await.unwrap();
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        assert_eq!(
            ready["wakeup"]["observation"]["pluginResult"]["triggered"],
            json!(["conflicts"])
        );
        let unlinked = common::mcp_tool(
            &app,
            path,
            &token,
            "update_github_links",
            item(&f, "unlink"),
        )
        .await;
        assert_eq!(
            unlinked["result"]["structuredContent"]["result"]["links"],
            json!([])
        );
        assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
    }
}

#[tokio::test]
async fn an_authorized_alias_of_the_same_repository_also_supersedes_the_wait() {
    for queued in [true, false] {
        let f = Fixture::new().await;
        let other = add_project(&f, "git@github.com:fixture/repo.git").await;
        f.finish().await;
        conflict(&f).await;
        change(&f, "alice", wait(&f).await).await;
        conditions::poll_once(&f.s).await.unwrap();
        if queued {
            assert!(f.tick().await["wakeup"].is_null());
        }
        let mut node = pr_checks::follow_pr();
        node["headRefOid"] = "2".repeat(40).into();
        f.github.state(&json!({"pr":node}));
        let mut alias = item(&f, "link");
        alias["projectId"] = other.into();
        change(&f, "alice", alias).await;
        poll_once(&f.s).await.unwrap();
        if queued {
            let staged =
                f.s.store
                    .kv(&format!("github-staged:{}", f.chat))
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(staged["observation"]["state"], "superseded");
            continue;
        }
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        assert_eq!(ready["wakeup"]["observation"]["state"], "superseded");
        f.tick().await;
        assert!(f.resumed_observation().await.contains("superseded"));
    }
}

#[tokio::test]
async fn a_snapshot_in_an_all_group_keeps_its_observed_head_until_dispatch() {
    let f = Fixture::new().await;
    let first = f.target().await;
    let mut node = pr_checks::follow_pr();
    f.github.state(&json!({"pr":node}));
    let group = f
        .group(
            "all",
            vec![
                json!({"type":"github_follow","kind":"pull","projectId":f.project,"number":7}),
                json!({"type":"task_finished","chatId":first["chatId"]}),
            ],
        )
        .await
        .unwrap();
    assert_eq!(group["deferred"], true);
    f.finish().await;
    node["headRefOid"] = "2".repeat(40).into();
    f.github.state(&json!({"pr":node}));
    change(&f, "alice", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    f.set_status(&first, "succeeded").await;
    wait_for::tick_groups(&f.s, &HashSet::new()).await.unwrap();
    let ready = f.s.chat_detail(&f.chat).await.unwrap();
    let members = &ready["wakeup"]["observation"]["members"];
    assert_eq!(members[0]["result"]["state"], "superseded", "{members}");
    assert!(members[1]["result"].is_object());
}

#[tokio::test]
async fn relinking_during_an_outage_withdraws_an_earlier_workspace_approval() {
    let f = Fixture::new().await;
    let task = f.target().await;
    let mut node = pr_checks::follow_pr();
    node["reviewDecision"] = "APPROVED".into();
    node["latestOpinionatedReviews"]["nodes"] = json!([{
        "id": "approval", "state": "APPROVED", "commit": { "oid": SHA },
    }]);
    f.github.state(&json!({"pr": node}));
    let read = json!({
        "type": "github_follow",
        "kind": "pull",
        "projectId": f.project,
        "number": 7,
    });
    let finished = json!({"type": "task_finished", "chatId": task["chatId"]});
    let group = f.group("all", vec![read, finished]).await.unwrap();
    let initial = &group["wakeup"]["members"][0]["observation"];
    assert_eq!(initial["pluginResult"]["review"], "approved");
    f.finish().await;

    change(&f, "alice", item(&f, "unlink")).await;
    f.github.state(&json!({"pr": node, "graphqlError": true}));
    change(&f, "alice", item(&f, "link")).await;
    poll_once(&f.s).await.unwrap();

    f.set_status(&task, "succeeded").await;
    wait_for::tick_groups(&f.s, &HashSet::new()).await.unwrap();
    let ready = f.s.chat_detail(&f.chat).await.unwrap();
    let members = &ready["wakeup"]["observation"]["members"];
    assert_eq!(members[0]["result"]["state"], "unavailable", "{members}");
    assert!(members[0]["result"]["pluginResult"].is_null());
    assert!(members[1]["result"].is_object());

    assert!(f.tick().await["wakeup"].is_null());
    let resumed = f.resumed_observation().await;
    assert!(resumed.contains("unavailable"), "{resumed}");
    assert!(!resumed.contains("approved"), "{resumed}");
}

async fn paused_group_after_approval_withdrawal() -> (Fixture, Value) {
    let f = Fixture::new().await;
    let first = f.target().await;
    let mut node = pr_checks::follow_pr();
    node["reviewDecision"] = "APPROVED".into();
    node["latestOpinionatedReviews"]["nodes"] = json!([{
        "id":"a","state":"APPROVED","commit":{"oid":SHA}
    }]);
    f.github.state(&json!({"pr":node}));
    let group = f
        .group(
            "all",
            vec![
                json!({"type":"github_follow","kind":"pull","projectId":f.project,"number":7}),
                json!({"type":"task_finished","chatId":first["chatId"]}),
            ],
        )
        .await
        .unwrap();
    f.set_status(&first, "succeeded").await;
    wait_for::tick_groups(&f.s, &HashSet::new()).await.unwrap();
    f.age_wait().await;
    let (status, result) = f.resume_wait(&group["wakeup"]["id"]).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    f.s.chat_pause(&f.chat, true).await.unwrap();
    node["latestOpinionatedReviews"]["nodes"] = json!([]);
    f.github.state(&json!({"pr":node}));
    change(&f, "alice", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    (f, first)
}

#[tokio::test]
async fn retired_group_does_not_restore_a_withdrawn_approval_in_chat_details() {
    let (f, first) = paused_group_after_approval_withdrawal().await;
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                session_id: Some(None),
                workspace: Some(None),
                boundary: Some(json!({ "environmentExpired": true })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let detail = f.tick().await;
    assert_eq!(detail["waitResume"]["state"], "environment_lost");
    let wakeup = &detail["wakeup"];
    let result = &wakeup["observation"]["members"];
    assert_eq!(result[1]["result"]["chatId"], first["chatId"]);
    assert_eq!(wakeup["members"][0]["observation"], result[0]["result"]);
    let displayed = wakeup.to_string();
    assert!(displayed.contains("invalidated"), "{displayed}");
    assert!(!displayed.contains("approved"), "{displayed}");
}

#[tokio::test]
async fn takeover_does_not_restore_old_approval_when_a_paused_group_resumes() {
    let (f, first) = paused_group_after_approval_withdrawal().await;
    f.s.chat_pause(&f.chat, false).await.unwrap();
    f.tick().await;
    let resumed = f.resumed_observation().await;
    assert!(resumed.contains("invalidated"), "{resumed}");
    assert!(!resumed.contains("approved"));
    assert!(resumed.contains(text(&first, "chatId")));
}

#[tokio::test]
async fn check_and_follow_members_cannot_mix_heads_for_one_pr_across_project_aliases() {
    let f = Fixture::new().await;
    let alias = add_project(&f, "git@github.com:fixture/repo.git").await;
    let follow = json!({"type":"github_follow","kind":"pull","projectId":f.project,"number":7});
    let checks = json!({"type":"github_pr_checks","projectId":alias,"prNumber":7,"headSha":SHA});
    let count = f.calls().len();
    assert_eq!(f.group("all", vec![checks, follow]).await.unwrap_err(), 400);
    assert_eq!(f.calls().len(), count);
}

#[tokio::test]
async fn two_check_members_cannot_watch_one_pr_through_project_aliases() {
    let f = Fixture::new().await;
    let alias = add_project(&f, "git@github.com:fixture/repo.git").await;
    let first = json!({"type":"github_pr_checks","projectId":f.project,"prNumber":7,"headSha":SHA});
    let second =
        json!({"type":"github_pr_checks","projectId":alias,"prNumber":7,"headSha":"2".repeat(40)});
    let count = f.calls().len();
    assert_eq!(f.group("all", vec![first, second]).await.unwrap_err(), 400);
    assert_eq!(f.calls().len(), count);
}

#[tokio::test]
async fn a_checks_result_invalidates_a_stale_link_until_an_authorized_refresh() {
    let f = Fixture::new().await;
    let mut node = pr_checks::follow_pr();
    let mut check = pr_checks::check("CI", "COMPLETED", Some("SUCCESS"), true);
    check["id"] = "run-1".into();
    node["commits"] = pr_checks::pr(&[check.clone()], &["CI"])["commits"].clone();
    f.github.state(&json!({"pr":node}));
    let checks =
        json!({"type":"github_pr_checks","projectId":f.project,"prNumber":7,"headSha":SHA});
    f.schedule(checks.clone()).await;
    poll_once(&f.s).await.unwrap();
    let query = format!("chatId={}", f.chat);
    assert_eq!(
        list(&f.s, "alice", &query).await["links"][0]["checks"],
        "success"
    );
    check["conclusion"] = "FAILURE".into();
    node["commits"] = pr_checks::pr(&[check], &["CI"])["commits"].clone();
    f.github.state(&json!({"pr":node}));
    f.schedule(checks).await;
    let stale = list(&f.s, "alice", &query).await;
    assert_eq!(stale["links"][0]["unavailable"], true);
    assert!(stale["links"][0]["checks"].is_null());
    poll_once(&f.s).await.unwrap();
    assert_eq!(
        list(&f.s, "alice", &query).await["links"][0]["checks"],
        "failure"
    );
}

#[tokio::test]
async fn a_shared_read_captures_closure_before_reopening_and_the_wait_deadline() {
    let f = Fixture::new().await;
    let mut issue = pr_checks::follow_issue();
    f.github.state(&json!({"issue":issue}));
    let mut input = json!({"type":"github_follow","projectId":f.project,"kind":"issue","number":7});
    let snapshot = f.schedule(input.clone()).await;
    input["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
    input["events"] = json!(["closed"]);
    assert_eq!(f.schedule(input).await["deferred"], true);
    f.finish().await;
    let mut refresh = item(&f, "refresh");
    refresh["kind"] = "issue".into();
    for state in ["CLOSED", "OPEN"] {
        issue["state"] = state.into();
        f.github.state(&json!({"issue":issue}));
        change(&f, "alice", refresh.clone()).await;
        poll_once(&f.s).await.unwrap();
    }
    f.due().await;
    conditions::poll_once(&f.s).await.unwrap();
    assert!(f.tick().await["wakeup"].is_null());
    let result = f.resumed_observation().await;
    assert!(
        result.contains("closed") && !result.contains("timed_out"),
        "{result}"
    );
}

#[tokio::test]
async fn shared_reads_deliver_a_transient_check_failure_once_with_its_details() {
    let f = Fixture::new().await;
    f.finish().await;
    conflict(&f).await;
    let mut request = wait(&f).await;
    request["events"] = json!(["failures"]);
    change(&f, "alice", request).await;
    for conclusion in ["FAILURE", "SUCCESS"] {
        let mut node = pr_checks::follow_pr();
        let mut check = pr_checks::check("CI", "COMPLETED", Some(conclusion), true);
        check["id"] = "run-1".into();
        node["commits"] = pr_checks::pr(&[check], &["CI"])["commits"].clone();
        f.github.state(&json!({"pr":node}));
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
    }
    conditions::poll_once(&f.s).await.unwrap();
    let ready = f.s.chat_detail(&f.chat).await.unwrap();
    let result = &ready["wakeup"]["observation"]["pluginResult"];
    assert_eq!(result["triggered"], json!(["failures"]));
    assert_eq!(ready["wakeup"]["observation"]["display"]["tone"], "error");
    assert_eq!(
        ready["wakeup"]["observation"]["display"]["detail"],
        "failures"
    );
    assert_eq!(result["checkDetails"].as_array().unwrap().len(), 1);
    assert!(f.tick().await["wakeup"].is_null());
    assert!(f.resumed_observation().await.contains("failures"));
}

#[tokio::test]
async fn comment_and_queue_exit_remain_historical_during_an_outage_before_dispatch() {
    let f = Fixture::new().await;
    f.finish().await;
    let mut node = pr_checks::follow_pr();
    node["isInMergeQueue"] = true.into();
    f.github.state(&json!({"pr": node}));
    change(&f, "alice", item(&f, "link")).await;
    poll_once(&f.s).await.unwrap();
    let mut request = wait(&f).await;
    request["events"] = json!(["comments", "queue"]);
    change(&f, "alice", request).await;

    node["isInMergeQueue"] = false.into();
    node["comments"]["nodes"] = json!([{
        "id": "new", "createdAt": "2026-03-01T11:00:00Z", "author": {"__typename":"User"},
    }]);
    for unavailable in [false, true, false] {
        f.github
            .state(&json!({"pr": node, "graphqlError": unavailable}));
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
    }

    let ready = f.s.chat_detail(&f.chat).await.unwrap();
    let observation = &ready["wakeup"]["observation"];
    let result = &observation["pluginResult"];
    assert_eq!(observation["state"], "completed", "{observation}");
    assert_eq!(result["previouslyTriggered"], json!(["comments", "queue"]));
    assert_eq!(result["triggered"], json!([]));
    assert!(result["baseline"].is_null());
    assert!(f.tick().await["wakeup"].is_null());
    let resume = f.resumed_observation().await;
    assert!(
        resume.contains("comments") && resume.contains("queue"),
        "{resume}"
    );
    f.finish().await;
    let mut again = wait(&f).await;
    again["events"] = json!(["comments", "queue"]);
    change(&f, "alice", again).await;
    conditions::poll_once(&f.s).await.unwrap();
    let chat = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(chat["wakeup"]["observation"].is_null());
}

#[tokio::test]
async fn confirmed_failures_survive_an_outage_before_the_single_resume() {
    let f = Fixture::new().await;
    f.finish().await;
    conflict(&f).await;
    let mut request = wait(&f).await;
    request["events"] = json!(["failures"]);
    change(&f, "alice", request).await;

    let mut node = pr_checks::follow_pr();
    let mut check = pr_checks::check("CI", "COMPLETED", Some("FAILURE"), true);
    check["id"] = "run-1".into();
    node["commits"] = pr_checks::pr(&[check], &["CI"])["commits"].clone();
    for unavailable in [false, true, false] {
        f.github
            .state(&json!({"pr": node, "graphqlError": unavailable}));
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        let chat = f.s.chat_detail(&f.chat).await.unwrap();
        let observation = &chat["wakeup"]["observation"];
        let result = &observation["pluginResult"];
        if unavailable {
            assert_eq!(observation["state"], "unavailable");
            assert!(result["checkDetails"].is_null());
            assert!(result["baseline"].is_null());
            assert_eq!(result["previouslyTriggered"], json!(["failures"]));
        } else {
            assert_eq!(observation["state"], "completed", "{observation}");
            assert_eq!(result["checkDetails"][0]["name"], "CI");
            assert_eq!(result["checkDetails"][0]["state"], "failure");
        }
    }

    assert!(f.tick().await["wakeup"].is_null());
    let resume = f.resumed_observation().await;
    assert!(
        resume.contains("CI") && resume.contains("failures"),
        "{resume}"
    );
    f.finish().await;
    let mut again = wait(&f).await;
    again["events"] = json!(["failures"]);
    change(&f, "alice", again).await;
    conditions::poll_once(&f.s).await.unwrap();
    let chat = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(chat["wakeup"]["observation"].is_null());
}

#[tokio::test]
async fn an_older_alias_response_cannot_supersede_a_newer_wait() {
    let f = Fixture::new().await;
    let alias = add_project(&f, "git@github.com:fixture/repo.git").await;
    let started = f.root.path().join("alias-started");
    let released = f.root.path().join("alias-released");
    f.github.state(&json!({
        "pr":pr_checks::follow_pr(),
        "gate":{"started":started,"released":released,"path":"graphql"},
    }));
    let mut link = item(&f, "link");
    link["projectId"] = alias.into();
    change(&f, "alice", link).await;
    let service = f.s.clone();
    let pending = tokio::spawn(async move { poll_once(&service).await });
    common::eventually(
        Duration::from_secs(10),
        Duration::from_millis(10),
        || async { started.exists().then_some(()) },
    )
    .await;
    let other = "2".repeat(40);
    let mut node = pr_checks::follow_pr();
    node["headRefOid"] = other.clone().into();
    node["commits"]["nodes"][0]["commit"]["oid"] = other.clone().into();
    f.github.state(&json!({"pr":node}));
    let mut input = json!({"type":"github_follow","projectId":f.project,"number":7,"kind":"pull"});
    let observed = f.schedule(input.clone()).await;
    input["baseline"] = observed["observation"]["pluginResult"]["baseline"].clone();
    input["events"] = json!(["conflicts"]);
    input["headSha"] = other.into();
    let registered = f.schedule(input).await;
    assert_eq!(registered["deferred"], true);
    std::fs::write(&released, b"").unwrap();
    pending.await.unwrap().unwrap();
    let ready = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(ready["wakeup"]["observation"].is_null());
    let links = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
    assert!(
        links["links"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["unavailable"] == true)
    );
}

#[tokio::test]
async fn an_inferred_link_withdraws_stale_check_success_without_borrowing_a_grant() {
    for pushed in [true, false] {
        let f = Fixture::new().await;
        pr_checks::pending(&f);
        let request =
            json!({"type":"github_pr_checks","projectId":f.project,"prNumber":7,"headSha":SHA});
        assert_eq!(f.schedule(request).await["deferred"], true);
        f.finish().await;
        let success = pr_checks::check("CI", "COMPLETED", Some("SUCCESS"), true);
        f.github
            .state(&json!({"pr":pr_checks::pr(&[success],&["CI"])}));
        conditions::poll_once(&f.s).await.unwrap();
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        assert_eq!(
            ready["wakeup"]["observation"]["pluginResult"]["conclusion"],
            "success"
        );
        let mut node = pr_checks::follow_pr();
        if pushed {
            node["headRefOid"] = "2".repeat(40).into();
        }
        f.github.state(&json!({"pr":node}));
        poll_once(&f.s).await.unwrap();
        let updated = f.s.chat_detail(&f.chat).await.unwrap();
        let observation = &updated["wakeup"]["observation"];
        assert_eq!(
            observation["state"],
            if pushed { "superseded" } else { "unavailable" }
        );
        assert!(observation["pluginResult"].is_null());
        f.tick().await;
        assert!(!f.resumed_observation().await.contains("success"));
    }
}

#[tokio::test]
async fn revoked_link_wait_keeps_the_cached_baseline_out_of_live_and_historical_conditions() {
    use cairn_contracts::EventKind;

    let f = Fixture::new().await;
    f.finish().await;
    conflict(&f).await;
    change(&f, "alice", wait(&f).await).await;
    conditions::poll_once(&f.s).await.unwrap();
    let ready = f.event_payload(EventKind::ChatWaitReady).await;
    assert_eq!(
        ready["pluginResult"]["baseline"]["mergeable"],
        "conflicting"
    );

    f.disable_github().await;
    let active = f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].clone();
    let registered = f.event_payload(EventKind::ChatWait).await;
    let digest = &active["condition"]["input"]["baseline"];
    assert_eq!(digest.as_str().unwrap().len(), 64);
    assert_eq!(registered["condition"]["input"]["baseline"], *digest);
    assert_eq!(active["observation"]["state"], "unavailable");
    assert!(!active.to_string().contains("conflicting"));
    assert!(!registered.to_string().contains("conflicting"));
    let ready = f.event_payload(EventKind::ChatWaitReady).await;
    assert_eq!(ready["state"], "unavailable");
    assert!(!ready.to_string().contains("conflicting"));
}

#[tokio::test]
async fn group_members_use_private_baselines_inside_and_beyond_the_initial_batch() {
    use cairn_contracts::EventKind;

    for workflows in [1usize, 4] {
        let f = Fixture::new().await;
        let mut issue = pr_checks::follow_issue();
        issue["comments"]["nodes"] = json!([{
            "id": "new-comment",
            "createdAt": "2026-03-01T10:00:00Z",
            "author": { "__typename": "User" },
        }]);
        f.github.state(&json!({ "issue": issue }));

        let mut members = Vec::new();
        for run in 1..=workflows {
            let mut response = workflow_response("completed", Some("success"));
            response["id"] = run.into();
            f.github
                .respond(&format!("repos/fixture/repo/actions/runs/{run}"), &response);
            let mut workflow = f.github_condition();
            workflow["runId"] = run.into();
            members.push(workflow);
        }
        members.push(json!({
            "type": "github_follow",
            "projectId": f.project,
            "kind": "issue",
            "number": 7,
            "events": ["comments"],
            "baseline": {
                "comments": { "at": "2026-03-01T10:00:00Z", "ids": ["private-comment"] },
            },
        }));

        let result = f.group("all", members.clone()).await.unwrap();
        let deferred = workflows == 4;
        assert_eq!(result["deferred"], deferred);
        if deferred {
            assert_eq!(f.group("all", members).await.unwrap(), result);
            assert_eq!(f.calls().len(), 4);
            f.finish().await;
            conditions::poll_once(&f.s).await.unwrap();
            let ready = f.s.chat_detail(&f.chat).await.unwrap();
            let wakeup = &ready["wakeup"];
            let condition = &wakeup["condition"]["conditions"][workflows];
            assert!(condition["input"]["baseline"].is_string());
            assert_eq!(
                wakeup["observation"]["members"][workflows]["condition"],
                *condition
            );
            f.tick().await;
        }
        let ready = f.event_payload(EventKind::ChatWaitReady).await;
        let member = &ready["members"][workflows];
        assert_eq!(
            member["result"]["pluginResult"]["triggered"],
            json!(["comments"])
        );
        assert!(member["condition"]["input"]["baseline"].is_string());

        f.disable_github().await;
        let revoked = f.event_payload(EventKind::ChatWaitReady).await;
        assert_eq!(
            revoked["members"][workflows]["result"]["state"],
            "unavailable"
        );
        assert!(!revoked.to_string().contains("private-comment"));
        if deferred {
            for event in [EventKind::ChatWait, EventKind::ChatWakeup] {
                let historical = f.event_payload(event).await;
                assert!(!historical.to_string().contains("private-comment"));
            }
        }
    }
}

#[tokio::test]
async fn a_ready_result_from_a_repointed_alias_cannot_resume_a_link_or_group() {
    for grouped in [false, true] {
        let f = Fixture::new().await;
        let mut node = pr_checks::follow_pr();
        f.github.state(&json!({"pr": node}));
        let task = if grouped {
            let task = f.target().await;
            let read = json!({
                "type": "github_follow",
                "kind": "pull",
                "projectId": f.project,
                "number": 7,
            });
            let finished = json!({"type": "task_finished", "chatId": task["chatId"]});
            let group = f.group("all", vec![read, finished]).await.unwrap();
            assert_eq!(group["deferred"], true);
            f.finish().await;
            node["headRefOid"] = "2".repeat(40).into();
            Some(task)
        } else {
            f.finish().await;
            change(&f, "alice", item(&f, "link")).await;
            poll_once(&f.s).await.unwrap();
            change(&f, "alice", wait(&f).await).await;
            node["mergeable"] = "CONFLICTING".into();
            None
        };
        f.github.state(&json!({"pr": node}));
        let alias = add_project(&f, "git@github.com:fixture/repo.git").await;
        let mut other = item(&f, "link");
        other["projectId"] = alias.clone().into();
        change(&f, "alice", other).await;
        poll_once(&f.s).await.unwrap();
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        if grouped {
            assert_eq!(
                ready["wakeup"]["members"][0]["observation"]["state"], "superseded",
                "{ready}"
            );
        } else {
            assert_eq!(
                ready["wakeup"]["observation"]["pluginResult"]["triggered"],
                json!(["conflicts"]),
                "{ready}"
            );
        }

        f.s.store
            .transaction(move |db| {
                let mut project = db.project(&alias)?.unwrap();
                project.origin = "https://github.com/team/next.git".into();
                db.save_project(&project, Some(&project.revision))?;
                Ok(())
            })
            .await
            .unwrap();
        if let Some(task) = task {
            f.set_status(&task, "succeeded").await;
            wait_for::tick_groups(&f.s, &HashSet::new()).await.unwrap();
        }
        let count = f.calls().len();
        assert_eq!(f.tick().await["execution"]["status"], "succeeded");
        assert_eq!(f.calls().len(), count);
    }
}

#[tokio::test]
async fn a_conflict_delivered_through_an_alias_is_not_replayed_on_the_original_link() {
    let f = Fixture::new().await;
    let alias = add_project(&f, "git@github.com:fixture/repo.git").await;
    f.finish().await;
    let mut node = pr_checks::follow_pr();
    f.github.state(&json!({"pr":node}));
    change(&f, "alice", item(&f, "link")).await;
    poll_once(&f.s).await.unwrap();
    change(&f, "alice", wait(&f).await).await;
    node["mergeable"] = "CONFLICTING".into();
    f.github.state(&json!({"pr":node}));
    let mut other = item(&f, "link");
    other["projectId"] = alias.into();
    change(&f, "alice", other).await;
    poll_once(&f.s).await.unwrap();
    assert!(f.tick().await["wakeup"].is_null());
    assert!(f.resumed_observation().await.contains("conflicts"));
    f.finish().await;
    change(&f, "alice", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    change(&f, "alice", wait(&f).await).await;
    conditions::poll_once(&f.s).await.unwrap();
    let chat = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(chat["wakeup"]["observation"].is_null(), "{chat}");
    assert!(chat["wakeup"]["display"].is_object());
}

#[tokio::test]
async fn invalid_follow_members_beyond_the_first_batch_never_create_links() {
    let f = Fixture::new().await;
    let mut group = (1..=4)
        .map(|id| {
            let mut workflow = f.github_condition();
            workflow["runId"] = id.into();
            workflow
        })
        .collect::<Vec<_>>();
    group.push(json!({
        "type":"github_follow", "projectId":f.project, "kind":"issue", "number":7,
        "headSha":SHA, "events":["closed"], "baseline":{"status":"open"},
    }));
    let count = f.calls().len();
    assert_eq!(f.group("all", group).await.unwrap_err(), 409);
    assert_eq!(f.calls().len(), count);
    assert_eq!(
        list(&f.s, "alice", &format!("chatId={}", f.chat)).await["links"],
        json!([])
    );
}

#[tokio::test]
async fn advancing_the_base_withdraws_an_unblocked_snapshot_on_the_same_head() {
    let f = Fixture::new().await;
    f.finish().await;
    conflict(&f).await;
    let mut request = wait(&f).await;
    request["events"] = json!(["success"]);
    change(&f, "alice", request).await;
    let mut node = pr_checks::follow_pr();
    let check = pr_checks::check("CI", "COMPLETED", Some("SUCCESS"), true);
    node["commits"] = pr_checks::pr(&[check], &["CI"])["commits"].clone();
    f.github.state(&json!({"pr":node}));
    conditions::poll_once(&f.s).await.unwrap();
    let ready = f.s.chat_detail(&f.chat).await.unwrap();
    assert_eq!(
        ready["wakeup"]["observation"]["pluginResult"]["blocking"],
        json!([])
    );
    node["mergeStateStatus"] = "BEHIND".into();
    f.github.state(&json!({"pr":node}));
    change(&f, "alice", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    let ready = f.s.chat_detail(&f.chat).await.unwrap();
    let updated = &ready["wakeup"]["observation"]["pluginResult"];
    assert_eq!(updated["blocking"], json!(["behind"]));
    assert_eq!(updated["previouslyTriggered"], json!(["success"]));
    assert_eq!(updated["triggered"], json!([]));
}

#[tokio::test]
async fn an_alias_comment_requires_a_fresh_cursor_before_rearming() {
    let f = Fixture::new().await;
    let alias = add_project(&f, "git@github.com:fixture/repo.git").await;
    f.finish().await;
    let mut node = pr_checks::follow_pr();
    f.github.state(&json!({"pr":node}));
    change(&f, "alice", item(&f, "link")).await;
    poll_once(&f.s).await.unwrap();
    let mut request = wait(&f).await;
    request["events"] = json!(["comments"]);
    change(&f, "alice", request).await;
    node["comments"]["nodes"] = json!([{
        "id":"a","createdAt":"2026-03-01T00:00:00Z","author":{"__typename":"User"},
    }]);
    f.github.state(&json!({"pr":node}));
    let mut other = item(&f, "link");
    other["projectId"] = alias.into();
    change(&f, "alice", other).await;
    poll_once(&f.s).await.unwrap();
    assert!(f.tick().await["wakeup"].is_null());
    assert!(f.resumed_observation().await.contains("comments"));
    f.finish().await;
    let mut request = wait(&f).await;
    request["events"] = json!(["comments"]);
    let path = format!("/api/chats/{}/github-links", f.chat);
    assert_eq!(
        http(&f.s, "alice", &path, Some(request.clone())).await.0,
        StatusCode::CONFLICT
    );
    poll_once(&f.s).await.unwrap();
    change(&f, "alice", request).await;
    conditions::poll_once(&f.s).await.unwrap();
    let chat = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(chat["wakeup"]["observation"].is_null());
    assert!(chat["wakeup"]["display"].is_object());
}

#[tokio::test]
async fn an_unknown_alias_read_does_not_forget_a_delivered_conflict() {
    let f = Fixture::new().await;
    let alias = add_project(&f, "git@github.com:fixture/repo.git").await;
    f.finish().await;
    conflict(&f).await;
    change(&f, "alice", wait(&f).await).await;
    conditions::poll_once(&f.s).await.unwrap();
    assert!(f.tick().await["wakeup"].is_null());
    assert!(f.resumed_observation().await.contains("conflicts"));
    f.finish().await;
    change(&f, "alice", wait(&f).await).await;
    let mut node = pr_checks::follow_pr();
    node["mergeable"] = "UNKNOWN".into();
    f.github.state(&json!({"pr":node}));
    let mut other = item(&f, "link");
    other["projectId"] = alias.into();
    change(&f, "alice", other).await;
    poll_once(&f.s).await.unwrap();
    node["mergeable"] = "CONFLICTING".into();
    f.github.state(&json!({"pr":node}));
    conditions::poll_once(&f.s).await.unwrap();
    let chat = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(chat["wakeup"]["observation"].is_null());
    assert!(chat["wakeup"]["display"].is_object());
}

#[tokio::test]
async fn alias_refresh_never_promotes_a_member_to_installation_authority() {
    for mission in [false, true] {
        let f = Fixture::new().await;
        let alias = add_project(&f, "git@github.com:fixture/repo.git").await;
        common::relay_fixture::claimed(&f.s).await.unwrap();
        common::relay_fixture::allow_member(&f.s, "member", MAIN_AGENT_ID).await;
        let app = cairn_installation::http::router(f.s.clone()).await.unwrap();
        let write = |input: Value| {
            common::request("POST", &format!("/api/chats/{}/github-links", f.chat))
                .extension(InstallationIdentity::trusted(
                    InstallationRole::Member,
                    "member",
                ))
                .header("content-type", "application/json")
                .body(Body::from(input.to_string()))
                .unwrap()
        };
        f.finish().await;
        let mut node = pr_checks::follow_pr();
        f.github.state(&json!({"pr":node}));
        for project in [&f.project, &alias] {
            let mut input = item(&f, "link");
            input["projectId"] = project.clone().into();
            assert_eq!(
                common::send(&app, write(input)).await.status(),
                StatusCode::OK
            );
            poll_once(&f.s).await.unwrap();
        }
        if mission {
            assert_eq!(
                common::send(&app, write(wait(&f).await)).await.status(),
                StatusCode::OK
            );
        }
        node["mergeable"] = "CONFLICTING".into();
        f.github.state(&json!({"pr":node}));
        let mut refresh = item(&f, "refresh");
        refresh["projectId"] = alias.into();
        assert_eq!(
            common::send(&app, write(refresh)).await.status(),
            StatusCode::OK
        );
        poll_once(&f.s).await.unwrap();
        let count = f.calls().len();
        let revoke = common::request(
            "DELETE",
            &format!("/api/agents/{MAIN_AGENT_ID}/accounts/member"),
        )
        .extension(InstallationIdentity::trusted(
            InstallationRole::Owner,
            "fixture-owner",
        ))
        .header("content-type", "application/json")
        .body(Body::from("null"))
        .unwrap();
        assert_eq!(common::send(&app, revoke).await.status(), StatusCode::OK);
        poll_once(&f.s).await.unwrap();
        assert_eq!(f.tick().await["execution"]["status"], "succeeded");
        assert_eq!(f.calls().len(), count);
    }
}

#[tokio::test]
async fn unreadable_checks_do_not_rearm_a_delivered_review_requirement() {
    let f = Fixture::new().await;
    let mut node = pr_checks::follow_pr();
    node["reviewDecision"] = "REVIEW_REQUIRED".into();
    f.github
        .state(&json!({"pr":node,"rules":[{"type":"workflows"}]}));
    let mut request =
        json!({"type":"github_follow","projectId":f.project,"kind":"pull","number":7});
    let snapshot = f.schedule(request.clone()).await;
    request["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
    request["headSha"] = SHA.into();
    request["events"] = json!(["approval_required"]);
    let first = f.schedule(request.clone()).await;
    let result = &first["observation"]["pluginResult"];
    assert_eq!(result["triggered"], json!(["approval_required"]));
    assert_eq!(result["baseline"]["startApproval"], true);
    request["baseline"] = result["baseline"].clone();
    assert_eq!(f.schedule(request).await["deferred"], true);
    f.finish().await;
    poll_once(&f.s).await.unwrap();
    conditions::poll_once(&f.s).await.unwrap();
    let chat = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(chat["wakeup"]["observation"].is_null());
    assert!(chat["wakeup"]["display"].is_object());
}

#[tokio::test]
async fn detaching_a_child_drops_only_requester_dependent_subscribers() {
    let f = Fixture::new().await;
    f.finish().await;
    common::relay_fixture::claimed(&f.s).await.unwrap();
    // A real requester must cover the child's delegation, installation
    // and GitHub grants before either account can subscribe.
    let requester =
        f.s.agent_fixture(
            json!({
                "name": "Requester",
                "access": { "installation": true, "delegation": true },
                "plugins": [f.instance],
            }),
            None,
        )
        .await
        .unwrap();
    // A profile grant alone deliberately leaves the run supplier unset.
    let agent_id = text(&requester, "id");
    let path = format!("/api/agents/{agent_id}/plugin-grants");
    let current = common::owner_api_route(&f.s, "GET", &path, json!({}))
        .await
        .unwrap();
    common::owner_api_route(
        &f.s,
        "PUT",
        &path,
        json!({
            "agentId": agent_id,
            "revision": current["revision"],
            "grants": current["grants"],
            "runCredentialInstances": [f.instance],
        }),
    )
    .await
    .unwrap();
    common::relay_fixture::allow_member(&f.s, "member", text(&requester, "id")).await;
    let parent =
        f.s.chat_create(json!({"agentId":requester["id"]}))
            .await
            .unwrap();
    let mut child = f.s.conversation_boundary(&f.chat).await.unwrap();
    child["requestedBy"] = json!({"chatId":parent["id"]});
    f.s.store.save_conversation_boundary(child).await.unwrap();
    conflict(&f).await;
    let mut request = item(&f, "remind");
    request["events"] = json!(["comments"]);
    change(&f, "alice", request.clone()).await;
    let app = cairn_installation::http::router(f.s.clone()).await.unwrap();
    for input in [request, item(&f, "refresh")] {
        let write = common::request("POST", &format!("/api/chats/{}/github-links", f.chat))
            .extension(InstallationIdentity::trusted(
                InstallationRole::Member,
                "member",
            ))
            .header("content-type", "application/json")
            .body(Body::from(input.to_string()))
            .unwrap();
        let response = common::send(&app, write).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    f.s.chat_delete(text(&parent, "id"), true).await.unwrap();
    assert!(f.s.conversation_boundary(&f.chat).await.unwrap()["requestedBy"].is_null());
    let mut node = pr_checks::follow_pr();
    node["comments"]["nodes"] = json!([{
        "id":"a","createdAt":"2026-03-01T00:00:00Z","author":{"__typename":"User"},
    }]);
    f.github.state(&json!({"pr":node}));
    change(&f, "alice", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    assert_eq!(
        list(&f.s, "alice", "alertsOnly=true").await["links"][0]["alerts"],
        json!(["comments"])
    );
    common::relay_fixture::allow_member(&f.s, "member", MAIN_AGENT_ID).await;
    assert_eq!(
        list(&f.s, "member", "alertsOnly=true").await["links"],
        json!([])
    );
}

#[tokio::test]
async fn supersession_from_a_hidden_link_withdraws_success_on_a_visible_alias() {
    for state in ["OPEN", "CLOSED", "MERGED"] {
        let f = Fixture::new().await;
        let alias = add_project(&f, "git@github.com:fixture/repo.git").await;
        let mut node = pr_checks::follow_pr();
        f.github.state(&json!({"pr":node}));
        let mut input =
            json!({"type":"github_follow","kind":"pull","number":7,"projectId":f.project});
        let snapshot = f.schedule(input.clone()).await;
        change(&f, "alice", item(&f, "unlink")).await;
        let mut other = item(&f, "link");
        other["projectId"] = alias.into();
        change(&f, "alice", other.clone()).await;
        poll_once(&f.s).await.unwrap();
        other["action"] = "remind".into();
        other["events"] = json!(["success"]);
        change(&f, "alice", other).await;
        let mut check = pr_checks::check("CI", "COMPLETED", Some("SUCCESS"), true);
        // A terminal state can supersede the original watch without moving
        // the head the alias saw on its last successful read.
        if state != "OPEN" {
            node["headRefOid"] = "2".repeat(40).into();
            check["checkSuite"]["commit"]["oid"] = node["headRefOid"].clone();
        }
        node["commits"] = pr_checks::pr(&[check], &["CI"])["commits"].clone();
        node["commits"]["nodes"][0]["commit"]["oid"] = node["headRefOid"].clone();
        f.github.state(&json!({"pr":node}));
        poll_once(&f.s).await.unwrap();
        assert_eq!(
            list(&f.s, "alice", "alertsOnly=true").await["links"][0]["alerts"],
            json!(["success"])
        );
        input["headSha"] = SHA.into();
        input["events"] = json!(["merged"]);
        input["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
        node["headRefOid"] = "2".repeat(40).into();
        node["state"] = state.into();
        f.github.state(&json!({"pr":node}));
        let pushed = f.schedule(input).await;
        assert_eq!(pushed["observation"]["state"], "superseded");
        let view = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
        assert_eq!(view["links"].as_array().unwrap().len(), 1);
        assert_eq!(view["links"][0]["unavailable"], true);
        assert!(view["links"][0]["checks"].is_null());
        assert_eq!(
            list(&f.s, "alice", "alertsOnly=true").await["links"],
            json!([])
        );
    }
}

#[tokio::test]
async fn a_hidden_issue_read_fences_a_visible_alias_first_response() {
    let f = Fixture::new().await;
    let alias = add_project(&f, "git@github.com:fixture/repo.git").await;
    let mut issue = pr_checks::follow_issue();
    f.github.state(&json!({"issue":issue}));
    let read = json!({"type":"github_follow","kind":"issue","number":7,"projectId":f.project});
    f.schedule(read.clone()).await;
    let mut change_issue = item(&f, "unlink");
    change_issue["kind"] = "issue".into();
    change(&f, "alice", change_issue.clone()).await;
    change_issue["projectId"] = alias.clone().into();
    change_issue["action"] = "link".into();
    change(&f, "alice", change_issue).await;

    let started = f.root.path().join("issue-started");
    let released = f.root.path().join("issue-released");
    f.github.state(&json!({
        "issue":issue,
        "gate":{"started":started,"released":released,"path":"graphql"},
    }));
    let service = f.s.clone();
    let pending = tokio::spawn(async move { poll_once(&service).await });
    common::eventually(
        Duration::from_secs(10),
        Duration::from_millis(10),
        || async { started.exists().then_some(()) },
    )
    .await;
    issue["state"] = "CLOSED".into();
    f.github.state(&json!({"issue":issue}));
    let closed = f.schedule(read).await;
    std::fs::write(&released, b"").unwrap();
    pending.await.unwrap().unwrap();
    assert_eq!(closed["observation"]["pluginResult"]["status"], "closed");

    let query = format!("chatId={}", f.chat);
    let links = list(&f.s, "alice", &query).await;
    assert_eq!(links["links"].as_array().unwrap().len(), 1);
    assert_eq!(links["links"][0]["projectId"], alias);
    assert_eq!(links["links"][0]["status"], "unknown");
    poll_once(&f.s).await.unwrap();
    let refreshed = list(&f.s, "alice", &query).await;
    assert_eq!(refreshed["links"][0]["status"], "closed");
}

#[tokio::test]
async fn changed_protection_retracts_an_empty_required_set_before_group_dispatch() {
    for unavailable in [false, true] {
        let f = Fixture::new().await;
        let task = f.target().await;
        let mut node = pr_checks::follow_pr();
        f.github.state(&json!({"pr":node}));
        let checks = json!({
            "type": "github_pr_checks",
            "projectId": f.project,
            "prNumber": 7,
            "headSha": SHA,
        });
        let finished = json!({"type": "task_finished", "chatId": task["chatId"]});
        let group = f.group("all", vec![checks, finished]).await.unwrap();
        assert_eq!(
            group["wakeup"]["members"][0]["observation"]["pluginResult"]["conclusion"],
            "no_required_checks"
        );
        f.finish().await;

        node["baseRef"] = pr_checks::pr(&[], &["new-required"])["baseRef"].clone();
        f.github
            .state(&json!({"pr":node, "graphqlError":unavailable}));
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        let links = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
        if unavailable {
            assert_eq!(links["links"][0]["unavailable"], true);
        } else {
            assert_eq!(links["links"][0]["checks"], "pending");
            assert_eq!(links["links"][0]["headSha"], SHA);
        }

        f.set_status(&task, "succeeded").await;
        wait_for::tick_groups(&f.s, &HashSet::new()).await.unwrap();
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        let members = &ready["wakeup"]["observation"]["members"];
        assert_eq!(members[0]["result"]["state"], "unavailable", "{members}");
        assert!(members[0]["result"]["pluginResult"].is_null());
        assert!(members[1]["result"].is_object());
    }
}

#[tokio::test]
async fn immediate_and_replaced_waits_leave_no_private_cursors_after_deletion() {
    let f = Fixture::new().await;
    let mut node = pr_checks::follow_pr();
    node["mergeable"] = "CONFLICTING".into();
    f.github.state(&json!({"pr": node}));
    let mut request = json!({
        "type": "github_follow",
        "projectId": f.project,
        "kind": "pull",
        "number": 7,
    });
    let snapshot = f.schedule(request.clone()).await;
    request["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
    request["headSha"] = SHA.into();
    request["events"] = json!(["conflicts"]);
    assert_eq!(f.schedule(request.clone()).await["deferred"], false);
    assert!(f.s.store.keys("github-cursor:").await.unwrap().is_empty());

    for event in ["merged", "closed"] {
        request["events"] = json!([event]);
        assert_eq!(f.schedule(request.clone()).await["deferred"], true);
    }
    let prefix = format!("github-cursor:{}:", f.chat);
    assert!(!f.s.store.keys(&prefix).await.unwrap().is_empty());
    f.finish().await;
    f.s.chat_delete(&f.chat, true).await.unwrap();
    for prefix in [
        "github-cursor:",
        "github-link:",
        "github-read:",
        "github-due:",
    ] {
        assert!(f.s.store.keys(prefix).await.unwrap().is_empty(), "{prefix}");
    }
}

#[tokio::test]
async fn supersession_fences_initial_group_reads_even_without_a_visible_link() {
    for (hidden, outage) in [(false, false), (true, false), (false, true)] {
        let f = Fixture::new().await;
        let mut node = pr_checks::follow_pr();
        node["reviewDecision"] = "APPROVED".into();
        node["latestOpinionatedReviews"]["nodes"] = json!([{
            "id": "approval", "state": "APPROVED", "commit": { "oid": SHA },
        }]);
        f.github.state(&json!({"pr":node}));
        let read = json!({"type":"github_follow","kind":"pull","number":7,"projectId":f.project});
        let initial = f.schedule(read.clone()).await;
        if hidden {
            change(&f, "alice", item(&f, "unlink")).await;
        }

        let started = f.root.path().join("workflow-started");
        let released = f.root.path().join("workflow-released");
        let before = f.calls().len();
        let path = "repos/fixture/repo/actions/runs/42";
        f.github
            .respond(path, &workflow_response("completed", Some("success")));
        f.github.state(&json!({
            "pr":node,
            "gate":{"started":started,"released":released,"path":path},
        }));
        let service = f.s.clone();
        let token = f.token.clone();
        let group = json!({
            "conditions":[read,f.github_condition()],
            "mode":"all",
            "timeoutSeconds":420,
            "reason":"Read the current PR and workflow",
        });
        let pending =
            tokio::spawn(async move { wait_for::schedule(&service, &token, &group).await });
        common::eventually(
            Duration::from_secs(10),
            Duration::from_millis(10),
            || async {
                let read_pr = f
                    .calls()
                    .iter()
                    .skip(before)
                    .any(|call| text(&call["body"], "query").contains("CairnFollowPull"));
                (started.exists() && read_pr).then_some(())
            },
        )
        .await;

        if outage {
            f.github.state(&json!({"pr": node, "graphqlError": true}));
            change(&f, "alice", item(&f, "refresh")).await;
            poll_once(&f.s).await.unwrap();
        } else {
            node["headRefOid"] = "2".repeat(40).into();
            node["commits"]["nodes"][0]["commit"]["oid"] = "2".repeat(40).into();
            f.github.state(&json!({"pr":node}));
            let mut watch = read.clone();
            watch["headSha"] = SHA.into();
            watch["events"] = json!(["merged"]);
            watch["baseline"] = initial["observation"]["pluginResult"]["baseline"].clone();
            let newer = f.schedule(watch).await;
            assert_eq!(newer["observation"]["state"], "superseded");
        }
        std::fs::write(&released, b"").unwrap();
        assert_eq!(pending.await.unwrap().unwrap_err().status, 409);
        let links = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
        if hidden {
            assert_eq!(links["links"], json!([]));
        } else {
            assert_eq!(links["links"][0]["unavailable"], true);
        }
    }
}

#[tokio::test]
async fn a_second_blocker_keeps_confirmed_failure_details_on_the_same_head() {
    for selected in [true, false] {
        let f = Fixture::new().await;
        f.finish().await;
        f.github.state(&json!({"pr": pr_checks::follow_pr()}));
        change(&f, "alice", item(&f, "link")).await;
        poll_once(&f.s).await.unwrap();
        let mut request = wait(&f).await;
        request["events"] = if selected {
            json!(["failures", "conflicts"])
        } else {
            json!(["failures"])
        };
        change(&f, "alice", request).await;

        let mut node = pr_checks::follow_pr();
        let mut check = pr_checks::check("CI", "COMPLETED", Some("FAILURE"), true);
        check["id"] = "run-1".into();
        node["commits"] = pr_checks::pr(&[check], &["CI"])["commits"].clone();
        f.github.state(&json!({"pr":node}));
        conditions::poll_once(&f.s).await.unwrap();
        node["mergeStateStatus"] = "BEHIND".into();
        f.github.state(&json!({"pr":node}));
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        let result = &ready["wakeup"]["observation"]["pluginResult"];
        assert_eq!(result["previouslyTriggered"], json!(["failures"]));
        assert_eq!(result["checkDetails"][0]["name"], "CI");
        assert_eq!(result["checksTruncated"], false);
        assert_eq!(result["checks"], "failure");
        assert!(
            result["blocking"]
                .as_array()
                .unwrap()
                .contains(&json!("behind"))
        );
        assert!(f.tick().await["wakeup"].is_null());
        f.finish().await;

        let mut again = wait(&f).await;
        again["events"] = json!(["failures", "conflicts"]);
        change(&f, "alice", again).await;
        conditions::poll_once(&f.s).await.unwrap();
        let chat = f.s.chat_detail(&f.chat).await.unwrap();
        let observation = &chat["wakeup"]["observation"];
        if selected {
            assert!(observation.is_null(), "{observation}");
        } else {
            assert_eq!(
                observation["pluginResult"]["triggered"],
                json!(["conflicts"])
            );
        }
    }
}

#[tokio::test]
async fn replacement_blockers_before_dispatch_are_not_repeated_when_rearmed() {
    for event in ["conflicts", "reviews"] {
        let f = Fixture::new().await;
        f.finish().await;
        conflict(&f).await;
        let mut request = wait(&f).await;
        request["events"] = json!([event]);
        change(&f, "alice", request).await;

        for index in 0..3 {
            let mut node = pr_checks::follow_pr();
            let blocker = match event {
                "conflicts" if index == 0 => {
                    node["mergeStateStatus"] = "BEHIND".into();
                    "behind"
                }
                "conflicts" => {
                    node["mergeable"] = "CONFLICTING".into();
                    "conflicting"
                }
                _ => {
                    node["reviewDecision"] = "CHANGES_REQUESTED".into();
                    node["latestOpinionatedReviews"]["nodes"] = json!([{
                        "id": format!("review-{index}"),
                        "state": "CHANGES_REQUESTED",
                        "commit": { "oid": SHA },
                    }]);
                    "changes_requested"
                }
            };
            f.github.state(&json!({"pr":node}));
            change(&f, "alice", item(&f, "refresh")).await;
            poll_once(&f.s).await.unwrap();
            let ready = f.s.chat_detail(&f.chat).await.unwrap();
            let result = &ready["wakeup"]["observation"]["pluginResult"];
            assert_eq!(result["blocking"], json!([blocker]), "{result}");
            if index > 0 {
                assert_eq!(result["previouslyTriggered"], json!([event]));
            }
        }

        assert!(f.tick().await["wakeup"].is_null());
        f.finish().await;
        let mut again = wait(&f).await;
        again["events"] = json!([event]);
        change(&f, "alice", again).await;
        conditions::poll_once(&f.s).await.unwrap();
        let chat = f.s.chat_detail(&f.chat).await.unwrap();
        assert!(chat["wakeup"]["observation"].is_null(), "{event}");
    }
}

#[tokio::test]
async fn a_second_failed_check_replaces_its_prior_pass_before_the_single_resume() {
    let f = Fixture::new().await;
    f.finish().await;
    conflict(&f).await;
    let mut request = wait(&f).await;
    request["events"] = json!(["failures"]);
    change(&f, "alice", request).await;

    for outcome in ["SUCCESS", "FAILURE"] {
        let mut a = pr_checks::check("A", "COMPLETED", Some("FAILURE"), true);
        let mut b = pr_checks::check("B", "COMPLETED", Some(outcome), true);
        a["id"] = "run-a".into();
        b["id"] = format!("run-b-{outcome}").into();
        let mut node = pr_checks::follow_pr();
        node["commits"] = pr_checks::pr(&[a, b], &["A", "B"])["commits"].clone();
        f.github.state(&json!({"pr":node}));
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        let result = &ready["wakeup"]["observation"]["pluginResult"];
        assert_eq!(result["checks"], "failure");
        assert_eq!(result["checkDetails"][1]["name"], "B");
        assert_eq!(
            result["checkDetails"][1]["state"],
            outcome.to_ascii_lowercase()
        );
    }
    assert!(f.tick().await["wakeup"].is_null());
    f.finish().await;
    let mut again = wait(&f).await;
    again["events"] = json!(["failures"]);
    change(&f, "alice", again).await;
    conditions::poll_once(&f.s).await.unwrap();
    let chat = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(chat["wakeup"]["observation"].is_null());
}

#[tokio::test]
async fn retrying_an_unavailable_link_keeps_one_pending_read_without_stale_evidence() {
    let f = Fixture::new().await;
    conflict(&f).await;
    let query = format!("chatId={}", f.chat);
    f.github.state(&json!({"error":true}));
    change(&f, "alice", item(&f, "refresh")).await;
    poll_once(&f.s).await.unwrap();
    let failed = list(&f.s, "alice", &query).await;
    assert_eq!(failed["links"][0]["unavailable"], true);
    assert!(failed["links"][0]["observedAt"].is_null());

    let started = f.root.path().join("retry-started");
    let released = f.root.path().join("retry-released");
    f.github.state(&json!({
        "pr":pr_checks::follow_pr(),
        "gate":{"started":started,"released":released,"path":"graphql"},
    }));
    let retry = change(&f, "alice", item(&f, "refresh")).await;
    let pending = &retry["links"][0];
    assert_eq!(pending["unavailable"], false);
    assert_eq!(pending["status"], "unknown");
    assert!(pending["observedAt"].is_null());
    assert!(pending["headSha"].is_null());
    assert_eq!(pending["blocking"], json!([]));
    let service = f.s.clone();
    let poll = tokio::spawn(async move { poll_once(&service).await });
    common::eventually(
        Duration::from_secs(10),
        Duration::from_millis(10),
        || async { started.exists().then_some(()) },
    )
    .await;
    let duplicate = change(&f, "alice", item(&f, "refresh")).await;
    std::fs::write(&released, b"").unwrap();
    poll.await.unwrap().unwrap();
    assert_eq!(duplicate, retry);
    let restored = list(&f.s, "alice", &query).await;
    assert_eq!(restored["links"][0]["headSha"], SHA);
    assert!(restored["links"][0]["observedAt"].is_number());
}

#[tokio::test]
async fn replacing_the_origin_during_initial_follow_prevents_subsequent_reads() {
    let f = Fixture::new().await;
    let started = f.root.path().join("metadata-started");
    let released = f.root.path().join("metadata-released");
    f.github.state(&json!({
        "pr": pr_checks::follow_pr(),
        "gate": { "started": started, "released": released, "path": "graphql" },
    }));
    let service = f.s.clone();
    let token = f.token.clone();
    let request = json!({
        "conditions": [{
            "type": "github_follow",
            "kind": "pull",
            "number": 7,
            "projectId": f.project,
        }],
        "reason": "Read the authorized repository",
        "timeoutSeconds": 420,
    });
    let pending = tokio::spawn(async move { wait_for::schedule(&service, &token, &request).await });
    common::eventually(
        Duration::from_secs(10),
        Duration::from_millis(10),
        || async { started.exists().then_some(()) },
    )
    .await;
    let initial_calls = f.calls().len();
    let mut project = f.s.get_project(&f.project).await.unwrap();
    project.origin = "https://github.com/another/repository.git".into();
    f.s.store
        .transaction(move |db| db.save_project(&project, Some(&project.revision)))
        .await
        .unwrap();
    std::fs::write(&released, b"").unwrap();
    assert!(pending.await.unwrap().is_err());
    assert_eq!(f.calls().len(), initial_calls);
    assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
}

#[tokio::test]
async fn queued_issue_read_cannot_overwrite_a_reopening_seen_by_a_shared_refresh() {
    let f = Fixture::new().await;
    let mut issue = pr_checks::follow_issue();
    issue["state"] = "CLOSED".into();
    f.github.state(&json!({"issue": issue}));
    let mut input = json!({"type":"github_follow","projectId":f.project,"kind":"issue","number":7});
    let snapshot = f.schedule(input.clone()).await;
    input["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
    input["events"] = json!(["closed"]);

    let mut group = Vec::new();
    for run in 1..=4 {
        let mut response = workflow_response("in_progress", None);
        response["id"] = run.into();
        f.github
            .respond(&format!("repos/fixture/repo/actions/runs/{run}"), &response);
        let mut check = f.github_condition();
        check["runId"] = run.into();
        group.push(check);
    }
    group.push(input);
    assert_eq!(f.group("all", group).await.unwrap()["deferred"], true);
    f.finish().await;
    let mut chat = f.s.conversation_boundary(&f.chat).await.unwrap();
    for index in 0..5 {
        chat["wakeup"]["members"][index]["nextCheckAt"] = json!(index);
    }
    f.s.store.save_conversation_boundary(chat).await.unwrap();

    // All four poll slots are occupied after capturing the issue cursor.
    issue["state"] = "OPEN".into();
    f.github
        .state(&json!({"issue": issue, "holdWorkflows": true}));
    let before = f.calls().len();
    let service = f.s.clone();
    let pending = tokio::spawn(async move { conditions::poll_once(&service).await });
    common::eventually(
        Duration::from_secs(15),
        Duration::from_millis(10),
        || async { (f.calls().len() == before + 4).then_some(()) },
    )
    .await;
    let mut refresh = item(&f, "refresh");
    refresh["kind"] = "issue".into();
    change(&f, "alice", refresh).await;
    poll_once(&f.s).await.unwrap();
    issue["state"] = "CLOSED".into();
    f.github.state(&json!({"issue": issue}));
    f.release_github_probe();
    pending.await.unwrap().unwrap();

    // The queued request had a stale baseline, so the member stays due.
    conditions::poll_once(&f.s).await.unwrap();
    let chat = f.s.chat_detail(&f.chat).await.unwrap();
    let result = &chat["wakeup"]["members"][4]["observation"];
    assert_eq!(
        result["pluginResult"]["triggered"],
        json!(["closed"]),
        "{result}"
    );
}

#[tokio::test]
async fn bot_history_rotation_is_silent_and_a_new_same_second_comment_is_delivered() {
    let f = Fixture::new().await;
    let mut issue = pr_checks::follow_issue();
    let bots = (0..100)
        .map(|id| {
            json!({
                "id": format!("bot-{id}"),
                "createdAt": "2026-03-01T11:00:00Z",
                "author": {"__typename":"Bot"},
            })
        })
        .collect::<Vec<_>>();
    issue["comments"]["nodes"] = json!(bots);
    f.github.state(&json!({"issue": issue}));
    let mut input = json!({"type":"github_follow","projectId":f.project,"kind":"issue","number":7});
    let snapshot = f.schedule(input.clone()).await;
    input["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
    input["events"] = json!(["comments"]);
    let mut reminder = item(&f, "remind");
    reminder["kind"] = "issue".into();
    reminder["events"] = json!(["comments"]);
    change(&f, "alice", reminder).await;
    assert_eq!(f.schedule(input).await["deferred"], true);
    f.finish().await;

    issue["comments"]["nodes"][0] = json!({
        "id": "rotated", "createdAt": "2026-03-01T10:00:00Z", "author": {"__typename":"User"},
    });
    let mut refresh = item(&f, "refresh");
    refresh["kind"] = "issue".into();
    f.github.state(&json!({"issue": issue}));
    change(&f, "alice", refresh.clone()).await;
    poll_once(&f.s).await.unwrap();
    conditions::poll_once(&f.s).await.unwrap();
    assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"]["observation"].is_null());
    assert_eq!(
        list(&f.s, "alice", "alertsOnly=true").await["links"],
        json!([])
    );

    issue["comments"]["nodes"][99] = json!({
        "id": "new", "createdAt": "2026-03-01T11:00:00Z", "author": {"__typename":"User"},
    });
    f.github.state(&json!({"issue": issue}));
    change(&f, "alice", refresh).await;
    poll_once(&f.s).await.unwrap();
    let chat = f.s.chat_detail(&f.chat).await.unwrap();
    assert_eq!(
        chat["wakeup"]["observation"]["pluginResult"]["triggered"],
        json!(["comments"])
    );
    assert_eq!(
        list(&f.s, "alice", "alertsOnly=true").await["links"][0]["alerts"],
        json!(["comments"])
    );
}

#[tokio::test]
async fn rejected_registrations_withdraw_disproved_heads_from_an_earlier_wait() {
    for mode in [
        "partial",
        "superseded",
        "pending_checks",
        "failed_checks",
        "failed_watch",
        "reverted_checks",
        "reverted_watch",
    ] {
        let f = Fixture::new().await;
        let task = f.target().await;
        let mut node = pr_checks::follow_pr();
        node["reviewDecision"] = "APPROVED".into();
        node["latestOpinionatedReviews"]["nodes"] = json!([{
            "id": "approval", "state": "APPROVED", "commit": { "oid": SHA },
        }]);
        f.github.state(&json!({"pr": node}));
        let mut read = json!({
            "type": "github_follow",
            "kind": "pull",
            "projectId": f.project,
            "number": 7,
        });
        let finished = json!({"type": "task_finished", "chatId": task["chatId"]});
        let group = f.group("all", vec![read.clone(), finished]).await.unwrap();
        let initial = &group["wakeup"]["members"][0]["observation"]["pluginResult"];
        assert_eq!(initial["review"], "approved");

        let other = "2".repeat(40);
        let mut incomplete = node.clone();
        incomplete["timelineItems"] = Value::Null;
        node["headRefOid"] = other.clone().into();
        node["commits"]["nodes"][0]["commit"]["oid"] = other.clone().into();
        if mode.starts_with("reverted") {
            f.github.state(&json!({"pr": node, "finalPr": incomplete}));
            if mode == "reverted_checks" {
                read = json!({
                    "type": "github_pr_checks",
                    "projectId": f.project,
                    "prNumber": 7,
                    "headSha": other,
                });
            } else {
                read["baseline"] = initial["baseline"].clone();
                read["events"] = json!(["merged"]);
                read["headSha"] = other.clone().into();
            }
            assert_eq!(
                f.group("all", vec![read, f.github_condition()])
                    .await
                    .unwrap_err(),
                502
            );
        } else if matches!(mode, "failed_checks" | "failed_watch") {
            // The first checks query confirms the new head. The handler
            // itself then fails while reading rules or follow metadata.
            if mode == "failed_checks" {
                f.github.state(&json!({"pr": node, "rules": false}));
                read = json!({
                    "type": "github_pr_checks",
                    "projectId": f.project,
                    "prNumber": 7,
                    "headSha": other,
                });
            } else {
                node["timelineItems"] = Value::Null;
                f.github.state(&json!({"pr": node}));
                read["baseline"] = initial["baseline"].clone();
                read["events"] = json!(["merged"]);
                read["headSha"] = other.clone().into();
            }
            let input = json!({
                "conditions": [read],
                "reason": "Observe the replacement head",
                "timeoutSeconds": 420,
            });
            assert_eq!(
                wait_for::schedule(&f.s, &f.token, &input)
                    .await
                    .unwrap_err()
                    .status,
                502
            );
        } else if mode == "pending_checks" {
            let mut ci = pr_checks::check("CI", "IN_PROGRESS", None, true);
            ci["checkSuite"]["commit"]["oid"] = other.clone().into();
            let mut pending = pr_checks::pr(&[ci], &["CI"]);
            pending["headRefOid"] = other.clone().into();
            pending["commits"]["nodes"][0]["commit"]["oid"] = other.clone().into();
            f.github.state(&json!({"pr": pending}));
            let checks = json!({
                "type": "github_pr_checks",
                "projectId": f.project,
                "prNumber": 7,
                "headSha": other,
            });
            assert_eq!(
                f.group("all", vec![checks, f.github_condition()])
                    .await
                    .unwrap_err(),
                502
            );
        } else if mode == "superseded" {
            f.github.state(&json!({"pr": node, "finalPr": incomplete}));
            // The checks query confirms supersession. The workflow endpoint
            // has no fixture, so the batch as a whole cannot register.
            read["baseline"] = initial["baseline"].clone();
            read["events"] = json!(["merged"]);
            read["headSha"] = SHA.into();
            let error = f
                .group("all", vec![read, f.github_condition()])
                .await
                .unwrap_err();
            assert_eq!(error, 502);
        } else {
            f.github.state(&json!({"pr": node, "finalPr": incomplete}));
            let input = json!({
                "conditions": [read],
                "reason": "Read the PR again",
                "timeoutSeconds": 420,
            });
            let error = wait_for::schedule(&f.s, &f.token, &input)
                .await
                .unwrap_err();
            assert_eq!(error.status, 409);
        }

        let view = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
        assert_eq!(view["links"][0]["unavailable"], true, "{view}");
        assert!(view["links"][0]["review"].is_null());
        f.finish().await;
        f.set_status(&task, "succeeded").await;
        wait_for::tick_groups(&f.s, &HashSet::new()).await.unwrap();
        assert!(f.tick().await["wakeup"].is_null());
        let resumed = f.resumed_observation().await;
        assert!(resumed.contains("superseded"), "{resumed}");
        // A checks observation invalidates the approval but its payload
        // does not become a follow observation.
        assert_eq!(
            resumed.contains(&other),
            !mode.ends_with("checks"),
            "{resumed}"
        );
        assert!(!resumed.contains("approved"), "{resumed}");
    }
}

#[tokio::test]
async fn rejected_registrations_can_withdraw_checks_without_a_follow_grant() {
    let f = Fixture::new().await;
    common::relay_fixture::claimed(&f.s).await.unwrap();
    let path = format!("/api/agents/{MAIN_AGENT_ID}/plugin-grants");
    let current = common::owner_api_route(&f.s, "GET", &path, json!({}))
        .await
        .unwrap();
    common::owner_api_route(
        &f.s,
        "PUT",
        &path,
        json!({
            "agentId": MAIN_AGENT_ID,
            "revision": current["revision"],
            "grants": [{
                "instanceId": f.instance,
                "access": {
                    "type": "selected",
                    "contributions": [
                        {"kind": "condition", "name": "pr_checks", "resources": []},
                        {"kind": "condition", "name": "workflow", "resources": []},
                    ],
                },
            }],
            "runCredentialInstances": [],
        }),
    )
    .await
    .unwrap();

    let task = f.target().await;
    let success = pr_checks::check("CI", "COMPLETED", Some("SUCCESS"), true);
    let mut node = pr_checks::pr(&[success], &["CI"]);
    f.github.state(&json!({"pr": node}));
    let checks = json!({
        "type": "github_pr_checks",
        "projectId": f.project,
        "prNumber": 7,
        "headSha": SHA,
    });
    let finished = json!({"type": "task_finished", "chatId": task["chatId"]});
    let group = f
        .group("all", vec![checks.clone(), finished])
        .await
        .unwrap();
    let initial = &group["wakeup"]["members"][0]["observation"]["pluginResult"];
    assert_eq!(initial["conclusion"], "success");
    node["headRefOid"] = "2".repeat(40).into();
    f.github.state(&json!({"pr": node}));
    assert_eq!(
        f.group("all", vec![checks, f.github_condition()])
            .await
            .unwrap_err(),
        502
    );
    f.finish().await;
    f.set_status(&task, "succeeded").await;
    wait_for::tick_groups(&f.s, &HashSet::new()).await.unwrap();
    assert!(f.tick().await["wakeup"].is_null());
    let resumed = f.resumed_observation().await;
    assert!(resumed.contains("superseded"), "{resumed}");
    assert!(!resumed.contains("conclusion"), "{resumed}");
}

#[tokio::test]
async fn incomplete_head_changes_withdraw_success_on_all_project_aliases() {
    for mode in ["shared", "direct", "group"] {
        let f = Fixture::new().await;
        let alias = add_project(&f, "git@github.com:fixture/repo.git").await;
        let mut node = pr_checks::follow_pr();
        f.github.state(&json!({"pr": node}));
        let read = json!({
            "type": "github_follow",
            "kind": "pull",
            "number": 7,
            "projectId": f.project,
        });
        f.schedule(read.clone()).await;
        let mut other = item(&f, "link");
        other["projectId"] = alias.into();
        change(&f, "alice", other.clone()).await;
        poll_once(&f.s).await.unwrap();
        other["action"] = "remind".into();
        other["events"] = json!(["success"]);
        change(&f, "alice", other).await;
        let checks = pr_checks::check("CI", "COMPLETED", Some("SUCCESS"), true);
        node["commits"] = pr_checks::pr(&[checks], &["CI"])["commits"].clone();
        f.github.state(&json!({"pr": node}));
        poll_once(&f.s).await.unwrap();
        f.schedule(read.clone()).await;
        assert_eq!(
            list(&f.s, "alice", "alertsOnly=true").await["links"][0]["alerts"],
            json!(["success"])
        );

        let mut final_pr = node.clone();
        final_pr["timelineItems"] = Value::Null;
        node["headRefOid"] = "2".repeat(40).into();
        node["commits"]["nodes"][0]["commit"]["oid"] = "2".repeat(40).into();
        f.github.state(&json!({"pr": node, "finalPr": final_pr}));
        match mode {
            "shared" => {
                change(&f, "alice", item(&f, "refresh")).await;
                poll_once(&f.s).await.unwrap();
            }
            "direct" => {
                let input = json!({
                    "conditions": [read],
                    "reason": "Read the latest PR",
                    "timeoutSeconds": 420,
                });
                let error = wait_for::schedule(&f.s, &f.token, &input)
                    .await
                    .unwrap_err();
                assert_eq!(error.status, 409);
            }
            _ => {
                f.github.state(&json!({
                    "pr": node,
                    "finalPr": final_pr,
                    "response": workflow_response("in_progress", None),
                }));
                let group = f
                    .group("all", vec![read, f.github_condition()])
                    .await
                    .unwrap();
                assert_eq!(
                    group["wakeup"]["members"][0]["observation"]["state"],
                    "unavailable"
                );
            }
        }

        let view = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
        let links = view["links"].as_array().unwrap();
        assert_eq!(links.len(), 2);
        for link in links {
            assert_eq!(link["unavailable"], true, "{mode}: {link}");
            assert!(link["headSha"].is_null());
            assert!(link["checks"].is_null());
        }
        assert_eq!(
            list(&f.s, "alice", "alertsOnly=true").await["links"],
            json!([])
        );
    }
}

#[tokio::test]
async fn shared_refresh_remembers_a_reverted_push_before_delivering_comments() {
    for incomplete in [false, true] {
        let f = Fixture::new().await;
        f.finish().await;
        conflict(&f).await;
        let mut request = wait(&f).await;
        request["events"] = json!(["comments"]);
        change(&f, "alice", request).await;

        let mut during = pr_checks::follow_pr();
        let other = "2".repeat(40);
        during["headRefOid"] = other.clone().into();
        during["commits"]["nodes"][0]["commit"]["oid"] = other.clone().into();
        let mut latest = pr_checks::follow_pr();
        latest["comments"]["nodes"] = json!([{
            "id": "new", "createdAt": "2026-03-01T11:00:00Z", "author": {"__typename":"User"},
        }]);
        let mut final_pr = latest.clone();
        if incomplete {
            final_pr["timelineItems"] = Value::Null;
        }
        f.github.state(&json!({"pr": during, "finalPr": final_pr}));
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        f.github.state(&json!({"pr": latest}));
        conditions::poll_once(&f.s).await.unwrap();
        let chat = f.s.chat_detail(&f.chat).await.unwrap();
        let observation = &chat["wakeup"]["observation"];
        assert_eq!(observation["state"], "superseded", "{observation}");
        let result = &observation["pluginResult"];
        assert_eq!(result["headSha"], SHA);
        assert_eq!(result["currentHeadSha"], other);
        assert_eq!(result["triggered"], json!([]));
        let view = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
        if incomplete {
            assert_eq!(view["links"][0]["unavailable"], true);
            assert!(view["links"][0]["headSha"].is_null());
        } else {
            assert_eq!(view["links"][0]["headSha"], SHA);
        }
    }
}

#[tokio::test]
async fn transient_metadata_failures_after_identity_keep_pinned_polls_retryable() {
    for checks in [false, true] {
        let f = Fixture::new().await;
        let mut node = pr_checks::follow_pr();
        let mut request = json!({
            "type": "github_follow",
            "kind": "pull",
            "projectId": f.project,
            "number": 7,
        });
        if checks {
            pr_checks::pending(&f);
            request = json!({
                "type": "github_pr_checks",
                "projectId": f.project,
                "prNumber": 7,
                "headSha": SHA,
            });
        } else {
            f.github.state(&json!({"pr": node}));
            let result = f.schedule(request.clone()).await;
            request["baseline"] = result["observation"]["pluginResult"]["baseline"].clone();
            request["events"] = json!(["merged"]);
            request["headSha"] = SHA.into();
        }
        assert_eq!(f.schedule(request).await["deferred"], true);
        f.finish().await;
        node["timelineItems"] = Value::Null;
        f.github.state(&json!({"pr": node, "rules": false}));
        conditions::poll_once(&f.s).await.unwrap();
        let failed = f.s.chat_detail(&f.chat).await.unwrap();
        assert!(failed["wakeup"]["lastError"].is_string());
        assert!(failed["wakeup"]["observation"].is_null());

        if checks {
            pr_checks::pending(&f);
        } else {
            f.github.state(&json!({"pr": pr_checks::follow_pr()}));
        }
        f.next_poll().await;
        conditions::poll_once(&f.s).await.unwrap();
        let recovered = f.s.chat_detail(&f.chat).await.unwrap();
        assert!(recovered["wakeup"].is_object());
        assert!(recovered["wakeup"].get("lastError").is_none());
        assert!(recovered["wakeup"]["observation"].is_null());
    }
}

#[tokio::test]
async fn shared_refresh_matches_truncated_checks_until_a_visible_pass_fails() {
    for rerun in [false, true] {
        let f = Fixture::new().await;
        let task = f.target().await;
        let mut node = pr_checks::follow_pr();
        let names = (0..100).map(|i| format!("CI-{i:02}")).collect::<Vec<_>>();
        let mut required = names.iter().map(String::as_str).collect::<Vec<_>>();
        required.push("Unposted");
        let checks = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let conclusion = if i == 0 { "FAILURE" } else { "SUCCESS" };
                let mut check = pr_checks::check(name, "COMPLETED", Some(conclusion), true);
                check["id"] = format!("run-{i}").into();
                check
            })
            .collect::<Vec<_>>();
        let pr = pr_checks::pr(&checks, &required);
        node["baseRef"] = pr["baseRef"].clone();
        node["commits"] = pr["commits"].clone();
        f.github.state(&json!({"pr":node}));
        let checks = json!({
            "type": "github_pr_checks",
            "projectId": f.project,
            "prNumber": 7,
            "headSha": SHA,
        });
        let finished = json!({"type": "task_finished", "chatId": task["chatId"]});
        let group = f.group("all", vec![checks, finished]).await.unwrap();
        let prior = &group["wakeup"]["members"][0]["observation"]["pluginResult"];
        assert_eq!(prior["conclusion"], "failure");
        assert_eq!(prior["requiredCount"], 101);
        assert_eq!(prior["checksTruncated"], true);
        assert_eq!(prior["checks"].as_array().unwrap().len(), 99);
        assert_eq!(prior["missingChecks"], json!(["Unposted"]));
        f.finish().await;
        if rerun {
            let contexts =
                &mut node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"];
            contexts["nodes"][1]["conclusion"] = "FAILURE".into();
            contexts["nodes"][1]["id"] = "new-run".into();
            f.github.state(&json!({"pr":node}));
        }
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        f.set_status(&task, "succeeded").await;
        wait_for::tick_groups(&f.s, &HashSet::new()).await.unwrap();
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        let result = &ready["wakeup"]["observation"]["members"][0]["result"];
        if rerun {
            assert_eq!(result["state"], "unavailable");
        } else {
            assert_eq!(&result["pluginResult"], prior);
        }
    }
}

#[tokio::test]
async fn shared_refresh_matches_check_results_and_retracts_a_reopened_closure() {
    for state in ["OPEN", "CLOSED", "MERGED", "reopened"] {
        let f = Fixture::new().await;
        let task = f.target().await;
        let mut node = pr_checks::follow_pr();
        let mut failure = pr_checks::check("CI", "COMPLETED", Some("FAILURE"), true);
        failure["id"] = "run-ci".into();
        let pr = pr_checks::pr(&[failure], &["CI", "Unposted"]);
        node["baseRef"] = pr["baseRef"].clone();
        node["commits"] = pr["commits"].clone();
        node["state"] = if state == "reopened" { "CLOSED" } else { state }.into();
        f.github.state(&json!({"pr":node}));
        let checks = json!({
            "type": "github_pr_checks",
            "projectId": f.project,
            "prNumber": 7,
            "headSha": SHA,
        });
        let finished = json!({"type": "task_finished", "chatId": task["chatId"]});
        let group = f.group("all", vec![checks, finished]).await.unwrap();
        let prior = &group["wakeup"]["members"][0]["observation"]["pluginResult"];
        if state == "OPEN" {
            assert_eq!(prior["conclusion"], "failure");
            assert_eq!(prior["missingChecks"], json!(["Unposted"]));
        } else {
            assert_eq!(
                group["wakeup"]["members"][0]["observation"]["state"],
                "closed"
            );
            assert_eq!(prior["pullRequestState"], node["state"]);
        }
        f.finish().await;
        if state == "reopened" {
            node["state"] = "OPEN".into();
            f.github.state(&json!({"pr":node}));
        }
        change(&f, "alice", item(&f, "refresh")).await;
        poll_once(&f.s).await.unwrap();
        let view = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
        if state == "OPEN" {
            assert_eq!(view["links"][0]["checks"], "failure");
        }
        assert_eq!(
            view["links"][0]["status"],
            node["state"].as_str().unwrap().to_lowercase()
        );
        f.set_status(&task, "succeeded").await;
        wait_for::tick_groups(&f.s, &HashSet::new()).await.unwrap();
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        let result = &ready["wakeup"]["observation"]["members"][0]["result"];
        if state == "reopened" {
            assert_eq!(result["state"], "unavailable");
            assert!(result["pluginResult"].is_null());
        } else {
            assert_eq!(&result["pluginResult"], prior, "{state}: {result}");
        }
    }
}

#[tokio::test]
async fn rejected_registrations_preserve_an_unchanged_snapshot_but_withdraw_a_revoked_approval() {
    for revoke in [false, true] {
        let f = Fixture::new().await;
        let task = f.target().await;
        let mut node = pr_checks::follow_pr();
        node["reviewDecision"] = "APPROVED".into();
        node["latestOpinionatedReviews"]["nodes"] = json!([{
            "id": "approval", "state": "APPROVED", "commit": { "oid": SHA },
        }]);
        f.github.state(&json!({"pr": node}));
        let read = json!({
            "type": "github_follow",
            "kind": "pull",
            "projectId": f.project,
            "number": 7,
        });
        let finished = json!({"type": "task_finished", "chatId": task["chatId"]});
        let group = f.group("all", vec![read.clone(), finished]).await.unwrap();
        let initial = &group["wakeup"]["members"][0]["observation"];
        assert_eq!(initial["pluginResult"]["review"], "approved");

        if revoke {
            f.github.state(&json!({"pr": pr_checks::follow_pr()}));
        }
        assert_eq!(
            f.group("all", vec![read, f.github_condition()])
                .await
                .unwrap_err(),
            502
        );
        let view = list(&f.s, "alice", &format!("chatId={}", f.chat)).await;
        let link = &view["links"][0];
        assert_eq!(link["unavailable"], revoke, "{link}");

        f.finish().await;
        f.set_status(&task, "succeeded").await;
        wait_for::tick_groups(&f.s, &HashSet::new()).await.unwrap();
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        let result = &ready["wakeup"]["observation"]["members"][0]["result"];
        if revoke {
            assert!(link["review"].is_null());
            assert_eq!(result["state"], "unavailable", "{result}");
            assert!(result["pluginResult"]["review"].is_null());
        } else {
            assert_eq!(link["review"], "approved");
            assert_eq!(result["pluginResult"]["review"], "approved", "{result}");
            assert_eq!(result["state"], initial["state"]);
        }
    }
}

#[tokio::test]
async fn rejected_registrations_compare_named_outcomes_when_the_aggregate_is_unchanged() {
    fn with_outcome(outcome: &str) -> Value {
        let mut a = pr_checks::check("A", "COMPLETED", Some("FAILURE"), true);
        let mut b = pr_checks::check("B", "COMPLETED", Some(outcome), true);
        a["id"] = "run-a".into();
        b["id"] = format!("run-b-{outcome}").into();
        let mut node = pr_checks::follow_pr();
        let pr = pr_checks::pr(&[a, b], &["A", "B"]);
        node["baseRef"] = pr["baseRef"].clone();
        node["commits"] = pr["commits"].clone();
        node
    }

    for checks_only in [false, true] {
        let f = Fixture::new().await;
        let task = f.target().await;
        f.github.state(&json!({"pr": with_outcome("SUCCESS")}));
        let mut read = json!({
            "type": "github_follow",
            "kind": "pull",
            "projectId": f.project,
            "number": 7,
        });
        let snapshot = f.schedule(read.clone()).await;
        let first = if checks_only {
            json!({
                "type": "github_pr_checks",
                "projectId": f.project,
                "prNumber": 7,
                "headSha": SHA,
            })
        } else {
            read.clone()
        };
        let finished = json!({"type": "task_finished", "chatId": task["chatId"]});
        let group = f.group("all", vec![first, finished]).await.unwrap();
        let prior = &group["wakeup"]["members"][0]["observation"];
        let details = if checks_only {
            "checks"
        } else {
            "checkDetails"
        };
        assert_eq!(prior["pluginResult"][details][1]["state"], "success");

        read["events"] = json!(["merged"]);
        read["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
        read["headSha"] = SHA.into();
        for outcome in ["SUCCESS", "FAILURE"] {
            f.github.state(&json!({"pr": with_outcome(outcome)}));
            assert_eq!(
                f.group("all", vec![read.clone(), f.github_condition()])
                    .await
                    .unwrap_err(),
                502
            );
            let detail = f.s.chat_detail(&f.chat).await.unwrap();
            let held = &detail["wakeup"]["members"][0]["observation"];
            if outcome == "SUCCESS" {
                assert_eq!(
                    held["pluginResult"][details][1]["state"], "success",
                    "{held}"
                );
            } else {
                assert_eq!(held["state"], "unavailable", "{held}");
                assert!(held["pluginResult"][details].is_null());
            }
        }
        f.finish().await;
        f.set_status(&task, "succeeded").await;
        wait_for::tick_groups(&f.s, &HashSet::new()).await.unwrap();
        let ready = f.s.chat_detail(&f.chat).await.unwrap();
        let result = &ready["wakeup"]["observation"]["members"][0]["result"];
        assert_eq!(result["state"], "unavailable");
        assert!(result["pluginResult"][details].is_null());
    }
}

#[tokio::test]
async fn rejected_registrations_compare_pending_checks_against_a_held_follow_snapshot() {
    let f = Fixture::new().await;
    let task = f.target().await;
    let a = pr_checks::check("A", "IN_PROGRESS", None, true);
    let b = pr_checks::check("B", "COMPLETED", Some("SUCCESS"), true);
    let mut node = pr_checks::follow_pr();
    let pr = pr_checks::pr(&[a.clone(), b], &["A", "B"]);
    node["baseRef"] = pr["baseRef"].clone();
    node["commits"] = pr["commits"].clone();
    f.github.state(&json!({"pr": node}));
    let read = json!({
        "type": "github_follow",
        "kind": "pull",
        "projectId": f.project,
        "number": 7,
    });
    let finished = json!({"type": "task_finished", "chatId": task["chatId"]});
    let group = f.group("all", vec![read, finished]).await.unwrap();
    let prior = &group["wakeup"]["members"][0]["observation"]["pluginResult"];
    assert_eq!(prior["checks"], "pending");
    assert_eq!(prior["checkDetails"][1]["state"], "success");

    let checks = json!({
        "type": "github_pr_checks",
        "projectId": f.project,
        "prNumber": 7,
        "headSha": SHA,
    });
    for rerun in [false, true] {
        if rerun {
            let b = pr_checks::check("B", "IN_PROGRESS", None, true);
            node["commits"] = pr_checks::pr(&[a.clone(), b], &["A", "B"])["commits"].clone();
            f.github.state(&json!({"pr": node}));
        }
        assert_eq!(
            f.group("all", vec![checks.clone(), f.github_condition()])
                .await
                .unwrap_err(),
            502
        );
        let detail = f.s.chat_detail(&f.chat).await.unwrap();
        let held = &detail["wakeup"]["members"][0]["observation"];
        if rerun {
            assert_eq!(held["state"], "unavailable", "{held}");
            assert!(held["pluginResult"].is_null());
        } else {
            assert_eq!(
                held["pluginResult"]["checkDetails"][1]["state"], "success",
                "{held}"
            );
        }
    }
    f.finish().await;
    f.set_status(&task, "succeeded").await;
    wait_for::tick_groups(&f.s, &HashSet::new()).await.unwrap();
    let ready = f.s.chat_detail(&f.chat).await.unwrap();
    let result = &ready["wakeup"]["observation"]["members"][0]["result"];
    assert_eq!(result["state"], "unavailable");
    assert!(result["pluginResult"].is_null());
}

#[tokio::test]
async fn agent_links_work_in_its_own_chat_and_sees_only_current_references() {
    use cairn_installation::{plugins::agents, project_workspaces::rpc};

    let f = Fixture::new().await;
    let tools = rpc(&f.s, &f.token, "tools/list", &json!({})).await.unwrap();
    assert!(
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "link_github_item")
    );
    let call = |kind: &'static str, repository: &'static str| {
        json!({
            "name": "link_github_item",
            "arguments": { "projectId": f.project, "repository": repository, "kind": kind, "number": 7 },
        })
    };
    let query = format!("chatId={}", f.chat);
    let pull = call("pull", "Fixture/Repo");
    for invalid in [
        call("pull", "another/repo"),
        call("unknown", "fixture/repo"),
        {
            let mut other = pull.clone();
            other["arguments"]["chatId"] = json!(id());
            other
        },
    ] {
        let denied = rpc(&f.s, &f.token, "tools/call", &invalid).await.unwrap();
        assert_eq!(denied["isError"], true, "{denied}");
    }
    assert_eq!(list(&f.s, "owner", &query).await["links"], json!([]));
    for _ in 0..2 {
        let result = rpc(&f.s, &f.token, "tools/call", &pull).await.unwrap();
        assert_eq!(result["structuredContent"]["linked"], true, "{result}");
    }
    assert_eq!(
        list(&f.s, "owner", &query).await["links"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let run = f.s.store.run(&f.chat).await.unwrap();
    let context = agents::instructions(&f.s, &run).await.unwrap();
    assert!(
        context.contains("link_github_item") && context.contains("pull fixture/repo#7"),
        "{context}"
    );
    change(&f, "owner", item(&f, "unlink")).await;
    let removed = rpc(&f.s, &f.token, "tools/call", &pull).await.unwrap();
    assert_eq!(
        removed["structuredContent"],
        json!({"linked":false,"previouslyRemoved":true})
    );
    let mut alias = pull.clone();
    alias["arguments"]["projectId"] = add_project(&f, "git@github.com:fixture/repo.git")
        .await
        .into();
    let removed = rpc(&f.s, &f.token, "tools/call", &alias).await.unwrap();
    assert_eq!(
        removed["structuredContent"]["previouslyRemoved"], true,
        "{removed}"
    );
    assert_eq!(list(&f.s, "owner", &query).await["links"], json!([]));
    let issue = call("issue", "fixture/repo");
    let result = rpc(&f.s, &f.token, "tools/call", &issue).await.unwrap();
    assert_eq!(result["structuredContent"]["linked"], true);
    let context = agents::instructions(&f.s, &run).await.unwrap();
    assert!(context.contains("issue fixture/repo#7") && !context.contains("pull fixture/repo#7"));
    assert!(f.calls().is_empty());

    let mut project = f.s.get_project(&f.project).await.unwrap();
    project.origin = "https://github.com/another/repository.git".into();
    f.s.store
        .transaction(move |db| db.save_project(&project, Some(&project.revision)))
        .await
        .unwrap();
    let current = f.s.store.run(&f.chat).await.unwrap();
    let context = agents::instructions(&f.s, &current).await.unwrap();
    assert!(!context.contains("fixture/repo#7"));
    connections::remove(&f.s, "github", &f.instance)
        .await
        .unwrap();
    let context = agents::instructions(&f.s, &current).await.unwrap();
    assert!(!context.contains("link_github_item"));
    let denied = rpc(&f.s, &f.token, "tools/call", &alias).await.unwrap();
    assert_eq!(denied["isError"], true, "{denied}");
}

#[tokio::test]
async fn branch_discovery_uses_the_authorized_repository_without_sending_local_names() {
    use cairn_installation::chats::github::{Branch, discover};

    let f = Fixture::new().await;
    let query = format!("chatId={}", f.chat);
    let run = f.s.store.run(&f.chat).await.unwrap();
    let turn = text(&run["chatExecution"], "messageId");
    let branch = || {
        vec![Branch {
            project: f.project.clone(),
            fingerprint: cairn_installation::auth::hex_digest("topic/test"),
            head: SHA.into(),
        }]
    };
    let pull = |number, repository| {
        json!({
            "number":number,"headRefName":"topic/test","headRefOid":SHA,
            "headRepository":{"nameWithOwner":repository},
            "baseRefName":"main","state":"OPEN","title":"A title from GitHub",
        })
    };
    f.github.state(&json!({
        "openPulls":{"fixture/repo:*":[[pull(6,"fork/repo"),pull(7,"fixture/repo")]]}
    }));

    discover(&f.s, &f.chat, "stale", branch()).await;
    assert!(f.calls().is_empty());
    discover(&f.s, &f.chat, turn, branch()).await;
    let calls = f.calls();
    assert_eq!(calls.len(), 1);
    let variables = &calls[0]["body"]["variables"];
    assert_eq!(variables["name"], "repo");
    assert!(variables.get("head").is_none());
    assert_eq!(list(&f.s, "owner", &query).await["links"][0]["number"], 7);
    change(&f, "owner", item(&f, "unlink")).await;
    discover(&f.s, &f.chat, turn, branch()).await;
    assert_eq!(list(&f.s, "owner", &query).await["links"], json!([]));
}

#[tokio::test]
async fn branch_discovery_skips_split_read_and_follow_accounts() {
    use cairn_installation::chats::github::{Branch, discover};

    let f = Fixture::new().await;
    common::relay_fixture::claimed(&f.s).await.unwrap();
    let other = github::instance(&f.s, "Another", "fixture-other", &[]).await;
    let path = format!("/api/agents/{MAIN_AGENT_ID}/plugin-grants");
    let current = common::owner_api_route(&f.s, "GET", &path, json!({"agentId":MAIN_AGENT_ID}))
        .await
        .unwrap();
    common::owner_api_route(
        &f.s,
        "PUT",
        &path,
        json!({
            "agentId": MAIN_AGENT_ID,
            "revision": current["revision"],
            "grants": [
                {"instanceId":f.instance,"access":{"type":"full"}},
                {"instanceId":other,"access":{"type":"selected","contributions":[
                    {"kind":"condition","name":"follow","resources":[]}
                ]}}
            ],
            "runCredentialInstances": current["runCredentialInstances"],
        }),
    )
    .await
    .unwrap();
    f.github.clear_calls();
    let run = f.s.store.run(&f.chat).await.unwrap();
    let turn = text(&run["chatExecution"], "messageId");
    let branch = || {
        vec![Branch {
            project: f.project.clone(),
            fingerprint: cairn_installation::auth::hex_digest("topic/test"),
            head: SHA.into(),
        }]
    };
    discover(&f.s, &f.chat, turn, branch()).await;
    assert!(f.calls().is_empty());

    connections::remove(&f.s, "github", &other).await.unwrap();
    f.github.clear_calls();
    discover(&f.s, &f.chat, turn, branch()).await;
    assert_eq!(f.calls().len(), 1);
}
