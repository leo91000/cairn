//! The rule engine from a queued plugin hook event to tool calls, values, waits and
//! history (ADR-0075, « Règles de hook » and « Budget du moteur de règles »).
use crate::common;

use axum::http::StatusCode;
use cairn_installation::{config::MAIN_AGENT_ID, rules::engine, validation::text};
use serde_json::{Value, json};
use std::{sync::atomic::Ordering, time::Duration};

use crate::fixture;

use crate::hooks;

use hooks::{MEMBER, OWNER, granted, queue_on};

use common::agent_fixture::AgentFixture;
use fixture::{Fixture, contribution, support};

async fn support_message(f: &Fixture, external: &str, author: &str) {
    emit(
        f,
        external,
        json!({ "channel": "support", "author": author }),
    )
    .await;
}

/// Queues a hook event as the plugin's transport would, including its engine wake-up.
/// The queue identity derives from the external one, so queuing it again models an
/// event read again after a stop.
async fn emit(f: &Fixture, external: &str, payload: Value) {
    emit_on(f, &f.instance, external, payload).await;
}

async fn emit_on(f: &Fixture, instance_id: &str, external: &str, payload: Value) {
    queue_on(f, instance_id, external, payload).await;
    f.s.rules.notify_queued();
}

fn steps(actions: &Value) -> Value {
    json!([{
        "type": "if",
        "id": "known",
        "condition": {
            "type": "authorIn",
            "author": { "type": "formula", "expression": "author" },
            "people": [{ "resourceType": "person", "id": "alice" }],
        },
        "then": actions,
        "otherwise": [],
    }])
}

fn post(id: &str, f: &Fixture, extra: &Value) -> Value {
    let mut input = json!({
        "channel": { "type": "literal", "value": "support" },
        "author": { "type": "template", "text": "by {{author}}" },
    });
    for (key, value) in extra.as_object().into_iter().flatten() {
        input[key] = value.clone();
    }
    json!({
        "type": "action",
        "id": id,
        "action": { "type": "callTool", "instanceId": f.instance, "tool": "grant_probe_post", "input": input },
    })
}

async fn rule(f: &Fixture, account: &str, steps: Value, triggerings_per_hour: u32) -> String {
    let (status, rule) = f.post(account, "/api/hook-rules",
        json!({
            "definition": {
                "name": "Engine",
                "trigger": { "type": "plugin", "instanceId": f.instance, "hook": "message" },
                "executionAgentId": MAIN_AGENT_ID,
                "steps": steps,
                "limits": { "triggeringsPerHour": triggerings_per_hour, "conversationsPerHour": 5 },
            },
        }),
    ).await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    text(&rule, "id").to_owned()
}

async fn history(f: &Fixture, account: &str, rule: &str) -> Value {
    let (status, history) = f
        .get(account, &format!("/api/hook-rules/{rule}/triggerings"))
        .await;
    assert_eq!(status, StatusCode::OK, "{history}");
    history
}

async fn detail(f: &Fixture, account: &str, triggering: &Value) -> Value {
    let id = text(triggering, "id");
    let (status, detail) = f
        .get(account, &format!("/api/hook-rule-triggerings/{id}"))
        .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    detail
}

#[tokio::test]
async fn history_reads_imported_terminal_triggerings() {
    let f = granted().await;
    let rule = rule(&f, OWNER, json!([remember_seen()]), 60).await;
    support_message(&f, "recent", "alice").await;
    engine::tick(&f.s).await.unwrap();

    let id = rule.clone();
    f.s.store.transaction(move |db| {
        db.0.execute(
            "INSERT INTO hook_rule_triggerings( \
             id,rule_id,version,event_id,event,status,cursor,in_flight,actions,tool_calls,verify,created_at,updated_at,finished_at) \
             VALUES(?1,?2,1,'legacy','{}','stopped','{}',0,1,0,0,1,2,2)",
            rusqlite::params![uuid::Uuid::new_v4().to_string(), id],
        )?;
        Ok(())
    }).await.unwrap();

    let listed = history(&f, OWNER, &rule).await;
    let rows = listed["triggerings"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["status"], "completed");
    assert_eq!(rows[1]["status"], "stopped");
    assert_eq!(detail(&f, OWNER, &rows[1]).await["actions"], 1);
}

#[tokio::test]
async fn history_ignores_execution_state_and_isolates_unreadable_records() {
    let f = granted().await;
    let rule = rule(&f, OWNER, json!([remember_seen()]), 60).await;
    support_message(&f, "recent", "alice").await;
    engine::tick(&f.s).await.unwrap();

    let id = rule.clone();
    f.s.store.transaction(move |db| {
        db.0.execute(
            r#"UPDATE hook_rule_triggerings SET cursor='{"frames":false}',pending='{}' WHERE rule_id=?"#,
            [&id],
        )?;
        db.0.execute(
            "INSERT INTO hook_rule_steps(triggering_id,position,node_id,label,kind,status,attempts,started_at) \
             SELECT id,2,'broken','Broken','wait','failed',4294967296,1 FROM hook_rule_triggerings WHERE rule_id=?",
            [&id],
        )?;

        // A broken definition cannot authorize details. A broken ID cannot identify a
        // triggering at all. Neither should displace readable rows from the page.
        db.0.execute(
            "INSERT INTO hook_rule_versions(rule_id,version,definition,saved_by,source,native_grant,saved_at) \
             VALUES(?1,2,'{}','owner','app','{}',1)",
            [&id],
        )?;
        for at in 1..=51 {
            let triggering = if at == 3 {
                "broken".to_owned()
            } else {
                uuid::Uuid::new_v4().to_string()
            };
            let version = if at == 51 { 2 } else { 1 };
            db.0.execute(
                "INSERT INTO hook_rule_triggerings( \
                 id,rule_id,version,event_id,event,status,cursor,in_flight,actions,tool_calls,verify,error,created_at,updated_at,finished_at) \
                 VALUES(?1,?2,?3,?1,'{}','failed','{}',0,1,0,0,'private',?4,?4,?4)",
                rusqlite::params![triggering, id, version, at],
            )?;
        }
        Ok(())
    }).await.unwrap();

    let listed = history(&f, OWNER, &rule).await;
    let rows = listed["triggerings"].as_array().unwrap();
    assert_eq!(rows.len(), 50);
    let recent = detail(&f, OWNER, &rows[0]).await;
    assert_eq!(recent["event"]["payload"]["author"], "alice");
    assert_eq!(recent["steps"].as_array().unwrap().len(), 1);
    assert_eq!(recent["steps"][0]["nodeId"], "remember");
    assert_eq!(rows[1]["detailsVisible"], false);
    assert!(rows[1]["error"].is_null());
    let locked = detail(&f, OWNER, &rows[1]).await;
    assert!(locked["event"].is_null() && locked["steps"].is_null() && locked["error"].is_null());
    assert_eq!(rows[2]["error"], "private");
    assert_eq!(rows[49]["createdAt"], 2);

    let cursor = text(&listed, "nextCursor");
    let (status, page) = f
        .get(
            OWNER,
            &format!("/api/hook-rules/{rule}/triggerings?cursor={cursor}"),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["triggerings"].as_array().unwrap().len(), 1);
    assert_eq!(page["triggerings"][0]["createdAt"], 1);
    assert!(page["nextCursor"].is_null());
}

