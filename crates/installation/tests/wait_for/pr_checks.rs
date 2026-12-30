use super::*;
use crate::common::run_fixture::DbRunFixture;

#[tokio::test]
async fn legacy_statuses_cannot_satisfy_multiple_application_bindings() {
    for second_app in [json!(456), Value::Null] {
        let f = Fixture::new().await;
        let status = json!({ "__typename": "StatusContext", "context": "CI", "state": "SUCCESS", "isRequired": true });
        let response = json!({
            "pr": pr(&[status], &["CI"]),
            "rules": [{ "type": "required_status_checks", "parameters": {
                "required_status_checks": [{ "context": "CI", "integration_id": second_app }],
            } }],
        });
        f.github.state(&response);
        let result = wait_for::schedule(
            &f.s,
            &f.token,
            &json!({
                "conditions": [condition(&f)], "reason": "Ambiguous source", "timeoutSeconds": 420,
            }),
        )
        .await;
        assert_eq!(result.unwrap_err().status, 409);
        assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
        pending(&f);
        f.schedule(condition(&f)).await;
        f.finish().await;
        f.github.state(&response);
        conditions::poll_once(&f.s).await.unwrap();
        assert_eq!(
            f.s.chat_detail(&f.chat).await.unwrap()["wakeup"]["observation"]["state"],
            "unavailable"
        );
    }
}

#[tokio::test]
async fn failures_bound_check_details_and_missing_names_with_full_counts() {
    let f = Fixture::new().await;
    let names: Vec<String> = std::iter::once("CI".to_owned())
        .chain((1..500).map(|i| format!("Required {i}")))
        .collect();
    let required: Vec<_> = names.iter().map(String::as_str).collect();
    f.github
        .state(&json!({ "pr": pr(&[check("CI", "COMPLETED", Some("FAILURE"), true)], &required) }));
    let result = f.schedule(condition(&f)).await;
    let observed = &result["observation"];
    assert_eq!(result["deferred"], false);
    assert_eq!(observed["pluginResult"]["conclusion"], "failure");
    assert_eq!(observed["pluginResult"]["requiredCount"], 500);
    assert_eq!(observed["pluginResult"]["missingCheckCount"], 499);
    assert_eq!(observed["pluginResult"]["pendingCount"], 499);
    assert_eq!(observed["pluginResult"]["checksTruncated"], true);
    assert_eq!(
        observed["pluginResult"]["checks"].as_array().unwrap().len()
            + observed["pluginResult"]["missingChecks"]
                .as_array()
                .unwrap()
                .len(),
        100
    );
    assert_eq!(observed["pluginResult"]["checks"][0]["name"], "CI");
}

pub(super) fn check(name: &str, status: &str, conclusion: Option<&str>, required: bool) -> Value {
    json!({
        "__typename": "CheckRun", "name": name, "status": status,
        "conclusion": conclusion, "isRequired": required,
        "checkSuite": { "commit": { "oid": SHA }, "app": { "databaseId": 123 } },
    })
}

pub(super) fn pr(nodes: &[Value], required: &[&str]) -> Value {
    json!({
        "number": 7, "headRefOid": SHA, "state": "OPEN", "baseRefName": "main",
        "baseRef": { "branchProtectionRule": {
            "requiresStatusChecks": true,
            "requiredStatusChecks": required.iter().map(|name| json!({ "context": name, "app": { "databaseId": 123 } })).collect::<Vec<_>>(),
        } },
        "commits": { "nodes": [{ "commit": {
            "oid": SHA,
            "statusCheckRollup": { "contexts": {
                "totalCount": nodes.len(), "pageInfo": { "hasNextPage": false, "endCursor": null }, "nodes": nodes,
            } },
        } }] },
    })
}

fn condition(f: &Fixture) -> Value {
    json!({ "type": "github_pr_checks", "projectId": f.project, "prNumber": 7, "headSha": SHA })
}

pub(super) fn pending(f: &Fixture) {
    f.github
        .state(&json!({ "pr": pr(&[check("CI", "IN_PROGRESS", None, true)], &["CI"]) }));
}

#[tokio::test]
async fn required_pr_checks_resume_once_without_waiting_for_optional_checks() {
    let f = Fixture::new().await;
    pending(&f);
    let wait = f.schedule(condition(&f)).await;
    assert_eq!(wait["deferred"], true);
    assert_eq!(wait["wakeup"]["display"]["details"][1], "fixture/repo");
    let calls = f.calls().len();
    assert_eq!(f.schedule(condition(&f)).await, wait);
    assert_eq!(f.calls().len(), calls);
    f.finish().await;
    let restarted = f.restart().await;
    restarted.chat_tick(&HashSet::new()).await.unwrap();
    assert_eq!(
        restarted.chat_detail(&f.chat).await.unwrap()["wakeup"],
        wait["wakeup"]
    );
    f.github.state(&json!({
        "pr": pr(&[
            check("CI", "COMPLETED", Some("SUCCESS"), true),
            check("Optional", "IN_PROGRESS", None, false),
        ], &["CI"]),
    }));
    conditions::poll_once(&restarted).await.unwrap();
    let ready = restarted.chat_detail(&f.chat).await.unwrap();
    assert_eq!(
        ready["wakeup"]["observation"]["pluginResult"]["conclusion"],
        "success"
    );
    assert_eq!(
        ready["wakeup"]["observation"]["pluginResult"]["requiredCount"],
        1
    );
    restarted.chat_tick(&HashSet::new()).await.unwrap();
    let resumed = restarted.chat_detail(&f.chat).await.unwrap();
    assert!(resumed["wakeup"].is_null());
    assert_eq!(resumed["execution"]["sessionId"], "saved-session");
    assert_eq!(resumed["messages"].as_array().unwrap().len(), 1);
    assert!(f.resumed_observation().await.contains("success"));
    let run = f.run.clone();
    let events = restarted
        .store
        .read(move |db| db.events_fixture(&run, 0, 1000))
        .await
        .unwrap();
    assert_eq!(
        events.iter().filter(|e| e["type"] == "chat.wakeup").count(),
        1
    );
}

#[tokio::test]
async fn missing_required_checks_and_wrong_apps_never_look_like_success() {
    for mode in ["classic", "ruleset", "wrong_app", "disabled_classic"] {
        let f = Fixture::new().await;
        let mut source = pr(&[], &["CI"]);
        let mut rules = json!([]);
        if mode == "ruleset" {
            source["baseRef"]["branchProtectionRule"] = Value::Null;
            rules = json!([{ "type": "required_status_checks", "parameters": {
                "required_status_checks": [{ "context": "CI", "integration_id": 123 }],
            } }]);
        } else if mode == "wrong_app" {
            let mut node = check("CI", "COMPLETED", Some("SUCCESS"), false);
            node["checkSuite"]["app"]["databaseId"] = 456.into();
            source = pr(&[node], &["CI"]);
        } else if mode == "disabled_classic" {
            source["baseRef"]["branchProtectionRule"]["requiresStatusChecks"] = false.into();
        }
        f.github.state(&json!({ "pr": source, "rules": rules }));
        let result = f.schedule(condition(&f)).await;
        if mode == "disabled_classic" {
            assert_eq!(result["deferred"], false);
            assert_eq!(
                result["observation"]["pluginResult"]["conclusion"],
                "no_required_checks"
            );
        } else {
            assert_eq!(result["deferred"], true, "{mode}: {result}");
            f.finish().await;
            conditions::poll_once(&f.s).await.unwrap();
            let detail = f.tick().await;
            let wakeup_id = result["wakeup"]["id"].as_str().unwrap();
            assert_eq!(detail["wakeup"]["id"], wakeup_id, "{mode}: {detail}");
            assert!(detail["wakeup"]["observation"].is_null());
        }
    }
}

#[tokio::test]
async fn required_failures_and_cancellations_wake_even_when_other_checks_are_missing() {
    for (conclusion, expected) in [
        ("FAILURE", "failure"),
        ("CANCELLED", "cancelled"),
        ("TIMED_OUT", "failure"),
        ("NEUTRAL", "success"),
        ("SKIPPED", "success"),
    ] {
        let f = Fixture::new().await;
        let required = if expected == "success" {
            vec!["CI"]
        } else {
            vec!["CI", "Not started"]
        };
        f.github.state(&json!({
            "pr": pr(&[check("CI", "COMPLETED", Some(conclusion), true)], &required),
        }));
        let result = f.schedule(condition(&f)).await;
        assert_eq!(result["deferred"], false);
        assert_eq!(
            result["observation"]["pluginResult"]["conclusion"],
            expected
        );
        assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
    }
}