#[tokio::test]
async fn an_event_calls_the_tool_remembers_a_value_and_resumes_after_a_wait() {
    let f = granted().await;
    let rule = rule(
        &f,
        OWNER,
        steps(&json!([
            post("post", &f, &json!({})),
            {
                "type": "action", "id": "remember",
                "action": { "type": "storeValue", "scope": "rule", "name": "last",
                    "value": { "type": "formula", "expression": "{'author': author, 'status': steps.post.status}" } },
            },
            {
                "type": "action", "id": "pause",
                "action": { "type": "wait", "seconds": { "type": "literal", "value": 1 } },
            },
            post("again", &f, &json!({ "author": { "type": "formula", "expression": "values.last.author" } })),
        ])),
        60,
    )
    .await;

    support_message(&f, "event-1", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);
    let listed = history(&f, OWNER, &rule).await;
    let triggering = &listed["triggerings"][0];
    assert_eq!(triggering["status"], "waiting", "{listed}");
    assert!(triggering["resumesAt"].as_i64().unwrap() > 0);

    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 2);
    let detail = detail(&f, OWNER, triggering).await;
    assert_eq!(detail["status"], "completed", "{detail}");
    assert_eq!(detail["actions"], 4);
    assert_eq!(detail["event"]["payload"]["author"], "alice");
    let steps = detail["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 4);
    assert_eq!(steps[0]["input"]["author"], "by alice");
    assert_eq!(
        steps[1]["result"],
        json!({ "author": "alice", "status": 200 })
    );
    assert_eq!(steps[3]["input"]["author"], "alice");

    // Both agent surfaces expose the same history and details as the authenticated UI.
    let reader = common::relay_fixture::grant(&f.s, &["read"]).await;
    let completed = history(&f, OWNER, &rule).await;
    for (path, bearer) in [
        ("/mcp", reader.as_str()),
        ("/mcp-installation", f.bearer.as_str()),
    ] {
        for (operation, input, expected) in [
            (
                "list_hook_rule_triggerings",
                json!({ "ruleId": rule }),
                &completed,
            ),
            (
                "get_hook_rule_triggering",
                json!({ "triggeringId": triggering["id"] }),
                &detail,
            ),
        ] {
            let response = f.mcp(path, bearer, operation, input).await;
            assert_ne!(response["result"]["isError"], true, "{response}");
            assert_eq!(&response["result"]["structuredContent"]["result"], expected);
        }
    }

    // An event read again after a stop, before its acknowledgement, is not triggered twice.
    support_message(&f, "event-1", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn strangers_uncovered_resources_and_blocked_rules_cause_no_effect() {
    let f = granted().await;
    let rule = rule(&f, OWNER, steps(&json!([post("post", &f, &json!({}))])), 60).await;

    // An author the tree does not accept ends without effect and is only counted.
    support_message(&f, "stranger", "mallory").await;
    // A payload outside the execution agent's hook grant is never delivered.
    emit(
        &f,
        "general",
        json!({ "channel": "general", "author": "alice" }),
    )
    .await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
    let listed = history(&f, OWNER, &rule).await;
    assert_eq!(listed["triggerings"], json!([]));
    assert_eq!(listed["withoutEffect"], 1);

    let path = format!("/api/hook-rules/{rule}/enabled");
    f.post(OWNER, &path, json!({ "ruleId": rule, "enabled": false }))
        .await;
    support_message(&f, "disabled", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
    // Dropped events do not wait for the rule to come back.
    f.post(OWNER, &path, json!({ "ruleId": rule, "enabled": true }))
        .await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_hourly_cap_suspends_the_rule_and_tells_its_creator() {
    let f = granted().await;
    let rule = rule(&f, OWNER, steps(&json!([post("post", &f, &json!({}))])), 1).await;
    support_message(&f, "first", "alice").await;
    support_message(&f, "second", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);

    let (_, current) = f.get(OWNER, &format!("/api/hook-rules/{rule}")).await;
    assert_eq!(current["blocks"][0]["kind"], "budgetExhausted", "{current}");
    let listed = history(&f, OWNER, &rule).await;
    let statuses = listed["triggerings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["status"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(statuses == ["completed"], "{listed}");
    assert_eq!(listed["withoutEffect"], 1);
    let alerts = f.s.store.keys("push-outbox:").await.unwrap();
    assert!(
        alerts
            .iter()
            .any(|(_, event)| event["members"] == json!([OWNER])),
        "{alerts:?}"
    );

    // Suspended, the rule receives nothing until its creator or the owner resumes it.
    support_message(&f, "third", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);
    let (status, _) = f
        .post(
            OWNER,
            &format!("/api/hook-rules/{rule}/budget"),
            json!({ "ruleId": rule }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    support_message(&f, "after-reset", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 2);
    let (_, current) = f.get(OWNER, &format!("/api/hook-rules/{rule}")).await;
    assert!(
        current["blocks"].as_array().unwrap().is_empty(),
        "{current}"
    );
}

#[tokio::test]
async fn refused_actions_retry_alone_and_interrupted_ones_never_replay() {
    let f = granted().await;
    let rule = rule(
        &f,
        OWNER,
        steps(&json!([
            post("first", &f, &json!({})),
            post(
                "refused",
                &f,
                &json!({ "retry": { "type": "literal", "value": true } })
            ),
        ])),
        60,
    )
    .await;
    support_message(&f, "retry", "alice").await;
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    assert_eq!(listed["triggerings"][0]["status"], "retrying", "{listed}");
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);

    // The service accepts now: only the refused action runs again.
    f.marker("accept").await;
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    engine::tick(&f.s).await.unwrap();
    let detail = detail(&f, OWNER, &listed["triggerings"][0]).await;
    assert_eq!(detail["status"], "completed", "{detail}");
    assert_eq!(f.posts.load(Ordering::SeqCst), 2);
    assert_eq!(detail["steps"][1]["attempts"], 2);
    let triggering_id = text(&detail, "id").to_owned();
    let calls =
        f.s.store
            .read(move |db| {
                Ok(db.0.query_row(
                    "SELECT tool_calls FROM hook_rule_triggerings WHERE id=?",
                    [triggering_id],
                    |row| row.get::<_, u32>(0),
                )?)
            })
            .await
            .unwrap();
    assert_eq!(calls, 3);

    // An action in flight when Cairn stopped stays ambiguous.
    support_message(&f, "interrupted", "alice").await;
    let id = rule.clone();
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "INSERT INTO hook_rule_triggerings(id,rule_id,version,event_id,event,status,cursor,pending,in_flight,actions,tool_calls,counted_at,verify,verify_since,next_at,lease_until,error,created_at,updated_at,finished_at) VALUES('00000000-0000-4000-8000-0000000000aa',?1,1,'lost','{}','running','{\"frames\":[],\"steps\":{},\"count\":1}','{\"nodeId\":\"first\",\"position\":0,\"attempts\":1,\"input\":{}}',1,1,1,1,0,NULL,NULL,1,NULL,1,1,NULL)",
                [id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    engine::tick(&f.s).await.unwrap();
    let (_, lost) = f
        .get(
            OWNER,
            "/api/hook-rule-triggerings/00000000-0000-4000-8000-0000000000aa",
        )
        .await;
    assert_eq!(lost["status"], "failed", "{lost}");
    assert!(
        lost["error"]
            .as_str()
            .unwrap()
            .contains("may have taken effect")
    );
}

#[tokio::test]
async fn members_triggerings_need_their_membership_and_hide_details_from_others() {
    let f = granted().await;
    common::relay_fixture::allow_member(&f.s, MEMBER, MAIN_AGENT_ID).await;
    common::relay_fixture::add_member(&f.s, "other", "membership-other").await;
    let rule = rule(
        &f,
        MEMBER,
        steps(&json!([
            post("post", &f, &json!({})),
            {
                "type": "action", "id": "pause",
                "action": { "type": "wait", "seconds": { "type": "literal", "value": 600 } },
            },
        ])),
        60,
    )
    .await;
    support_message(&f, "member", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);

    let listed = history(&f, "other", &rule).await;
    let triggering = &listed["triggerings"][0];
    assert_eq!(triggering["status"], "waiting");
    assert_eq!(triggering["detailsVisible"], false);
    let hidden = detail(&f, "other", triggering).await;
    assert!(
        hidden.get("event").is_none() && hidden.get("steps").is_none(),
        "{hidden}"
    );
    assert!(detail(&f, OWNER, triggering).await["steps"].is_array());

    // Disabling stops its waiting triggerings at once.
    f.post(
        MEMBER,
        &format!("/api/hook-rules/{rule}/enabled"),
        json!({ "ruleId": rule, "enabled": false }),
    )
    .await;
    assert_eq!(detail(&f, MEMBER, triggering).await["status"], "stopped");
}

#[tokio::test]
async fn a_service_retry_delay_longer_than_an_hour_is_respected() {
    let f = granted().await;
    let rule = rule(
        &f,
        OWNER,
        steps(&json!([post(
            "refused",
            &f,
            &json!({
                "retry": { "type": "literal", "value": true },
                "retryAfter": { "type": "literal", "value": 7200.125 },
            })
        )])),
        60,
    )
    .await;
    let before = cairn_installation::config::now();
    support_message(&f, "long-retry", "alice").await;
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    let triggering = &listed["triggerings"][0];
    assert_eq!(triggering["status"], "retrying", "{listed}");
    assert!(triggering["resumesAt"].as_i64().unwrap() >= before + 7_200_125);
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn plugin_tools_receive_only_the_agents_public_identity() {
    let f = granted().await;
    let rule = rule(
        &f,
        OWNER,
        steps(&json!([post(
            "identity",
            &f,
            &json!({
                "agentView": { "type": "literal", "value": true },
            })
        )])),
        60,
    )
    .await;
    support_message(&f, "identity", "alice").await;
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    let detail = detail(&f, OWNER, &listed["triggerings"][0]).await;
    let agent =
        f.s.store
            .agent_snapshot(MAIN_AGENT_ID)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(
        detail["steps"][0]["result"],
        json!({ "id": MAIN_AGENT_ID, "name": agent["name"] })
    );
}

#[tokio::test]
async fn a_deferred_listener_does_not_replay_another_rules_quiet_triggering() {
    let f = Fixture::new().await;
    f.set(json!([contribution("hook", "message", json!([]))]))
        .await;
    let quiet = rule(&f, OWNER, steps(&json!([])), 60).await;
    let agent =
        f.s.agent_fixture(json!({ "name": "Restricted listener" }), None)
            .await
            .unwrap();
    let agent_id = text(&agent, "id");
    f.set_for(
        agent_id,
        json!([contribution("hook", "message", support())]),
    )
    .await;
    let (_, source) = f.get(OWNER, &format!("/api/hook-rules/{quiet}")).await;
    let mut definition = source["definition"].clone();
    definition["executionAgentId"] = agent_id.into();
    let (status, other) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{other}");

    // Unknown resources make the restricted listener defer, while the broad grant
    // can receive this event without asking the resource resolver.
    emit(
        &f,
        "deferred",
        json!({ "channel": "unknown", "author": "alice" }),
    )
    .await;
    engine::tick(&f.s).await.unwrap();
    engine::tick(&f.s).await.unwrap();
    assert_eq!(history(&f, OWNER, &quiet).await["withoutEffect"], 1);
    let (queued, receipts) =
        f.s.store
            .read(|db| {
                Ok((
                    db.0.query_row("SELECT count(*) FROM plugin_hook_events", [], |r| {
                        r.get::<_, i64>(0)
                    })?,
                    db.0.query_row("SELECT count(*) FROM hook_rule_receipts", [], |r| {
                        r.get::<_, i64>(0)
                    })?,
                ))
            })
            .await
            .unwrap();
    assert_eq!((queued, receipts), (0, 1));
    for batch in 0..2 {
        for index in 0..35 {
            emit(
                &f,
                &format!("outage-{batch}-{index}"),
                json!({ "channel": "unknown", "author": "alice" }),
            )
            .await;
        }
        engine::tick(&f.s).await.unwrap();
        let queued =
            f.s.store
                .read(|db| {
                    Ok(db
                        .0
                        .query_row("SELECT count(*) FROM plugin_hook_events", [], |r| {
                            r.get::<_, i64>(0)
                        })?)
                })
                .await
                .unwrap();
        assert_eq!(queued, 0);
    }
    assert_eq!(history(&f, OWNER, &quiet).await["withoutEffect"], 71);
    let restricted = text(&other, "id");
    let pending =
        f.s.store
            .read(|db| {
                Ok(db
                    .0
                    .query_row("SELECT count(*) FROM hook_rule_admissions", [], |r| {
                        r.get::<_, i64>(0)
                    })?)
            })
            .await
            .unwrap();
    assert_eq!(pending, 71);
    f.post(
        OWNER,
        &format!("/api/hook-rules/{restricted}/enabled"),
        json!({ "ruleId": restricted, "enabled": false }),
    )
    .await;
    let pending =
        f.s.store
            .read(|db| {
                Ok(db
                    .0
                    .query_row("SELECT count(*) FROM hook_rule_admissions", [], |r| {
                        r.get::<_, i64>(0)
                    })?)
            })
            .await
            .unwrap();
    assert_eq!(pending, 0);
    f.post(
        OWNER,
        &format!("/api/hook-rules/{restricted}/enabled"),
        json!({ "ruleId": restricted, "enabled": true }),
    )
    .await;
    engine::tick(&f.s).await.unwrap();
    assert!(
        history(&f, OWNER, restricted).await["triggerings"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn slow_tools_do_not_hold_up_new_hook_intake_or_other_executor_slots() {
    let f = granted().await;
    rule(&f, OWNER, steps(&json!([post("post", &f, &json!({}))])), 60).await;
    f.pause.store(true, Ordering::SeqCst);
    support_message(&f, "slow", "alice").await;
    let service = f.s.clone();
    let worker = tokio::spawn(async move { engine::tick(&service).await });
    tokio::time::timeout(std::time::Duration::from_secs(10), f.entered.notified())
        .await
        .unwrap();
    rule(
        &f,
        OWNER,
        steps(&json!([post("independent", &f, &json!({}))])),
        60,
    )
    .await;
    support_message(&f, "new", "alice").await;
    let progressed = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while f.posts.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    f.release.notify_one();
    worker.await.unwrap().unwrap();
    assert!(progressed.is_ok(), "A tool in flight blocked a new event.");
}

#[tokio::test]
async fn all_terminal_paths_are_pruned_without_losing_the_hourly_accounting() {
    const DAY: i64 = 86_400_000;

    let f = granted().await;
    let rule = rule(
        &f,
        OWNER,
        steps(&json!([post("post", &f, &json!({}))])),
        250,
    )
    .await;
    let id = rule.clone();
    let at = cairn_installation::config::now();
    let cutoff = at - 950;
    f.s.store.transaction(move |db| {
        // One that still waits outlives the finished ones around it.
        db.0.execute(
            "INSERT INTO hook_rule_triggerings(id,rule_id,version,event_id,event,status,cursor,in_flight,actions,tool_calls,counted_at,verify,next_at,created_at,updated_at) \
             VALUES(?1,?2,1,'waiting','{}','waiting','{\"frames\":[],\"steps\":{},\"count\":1}',0,1,1,?3,0,?4,?5,?5)",
            rusqlite::params![uuid::Uuid::new_v4().to_string(), id, at, at + DAY, at - 8 * DAY],
        )?;
        for index in 0..250 {
            let event = format!("failed-{index}");
            // Of the two runs tied at the cutoff, only one survives beside the 199 newer runs.
            let created_at = match index {
                49 | 50 => cutoff,
                _ => at - 1000 + index,
            };
            db.0.execute(
                "INSERT INTO hook_rule_triggerings(id,rule_id,version,event_id,event,status,cursor,in_flight,actions,tool_calls,counted_at,verify,created_at,updated_at,finished_at) \
                 VALUES(?1,?2,1,?3,'{}','failed','{\"frames\":[],\"steps\":{},\"count\":1}',0,1,1,?4,0,?5,?4,?4)",
                rusqlite::params![uuid::Uuid::new_v4().to_string(), id, event, at, created_at],
            )?;
            db.0.execute("INSERT INTO hook_rule_receipts VALUES(?1,?2,?3)", rusqlite::params![id, event, at])?;
        }
        db.0.execute("INSERT INTO hook_rule_quiet_hours(rule_id,hour,count) VALUES(?1,?2,1)", rusqlite::params![id, at / 3_600_000 - 24 * 8])?;
        db.0.execute("UPDATE hook_rules SET created_at=?2 WHERE id=?1", rusqlite::params![id, at - 10 * DAY])?;
        Ok(())
    }).await.unwrap();
    engine::tick(&f.s).await.unwrap();
    let retained =
        f.s.store
            .read(|db| {
                Ok((
                    db.0.query_row("SELECT count(*) FROM hook_rule_triggerings", [], |r| {
                        r.get::<_, i64>(0)
                    })?,
                    db.0.query_row("SELECT count(*) FROM hook_rule_receipts", [], |r| {
                        r.get::<_, i64>(0)
                    })?,
                    db.0.query_row("SELECT count(*) FROM hook_rule_quiet_hours", [], |r| {
                        r.get::<_, i64>(0)
                    })?,
                ))
            })
            .await
            .unwrap();
    assert_eq!(retained, (201, 250, 0));
    // The calendar shows what remains and admits which periods may have had more: the one of
    // the oldest run kept and those before it, back to the creation of the rule.
    let today = cairn_installation::config::now() - DAY / 2;
    for (from, kept, truncated) in [
        (today, 200, true),
        (cutoff, 200, true),
        (cutoff + 1, 199, false),
        (today + DAY, 0, false),
        (today - 5 * DAY, 0, true),
        (today - 20 * DAY, 0, false),
    ] {
        let path = format!("/api/hook-rules/runs?from={from}&to={}", from + DAY);
        let (_, listed) = f.get(OWNER, &path).await;
        assert_eq!(listed["runs"].as_array().unwrap().len(), kept);
        let missing = if truncated { vec![&rule] } else { vec![] };
        assert_eq!(listed["runsTruncated"], json!(missing));
        assert_eq!(listed["latest"][0]["status"], "failed");
    }
    support_message(&f, "over-cap", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
    let (_, current) = f.get(OWNER, &format!("/api/hook-rules/{rule}")).await;
    assert_eq!(current["blocks"][0]["kind"], "budgetExhausted");
}

#[tokio::test]
async fn retries_share_the_waiting_limit_and_reject_delays_over_seven_days() {
    let f = granted().await;
    let rule = rule(
        &f,
        OWNER,
        steps(&json!([post(
            "refused",
            &f,
            &json!({
                "retry": { "type": "literal", "value": true },
                "retryAfter": { "type": "formula", "expression": "payload.delay" },
            })
        )])),
        60,
    )
    .await;
    emit(
        &f,
        "too-long",
        json!({ "channel": "support", "author": "alice", "delay": 30 * 86_400 }),
    )
    .await;
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    let failed = detail(&f, OWNER, &listed["triggerings"][0]).await;
    assert_eq!(failed["status"], "failed", "{failed}");
    assert!(failed["error"].as_str().unwrap().contains("seven days"));
    for index in 0..21 {
        emit(
            &f,
            &format!("retry-{index}"),
            json!({ "channel": "support", "author": "alice", "delay": 3600 }),
        )
        .await;
    }
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    let retrying = listed["triggerings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["status"] == "retrying")
        .count();
    assert_eq!(retrying, 20, "{listed}");
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_member_retry_waits_for_fresh_membership_before_it_calls_the_tool() {
    let f = granted().await;
    common::relay_fixture::allow_member(&f.s, MEMBER, MAIN_AGENT_ID).await;
    let rule = rule(
        &f,
        MEMBER,
        steps(&json!([post(
            "refused",
            &f,
            &json!({
                "retry": { "type": "literal", "value": true },
                "retryAfter": { "type": "literal", "value": 3600 },
            })
        )])),
        60,
    )
    .await;
    support_message(&f, "member-retry", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(
        history(&f, OWNER, &rule).await["triggerings"][0]["status"],
        "retrying"
    );
    f.marker("accept").await;
    common::relay_fixture::authority_unavailable(&f.s, true).await;
    // Restarting removes the in-memory freshness observation while preserving the
    // pending action and the last authoritative membership snapshot.
    let restarted = cairn_installation::service::Service::new(f.s.config.clone())
        .await
        .unwrap();
    restarted
        .plugins
        .use_worker(std::path::PathBuf::from(env!("CARGO_BIN_EXE_cairn")));
    restarted.plugins.route_http_to(Some(f.http_origin.clone()));
    restarted
        .store
        .transaction(|db| {
            db.0.execute(
                "UPDATE hook_rule_triggerings SET next_at=0 WHERE status='retrying'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    engine::tick(&restarted).await.unwrap();
    let waiting = history(&f, OWNER, &rule).await;
    assert_eq!(waiting["triggerings"][0]["status"], "waiting", "{waiting}");
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
    common::relay_fixture::authority_unavailable(&f.s, false).await;
    restarted.synchronize_task_authors().await.unwrap();
    restarted
        .store
        .transaction(|db| {
            db.0.execute(
                "UPDATE hook_rule_triggerings SET next_at=0 WHERE status='waiting'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    engine::tick(&restarted).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);
    assert_eq!(
        history(&f, OWNER, &rule).await["triggerings"][0]["status"],
        "completed"
    );
}

#[tokio::test]
async fn an_unreadable_rule_does_not_block_other_listeners() {
    let f = granted().await;
    let broken = rule(&f, OWNER, steps(&json!([])), 60).await;
    let working = rule(&f, OWNER, steps(&json!([post("post", &f, &json!({}))])), 60).await;
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "UPDATE hook_rule_versions SET definition='{}' WHERE rule_id=?",
                [broken],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    support_message(&f, "valid-listener", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);
    assert_eq!(
        history(&f, OWNER, &working).await["triggerings"][0]["status"],
        "completed"
    );
}

async fn hold_first_tool(
    f: &Fixture,
    event: &str,
) -> tokio::task::JoinHandle<cairn_installation::error::Result<usize>> {
    f.pause.store(true, Ordering::SeqCst);
    emit(f, event, json!({ "channel": "support", "author": "alice" })).await;
    let service = f.s.clone();
    let worker = tokio::spawn(async move { engine::tick(&service).await });
    tokio::time::timeout(std::time::Duration::from_secs(10), f.entered.notified())
        .await
        .unwrap();
    worker
}

fn wait_step(seconds: u32) -> Value {
    json!({
        "type": "action", "id": "pause",
        "action": { "type": "wait", "seconds": { "type": "literal", "value": seconds } },
    })
}

#[tokio::test]
async fn absent_optional_payload_aliases_are_null_in_conditions_and_templates() {
    let f = granted().await;
    let rule = rule(&f, OWNER, json!([{
        "type": "if", "id": "noThread",
        "condition": { "type": "compare", "left": { "type": "formula", "expression": "thread" }, "operator": "absent" },
        "then": [post("post", &f, &json!({ "author": { "type": "template", "text": "discord:{{thread}}" } }))],
        "otherwise": [],
    }]), 60).await;
    support_message(&f, "without-thread", "alice").await;
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    let detail = detail(&f, OWNER, &listed["triggerings"][0]).await;
    assert_eq!(detail["status"], "completed", "{detail}");
    assert_eq!(detail["steps"][0]["input"]["author"], "discord:");
    emit(
        &f,
        "with-thread",
        json!({ "channel": "support", "author": "alice", "thread": "support-thread" }),
    )
    .await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);
    assert_eq!(history(&f, OWNER, &rule).await["withoutEffect"], 1);
}

#[tokio::test]
async fn lifting_a_non_exhausted_budget_does_not_reset_the_hourly_count() {
    let f = granted().await;
    let rule = rule(&f, OWNER, steps(&json!([post("post", &f, &json!({}))])), 1).await;
    support_message(&f, "first-budget", "alice").await;
    engine::tick(&f.s).await.unwrap();
    let (status, _) = f
        .post(
            OWNER,
            &format!("/api/hook-rules/{rule}/budget"),
            json!({ "ruleId": rule }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    support_message(&f, "second-budget", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);
    let (_, current) = f.get(OWNER, &format!("/api/hook-rules/{rule}")).await;
    assert_eq!(current["blocks"][0]["kind"], "budgetExhausted");
}

#[tokio::test]
async fn resuming_a_rule_does_not_revive_triggerings_stopped_during_a_tool_call() {
    for (endpoint, field, blocked, resumed) in [
        ("enabled", "enabled", false, true),
        ("emergency-pause", "paused", true, false),
    ] {
        let f = granted().await;
        let rule = rule(
            &f,
            OWNER,
            steps(&json!([
                post("first", &f, &json!({})),
                post("second", &f, &json!({})),
            ])),
            60,
        )
        .await;
        let worker = hold_first_tool(&f, "stop-resume").await;
        for state in [blocked, resumed] {
            let mut body = json!({ "ruleId": rule });
            body[field] = json!(state);
            let (status, response) = f
                .post(OWNER, &format!("/api/hook-rules/{rule}/{endpoint}"), body)
                .await;
            assert_eq!(status, StatusCode::OK, "{response}");
            assert_eq!(
                history(&f, OWNER, &rule).await["triggerings"][0]["status"],
                "stopped"
            );
        }
        f.release.notify_one();
        worker.await.unwrap().unwrap();
        assert_eq!(f.posts.load(Ordering::SeqCst), 1, "{endpoint}");
        let listed = history(&f, OWNER, &rule).await;
        let stopped = detail(&f, OWNER, &listed["triggerings"][0]).await;
        assert_eq!(stopped["status"], "stopped");
        assert_eq!(stopped["steps"][0]["status"], "completed");
        support_message(&f, "new-after-resume", "alice").await;
        engine::tick(&f.s).await.unwrap();
        assert_eq!(f.posts.load(Ordering::SeqCst), 3);
    }
}

#[tokio::test]
async fn deleting_a_rule_during_a_tool_call_removes_its_history_and_prevents_the_next_action() {
    let f = granted().await;
    let rule = rule(
        &f,
        OWNER,
        steps(&json!([
            post("first", &f, &json!({})),
            post("second", &f, &json!({})),
        ])),
        60,
    )
    .await;
    let worker = hold_first_tool(&f, "delete-running").await;
    let (status, deleted) = f.delete(OWNER, &format!("/api/hook-rules/{rule}")).await;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    f.release.notify_one();
    worker.await.unwrap().unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);
    let remaining =
        f.s.store
            .read(|db| {
                Ok((
                    db.0.query_row("SELECT count(*) FROM hook_rule_triggerings", [], |r| {
                        r.get::<_, i64>(0)
                    })?,
                    db.0.query_row("SELECT count(*) FROM hook_rule_steps", [], |r| {
                        r.get::<_, i64>(0)
                    })?,
                    db.0.query_row("SELECT count(*) FROM hook_rule_receipts", [], |r| {
                        r.get::<_, i64>(0)
                    })?,
                ))
            })
            .await
            .unwrap();
    assert_eq!(remaining, (0, 0, 0));
}

#[tokio::test]
async fn old_versions_stop_when_their_creators_access_is_lost_even_after_an_edit() {
    let f = granted().await;
    common::relay_fixture::allow_member(&f.s, MEMBER, MAIN_AGENT_ID).await;
    let rule = rule(
        &f,
        MEMBER,
        steps(&json!([wait_step(600), post("post", &f, &json!({}))])),
        60,
    )
    .await;
    support_message(&f, "old-version", "alice").await;
    engine::tick(&f.s).await.unwrap();
    let old = history(&f, OWNER, &rule).await["triggerings"][0].clone();
    assert_eq!(old["status"], "waiting");
    let agent =
        f.s.agent_fixture(json!({ "name": "Replacement" }), None)
            .await
            .unwrap();
    let agent_id = text(&agent, "id");
    common::relay_fixture::allow_member(&f.s, MEMBER, agent_id).await;
    f.set_for(
        agent_id,
        json!([
            contribution("hook", "message", support()),
            contribution("tool", "grant_probe_post", support()),
        ]),
    )
    .await;
    let path = format!("/api/hook-rules/{rule}");
    let (_, current) = f.get(MEMBER, &path).await;
    let mut definition = current["definition"].clone();
    definition["executionAgentId"] = agent_id.into();
    let (status, edited) = f
        .put(
            MEMBER,
            &path,
            json!({ "ruleId": rule, "revision": current["revision"], "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(edited["version"], 2);
    let access = format!("/api/agents/{MAIN_AGENT_ID}/accounts/{MEMBER}");
    let (status, response) = f.delete(OWNER, &access).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    engine::tick(&f.s).await.unwrap();
    assert_eq!(detail(&f, OWNER, &old).await["status"], "stopped");
    let (status, _) = f.put(OWNER, &access, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    engine::tick(&f.s).await.unwrap();
    assert_eq!(detail(&f, OWNER, &old).await["status"], "stopped");
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_end_of_a_creators_membership_stops_waiting_work() {
    let f = granted().await;
    common::relay_fixture::allow_member(&f.s, MEMBER, MAIN_AGENT_ID).await;
    let rule = rule(
        &f,
        MEMBER,
        steps(&json!([wait_step(600), post("post", &f, &json!({}))])),
        60,
    )
    .await;
    support_message(&f, "membership-end", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(
        history(&f, OWNER, &rule).await["triggerings"][0]["status"],
        "waiting"
    );
    common::relay_fixture::remove_member(&f.s, MEMBER).await;
    f.s.synchronize_task_authors().await.unwrap();
    assert_eq!(
        history(&f, OWNER, &rule).await["triggerings"][0]["status"],
        "stopped"
    );
    let (_, current) = f.get(OWNER, &format!("/api/hook-rules/{rule}")).await;
    assert!(
        current["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|block| block["kind"] == "membershipEnded")
    );
}

#[tokio::test]
async fn a_claim_error_does_not_abort_another_triggerings_in_flight_tool() {
    let f = granted().await;
    rule(&f, OWNER, steps(&json!([post("slow", &f, &json!({}))])), 60).await;
    let waiting_rule = rule(
        &f,
        OWNER,
        json!([{
            "type": "if",
            "id": "bob",
            "condition": {
                "type": "authorIn",
                "author": { "type": "formula", "expression": "author" },
                "people": [{ "resourceType": "person", "id": "bob" }],
            },
            "then": [wait_step(600), post("afterWait", &f, &json!({}))],
            "otherwise": [],
        }]),
        60,
    )
    .await;
    support_message(&f, "wait-before-fault", "bob").await;
    engine::tick(&f.s).await.unwrap();
    let worker = hold_first_tool(&f, "slow-during-fault").await;
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);

    let attempted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let signal = attempted.clone();

    // Only make the waiting triggering due after the other tool is in flight
    // and the claim fault is installed, independent of fixture setup latency.
    let resumed =
        f.s.store
            .transaction(move |db| {
                db.0.create_scalar_function(
                    "fail_claim",
                    0,
                    rusqlite::functions::FunctionFlags::SQLITE_UTF8,
                    move |_| -> rusqlite::Result<i64> {
                        signal.store(true, Ordering::SeqCst);
                        Err(rusqlite::Error::UserFunctionError(Box::new(
                            std::io::Error::other("synthetic claim failure"),
                        )))
                    },
                )?;
                db.0.execute_batch(
                    "CREATE TRIGGER fail_claim BEFORE UPDATE ON hook_rule_triggerings \
                 WHEN OLD.status='waiting' AND NEW.status='running' \
                 BEGIN SELECT fail_claim(); END;",
                )?;
                Ok(db.0.execute(
                "UPDATE hook_rule_triggerings SET next_at=0 WHERE rule_id=?1 AND status='waiting'",
                [&waiting_rule],
            )?)
            })
            .await
            .unwrap();
    assert_eq!(resumed, 1, "The waiting triggering must still be pending.");
    f.s.rules.notify_queued();
    let observed = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !attempted.load(Ordering::SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    f.s.store
        .transaction(|db| {
            db.0.execute_batch("DROP TRIGGER fail_claim")?;
            Ok(())
        })
        .await
        .unwrap();
    f.release.notify_one();
    let result = worker.await.unwrap();
    assert!(observed.is_ok(), "The fault was not exercised.");
    result.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 2);
    let states =
        f.s.store
            .read(|db| {
                Ok(db.0.query_row(
                    "SELECT count(*) FROM hook_rule_triggerings WHERE status='completed'",
                    [],
                    |r| r.get::<_, i64>(0),
                )?)
            })
            .await
            .unwrap();
    assert_eq!(states, 2);
}

fn remember_seen() -> Value {
    json!({
        "type": "action", "id": "remember",
        "action": {
            "type": "storeValue", "scope": "rule", "name": "seen",
            "value": { "type": "literal", "value": true },
        },
    })
}

async fn has_seen(f: &Fixture, rule: &str) -> bool {
    let rule = rule.to_owned();
    f.s.store.read(move |db| {
        Ok(db.0.query_row("SELECT EXISTS(SELECT 1 FROM hook_rule_values WHERE rule_id=? AND name='seen' AND value='true')", [rule], |row| row.get::<_, bool>(0))?)
    }).await.unwrap()
}

#[tokio::test]
async fn a_slow_resolver_does_not_block_other_listeners_or_new_instances() {
    use std::sync::Arc;

    let mut f = Fixture::new().await;
    // The Luau worker runs in another process with its own wall clock.
    // Keep its deadline beyond the watchdog for this fixture alone.
    let mut plugins = cairn_installation::plugins::Plugins::default();
    plugins.host = plugins.host.with_deadline(Duration::from_secs(120));
    plugins.use_worker(env!("CARGO_BIN_EXE_cairn").into());
    plugins.route_http_to(Some(f.http_origin.clone()));
    Arc::make_mut(&mut f.s).plugins = Arc::new(plugins);

    f.marker("live-parent").await;
    let other = common::save_plugin(
        &f.s,
        "grant-probe",
        &json!({ "name": "Fast", "enabled": true }),
        None,
    )
    .await
    .unwrap();
    let other_id = text(&other, "id");
    let current = f.api("GET", json!({})).await.unwrap();
    f.api("PUT", json!({
        "agentId": MAIN_AGENT_ID,
        "revision": current["revision"],
        "grants": [
            { "instanceId": f.instance, "access": { "type": "selected", "contributions": [contribution("hook", "message", json!([]))] } },
            { "instanceId": other_id, "access": { "type": "selected", "contributions": [contribution("hook", "message", json!([]))] } },
        ],
        "runCredentialInstances": [],
    })).await.unwrap();
    let fast = rule(&f, OWNER, json!([remember_seen()]), 200).await;
    let agent =
        f.s.agent_fixture(json!({ "name": "Resolving" }), None)
            .await
            .unwrap();
    let agent_id = text(&agent, "id");
    f.set_for(
        agent_id,
        json!([contribution("hook", "message", support())]),
    )
    .await;
    let (_, source) = f.get(OWNER, &format!("/api/hook-rules/{fast}")).await;
    let mut slow_definition = source["definition"].clone();
    slow_definition["executionAgentId"] = agent_id.into();
    let (status, response) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": slow_definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    let slow = text(&response, "id").to_owned();
    let mut other_definition = source["definition"].clone();
    other_definition["trigger"]["instanceId"] = other_id.into();
    let (status, other_rule) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": other_definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{other_rule}");
    let other_rule = text(&other_rule, "id");
    f.pause.store(true, Ordering::SeqCst);
    emit(
        &f,
        "slow-resolution",
        json!({ "channel": "support", "thread": "support-thread", "author": "alice" }),
    )
    .await;

    // Keep the resolver's timeout frozen through real SQLite I/O. The blocking
    // task prevents Tokio from auto-advancing and bounds the hold in wall time.
    let (release_clock, hold_clock) = std::sync::mpsc::channel::<()>();
    let mut watchdog = tokio::task::spawn_blocking(move || {
        let _ = hold_clock.recv_timeout(Duration::from_secs(90));
    });
    tokio::time::pause();

    let mut changes = f.s.store.subscribe();
    let service = f.s.clone();
    let worker = tokio::spawn(async move { engine::tick(&service).await });

    let progress = async {
        f.entered.notified().await;
        emit_on(
            &f,
            other_id,
            "new-instance",
            json!({ "channel": "support", "author": "alice" }),
        )
        .await;

        while !has_seen(&f, &fast).await || !has_seen(&f, other_rule).await {
            changes.changed().await.unwrap();
        }
    };
    tokio::select! {
        biased;
        _ = &mut watchdog => panic!("Timed out waiting for independent listeners during resolution."),
        () = progress => {}
    }

    let later_events = async {
        for batch in 0..2 {
            for index in 0..30 {
                emit(
                    &f,
                    &format!("later-{batch}-{index}"),
                    json!({ "channel": "support", "author": "alice" }),
                )
                .await;
            }

            loop {
                let queued =
                    f.s.store
                        .read(|db| {
                            Ok(db.0.query_row(
                                "SELECT count(*) FROM plugin_hook_events",
                                [],
                                |row| row.get::<_, i64>(0),
                            )?)
                        })
                        .await
                        .unwrap();
                if queued == 0 {
                    break;
                }
                changes.changed().await.unwrap();
            }
        }
    };
    tokio::select! {
        biased;
        _ = &mut watchdog => panic!("Timed out queuing and draining later events during resolution."),
        () = later_events => {}
    }

    f.release.notify_one();
    tokio::time::resume();
    drop(release_clock);
    watchdog.await.unwrap();
    worker.await.unwrap().unwrap();

    // The held resolution admitted its event with the only resolver call, after the
    // release: the resolution timeout never ended the hold while both batches drained.
    let held =
        f.s.store
            .read(move |db| {
                Ok(db.0.query_row(
                "SELECT count(*) FROM hook_rule_triggerings WHERE rule_id=? AND event_id='queued-slow-resolution' AND status='completed'",
                [slow],
                |row| row.get::<_, i64>(0),
            )?)
            })
            .await
            .unwrap();
    assert_eq!(held, 1, "The held resolution did not admit its event.");
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);
    let completed =
        f.s.store
            .read(move |db| {
                Ok(db.0.query_row(
                "SELECT count(*) FROM hook_rule_triggerings WHERE rule_id=? AND status='completed'",
                [fast],
                |row| row.get::<_, i64>(0),
            )?)
            })
            .await
            .unwrap();
    assert_eq!(completed, 61);
}

#[tokio::test]
async fn a_continuous_flow_of_completions_does_not_postpone_reading_the_queues() {
    let f = granted().await;
    rule(
        &f,
        OWNER,
        steps(&json!([post("post", &f, &json!({}))])),
        200,
    )
    .await;
    // Every post waits for the test to release it, one completion at a time.
    f.hold_posts.store(true, Ordering::SeqCst);
    let flow = 20;
    for index in 0..flow {
        queue_on(
            &f,
            &f.instance,
            &format!("flow-{index}"),
            json!({ "channel": "support", "author": "alice" }),
        )
        .await;
    }
    // Keep Tokio from advancing time on its own while the fixture waits for real
    // I/O. The same blocking task puts a wall-clock bound on the paused section.
    let (release_clock, hold_clock) = std::sync::mpsc::channel::<()>();
    let mut watchdog = tokio::task::spawn_blocking(move || {
        let _ = hold_clock.recv_timeout(Duration::from_secs(90));
    });
    tokio::time::pause();

    let service = f.s.clone();
    let worker = tokio::spawn(async move { engine::tick(&service).await });
    let observe_flow = async {
        f.entered.notified().await;

        // The first post proves intake already read this instance. Queue
        // the late event without a wakeup so it depends on polling.
        queue_on(
            &f,
            &f.instance,
            "late",
            json!({ "channel": "support", "author": "late" }),
        )
        .await;

        for _ in 1..flow {
            tokio::time::advance(Duration::from_millis(300)).await;
            f.release.notify_one();
            f.entered.notified().await;

            // Intake acknowledges the transport event before per-rule
            // resolution and execution of the earlier events can finish.
            let queued =
                f.s.store
                    .read(|db| {
                        Ok(db.0.query_row(
                        "SELECT EXISTS(SELECT 1 FROM plugin_hook_events WHERE id='queued-late')",
                        [],
                        |row| row.get::<_, bool>(0),
                    )?)
                    })
                    .await
                    .unwrap();
            if !queued {
                return true;
            }
        }
        false
    };
    let read_during_flow = tokio::select! {
        biased;
        _ = &mut watchdog => panic!("The completion flow timed out."),
        read = observe_flow => read,
    };

    tokio::time::resume();
    drop(release_clock);
    watchdog.await.unwrap();
    f.hold_posts.store(false, Ordering::SeqCst);
    f.release.notify_one();
    worker.await.unwrap().unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), flow);
    assert!(
        read_during_flow,
        "The late event was still queued after all but the last tool call had completed."
    );
}

#[tokio::test]
async fn transient_delivery_resolution_is_backed_off() {
    let f = granted().await;
    f.marker("resolver-unavailable").await;
    let rule = rule(&f, OWNER, json!([remember_seen()]), 60).await;
    support_message(&f, "unavailable", "alice").await;
    engine::tick(&f.s).await.unwrap();
    let attempts = f.posts.load(Ordering::SeqCst);
    assert!(attempts > 0);
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), attempts);
    let waiting = history(&f, OWNER, &rule).await;
    assert!(waiting["triggerings"].as_array().unwrap().is_empty());
    let path = format!("/api/hook-rules/{rule}");
    let (_, current) = f.get(OWNER, &path).await;
    let mut definition = current["definition"].clone();
    definition["steps"][0]["action"]["name"] = "replacement".into();
    let (status, edited) = f
        .put(
            OWNER,
            &path,
            json!({ "ruleId": rule, "revision": current["revision"], "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    // Simulate remote resolver recovery while preserving the instance revision.
    let mut connection =
        f.s.store
            .plugin_instance(&f.instance)
            .await
            .unwrap()
            .unwrap();
    connection.settings["marker"] = "".into();
    f.s.store
        .transaction(move |db| db.save_plugin_instance(&connection))
        .await
        .unwrap();
    let restarted = cairn_installation::service::Service::new(f.s.config.clone())
        .await
        .unwrap();
    restarted
        .plugins
        .use_worker(std::path::PathBuf::from(env!("CARGO_BIN_EXE_cairn")));
    restarted.plugins.route_http_to(Some(f.http_origin.clone()));
    engine::tick(&restarted).await.unwrap();
    assert!(has_seen(&f, &rule).await);
    let listed = history(&f, OWNER, &rule).await;
    assert_eq!(listed["triggerings"][0]["version"], 1);
    let pending =
        f.s.store
            .read(|db| {
                Ok(db
                    .0
                    .query_row("SELECT count(*) FROM hook_rule_admissions", [], |row| {
                        row.get::<_, i64>(0)
                    })?)
            })
            .await
            .unwrap();
    assert_eq!(pending, 0);
    f.marker("resolver-unavailable").await;
    support_message(&f, "expired-admission", "alice").await;
    engine::tick(&f.s).await.unwrap();
    let attempts = f.posts.load(Ordering::SeqCst);
    f.s.store
        .transaction(|db| {
            db.0.execute(
                "UPDATE hook_rule_admissions SET created_at=?",
                [cairn_installation::config::now() - 600_001],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), attempts);
    let pending =
        f.s.store
            .read(|db| {
                Ok(db
                    .0
                    .query_row("SELECT count(*) FROM hook_rule_admissions", [], |row| {
                        row.get::<_, i64>(0)
                    })?)
            })
            .await
            .unwrap();
    assert_eq!(pending, 0);
}

#[tokio::test]
async fn an_idle_ruleset_does_not_need_the_sqlite_writer() {
    let f = granted().await;
    rule(&f, OWNER, json!([remember_seen()]), 60).await;
    let mut writer = rusqlite::Connection::open_with_flags(
        f.s.config.data_dir.join("manager.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    let locked = writer
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), engine::tick(&f.s)).await;
    drop(locked);
    result
        .expect("Idle rule polling acquired the writer.")
        .unwrap();
}

#[tokio::test]
async fn reported_plugin_failures_stop_the_tree_and_only_confirmed_retries_wait() {
    for (response, expected) in [
        (
            json!({ "ok": false, "status": 403, "error": "permission_denied" }),
            "failed",
        ),
        (
            json!({
                "ok": false,
                "retryable": false,
                "status": 503,
                "retryAfter": "3600",
                "error": "request_not_confirmed",
                "rfcMessageId": "fixture@example.test",
            }),
            "failed",
        ),
        (
            json!({
                "ok": false,
                "retryable": true,
                "status": 429,
                "retryAfter": "3600",
                "error": "rate_limited",
            }),
            "retrying",
        ),
        (
            json!({
                "ok": false,
                "retryable": true,
                "status": 503,
                "error": "temporarily_unavailable",
            }),
            "retrying",
        ),
    ] {
        let f = granted().await;
        let rule = rule(
            &f,
            OWNER,
            steps(&json!([
                post(
                    "reported",
                    &f,
                    &json!({ "result": { "type": "literal", "value": response } })
                ),
                post("mustNotRun", &f, &json!({})),
            ])),
            60,
        )
        .await;
        let at = cairn_installation::config::now();
        support_message(&f, "reported-failure", "alice").await;
        engine::tick(&f.s).await.unwrap();
        let listed = history(&f, OWNER, &rule).await;
        let result = detail(&f, OWNER, &listed["triggerings"][0]).await;
        assert_eq!(result["status"], expected, "{result}");
        assert_eq!(result["steps"][0]["result"], response);
        assert_eq!(result["steps"].as_array().unwrap().len(), 1);
        assert_eq!(f.posts.load(Ordering::SeqCst), 0);
        if expected == "retrying" && response.get("retryAfter").is_some() {
            assert!(result["resumesAt"].as_i64().unwrap() >= at + 3_600_000);
        }
    }
}

#[tokio::test]
async fn ignored_member_events_do_not_fill_waiting_slots_during_a_membership_outage() {
    let f = granted().await;
    common::relay_fixture::allow_member(&f.s, MEMBER, MAIN_AGENT_ID).await;
    let rule = rule(
        &f,
        MEMBER,
        steps(&json!([post("post", &f, &json!({}))])),
        60,
    )
    .await;
    common::relay_fixture::authority_unavailable(&f.s, true).await;
    support_message(&f, "ignored-during-outage", "bob").await;
    let restarted = cairn_installation::service::Service::new(f.s.config.clone())
        .await
        .unwrap();
    restarted
        .plugins
        .use_worker(std::path::PathBuf::from(env!("CARGO_BIN_EXE_cairn")));
    restarted.plugins.route_http_to(Some(f.http_origin.clone()));
    engine::tick(&restarted).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    assert!(
        listed["triggerings"].as_array().unwrap().is_empty(),
        "{listed}"
    );
    assert_eq!(listed["withoutEffect"], 1);
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_short_wait_rechecks_membership_without_restarting_the_service() {
    let f = granted().await;
    common::relay_fixture::allow_member(&f.s, MEMBER, MAIN_AGENT_ID).await;
    let rule = rule(
        &f,
        MEMBER,
        steps(&json!([
            post("before", &f, &json!({})),
            wait_step(600),
            post("after", &f, &json!({})),
        ])),
        60,
    )
    .await;
    support_message(&f, "fresh-on-resume", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);
    common::relay_fixture::remove_member(&f.s, MEMBER).await;
    f.s.store
        .transaction(|db| {
            db.0.execute(
                "UPDATE hook_rule_triggerings SET next_at=0 WHERE status='waiting'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);
    assert_eq!(
        history(&f, OWNER, &rule).await["triggerings"][0]["status"],
        "stopped"
    );
}

#[tokio::test]
async fn a_membership_outage_keeps_admitted_events_waiting_without_holding_the_shared_queue() {
    let f = granted().await;
    common::relay_fixture::allow_member(&f.s, MEMBER, MAIN_AGENT_ID).await;
    let rule = rule(
        &f,
        MEMBER,
        steps(&json!([post("post", &f, &json!({}))])),
        60,
    )
    .await;
    common::relay_fixture::authority_unavailable(&f.s, true).await;
    let restarted = cairn_installation::service::Service::new(f.s.config.clone())
        .await
        .unwrap();
    restarted
        .plugins
        .use_worker(std::path::PathBuf::from(env!("CARGO_BIN_EXE_cairn")));
    restarted.plugins.route_http_to(Some(f.http_origin.clone()));
    for index in 0..30 {
        emit(
            &f,
            &format!("outage-{index}"),
            json!({ "channel": "support", "author": "alice" }),
        )
        .await;
    }
    engine::tick(&restarted).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    assert_eq!(listed["triggerings"].as_array().unwrap().len(), 30);
    assert!(
        listed["triggerings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["status"] == "waiting"),
        "{listed}"
    );
    let queued =
        f.s.store
            .read(|db| {
                Ok(db
                    .0
                    .query_row("SELECT count(*) FROM plugin_hook_events", [], |r| {
                        r.get::<_, i64>(0)
                    })?)
            })
            .await
            .unwrap();
    assert_eq!(queued, 0);
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
    common::relay_fixture::authority_unavailable(&f.s, false).await;
    restarted.synchronize_task_authors().await.unwrap();
    // A different check while these triggerings waited cannot authorize their resume.
    common::relay_fixture::remove_member(&f.s, MEMBER).await;
    restarted
        .store
        .transaction(|db| {
            db.0.execute(
                "UPDATE hook_rule_triggerings SET next_at=0 WHERE status='waiting'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    engine::tick(&restarted).await.unwrap();
    let stopped = history(&f, OWNER, &rule).await;
    assert!(
        stopped["triggerings"].as_array().unwrap().is_empty(),
        "{stopped}"
    );
    assert_eq!(stopped["withoutEffect"], 30);
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn results_resume_from_step_records_without_growing_the_cursor() {
    let f = granted().await;
    let content = "result".repeat(1000);
    let rule = rule(
        &f,
        OWNER,
        steps(&json!([
            post(
                "first",
                &f,
                &json!({ "result": { "type": "formula", "expression": "payload.large" } })
            ),
            wait_step(600),
            post(
                "second",
                &f,
                &json!({ "result": { "type": "formula", "expression": "steps.first" } })
            ),
        ])),
        60,
    )
    .await;
    emit(
        &f,
        "result-reference",
        json!({ "channel": "support", "author": "alice", "large": content }),
    )
    .await;
    engine::tick(&f.s).await.unwrap();
    let cursor =
        f.s.store
            .read(|db| {
                Ok(db
                    .0
                    .query_row("SELECT cursor FROM hook_rule_triggerings", [], |r| {
                        r.get::<_, String>(0)
                    })?)
            })
            .await
            .unwrap();
    assert!(
        cursor.len() < 512,
        "Checkpoint unexpectedly contains result data."
    );
    assert!(!cursor.contains(&content));
    f.s.store
        .transaction(|db| {
            db.0.execute(
                "UPDATE hook_rule_triggerings SET next_at=0 WHERE status='waiting'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    let result = detail(&f, OWNER, &listed["triggerings"][0]).await;
    assert_eq!(result["status"], "completed", "{result}");
    assert_eq!(result["steps"][2]["result"], content);
}

#[tokio::test]
async fn recorded_data_and_combined_inputs_have_byte_limits() {
    let f = granted().await;
    let content = "x".repeat(200_000);
    let rule = self::rule(&f, OWNER, json!([{
        "type": "forEach", "id": "each", "itemName": "item",
        "items": { "type": "literal", "value": [0,1,2,3,4,5,6,7,8,9] },
        "body": [post("echo", &f, &json!({ "result": { "type": "formula", "expression": "payload.large" } }))],
    }]), 60).await;
    emit(
        &f,
        "large-results",
        json!({ "channel": "support", "author": "alice", "large": content }),
    )
    .await;
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    let result = detail(&f, OWNER, &listed["triggerings"][0]).await;
    assert_eq!(result["status"], "failed", "{result}");
    assert!(
        result["error"]
            .as_str()
            .unwrap()
            .contains("recorded-data budget")
    );
    assert!(result["steps"].as_array().unwrap().len() < 10);
    let bytes =
        f.s.store
            .read(|db| {
                Ok(db.0.query_row(
                    "SELECT recorded_bytes FROM hook_rule_triggerings",
                    [],
                    |r| r.get::<_, i64>(0),
                )?)
            })
            .await
            .unwrap();
    assert!(bytes <= 1024 * 1024);

    let f = granted().await;
    let rule = self::rule(
        &f,
        OWNER,
        steps(&json!([post(
            "oversized",
            &f,
            &json!({
                "result": { "type": "formula", "expression": "payload.large" },
                "author": { "type": "formula", "expression": "payload.large" },
            })
        )])),
        60,
    )
    .await;
    emit(
        &f,
        "large-input",
        json!({ "channel": "support", "author": "alice", "large": "x".repeat(200_000) }),
    )
    .await;
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    assert!(
        listed["triggerings"].as_array().unwrap().is_empty(),
        "{listed}"
    );
    assert_eq!(listed["withoutEffect"], 1);
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn remembered_values_are_bounded_across_rule_versions_and_can_be_reduced() {
    let f = granted().await;
    let stores = |offset: usize| {
        json!(
            (offset..offset + 6)
                .map(|index| json!({
                    "type": "action", "id": format!("store{index}"),
                    "action": {
                        "type": "storeValue", "scope": "rule", "name": format!("slot{index}"),
                        "value": { "type": "formula", "expression": "payload.large" },
                    },
                }))
                .collect::<Vec<_>>()
        )
    };
    let rule = self::rule(&f, OWNER, stores(0), 60).await;
    for batch in 0..3 {
        if batch > 0 {
            let path = format!("/api/hook-rules/{rule}");
            let (_, current) = f.get(OWNER, &path).await;
            let mut definition = current["definition"].clone();
            definition["steps"] = stores(batch * 6);
            let (status, edited) = f.put(OWNER, &path, json!({ "ruleId": rule, "revision": current["revision"], "definition": definition })).await;
            assert_eq!(status, StatusCode::OK, "{edited}");
        }
        emit(
            &f,
            &format!("state-{batch}"),
            json!({ "channel": "support", "author": "alice", "large": "x".repeat(60_000) }),
        )
        .await;
        engine::tick(&f.s).await.unwrap();
    }
    let total =
        f.s.store
            .read(|db| {
                Ok(db.0.query_row(
                    "SELECT sum(length(CAST(value AS BLOB))) FROM hook_rule_values",
                    [],
                    |row| row.get::<_, i64>(0),
                )?)
            })
            .await
            .unwrap();
    assert!(total <= 1024 * 1024);
    let listed = history(&f, OWNER, &rule).await;
    let newest = detail(&f, OWNER, &listed["triggerings"][0]).await;
    assert_eq!(newest["status"], "failed", "{newest}");
    assert!(
        newest["error"]
            .as_str()
            .unwrap()
            .contains("remembered values exceed")
    );
    let path = format!("/api/hook-rules/{rule}");
    let (_, current) = f.get(OWNER, &path).await;
    let mut definition = current["definition"].clone();
    definition["steps"] = json!([{
        "type": "action", "id": "reduce",
        "action": {
            "type": "storeValue", "scope": "rule", "name": "slot0",
            "value": { "type": "literal", "value": "small" },
        },
    }]);
    let (status, edited) = f
        .put(
            OWNER,
            &path,
            json!({ "ruleId": rule, "revision": current["revision"], "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    support_message(&f, "reduce-state", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(
        history(&f, OWNER, &rule).await["triggerings"][0]["status"],
        "completed"
    );
}

#[tokio::test]
async fn one_rules_waiting_limit_does_not_hold_the_instances_shared_queue() {
    let f = granted().await;
    let slow = rule(&f, OWNER, json!([wait_step(600), remember_seen()]), 200).await;
    let fast = rule(&f, OWNER, json!([remember_seen()]), 200).await;
    for (batch, events) in [(0, 50), (1, 20)] {
        for index in 0..events {
            emit(
                &f,
                &format!("shared-{batch}-{index}"),
                json!({ "channel": "support", "author": "alice" }),
            )
            .await;
        }
        engine::tick(&f.s).await.unwrap();
        let queued =
            f.s.store
                .read(|db| {
                    Ok(db
                        .0
                        .query_row("SELECT count(*) FROM plugin_hook_events", [], |row| {
                            row.get::<_, i64>(0)
                        })?)
                })
                .await
                .unwrap();
        assert_eq!(queued, 0);
    }
    let id = fast.clone();
    let completed =
        f.s.store
            .read(move |db| {
                Ok(db.0.query_row(
                "SELECT count(*) FROM hook_rule_triggerings WHERE rule_id=? AND status='completed'",
                [id],
                |row| row.get::<_, i64>(0),
            )?)
            })
            .await
            .unwrap();
    assert_eq!(completed, 70);
    let slow_history = history(&f, OWNER, &slow).await;
    let id = slow.clone();
    let waiting =
        f.s.store
            .read(move |db| {
                Ok(db.0.query_row(
                "SELECT count(*) FROM hook_rule_triggerings WHERE rule_id=? AND status='waiting'",
                [id],
                |row| row.get::<_, i64>(0),
            )?)
            })
            .await
            .unwrap();
    assert_eq!(waiting, 20);
    assert_eq!(slow_history["triggerings"].as_array().unwrap().len(), 20);
    assert_eq!(slow_history["withoutEffect"], 50);
}

#[tokio::test]
async fn a_full_rule_refuses_only_its_delivery_without_calling_the_resolver() {
    let f = granted().await;
    f.marker("resolver-unavailable").await;
    let rule = rule(&f, OWNER, json!([remember_seen()]), 200).await;
    let id = rule.clone();
    f.s.store.transaction(move |db| {
        let at = cairn_installation::config::now();
        for index in 0..1000 {
            db.0.execute(
                "INSERT INTO hook_rule_triggerings(id,rule_id,version,event_id,event,status,cursor,in_flight,actions,tool_calls,verify,verify_since,next_at,created_at,updated_at) \
                 VALUES(?1,?2,1,?3,'{}','waiting','{\"frames\":[],\"count\":0}',0,0,0,1,?4,?5,?4,?4)",
                rusqlite::params![uuid::Uuid::new_v4().to_string(), id, format!("pending-{index}"), at, at+3_600_000],
            )?;
        }
        Ok(())
    }).await.unwrap();
    support_message(&f, "capacity-refusal", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
    let result = history(&f, OWNER, &rule).await;
    assert_eq!(result["notAdmitted"], 1);
    assert_eq!(result["withoutEffect"], 0);
    let queued =
        f.s.store
            .read(|db| {
                Ok(db
                    .0
                    .query_row("SELECT count(*) FROM plugin_hook_events", [], |row| {
                        row.get::<_, i64>(0)
                    })?)
            })
            .await
            .unwrap();
    assert_eq!(queued, 0);
}

#[tokio::test]
async fn exhausted_budgets_stop_uncounted_work_even_after_the_hour_rolls_over() {
    let f = granted().await;
    let rule = rule(&f, OWNER, steps(&json!([post("post", &f, &json!({}))])), 1).await;
    for event in ["counted", "exhausted"] {
        emit(
            &f,
            event,
            json!({ "channel": "support", "author": "alice" }),
        )
        .await;
        engine::tick(&f.s).await.unwrap();
    }
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);
    let id = rule.clone();
    f.s.store.transaction(move |db| {
        // A previously admitted triggering resumes after the cap's time window,
        // while the explicit suspension still awaits a human budget lift.
        db.0.execute(
            "UPDATE hook_rule_receipts SET counted_at=? WHERE counted_at IS NOT NULL",
            [cairn_installation::config::now() - 7_200_000],
        )?;
        db.0.execute(
            "INSERT INTO hook_rule_triggerings(id,rule_id,version,event_id,event,status,cursor,in_flight,actions,tool_calls,verify,next_at,created_at,updated_at) \
             SELECT 'old-uncounted',rule_id,version,'old-uncounted',event,'waiting','{\"frames\":[{\"path\":[],\"next\":0}],\"count\":0}',0,0,0,0,0,created_at,updated_at \
             FROM hook_rule_triggerings WHERE rule_id=? LIMIT 1", [id],
        )?;
        Ok(())
    }).await.unwrap();
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);
    let listed = history(&f, OWNER, &rule).await;
    assert_eq!(listed["triggerings"].as_array().unwrap().len(), 1);
    assert_eq!(listed["withoutEffect"], 2);
}

#[tokio::test]
async fn failed_conditions_without_actions_are_counted_without_displacing_history() {
    let f = granted().await;
    let rule = rule(
        &f,
        OWNER,
        json!([{
            "type": "if", "id": "condition",
            "condition": { "type": "formula", "expression": "payload.absent.deep == true" },
            "then": [remember_seen()], "otherwise": [],
        }]),
        60,
    )
    .await;
    support_message(&f, "bad-condition", "alice").await;
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    assert!(
        listed["triggerings"].as_array().unwrap().is_empty(),
        "{listed}"
    );
    assert_eq!(listed["withoutEffect"], 1);
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn refused_first_value_stores_leave_the_hourly_budget_available() {
    let f = granted().await;
    let rule = rule(&f, OWNER, json!([remember_seen()]), 1).await;
    let id = rule.clone();
    f.s.store
        .transaction(move |db| {
            let value = json!("x".repeat(65_534)).to_string();
            for index in 0..16 {
                db.0.execute(
                    "INSERT INTO hook_rule_values VALUES(?1,?2,?3,0)",
                    rusqlite::params![id, format!("slot{index}"), value],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    for event in ["full-values-first", "full-values-second"] {
        emit(
            &f,
            event,
            json!({ "channel": "support", "author": "alice" }),
        )
        .await;
        engine::tick(&f.s).await.unwrap();
    }
    let listed = history(&f, OWNER, &rule).await;
    assert!(
        listed["triggerings"].as_array().unwrap().is_empty(),
        "{listed}"
    );
    assert_eq!(listed["withoutEffect"], 2);
    let path = format!("/api/hook-rules/{rule}");
    let (_, current) = f.get(OWNER, &path).await;
    assert!(
        current["blocks"].as_array().unwrap().is_empty(),
        "{current}"
    );
    assert!(f.s.store.keys("push-outbox:").await.unwrap().is_empty());

    // Replacing an existing value reduces the remembered data, and can still use
    // this hour's first action: the refused stores consumed no hourly allowance.
    let mut definition = current["definition"].clone();
    definition["steps"][0]["action"]["name"] = "slot0".into();
    let (status, edited) = f
        .put(
            OWNER,
            &path,
            json!({ "ruleId": rule, "revision": current["revision"], "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    support_message(&f, "reduced-values", "alice").await;
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    assert_eq!(listed["triggerings"].as_array().unwrap().len(), 1);
    assert_eq!(listed["triggerings"][0]["status"], "completed", "{listed}");
    assert_eq!(listed["withoutEffect"], 2);
}

#[tokio::test]
async fn three_hundred_value_actions_fit_the_block_and_iteration_budget() {
    let f = granted().await;
    let rule = rule(
        &f,
        OWNER,
        json!([{
            "type": "forEach", "id": "each", "itemName": "entry",
            "items": { "type": "literal", "value": (0..300).collect::<Vec<_>>() },
            "body": [{ "type": "action", "id": "remember", "action": {
                "type": "storeValue", "scope": "rule", "name": "last",
                "value": { "type": "formula", "expression": "entry" },
            }}],
        }]),
        1,
    )
    .await;
    emit(
        &f,
        "many-actions",
        json!({
            "channel": "support", "author": "alice",
        }),
    )
    .await;
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    assert_eq!(
        listed["triggerings"].as_array().unwrap().len(),
        1,
        "{listed}"
    );
    let completed = detail(&f, OWNER, &listed["triggerings"][0]).await;
    assert_eq!(completed["status"], "completed", "{completed}");
    assert_eq!(completed["actions"], 300);
    assert_eq!(completed["steps"].as_array().unwrap().len(), 300);
    assert_eq!(completed["steps"][299]["result"], 299);
}

#[tokio::test]
async fn old_transport_events_get_a_fresh_admission_window_and_expiry_is_counted_once() {
    let f = granted().await;
    f.marker("resolver-unavailable").await;
    let rule = rule(&f, OWNER, json!([remember_seen()]), 60).await;
    support_message(&f, "old-transport", "alice").await;
    f.s.store
        .transaction(|db| {
            db.0.execute(
                "UPDATE plugin_hook_events SET created_at=?",
                [cairn_installation::config::now() - 3_600_000],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    engine::tick(&f.s).await.unwrap();
    let pending =
        f.s.store
            .read(|db| {
                Ok(db
                    .0
                    .query_row("SELECT count(*) FROM hook_rule_admissions", [], |row| {
                        row.get::<_, i64>(0)
                    })?)
            })
            .await
            .unwrap();
    assert_eq!(
        pending, 1,
        "The old transport timestamp consumed the new admission window."
    );
    assert_eq!(history(&f, OWNER, &rule).await["notAdmitted"], 0);
    let attempts = f.posts.load(Ordering::SeqCst);
    assert!(attempts > 0);
    f.s.store
        .transaction(|db| {
            db.0.execute(
                "UPDATE hook_rule_admissions SET created_at=?",
                [cairn_installation::config::now() - 600_001],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    engine::tick(&f.s).await.unwrap();
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, &rule).await;
    assert_eq!(listed["notAdmitted"], 1);
    assert_eq!(listed["withoutEffect"], 0);
    assert!(listed["triggerings"].as_array().unwrap().is_empty());
    assert_eq!(
        f.posts.load(Ordering::SeqCst),
        attempts,
        "Expired admissions must not call the resolver."
    );
    let pending =
        f.s.store
            .read(|db| {
                Ok(db
                    .0
                    .query_row("SELECT count(*) FROM hook_rule_admissions", [], |row| {
                        row.get::<_, i64>(0)
                    })?)
            })
            .await
            .unwrap();
    assert_eq!(pending, 0);
}

#[tokio::test]
async fn a_resolution_that_finishes_after_its_admission_deadline_cannot_act() {
    let f = granted().await;
    f.marker("live-parent").await;
    let rule = rule(&f, OWNER, json!([remember_seen()]), 60).await;
    f.pause.store(true, Ordering::SeqCst);
    emit(
        &f,
        "late-resolution",
        json!({
            "channel": "support", "thread": "support-thread", "author": "alice",
        }),
    )
    .await;
    let service = f.s.clone();
    let worker = tokio::spawn(async move { engine::tick(&service).await });
    tokio::time::timeout(std::time::Duration::from_secs(10), f.entered.notified())
        .await
        .unwrap();
    f.s.store
        .transaction(|db| {
            db.0.execute(
                "UPDATE hook_rule_admissions SET created_at=?",
                [cairn_installation::config::now() - 600_001],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    f.release.notify_one();
    worker.await.unwrap().unwrap();
    let listed = history(&f, OWNER, &rule).await;
    assert!(
        listed["triggerings"].as_array().unwrap().is_empty(),
        "{listed}"
    );
    assert_eq!(listed["notAdmitted"], 1);
    assert!(!has_seen(&f, &rule).await);
}

#[tokio::test]
async fn one_rules_slow_burst_leaves_an_executor_for_another_rule() {
    let f = granted().await;
    let slow = rule(
        &f,
        OWNER,
        steps(&json!([post("slow", &f, &json!({}))])),
        200,
    )
    .await;
    f.hold_posts.store(true, Ordering::SeqCst);
    for index in 0..8 {
        emit(
            &f,
            &format!("slow-burst-{index}"),
            json!({ "channel": "support", "author": "alice" }),
        )
        .await;
    }
    let service = f.s.clone();
    let worker = tokio::spawn(async move { engine::tick(&service).await });
    tokio::time::timeout(std::time::Duration::from_secs(10), f.entered.notified())
        .await
        .unwrap();
    let fast = rule(
        &f,
        OWNER,
        steps(&json!([post(
            "fast",
            &f,
            &json!({
                "result": { "type": "literal", "value": { "done": "fast" } },
            })
        )])),
        200,
    )
    .await;
    support_message(&f, "fast-behind-burst", "alice").await;
    let progress = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if history(&f, OWNER, &fast).await["triggerings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["status"] == "completed")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    let slow_calls = f.posts.load(Ordering::SeqCst);
    f.hold_posts.store(false, Ordering::SeqCst);
    f.release.notify_waiters();
    worker.await.unwrap().unwrap();
    assert!(
        progress.is_ok(),
        "A slow rule's burst monopolized every executor."
    );
    assert_eq!(
        slow_calls, 1,
        "Only one action of a rule may occupy an executor."
    );
    let completed = history(&f, OWNER, &slow).await;
    assert!(
        completed["triggerings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["status"] == "completed")
    );
}

#[tokio::test]
async fn large_unresolved_events_obey_the_per_rule_byte_budget() {
    let f = Fixture::new().await;
    f.marker("resolver-unavailable").await;
    f.set(json!([contribution("hook", "message", json!([]))]))
        .await;
    let fast = rule(&f, OWNER, steps(&json!([])), 200).await;
    let agent =
        f.s.agent_fixture(json!({ "name": "Byte-limited listener" }), None)
            .await
            .unwrap();
    let agent_id = text(&agent, "id");
    f.set_for(
        agent_id,
        json!([contribution("hook", "message", support())]),
    )
    .await;
    let (_, source) = f.get(OWNER, &format!("/api/hook-rules/{fast}")).await;
    let mut definition = source["definition"].clone();
    definition["executionAgentId"] = agent_id.into();
    let (status, slow) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{slow}");
    let slow = text(&slow, "id").to_owned();
    for batch in 0..4 {
        for index in 0..25 {
            emit(
                &f,
                &format!("large-{batch}-{index}"),
                json!({ "channel": "support", "author": "alice", "large": "x".repeat(250*1024) }),
            )
            .await;
        }
        engine::tick(&f.s).await.unwrap();
    }
    let id = slow.clone();
    let (rows, bytes) = f.s.store.read(move |db| {
        Ok(db.0.query_row("SELECT count(*),coalesce(sum(event_bytes),0) FROM hook_rule_admissions WHERE rule_id=?", [id], |row| Ok((row.get::<_, i64>(0)?,row.get::<_, i64>(1)?)))?)
    }).await.unwrap();
    assert!(rows > 0 && rows < 100);
    assert!(bytes <= 16 * 1024 * 1024, "Retained event bytes: {bytes}");
    assert_eq!(
        history(&f, OWNER, &slow).await["notAdmitted"]
            .as_i64()
            .unwrap(),
        100 - rows
    );
    assert_eq!(history(&f, OWNER, &fast).await["withoutEffect"], 100);
    let queued =
        f.s.store
            .read(|db| {
                Ok(db
                    .0
                    .query_row("SELECT count(*) FROM plugin_hook_events", [], |row| {
                        row.get::<_, i64>(0)
                    })?)
            })
            .await
            .unwrap();
    assert_eq!(queued, 0);
}

#[tokio::test]
async fn handler_runs_on_events_and_replays_completed_calls_through_a_wait() {
    let f = granted().await;
    f.s.code_mode.use_worker(env!("CARGO_BIN_EXE_cairn").into());
    let source = r#"
        if (payload.author !== 'alice') return
        if (performance.timeOrigin !== now || performance.now() !== 0) throw new Error('Unstable clock')
        if (payload.result.id !== '9007199254740993') throw new Error('Rounded event ID')
        for (const invalid of [
            () => cairn.storeValue('sender', 'secret', null),
            () => cairn.storeValue('sender', 'secret', payload.key),
            () => cairn.startAgent({prompt:'never',key:'test',ifBound:'steer',deduplicationKey:null}),
            () => cairn.storeValue('large', 9007199254740993),
            () => cairn.storeValue('metric', JSON.rawJSON('1e400')),
            () => cairn.storeValue('nested', { id: JSON.rawJSON('9007199254740993') }),
        ]) {
            let rejected = false
            try { await invalid() } catch { rejected = true }
            if (!rejected) throw new Error('Unsafe call')
        }
        for (const bad of [NaN, Infinity, -Infinity]) {
            let rejected = false
            try {
                await cairn.startAgent({prompt:'never',key:'test',ifBound:'steer',deduplicationKey:bad})
            } catch (error) {
                rejected = error.message.includes('finite')
            }
            if (!rejected) throw new Error('Invalid argument accepted')
        }
        const send = async author => cairn.callTool(event.instanceId, 'grant_probe_post', {channel: payload.channel, author})
        const reply = await send(payload.author)
        for (const name of ['last', 'lastAgain']) {
            await cairn.storeValue(name, {status:reply.status, previous:values.last ?? null})
        }
        await cairn.wait(1)
        await send('after')
    "#;
    let definition = json!({
        "name": "Handler",
        "trigger": { "type": "plugin", "instanceId": f.instance, "hook": "message" },
        "executionAgentId": MAIN_AGENT_ID,
        "handler": { "tools": [{ "instanceId": f.instance, "tool": "grant_probe_post" }] },
        "code": source,
        "steps": [],
        "limits": { "triggeringsPerHour": 30, "conversationsPerHour": 5 },
    });
    let mut invalid = definition.clone();
    invalid["handler"]["startAgentId"] = json!(uuid::Uuid::new_v4());
    let (_, validation) = f
        .post(
            OWNER,
            "/api/hook-rules/validate",
            json!({ "definition": invalid }),
        )
        .await;
    assert_eq!(
        validation["problems"][0]["path"], "/handler/startAgentId",
        "{validation}"
    );
    let request = json!({ "definition": definition });
    let reader = common::relay_fixture::grant(&f.s, &["read"]).await;
    for (endpoint, bearer) in [
        ("/mcp", reader.as_str()),
        ("/mcp-installation", f.bearer.as_str()),
    ] {
        let response = f
            .mcp(endpoint, bearer, "validate_hook_rule", request.clone())
            .await;
        assert_eq!(
            hooks::mcp_result(&response)["definition"]["code"],
            source,
            "{response}"
        );
    }
    let (status, saved) = f.post(OWNER, "/api/hook-rules", request).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let rule = text(&saved, "id");
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
    support_message(&f, "ignored", "bob").await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
    emit(
        &f,
        "accepted",
        json!({
            "channel": "support", "author": "alice", "result": { "id": 9_007_199_254_740_993_u64 },
        }),
    )
    .await;
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, rule).await;
    let triggering = &listed["triggerings"][0];
    assert_eq!(triggering["status"], "waiting", "{listed}");
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    engine::tick(&f.s).await.unwrap();
    let detail = detail(&f, OWNER, triggering).await;
    assert_eq!(detail["status"], "completed", "{detail}");
    assert_eq!(detail["actions"], 5);
    assert_eq!(
        detail["steps"][2]["result"],
        json!({ "status": 200, "previous": null })
    );
    assert_eq!(detail["steps"][4]["input"]["author"], "after");
    assert_eq!(f.posts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn handler_checks_the_current_rule_value_after_a_newer_event_takes_over() {
    let f = granted().await;
    f.s.code_mode.use_worker(env!("CARGO_BIN_EXE_cairn").into());
    let definition = json!({
        "name": "Latest scan",
        "trigger": { "type": "plugin", "instanceId": f.instance, "hook": "message" },
        "executionAgentId": MAIN_AGENT_ID,
        "handler": { "tools": [] },
        "code": r#"
            await cairn.storeValue('activeScan', event.id)
            if (payload.author === 'bob') return
            if (!await cairn.valueEquals('activeScan', event.id)) throw new Error('Missing write')
            await cairn.wait(60)
            if (values.activeScan !== undefined) throw new Error('Snapshot changed')
            if (!await cairn.valueEquals('activeScan', event.id)) return
            await cairn.storeValue('cursor', 'stale')
        "#,
        "steps": [],
        "limits": { "triggeringsPerHour": 30, "conversationsPerHour": 5 },
    });
    let (status, saved) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let rule = text(&saved, "id");

    support_message(&f, "first", "alice").await;
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, rule).await;
    let first = &listed["triggerings"][0];
    assert_eq!(first["status"], "waiting", "{listed}");

    support_message(&f, "second", "bob").await;
    engine::tick(&f.s).await.unwrap();
    f.s.store
        .write(|db| {
            db.0.execute(
                "UPDATE hook_rule_triggerings SET next_at=0 WHERE status='waiting'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    engine::tick(&f.s).await.unwrap();
    let finished = detail(&f, OWNER, first).await;
    assert_eq!(finished["status"], "completed", "{finished}");
    assert_eq!(finished["actions"], 2, "{finished}");
}

#[tokio::test]
async fn handler_compares_converted_values_as_javascript_sees_them() {
    let f = granted().await;
    f.s.code_mode.use_worker(env!("CARGO_BIN_EXE_cairn").into());
    let rule = rule(&f, OWNER, json!([remember_seen()]), 30).await;
    // Seed state separately. Lossy numeric literals in the old definition
    // would correctly block conversion before the handler could read them.
    let id = rule.clone();
    f.s.store
        .write(move |db| {
            db.0.execute(
                "INSERT INTO hook_rule_values VALUES(?1,'seen',?2,0)",
                rusqlite::params![id, r#"{"ids":[9007199254740993,1.0]}"#],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let path = format!("/api/hook-rules/{rule}");
    let (_, current) = f.get(OWNER, &path).await;
    let mut definition = current["definition"].clone();
    definition["steps"] = json!([]);
    definition["handler"] = json!({ "tools": [] });
    definition["code"] = json!(
        r#"
        if (!await cairn.valueEquals('seen', values.seen)) return
        if (await cairn.valueEquals('seen', {ids: ['9007199254740992', 1]})) return
        if (await cairn.valueEquals('seen', {ids: ['9007199254740993', '1']})) return
        await cairn.storeValue('seen', true)
    "#
    );
    let (status, edited) = f
        .put(
            OWNER,
            &path,
            json!({ "ruleId": rule, "revision": current["revision"], "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    support_message(&f, "handler", "alice").await;
    engine::tick(&f.s).await.unwrap();
    assert!(has_seen(&f, &rule).await);
}

#[tokio::test]
async fn handler_retries_only_the_refused_call_and_enforces_declared_targets() {
    let f = granted().await;
    f.s.code_mode.use_worker(env!("CARGO_BIN_EXE_cairn").into());
    let source = r#"
        const options = {channel: 'support', author: payload.author}
        if (await cairn.valueEquals('started', true)) return
        await cairn.callTool(event.instanceId, 'grant_probe_post', options)
        if (await cairn.valueEquals('started', null)) return
        await cairn.callTool(event.instanceId, 'grant_probe_post', {...options, retry:true, retryAfter:60})
        const started = await cairn.startAgent({prompt:'Hello', key:'support', author:payload.author})
        await cairn.storeValue('started', started.started)
        if (!await cairn.valueEquals('started', true)) return
        await cairn.callTool(event.instanceId, 'undeclared', {})
    "#;
    let mut definition = json!({
        "name": "Handler",
        "trigger": { "type": "plugin", "instanceId": f.instance, "hook": "message" },
        "executionAgentId": MAIN_AGENT_ID,
        "handler": { "tools": [{ "instanceId": f.instance, "tool": "grant_probe_post" }] },
        "code": source,
        "steps": [],
        "limits": { "triggeringsPerHour": 30, "conversationsPerHour": 5 },
    });
    let (status, saved) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let rule = text(&saved, "id");
    support_message(&f, "retry", "alice").await;
    engine::tick(&f.s).await.unwrap();
    let listed = history(&f, OWNER, rule).await;
    let triggering = &listed["triggerings"][0];
    assert_eq!(triggering["status"], "retrying", "{listed}");
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);

    // Drop the second triggering's pending digest, then resume both together.
    support_message(&f, "incomplete", "alice").await;
    engine::tick(&f.s).await.unwrap();
    let records = history(&f, OWNER, rule).await;
    let incomplete = &records["triggerings"][0];
    assert_ne!(incomplete["id"], triggering["id"]);
    assert_eq!(incomplete["status"], "retrying", "{records}");
    let id = text(incomplete, "id").to_owned();
    f.s.store
        .write(move |db| {
            db.0.execute(
            "UPDATE hook_rule_triggerings SET cursor=json_remove(cursor,'$.calls[#-1]') WHERE id=?",
            [id],
        )?;
            db.0.execute(
                "UPDATE hook_rule_triggerings SET next_at=0 WHERE status='retrying'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    f.marker("accept").await;
    engine::tick(&f.s).await.unwrap();
    let failed = detail(&f, OWNER, incomplete).await;
    assert_eq!(failed["status"], "failed", "{failed}");
    assert!(
        text(&failed, "error").contains("Incomplete handler journal"),
        "{failed}"
    );
    let detail = detail(&f, OWNER, triggering).await;
    assert_eq!(detail["status"], "failed", "{detail}");
    assert_eq!(detail["steps"][1]["attempts"], 2, "{detail}");
    assert_eq!(detail["steps"][3]["result"], true, "{detail}");
    assert!(text(&detail, "error").contains("handler.tools"), "{detail}");
    assert_eq!(f.posts.load(Ordering::SeqCst), 3);

    definition["steps"] = json!([post("unexpected", &f, &json!({}))]);
    assert_eq!(
        f.post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": definition })
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    definition["steps"] = json!([]);
    definition["code"] = json!("if (");
    assert_eq!(
        f.post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": definition })
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn handler_refuses_an_oversized_snapshot_without_blocking_the_next_event() {
    let f = granted().await;
    f.s.code_mode.use_worker(env!("CARGO_BIN_EXE_cairn").into());
    let definition = json!({
        "name": "Snapshot budget",
        "trigger": { "type": "plugin", "instanceId": f.instance, "hook": "message" },
        "executionAgentId": MAIN_AGENT_ID,
        "handler": { "tools": [] },
        "code": r#"
            if (payload.author === 'deep') {
                await cairn.storeValue('started', true)
                await cairn.storeValue('deep', JSON.parse('['.repeat(125)+'1'+']'.repeat(125)))
                return
            }
            if (payload.author === 'shrink') {
                if (values.deep !== undefined) throw new Error('Deep value committed')
                if (values.b3 !== undefined || values.b2.length !== 60000) throw new Error('Bad snapshot')
                await cairn.storeValue('b2', 'small')
                return
            }
            for (let i = 0; i < 5; i++)
                await cairn.storeValue(payload.author + i, 'x'.repeat(60000))
        "#,
        "limits": { "triggeringsPerHour": 30, "conversationsPerHour": 5 },
    });
    let (status, saved) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let rule = text(&saved, "id");
    for (author, expected, actions) in [
        ("a", "completed", 5),
        ("b", "failed", 3),
        ("deep", "failed", 1),
        ("shrink", "completed", 1),
    ] {
        support_message(&f, author, author).await;
        engine::tick(&f.s).await.unwrap();
        let listed = history(&f, OWNER, rule).await;
        let latest = &listed["triggerings"][0];
        assert_eq!(latest["status"], expected, "{listed}");
        assert_eq!(latest["actions"], actions, "{listed}");
        if expected == "failed" {
            let failed = detail(&f, OWNER, latest).await;
            let reason = if author == "deep" {
                "nesting"
            } else {
                "replay journal"
            };
            assert!(text(&failed, "error").contains(reason));
        }
    }
}

#[tokio::test]
async fn handler_conversion_checks_legacy_values_before_save() {
    let f = granted().await;
    f.s.code_mode.use_worker(env!("CARGO_BIN_EXE_cairn").into());
    let rule = rule(&f, OWNER, json!([remember_seen()]), 30).await;
    let id = rule.clone();
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "INSERT INTO hook_rule_values VALUES(?1,'deep',?2,0)",
                rusqlite::params![id, format!("{}1{}", "[".repeat(100), "]".repeat(100))],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let definition = json!({
        "name": "Convert",
        "trigger": { "type": "plugin", "instanceId": f.instance, "hook": "message" },
        "executionAgentId": MAIN_AGENT_ID,
        "handler": { "tools": [] },
        "code": "await cairn.storeValue('ok', true)",
        "limits": { "triggeringsPerHour": 30, "conversationsPerHour": 5 },
    });
    let (_, validation) = f
        .post(
            OWNER,
            "/api/hook-rules/validate",
            json!({ "ruleId": rule, "definition": definition }),
        )
        .await;
    assert_eq!(
        validation["problems"][0]["path"], "/handler",
        "{validation}"
    );
    assert!(text(&validation["problems"][0], "message").contains("nesting"));
}