#[tokio::test]
async fn legacy_status_contexts_follow_github_required_and_pending_states() {
    for (status, ready) in [
        ("EXPECTED", false),
        ("PENDING", false),
        ("SUCCESS", true),
        ("ERROR", true),
    ] {
        let f = Fixture::new().await;
        let context = json!({ "__typename": "StatusContext", "context": "CI", "state": status, "isRequired": true });
        f.github.state(&json!({ "pr": pr(&[context], &["CI"]) }));
        let result = f.schedule(condition(&f)).await;
        assert_eq!(result["deferred"], !ready);
        if ready {
            assert_eq!(
                result["observation"]["pluginResult"]["conclusion"],
                if status == "SUCCESS" {
                    "success"
                } else {
                    "failure"
                }
            );
        }
    }
}

#[tokio::test]
async fn pushes_and_closure_are_detected_during_the_final_identity_read_and_after_restart() {
    for action in ["push", "closed", "merged"] {
        let f = Fixture::new().await;
        let initial = pr(&[check("CI", "COMPLETED", Some("SUCCESS"), true)], &["CI"]);
        let mut current = initial.clone();
        let expected = if action == "push" {
            current["headRefOid"] = "2222222222222222222222222222222222222222".into();
            "superseded"
        } else {
            current["state"] = action.to_ascii_uppercase().into();
            "closed"
        };
        f.github
            .state(&json!({ "pr": initial, "finalPr": current }));
        let result = f.schedule(condition(&f)).await;
        assert_eq!(result["deferred"], false);
        assert_eq!(result["observation"]["state"], expected);
        pending(&f);
        f.schedule(condition(&f)).await;
        f.finish().await;
        f.github.state(&json!({ "pr": current }));
        let restarted = f.restart().await;
        conditions::poll_once(&restarted).await.unwrap();
        assert_eq!(
            restarted.chat_detail(&f.chat).await.unwrap()["wakeup"]["observation"]["state"],
            expected
        );
        restarted.chat_tick(&HashSet::new()).await.unwrap();
        assert!(restarted.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
    }
}

#[tokio::test]
async fn check_pagination_and_limits_preserve_complete_head_bound_results() {
    let f = Fixture::new().await;
    let first = vec![check("Optional", "COMPLETED", Some("SUCCESS"), false); 100];
    let mut initial = pr(&first, &["CI"]);
    let contexts = &mut initial["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"];
    contexts["totalCount"] = 101.into();
    contexts["pageInfo"] = json!({ "hasNextPage": true, "endCursor": "page-two" });
    let mut next = pr(&[check("CI", "COMPLETED", Some("SUCCESS"), true)], &["CI"]);
    next["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["totalCount"] =
        101.into();
    f.github
        .state(&json!({ "pr": initial, "pages": { "page-two": next } }));
    assert_eq!(
        f.schedule(condition(&f)).await["observation"]["pluginResult"]["conclusion"],
        "success"
    );
    assert!(
        f.calls()
            .iter()
            .any(|c| c["body"]["variables"]["cursor"] == "page-two")
    );
    initial["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["totalCount"] =
        501.into();
    f.github.state(&json!({ "pr": initial }));
    let result = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({ "conditions": [condition(&f)], "reason": "More", "timeoutSeconds": 420 }),
    )
    .await;
    assert_eq!(result.unwrap_err().status, 409);
}

#[tokio::test]
async fn changed_rules_during_observation_stay_pending_and_branch_names_are_path_encoded() {
    let f = Fixture::new().await;
    let mut source = pr(&[check("CI", "COMPLETED", Some("SUCCESS"), true)], &["CI"]);
    source["baseRefName"] = "release/v1".into();
    f.github.state(&json!({
        "pr": source,
        "rulesAfter": [{
            "type": "required_status_checks",
            "parameters": {
                "required_status_checks": [{ "context": "New check", "integration_id": null }],
            },
        }],
    }));
    assert_eq!(f.schedule(condition(&f)).await["deferred"], true);
    assert!(f.calls().iter().any(|c| {
        c["path"]
            .as_str()
            .is_some_and(|a| a.contains("/release%2Fv1?"))
    }));
}

#[tokio::test]
async fn incomplete_graphql_results_never_expose_errors_or_schedule_success() {
    let f = Fixture::new().await;
    f.github
        .state(&json!({ "pr": pr(&[], &[]), "graphqlError": true }));
    let result = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({ "conditions": [condition(&f)], "reason": "Errors", "timeoutSeconds": 420 }),
    )
    .await;
    let error = result.unwrap_err();
    assert_eq!(error.status, 502);
    assert!(!error.message.contains("fixture-secret"));
    assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
}

#[tokio::test]
async fn pr_waits_keep_cancellation_permission_and_deadline_contracts() {
    for action in ["message", "permission", "deadline"] {
        let f = Fixture::new().await;
        pending(&f);
        f.schedule(condition(&f)).await;
        f.finish().await;
        match action {
            "message" => {
                f.s.chat_send(&f.chat, json!({ "id": id(), "text": "Change of plan" }))
                    .await
                    .unwrap();
            }
            "permission" => {
                connections::set_enabled(
                    &f.s,
                    "github",
                    &f.instance,
                    &cairn_contracts::PluginEnabledInput { enabled: false },
                )
                .await
                .unwrap();
            }
            "deadline" => {
                f.due().await;
            }
            _ => unreachable!(),
        }
        let calls = f.calls().len();
        conditions::poll_once(&f.s).await.unwrap();
        assert_eq!(f.calls().len(), calls);
        if action == "deadline" {
            let detail = f.tick().await;
            assert!(detail["wakeup"].is_null());
            assert!(f.resumed_observation().await.contains("timed_out"));
        } else if action == "permission" {
            assert_eq!(
                f.s.chat_detail(&f.chat).await.unwrap()["wakeup"]["observation"]["state"],
                "unavailable"
            );
            assert_eq!(f.tick().await["execution"]["status"], "queued");
        } else if action == "message" {
            assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
        }
    }
}

#[tokio::test]
async fn pr_ids_and_commit_sha_are_canonical_and_invalid_sources_are_rejected() {
    let f = Fixture::new().await;
    pending(&f);
    let mut input = condition(&f);
    input["prNumber"] = json!(7.0);
    let wait = f.schedule(input).await;
    assert_eq!(wait, f.schedule(condition(&f)).await);
    for value in [0.0, 2_147_483_648.0, 1.5] {
        let mut source = condition(&f);
        source["prNumber"] = json!(value);
        let result = wait_for::schedule(
            &f.s,
            &f.token,
            &json!({ "conditions": [source], "reason": "Invalid", "timeoutSeconds": 420 }),
        )
        .await;
        assert_eq!(result.unwrap_err().status, 400);
    }
}

pub(super) fn follow_issue() -> Value {
    json!({
        "number": 7,
        "state": "OPEN",
        "comments": { "nodes": [] },
        "timelineItems": { "nodes": [] },
    })
}

pub(super) fn follow_pr() -> Value {
    let mut node = pr(&[], &[]);
    node.as_object_mut()
        .unwrap()
        .extend(follow_issue().as_object().unwrap().clone());
    node["baseRefOid"] = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into();
    node["mergeable"] = "MERGEABLE".into();
    node["isInMergeQueue"] = false.into();
    node["latestOpinionatedReviews"] = json!({ "nodes": [], "pageInfo": { "hasNextPage": false } });
    node["reviews"] = json!({ "nodes": [] });
    node
}

fn follow(f: &Fixture, kind: &str) -> Value {
    json!({
        "type": "github_follow",
        "projectId": f.project,
        "kind": kind,
        "number": 7,
    })
}

#[tokio::test]
async fn follow_shows_unposted_requirements_alongside_failures_and_counts_them_towards_the_limit() {
    for count in [1, 100] {
        let f = Fixture::new().await;
        let mut node = follow_pr();
        let mut failed = check("CI", "COMPLETED", Some("FAILURE"), true);
        failed["id"] = "run-1".into();
        let missing: Vec<_> = (0..count).map(|i| format!("missing-{i}")).collect();
        let names = missing.iter().map(String::as_str).collect::<Vec<_>>();
        let required = pr(&[failed], &names);
        node["baseRef"] = required["baseRef"].clone();
        node["commits"] = required["commits"].clone();
        f.github.state(&json!({ "pr": node }));

        let snapshot = f.schedule(follow(&f, "pull")).await;
        let result = &snapshot["observation"]["pluginResult"];
        assert_eq!(result["checks"], "failure", "{result}");
        assert_eq!(result["checkDetails"][0]["name"], "CI");
        assert_eq!(
            result["checkDetails"][1],
            json!({
                "name": "missing-0", "type": "missing", "state": "pending",
            })
        );
        assert_eq!(
            result["checkDetails"].as_array().unwrap().len(),
            (count + 1).min(100)
        );
        assert_eq!(result["checksTruncated"], count == 100);
    }
}

#[tokio::test]
async fn follow_combines_required_failures_and_a_conflict_once_across_restart() {
    let f = Fixture::new().await;
    let mut node = follow_pr();
    f.github.state(&json!({ "pr": node }));
    let mut wait = follow(&f, "pull");
    let snapshot = f.schedule(wait.clone()).await;
    let item = &snapshot["observation"]["pluginResult"];
    assert_eq!(item["checks"], "no_required_checks");
    assert_eq!(item["headSha"], SHA);
    assert_eq!(item["triggered"], json!([]));

    wait["events"] = json!(["failures", "conflicts", "success", "approval_required"]);
    wait["baseline"] = item["baseline"].clone();
    wait["headSha"] = SHA.into();
    let registered = f.schedule(wait.clone()).await;
    assert_eq!(registered["deferred"], true);
    assert_eq!(
        registered["wakeup"]["display"]["details"][0],
        "fixture/repo"
    );
    assert_eq!(registered, f.schedule(wait).await);
    f.finish().await;

    let restarted = f.restart().await;
    let checks = [
        "FAILURE",
        "CANCELLED",
        "TIMED_OUT",
        "ACTION_REQUIRED",
        "SUCCESS",
    ]
    .into_iter()
    .enumerate()
    .map(|(index, state)| {
        let mut run = check(&format!("CI {index}"), "COMPLETED", Some(state), true);
        run["id"] = format!("check-{index}").into();
        run
    })
    .collect::<Vec<_>>();
    node["commits"] = pr(&checks, &[])["commits"].clone();
    node["mergeable"] = "CONFLICTING".into();
    f.github.state(&json!({ "pr": node }));
    conditions::poll_once(&restarted).await.unwrap();
    let ready = restarted.chat_detail(&f.chat).await.unwrap();
    let result = &ready["wakeup"]["observation"]["pluginResult"];
    assert_eq!(
        result["triggered"],
        json!(["failures", "conflicts", "approval_required"])
    );
    assert_eq!(result["checkDetails"].as_array().unwrap().len(), 5);
    assert_eq!(result["baseline"]["failures"].as_array().unwrap().len(), 4);
    let calls = f.calls().len();
    for _ in 0..10 {
        conditions::poll_once(&restarted).await.unwrap();
    }
    assert_eq!(f.calls().len(), calls);
    restarted.chat_tick(&HashSet::new()).await.unwrap();
    assert!(restarted.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
    assert!(f.resumed_observation().await.contains("conflicts"));
}

#[tokio::test]
async fn follow_only_accepts_current_undismissed_reviews_and_fences_mid_read_pushes() {
    let f = Fixture::new().await;
    let other = "2222222222222222222222222222222222222222";
    let mut node = follow_pr();
    node["reviewDecision"] = "APPROVED".into();
    node["latestOpinionatedReviews"]["nodes"] = json!([{
        "id": "approval",
        "state": "APPROVED",
        "commit": { "oid": other },
    }]);
    let mut input = follow(&f, "pull");
    for (state, sha, decision, events) in [
        ("APPROVED", other, "unknown", json!([])),
        ("APPROVED", SHA, "approved", json!(["reviews"])),
        ("DISMISSED", SHA, "unknown", json!(["reviews"])),
        ("DISMISSED", SHA, "unknown", json!([])),
    ] {
        node["latestOpinionatedReviews"]["nodes"][0]["state"] = state.into();
        node["latestOpinionatedReviews"]["nodes"][0]["commit"]["oid"] = sha.into();
        f.github.state(&json!({ "pr": node }));
        let snapshot = f.schedule(input.clone()).await;
        let item = &snapshot["observation"]["pluginResult"];
        assert_eq!(item["review"], decision);
        assert_eq!(item["triggered"], events);
        input["baseline"] = item["baseline"].clone();
    }
    let mut current = node.clone();
    current["headRefOid"] = other.into();
    current["mergeable"] = "CONFLICTING".into();
    input["headSha"] = SHA.into();
    input["events"] = json!(["conflicts", "reviews"]);
    for (first, last) in [(&node, &current), (&current, &node)] {
        f.github.state(&json!({ "pr": first, "finalPr": last }));
        let result = f.schedule(input.clone()).await;
        assert_eq!(result["observation"]["state"], "superseded");
        let item = &result["observation"]["pluginResult"];
        assert_eq!(item["currentHeadSha"], other);
        assert_eq!(item["triggered"], json!([]));
        assert!(item["checks"].is_null());
    }
}

#[tokio::test]
async fn follow_reports_existing_conflict_once_and_preserves_known_edges_when_unknown() {
    let f = Fixture::new().await;
    let mut node = follow_pr();
    let mut input = follow(&f, "pull");
    input["baseline"] = json!({});
    for (state, events) in [
        ("CONFLICTING", json!(["conflicts"])),
        ("CONFLICTING", json!([])),
        ("UNKNOWN", json!([])),
        ("CONFLICTING", json!([])),
        ("MERGEABLE", json!([])),
        ("CONFLICTING", json!(["conflicts"])),
    ] {
        node["mergeable"] = state.into();
        f.github.state(&json!({
            "pr": node,
            "rules": [{ "type": "workflows" }],
        }));
        let snapshot = f.schedule(input.clone()).await;
        let item = &snapshot["observation"]["pluginResult"];
        assert_eq!(item["mergeable"], state.to_ascii_lowercase());
        assert_eq!(item["checks"], "unknown");
        assert_eq!(item["triggered"], events);
        input["baseline"] = item["baseline"].clone();
    }
    input["headSha"] = SHA.into();
    input["events"] = json!(["merged"]);
    node["state"] = "MERGED".into();
    f.github.state(&json!({ "pr": node }));
    let result = f.schedule(input).await;
    assert_eq!(result["observation"]["state"], "closed");
    assert_eq!(
        result["observation"]["pluginResult"]["triggered"],
        json!(["merged"])
    );
}

#[tokio::test]
async fn follow_issues_ignores_progress_edits_and_groups_new_human_comments_with_reopening() {
    let f = Fixture::new().await;
    let mut issue = follow_issue();
    let human = json!({
        "id": "old",
        "createdAt": "2026-03-01T10:00:00Z",
        "author": { "__typename": "User" },
    });
    let bot = json!({
        "id": "progress",
        "createdAt": "2026-03-01T11:00:00Z",
        "author": { "__typename": "Bot" },
    });
    issue["comments"]["nodes"] = json!([human]);
    f.github.state(&json!({ "issue": issue }));
    let mut input = follow(&f, "issue");
    let first = f.schedule(input.clone()).await;
    input["baseline"] = first["observation"]["pluginResult"]["baseline"].clone();
    for edit in 1..=3 {
        issue["comments"]["nodes"] = json!([human, bot]);
        issue["comments"]["nodes"][1]["updatedAt"] = format!("2026-03-01T11:0{edit}:00Z").into();
        f.github.state(&json!({ "issue": issue }));
        let next = f.schedule(input.clone()).await;
        assert_eq!(next["observation"]["pluginResult"]["triggered"], json!([]));
    }

    issue["state"] = "CLOSED".into();
    f.github.state(&json!({ "issue": issue }));
    input["events"] = json!(["comments", "reopened"]);
    assert_eq!(f.schedule(input).await["deferred"], true);
    f.finish().await;
    issue["state"] = "OPEN".into();
    issue["timelineItems"]["nodes"] = json!([{ "id": "reopened" }]);
    issue["comments"]["nodes"][0]["id"] = "new-same-second".into();
    f.github.state(&json!({ "issue": issue }));
    conditions::poll_once(&f.s).await.unwrap();
    let ready = f.s.chat_detail(&f.chat).await.unwrap();
    let result = &ready["wakeup"]["observation"]["pluginResult"];
    assert_eq!(result["triggered"], json!(["comments", "reopened"]));
}

#[tokio::test]
async fn follow_filters_a_batch_and_does_not_repeat_an_acknowledged_outcome() {
    let f = Fixture::new().await;
    let mut node = follow_pr();
    node["isInMergeQueue"] = true.into();
    f.github.state(&json!({ "pr": node }));
    let mut input = follow(&f, "pull");
    let start = f.schedule(input.clone()).await;
    let baseline = &start["observation"]["pluginResult"]["baseline"];

    // One transition can satisfy multiple options. Only those selected wake the agent.
    node["isInMergeQueue"] = false.into();
    node["timelineItems"]["nodes"] = json!([{ "id": "removed" }]);
    node["reviewDecision"] = "REVIEW_REQUIRED".into();
    node["mergeStateStatus"] = "BEHIND".into();
    node["commits"] =
        pr(&[check("CI", "COMPLETED", Some("SUCCESS"), true)], &["CI"])["commits"].clone();
    f.github.state(&json!({ "pr": node }));

    input["headSha"] = SHA.into();
    input["baseline"] = baseline.clone();
    input["events"] = json!(["success", "queue"]);
    let completed = f.schedule(input.clone()).await;
    let result = &completed["observation"]["pluginResult"];
    assert_eq!(result["triggered"], json!(["success", "queue"]));
    assert_eq!(result["blocking"], json!(["behind", "review_required"]));

    input["baseline"] = result["baseline"].clone();
    assert_eq!(f.schedule(input).await["deferred"], true);
}

#[tokio::test]
async fn follow_refuses_invalid_watches_before_contacting_github() {
    let f = Fixture::new().await;
    let calls = f.calls().len();
    for (kind, events) in [
        ("pull", json!(["reviews"])), // missing SHA
        ("issue", json!(["merged"])),
        ("issue", json!(["comments"])), // missing comments baseline
    ] {
        let mut input = follow(&f, kind);
        input["baseline"] = json!({});
        input["events"] = events;
        let result = wait_for::schedule(
            &f.s,
            &f.token,
            &json!({
                "conditions": [input],
                "reason": "Await a change",
                "timeoutSeconds": 420,
            }),
        )
        .await;
        assert_eq!(result.unwrap_err().status, 409);
    }
    assert_eq!(f.calls().len(), calls);
    assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
}

#[tokio::test]
async fn follow_waits_for_confirmed_checks_before_consuming_activation() {
    let f = Fixture::new().await;
    let mut node = follow_pr();
    let mut failure = check("CI", "COMPLETED", Some("FAILURE"), true);
    failure["id"] = "run-1".into();
    node["commits"] = pr(&[failure], &["CI"])["commits"].clone();
    f.github.state(&json!({"pr":node}));
    let mut request = follow(&f, "pull");
    let snapshot = f.schedule(request.clone()).await;
    request["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
    request["headSha"] = SHA.into();
    request["events"] = json!(["failures"]);
    f.github
        .state(&json!({"pr":node,"rules":[{"type":"workflows"}]}));
    let registration = f.schedule(request).await;
    assert_eq!(registration["deferred"], true);
    f.finish().await;
    f.github.state(&json!({"pr":node}));
    f.next_poll().await;
    conditions::poll_once(&f.s).await.unwrap();
    let chat = f.s.chat_detail(&f.chat).await.unwrap();
    assert_eq!(
        chat["wakeup"]["observation"]["pluginResult"]["triggered"],
        json!(["failures"])
    );
}

#[tokio::test]
async fn follow_detects_individual_dismissal_even_if_another_review_is_still_required() {
    let f = Fixture::new().await;
    let mut node = follow_pr();
    node["reviewDecision"] = "REVIEW_REQUIRED".into();
    node["latestOpinionatedReviews"]["nodes"] = json!([{
        "id":"a","state":"APPROVED","commit":{"oid":SHA}
    }]);
    let mut request = follow(&f, "pull");
    f.github.state(&json!({"pr":node}));
    let snapshot = f.schedule(request.clone()).await;
    request["baseline"] = snapshot["observation"]["pluginResult"]["baseline"].clone();
    node["latestOpinionatedReviews"]["nodes"] = json!([]);
    f.github.state(&json!({"pr":node}));
    let withdrawn = f.schedule(request).await;
    let result = &withdrawn["observation"]["pluginResult"];
    assert_eq!(result["review"], "review_required");
    assert_eq!(result["triggered"], json!(["reviews"]));
}
