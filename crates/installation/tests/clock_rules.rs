//! Clock rule scheduling, overlap, manual triggering and outcome reporting.
use crate::common;

use axum::{Router, body::Body, http::StatusCode};
use cairn_installation::{
    config::{MAIN_AGENT_ID, id, now},
    validation::text,
};
use common::{ProjectFixture, RelayContext, relay_fixture::router, run_fixture::DbRunFixture};
use rusqlite::params;
use serde_json::{Value, json};
use std::sync::Arc;
use tempfile::TempDir;

struct App {
    _root: TempDir,
    router: Router,
    service: Arc<cairn_installation::service::Service>,
    owner: RelayContext,
    member: RelayContext,
}

impl App {
    async fn new() -> Self {
        let root = TempDir::new().unwrap();
        std::fs::create_dir_all(root.path().join("home")).unwrap();
        let service = cairn_installation::service::Service::new(common::config(root.path()))
            .await
            .unwrap();
        let router = router(service.clone()).await.unwrap();
        let owner = RelayContext::new(&common::relay_fixture::context(&service).await);
        let member = RelayContext::new(
            &common::relay_fixture::member_context(&service, "fixture-member").await,
        );
        Self {
            _root: root,
            router,
            service,
            owner,
            member,
        }
    }

    async fn request(
        &self,
        who: &RelayContext,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let request = who
            .authorize(common::request(method, path))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = common::send(&self.router, request).await;
        (response.status(), common::read_json(response).await)
    }

    async fn wait_for_clock_admission(&self, rule: &str, scheduled: i64) {
        common::eventually(
            std::time::Duration::from_secs(20),
            std::time::Duration::from_millis(20),
            async || {
                cairn_installation::rules::engine::tick(&self.service)
                    .await
                    .unwrap();
                let rule = rule.to_owned();
                let next: Option<i64> = self
                    .service
                    .store
                    .read(move |db| {
                        Ok(db.0.query_row(
                            "SELECT next_run FROM hook_rule_schedules WHERE rule_id=?",
                            [&rule],
                            |row| row.get(0),
                        )?)
                    })
                    .await
                    .unwrap();
                (next != Some(scheduled)).then_some(())
            },
        )
        .await;
        cairn_installation::rules::engine::tick(&self.service)
            .await
            .unwrap();
    }
}

fn schedule_rule_definition(name: &str, trigger: &Value) -> Value {
    json!({
        "name": name,
        "description": "ADR-0094 test schedule",
        "executionAgentId": MAIN_AGENT_ID,
        "trigger": trigger,
        "limits": cairn_contracts::HookRuleLimits::default(),
        "steps": [
            {
                "type": "if",
                "id": "skip_if_working",
                "condition": {
                    "type": "not",
                    "condition": { "type": "ruleConversationWorking" }
                },
                "then": [
                    {
                        "type": "action",
                        "id": "start_agent",
                        "action": {
                            "type": "startAgent",
                            "agentId": MAIN_AGENT_ID,
                            "prompt": { "type": "literal", "value": "Check inbox and summarize." }
                        }
                    }
                ],
                "otherwise": []
            }
        ]
    })
}

#[tokio::test]
async fn clock_preview_and_rule_creation_enforce_schedule_input_limits() {
    let app = App::new().await;
    let preview = "/api/hook-rules/schedule/preview";
    let long_cron = format!("{}0 * * * *", "0,".repeat(50));
    for input in [
        json!({ "cron": long_cron, "timezone": "UTC", "count": 3 }),
        json!({ "cron": "0 9 * * *", "timezone": "UTC", "count": 0 }),
        json!({ "cron": "0 9 * * *", "timezone": "UTC", "count": 21 }),
        json!({ "cron": "0 9 * * *", "timezone": "UTC", "count": null }),
        json!({ "cron": "0 9 * * *", "timezone": null }),
    ] {
        let (status, result) = app.request(&app.owner, "POST", preview, input).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    }
    let (status, result) = app
        .request(
            &app.owner,
            "POST",
            preview,
            json!({ "cron": "0 9 * * *", "timezone": "UTC", "count": 20 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["occurrences"].as_array().unwrap().len(), 20);
    let (status, result) = app
        .request(&app.owner, "POST", preview, json!({ "cron": "0 9 * * *" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["occurrences"].as_array().unwrap().len(), 3);
    assert_eq!(result["timezone"], "Europe/Paris");

    let trigger = json!({ "type": "clock", "cron": long_cron, "timezone": "UTC" });
    let input = json!({ "definition": schedule_rule_definition("Overlong cron", &trigger) });
    let (status, validation) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules/validate",
            input.clone(),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{validation}");
    assert!(
        validation["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|problem| problem["path"] == "/trigger/cron"),
        "{validation}"
    );
    let (status, result) = app
        .request(&app.owner, "POST", "/api/hook-rules", input)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
}

#[tokio::test]
async fn a_period_lists_past_runs_and_coming_occurrences_to_every_member() {
    const HOUR: i64 = 3_600_000;
    const DAY: i64 = 24 * HOUR;
    let app = App::new().await;
    let create = async |name: &str, trigger: Value, enabled: bool| {
        let definition = schedule_rule_definition(name, &trigger);
        let input = json!({ "definition": definition, "enabled": enabled });
        let (status, rule) = app
            .request(&app.owner, "POST", "/api/hook-rules", input)
            .await;
        assert_eq!(status, StatusCode::OK, "{rule}");
        rule
    };
    let hourly = json!({ "type": "clock", "cron": "0 * * * *", "timezone": "UTC" });
    let often = json!({ "type": "clock", "cron": "* * * * *", "timezone": "UTC" });
    let recurring = create("Every hour", hourly.clone(), true).await;
    let once = create(
        "Once",
        json!({ "type": "clock", "at": now() + 5 * HOUR, "timezone": "UTC" }),
        true,
    )
    .await;
    create("Stopped", hourly, false).await;

    let (status, run) = app
        .request(
            &app.owner,
            "POST",
            &format!("/api/hook-rules/{}/run", text(&recurring, "id")),
            json!({ "ruleId": recurring["id"] }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{run}");

    let period = async |who: &RelayContext, from: i64, to: i64, more: &str| {
        let path = format!("/api/hook-rules/runs?from={from}&to={to}{more}");
        app.request(who, "GET", &path, Value::Null).await
    };
    let start = now() - DAY;
    let next = recurring["nextRun"].as_i64().unwrap();
    let (status, listed) = period(&app.owner, start, next + 3 * HOUR, "").await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let runs = listed["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], run["id"]);
    assert_eq!(runs[0]["ruleId"], recurring["id"]);
    assert_eq!(
        listed["upcoming"],
        json!([
            { "ruleId": recurring["id"], "at": next },
            { "ruleId": recurring["id"], "at": next + HOUR },
            { "ruleId": recurring["id"], "at": next + 2 * HOUR },
        ])
    );
    assert_eq!(listed["latest"], listed["runs"]);
    assert_eq!(listed["runsTruncated"], json!([]));
    assert_eq!(listed["upcomingTruncated"], json!([]));

    // Members read the same states, and no detail reaches anyone here.
    let (status, seen) = period(&app.member, start, next + 3 * HOUR, "").await;
    assert_eq!(status, StatusCode::OK, "{seen}");
    assert_eq!(seen["upcoming"], listed["upcoming"]);
    assert_eq!(seen["runs"].as_array().unwrap().len(), 1);

    // A later week starts from its own first occurrence.
    let monday = next + 7 * DAY;
    let (_, later) = period(&app.owner, monday, monday + 2 * HOUR, "").await;
    assert_eq!(later["runs"], json!([]));
    assert_eq!(later["latest"], listed["runs"]);
    assert_eq!(
        later["upcoming"],
        json!([
            { "ruleId": recurring["id"], "at": monday },
            { "ruleId": recurring["id"], "at": monday + HOUR },
        ])
    );

    let only = format!("&ruleId={}", text(&once, "id"));
    let (_, one) = period(&app.owner, start, now() + DAY, &only).await;
    assert_eq!(one["runs"], json!([]));
    assert_eq!(
        one["upcoming"],
        json!([{ "ruleId": once["id"], "at": once["nextRun"] }])
    );

    // A rule that never rests is cut short, and the answer says so.
    let minutes = create("Every minute", often, true).await;
    let only = format!("&ruleId={}", text(&minutes, "id"));
    let (_, cut) = period(&app.owner, start, now() + 7 * DAY, &only).await;
    assert_eq!(cut["upcoming"].as_array().unwrap().len(), 200);
    assert_eq!(cut["upcomingTruncated"], json!([minutes["id"]]));
    assert_eq!(cut["runsTruncated"], json!([]));

    for (from, to) in [
        (start, start),
        (start, start - 1),
        (start, start + 42 * DAY + 1),
        (-1, DAY),
        (i64::MIN, i64::MAX),
    ] {
        let (status, refused) = period(&app.owner, from, to, "").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    }
    let (status, _) = app
        .request(&app.owner, "GET", "/api/hook-rules/runs", Value::Null)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn clock_rejects_dates_outside_the_rfc3339_year_range() {
    let app = App::new().await;
    let trigger = json!({
        "type": "clock",
        "at": cairn_contracts::MAX_CLOCK_DATE_MILLIS + 1,
        "timezone": "UTC",
    });
    let (status, result) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules",
            json!({ "definition": schedule_rule_definition("Invalid date", &trigger) }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
}

#[tokio::test]
async fn clock_rules_start_or_reuse_a_keyed_conversation_once_per_revision() {
    let app = App::new().await;
    let mut definition = schedule_rule_definition(
        "Check pull requests every half hour",
        &json!({ "type": "clock", "at": now() + 3_600_000, "timezone": "UTC" }),
    );
    definition["steps"] = json!([{
        "type": "action",
        "id": "start_agent",
        "action": {
            "type": "startAgent",
            "agentId": MAIN_AGENT_ID,
            "prompt": { "type": "literal", "value": "Resolve the confirmed conflict." },
            "key": { "type": "literal", "value": "github:owner/repository#12" },
            "ifBound": "steer",
            "deduplicationKey": { "type": "literal", "value": "head-a:base-a" }
        }
    }]);
    let (status, created) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules",
            json!({ "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let rule_id = text(&created, "id").to_owned();
    let rule_path = format!("/api/hook-rules/{rule_id}");
    let run_path = format!("{rule_path}/run");
    let run_now = async || {
        let (status, receipt) = app
            .request(&app.owner, "POST", &run_path, json!({ "ruleId": rule_id }))
            .await;
        assert_eq!(status, StatusCode::OK, "{receipt}");
        cairn_installation::rules::engine::tick(&app.service)
            .await
            .unwrap();
    };
    let counts = async || {
        let rule_id = rule_id.clone();
        app.service
            .store
            .read(move |db| {
                Ok(db.0.query_row(
                    "SELECT count(DISTINCT k.chat_id), count(m.id) \
                     FROM hook_rule_conversations k JOIN chat_messages m ON m.chat_id=k.chat_id \
                     WHERE k.rule_id=? AND k.key='github:owner/repository#12'",
                    [&rule_id],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                )?)
            })
            .await
            .unwrap()
    };
    run_now().await;
    run_now().await;
    assert_eq!(counts().await, (1, 1));

    definition["steps"][0]["action"]["deduplicationKey"]["value"] = "head-b:base-a".into();
    let (status, edited) = app
        .request(
            &app.owner,
            "PUT",
            &rule_path,
            json!({ "ruleId": rule_id, "revision": created["revision"], "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    run_now().await;
    assert_eq!(counts().await, (1, 2));
}

#[tokio::test]
async fn clock_rules_cannot_directly_steer_a_conversation() {
    let app = App::new().await;
    let mut definition = schedule_rule_definition(
        "Fresh daily conversation",
        &json!({ "type": "clock", "cron": "0 9 * * *", "timezone": "UTC" }),
    );
    let key = json!({ "type": "literal", "value": "daily" });
    definition["steps"].as_array_mut().unwrap().push(json!({
        "type": "action",
        "id": "steer_daily",
        "action": {
            "type": "steerConversation",
            "key": key,
            "message": { "type": "literal", "value": "Review the updates." },
        },
    }));
    let input = json!({ "definition": definition });
    let (status, validation) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules/validate",
            input.clone(),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{validation}");
    assert_eq!(
        validation["problems"][0]["path"], "/steps/1/action",
        "{validation}"
    );
    let (status, result) = app
        .request(&app.owner, "POST", "/api/hook-rules", input)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
}

#[tokio::test]
async fn a_past_one_shot_cannot_create_an_automatic_run() {
    let app = App::new().await;
    let definition = schedule_rule_definition(
        "Past schedule",
        &json!({ "type": "clock", "at": now() - 60_000, "timezone": "UTC" }),
    );
    let (status, validation) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules/validate",
            json!({ "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{validation}");
    assert!(
        validation["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|problem| problem["path"] == "/trigger/at")
    );
    let (status, result) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules",
            json!({ "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");

    let (status, saved) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules",
            json!({ "definition": definition, "enabled": false }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let rule_id = text(&saved, "id");
    let (status, enabled) = app
        .request(
            &app.owner,
            "POST",
            &format!("/api/hook-rules/{rule_id}/enabled"),
            json!({ "ruleId": rule_id, "enabled": true }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{enabled}");
    assert!(enabled["nextRun"].is_null());
    assert_eq!(
        cairn_installation::rules::engine::tick(&app.service)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn a_deleted_clock_rule_keeps_its_conversation_origin_identity() {
    let app = App::new().await;
    let creation = id();
    let trigger = json!({ "type": "clock", "cron": "0 9 * * *", "timezone": "UTC" });
    let definition = schedule_rule_definition("Original schedule", &trigger);
    let (status, created) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules",
            json!({ "creationId": creation, "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], creation);
    let path = format!("/api/hook-rules/{creation}");
    let (status, started) = app
        .request(
            &app.owner,
            "POST",
            &format!("{path}/run"),
            json!({ "ruleId": creation }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    cairn_installation::rules::engine::tick(&app.service)
        .await
        .unwrap();
    let (status, chats) = app
        .request(&app.owner, "GET", "/api/chats", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK, "{chats}");
    assert!(
        chats
            .as_array()
            .unwrap()
            .iter()
            .any(|chat| chat["originRule"]["ruleId"] == creation)
    );
    let (status, deleted) = app
        .request(&app.owner, "DELETE", &path, json!({ "ruleId": creation }))
        .await;
    assert!(status.is_success(), "{deleted}");

    let replacement = schedule_rule_definition("Different schedule", &trigger);
    let (status, reused) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules",
            json!({ "creationId": creation, "definition": replacement }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{reused}");
}

#[tokio::test]
async fn clock_rules_prevent_removing_their_selected_project() {
    let app = App::new().await;
    let project = app
        .service
        .project_fixture(
            json!({ "name": "Used by Clock", "path": app._root.path() }),
            None,
        )
        .await
        .unwrap();
    let mut definition = schedule_rule_definition(
        "Project schedule",
        &json!({ "type": "clock", "cron": "0 9 * * *", "timezone": "UTC" }),
    );
    definition["steps"][0]["then"][0]["action"]["projectId"] = project["id"].clone();
    let (status, rule) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules",
            json!({ "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    // The list names the project, so its page can show the rules that start work there.
    let (_, listed) = app
        .request(&app.owner, "GET", "/api/hook-rules", Value::Null)
        .await;
    assert_eq!(
        listed["rules"][0]["startedProjectIds"],
        json!([project["id"]])
    );
    let path = format!("/api/projects/{}", text(&project, "id"));
    let (status, refused) = app.request(&app.owner, "DELETE", &path, Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(
        text(&refused, "error").contains("used by a schedule"),
        "{refused}"
    );
}

#[tokio::test]
async fn run_now_requires_the_shared_body_before_starting_a_schedule() {
    let app = App::new().await;
    let mut rules = Vec::new();
    for name in ["First rule", "Second rule"] {
        let definition = schedule_rule_definition(
            name,
            &json!({ "type": "clock", "cron": "0 9 * * *", "timezone": "UTC" }),
        );
        let (status, rule) = app
            .request(
                &app.owner,
                "POST",
                "/api/hook-rules",
                json!({ "definition": definition }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{rule}");
        rules.push(text(&rule, "id").to_owned());
    }

    let path = format!("/api/hook-rules/{}/run", rules[0]);
    for malformed in [
        Value::Null,
        json!({}),
        json!({ "ruleId": rules[1] }),
        json!({ "ruleId": rules[0], "extra": true }),
        json!({ "ruleId": rules[0], "extra": null }),
    ] {
        let (status, refusal) = app.request(&app.owner, "POST", &path, malformed).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    }
    let admitted = async || {
        app.service
            .store
            .read(|db| {
                Ok(db.0.query_row(
                    "SELECT count(*) FROM audit WHERE action='hook_rule.run_now'",
                    [],
                    |row| row.get::<_, i64>(0),
                )?)
            })
            .await
            .unwrap()
    };

    assert_eq!(admitted().await, 0);
    let (status, result) = app
        .request(&app.owner, "POST", &path, json!({ "ruleId": rules[0] }))
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(admitted().await, 1);
}

#[tokio::test]
async fn run_now_checks_the_current_membership_before_admission() {
    let app = App::new().await;
    let member = "fixture-member";
    common::relay_fixture::allow_member(&app.service, member, MAIN_AGENT_ID).await;
    let definition = schedule_rule_definition(
        "Member's schedule",
        &json!({ "type": "clock", "cron": "0 9 * * *", "timezone": "UTC" }),
    );
    let (status, rule) = app
        .request(
            &app.member,
            "POST",
            "/api/hook-rules",
            json!({ "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    let rule_id = text(&rule, "id").to_owned();
    let path = format!("/api/hook-rules/{rule_id}/run");

    let (status, admitted) = app
        .request(&app.member, "POST", &path, json!({ "ruleId": rule_id }))
        .await;
    assert_eq!(status, StatusCode::OK, "{admitted}");

    common::relay_fixture::authority_unavailable(&app.service, true).await;
    let (status, refused) = app
        .request(&app.member, "POST", &path, json!({ "ruleId": rule_id }))
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
    common::relay_fixture::authority_unavailable(&app.service, false).await;

    // Beacon accepted a new invitation without notifying the installation. The
    // earlier request's membership confirmation is still fresh in its cache.
    common::relay_fixture::add_member(&app.service, member, "new-membership").await;
    let (status, refused) = app
        .request(&app.member, "POST", &path, json!({ "ruleId": rule_id }))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(
        text(&refused, "error").contains("creator left"),
        "{refused}"
    );
    let admitted_count: i64 = app
        .service
        .store
        .read(move |db| {
            Ok(db.0.query_row(
                "SELECT count(*) FROM audit WHERE action='hook_rule.run_now' AND json_extract(detail,'$.ruleId')=?",
                [&rule_id],
                |row| row.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(admitted_count, 1);
}

#[tokio::test]
async fn run_now_records_a_capacity_refusal() {
    let app = App::new().await;
    let definition = schedule_rule_definition(
        "Busy schedule",
        &json!({ "type": "clock", "cron": "0 9 * * *", "timezone": "UTC" }),
    );
    let (status, rule) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules",
            json!({ "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    let rule_id = text(&rule, "id").to_owned();
    let queued_rule = rule_id.clone();
    app.service
        .store
        .transaction(move |db| {
            db.0.execute(
            "WITH RECURSIVE queue(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM queue WHERE n<1000) \
             INSERT INTO hook_rule_triggerings(id,rule_id,version,event_id,event,status,cursor, \
                in_flight,actions,tool_calls,verify,created_at,updated_at) \
             SELECT 'pending-'||n,?1,1,'event-'||n,'{}','running','{}',0,0,0,0,?2,?2 FROM queue",
            params![queued_rule, now()],
        )?;
            Ok(())
        })
        .await
        .unwrap();
    let (status, refused) = app
        .request(
            &app.owner,
            "POST",
            &format!("/api/hook-rules/{rule_id}/run"),
            json!({ "ruleId": rule_id }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    let recorded: i64 =
        app.service
            .store
            .read(move |db| {
                Ok(db.0.query_row(
            "SELECT coalesce(sum(not_admitted),0) FROM hook_rule_quiet_hours WHERE rule_id=?",
            [&rule_id], |row| row.get(0),
        )?)
            })
            .await
            .unwrap();
    assert_eq!(recorded, 1);
}

#[tokio::test]
async fn clock_cron_rule_catches_up_once_guards_overlap_and_runs_now() {
    check_clock_overlap(None).await;
}

#[tokio::test]
async fn handler_clock_rule_skips_working_conversations_and_replays_its_guard() {
    check_clock_overlap(Some(
        r#"
        if (await cairn.ruleConversationWorking()) return
        await cairn.startAgent({prompt: 'Check inbox and summarize.'})
        if (!await cairn.ruleConversationWorking()) throw new Error('Missing turn')
        await cairn.storeValue('started', true)
    "#,
    ))
    .await;
}

#[tokio::test]
async fn handler_clock_rule_skips_working_conversations_in_the_launch() {
    // A skipped launch returns a result, and the handler continues.
    check_clock_overlap(Some(
        r#"
        const launch = await cairn.startAgent({prompt: 'Check inbox and summarize.', unlessRuleWorking: true})
        if (launch.skipped !== true && !await cairn.ruleConversationWorking()) throw new Error('Missing turn')
        await cairn.storeValue('started', launch.skipped !== true)
    "#,
    ))
    .await;
}

async fn check_clock_overlap(handler: Option<&str>) {
    let app = App::new().await;

    // 1. Preview schedule validates cron + timezone.
    let (status, preview) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules/schedule/preview",
            json!({ "cron": "0 9 * * *", "timezone": "Europe/Paris", "count": 3 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["occurrences"].as_array().unwrap().len(), 3);

    let (status, _) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules/schedule/preview",
            json!({ "cron": "not a cron", "timezone": "UTC", "count": 3 }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Keep the next automatic occurrence clear of the manual overlap checks.
    let hour = (now() / 3_600_000 + 6) % 24;
    let mut def = schedule_rule_definition(
        "Morning triage",
        &json!({ "type": "clock", "cron": format!("0 {hour} * * *"), "timezone": "UTC" }),
    );
    if let Some(code) = handler {
        app.service
            .code_mode
            .use_worker(env!("CARGO_BIN_EXE_cairn").into());
        def["handler"] = json!({ "tools": [] });
        def["steps"] = json!([]);
        def["code"] = json!(code);
    }
    let (status, created) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules",
            json!({ "definition": def }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let rule_id = text(&created, "id").to_owned();
    assert!(created["nextRun"].as_i64().is_some());
    assert_eq!(created["allowed"]["runNow"], true);

    // Simulate two missed occurrences and catch up only once.
    let missed = created["nextRun"].as_i64().unwrap() - 2 * 86_400_000;
    let rule_id_db = rule_id.clone();
    app.service
        .store
        .transaction(move |db| {
            db.0.execute(
                "UPDATE hook_rule_schedules SET next_run=?1 WHERE rule_id=?2",
                params![missed, rule_id_db],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    // Tick the rules engine: should emit exactly ONE catch-up triggering and start 1 conversation.
    app.wait_for_clock_admission(&rule_id, missed).await;
    if handler.is_some() {
        let rule = rule_id.clone();
        let started: bool = app.service.store.read(move |db| {
            Ok(db.0.query_row(
                "SELECT EXISTS(SELECT 1 FROM hook_rule_values WHERE rule_id=? AND name='started' AND value='true')",
                [rule],
                |row| row.get(0),
            )?)
        }).await.unwrap();
        assert!(started);
    }

    let (status, chats) = app
        .request(&app.owner, "GET", "/api/chats", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    let started: Vec<&Value> = chats
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["originRule"]["ruleId"] == rule_id)
        .collect();
    assert_eq!(
        started.len(),
        1,
        "single catch-up must start 1 chat: {chats}"
    );
    assert_eq!(started[0]["originRule"]["ruleName"], "Morning triage");
    assert_eq!(started[0]["originRule"]["schedule"], true);
    let first_chat_id = text(started[0], "id").to_owned();
    let first_chat_for_depth = first_chat_id.clone();
    let depth: u32 = app
        .service
        .store
        .read(move |db| {
            Ok(db.0.query_row(
                "SELECT depth FROM hook_rule_chain_depths WHERE chat_id=?",
                [&first_chat_for_depth],
                |row| row.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(depth, 1);

    // Next run was advanced into the future (> now).
    let (status, detail) = app
        .request(
            &app.owner,
            "GET",
            &format!("/api/hook-rules/{rule_id}"),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(detail["nextRun"].as_i64().unwrap() > now());

    // 4. Member cannot trigger someone else's rule with run_now.
    let (status, _) = app
        .request(
            &app.member,
            "POST",
            &format!("/api/hook-rules/{rule_id}/run"),
            json!({ "ruleId": rule_id }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let run_now_and_count = async || {
        let (status, triggering) = app
            .request(
                &app.owner,
                "POST",
                &format!("/api/hook-rules/{rule_id}/run"),
                json!({ "ruleId": rule_id }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{triggering}");
        cairn_installation::rules::engine::tick(&app.service)
            .await
            .unwrap();
        let (status, chats) = app
            .request(&app.owner, "GET", "/api/chats", Value::Null)
            .await;
        assert_eq!(status, StatusCode::OK, "{chats}");
        chats
            .as_array()
            .unwrap()
            .iter()
            .filter(|chat| chat["originRule"]["ruleId"] == rule_id)
            .count()
    };

    // Runnable input blocks overlap. Only the third consecutive skip warns.
    let path = format!("/api/hook-rules/{rule_id}");
    for attempt in 1..=3 {
        assert_eq!(run_now_and_count().await, 1);
        let (_, detail) = app.request(&app.owner, "GET", &path, Value::Null).await;
        assert_eq!(detail["blocks"], json!([]));
        assert!(detail["nextRun"].is_number());
        if attempt < 3 {
            assert!(detail.get("repeatedOverlap").is_none());
        } else {
            assert_eq!(detail["repeatedOverlap"]["conversationId"], first_chat_id);
        }
    }

    let history_path = format!("{path}/triggerings");
    for (who, visible) in [(&app.owner, true), (&app.member, false)] {
        let (_, history) = app.request(who, "GET", &history_path, Value::Null).await;
        let entries = history["triggerings"].as_array().unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(history["withoutEffect"], 0);
        let expected = if visible {
            json!({ "conversationId": first_chat_id })
        } else {
            json!({})
        };
        for entry in &entries[..3] {
            assert_eq!(entry["overlap"], expected);
        }
        let detail_path = format!("/api/hook-rule-triggerings/{}", text(&entries[0], "id"));
        let (_, detail) = app.request(who, "GET", &detail_path, Value::Null).await;
        assert_eq!(detail["overlap"], expected);
        if !visible {
            assert!(!detail.to_string().contains(&first_chat_id));
            let (_, rule) = app.request(who, "GET", &path, Value::Null).await;
            assert_eq!(rule["repeatedOverlap"], expected);
        }
    }
    let continues = handler.is_some_and(|code| code.contains("unlessRuleWorking"));

    // The calendar tells a launch that was skipped from one that ran, and a skip never hides
    // how the last real run ended. A handler that went on to store a value did act.
    let (_, period) = app
        .request(
            &app.owner,
            "GET",
            &format!(
                "/api/hook-rules/runs?from={}&to={}",
                now() - 3_600_000,
                now() + 60_000
            ),
            Value::Null,
        )
        .await;
    let runs = period["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 4);
    let skipped = runs.iter().filter(|run| run["skipped"] == true).count();
    assert_eq!(skipped, if continues { 0 } else { 3 }, "{period}");
    if !continues {
        let launched = runs.iter().find(|run| run["skipped"] == false).unwrap();
        assert_eq!(period["latest"], json!([launched]));
    }
    if continues {
        let rule = rule_id.clone();
        let started: String = app
            .service
            .store
            .read(move |db| {
                Ok(db.0.query_row(
                    "SELECT value FROM hook_rule_values WHERE rule_id=? AND name='started'",
                    [rule],
                    |row| row.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(started, "false", "the skipped launch continues the handler");
    }

    app.service.chat_pause(&first_chat_id, true).await.unwrap();
    let (_, paused) = app.request(&app.owner, "GET", &path, Value::Null).await;
    assert!(paused.get("repeatedOverlap").is_none());

    // 6. Once the first conversation finishes its turn — even with an unanswered pending
    //    question — RuleConversationWorking is false, so run_now starts a second chat!
    let first_chat_db = first_chat_id.clone();
    app.service
        .store
        .transaction(move |db| {
            db.0.execute(
                "UPDATE chat_messages SET status='delivered' WHERE chat_id=?1",
                [&first_chat_db],
            )?;
            db.add_run_fixture(
                &json!({
                    "chatId": first_chat_db,
                    "status": "succeeded",
                    "createdAt": now(),
                    "finishedAt": now(),
                }),
            )?;
            let wakeup = serde_json::from_value(json!({
                "id": "scheduled-review",
                "messageId": null,
                "reason": "Wait for the CI result",
                "seconds": 60,
                "createdAt": now(),
                "wakeAt": now() + 60_000,
            }))?;
            db.save_wakeup(&first_chat_db, Some(&wakeup))?;
            db.save_question(&serde_json::from_value(json!({
                "id": id(),
                "chatId": first_chat_db,
                "source": "cairn",
                "status": "pending",
                "blocking": false,
                "createdAt": now(),
                "fields": [{ "id": "f", "title": "Need input?", "mode": "single", "secret": false, "options": [] }],
            }))?)?;
            Ok(())
        })
        .await
        .unwrap();

    assert_eq!(
        run_now_and_count().await,
        1,
        "a paused wakeup still holds overlap"
    );
    app.service
        .store
        .write(move |db| db.save_wakeup(&first_chat_id, None))
        .await
        .unwrap();
    assert_eq!(
        run_now_and_count().await,
        2,
        "unanswered question must not block overlap guard once turn finished"
    );
}

#[tokio::test]
async fn a_clock_brief_at_the_maximum_length_can_be_edited_and_duplicated() {
    let app = App::new().await;
    let mut definition = schedule_rule_definition(
        "Preserve the full brief",
        &json!({ "type": "clock", "cron": "0 9 * * *", "timezone": "UTC" }),
    );
    let prompt = "🗒".repeat(50_000);
    definition["steps"][0]["then"][0]["action"]["prompt"]["value"] = prompt.clone().into();
    let (status, created) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules",
            json!({ "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "Could not save the full brief");
    let rule = text(&created, "id");
    definition["description"] = "Edited description".into();
    let (status, validation) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules/validate",
            json!({ "ruleId": rule, "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{validation}");
    assert_eq!(validation["problems"], json!([]), "{validation}");
    let (status, edited) = app
        .request(
            &app.owner,
            "PUT",
            &format!("/api/hook-rules/{rule}"),
            json!({ "ruleId": rule, "revision": created["revision"], "definition": definition }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "Could not edit the full brief");
    assert_eq!(
        edited["definition"]["steps"][0]["then"][0]["action"]["prompt"]["value"],
        prompt
    );
    let (status, copied) = app
        .request(
            &app.owner,
            "POST",
            &format!("/api/hook-rules/{rule}/duplicate"),
            json!({ "ruleId": rule }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "Could not duplicate the full brief");
    assert_eq!(
        copied["definition"]["steps"][0]["then"][0]["action"]["prompt"]["value"],
        prompt
    );
}

#[tokio::test]
async fn clock_single_date_fires_once_and_never_repeats() {
    let app = App::new().await;
    let target = now() + 60_000;
    let ambiguous = schedule_rule_definition(
        "Invalid clock",
        &json!({ "type": "clock", "cron": "   ", "at": target, "timezone": "UTC" }),
    );
    let (status, _) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules",
            json!({ "definition": ambiguous }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let mut def = schedule_rule_definition(
        "One-shot deploy check",
        &json!({ "type": "clock", "at": target, "timezone": "UTC" }),
    );
    def["steps"][0]["then"][0]["action"]["prompt"]["value"] = "/clear is part of my brief".into();
    let (status, created) = app
        .request(
            &app.owner,
            "POST",
            "/api/hook-rules",
            json!({ "definition": def }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let rule_id = text(&created, "id").to_owned();
    assert_eq!(created["nextRun"], target);

    // Move next_run into the past so it is due now.
    let due = now() - 1000;
    let rule_id_db = rule_id.clone();
    app.service
        .store
        .transaction(move |db| {
            db.0.execute(
                "UPDATE hook_rule_schedules SET next_run=?1 WHERE rule_id=?2",
                params![due, rule_id_db],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    app.wait_for_clock_admission(&rule_id, due).await;

    let (_, detail) = app
        .request(
            &app.owner,
            "GET",
            &format!("/api/hook-rules/{rule_id}"),
            Value::Null,
        )
        .await;
    assert!(
        detail["nextRun"].is_null(),
        "one-shot must clear nextRun after firing: {detail}"
    );
    let (_, chats) = app
        .request(&app.owner, "GET", "/api/chats", Value::Null)
        .await;
    let started: Vec<&Value> = chats
        .as_array()
        .unwrap()
        .iter()
        .filter(|chat| chat["originRule"]["ruleId"] == rule_id)
        .collect();
    assert_eq!(started.len(), 1);
    let chat = text(started[0], "id");
    app.service
        .chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let detail = app.service.chat_detail(chat).await.unwrap();
    assert_eq!(
        detail["execution"]["chatExecution"]["text"],
        "Task brief:\n/clear is part of my brief"
    );
}

#[test]
fn report_outcome_rejects_needs_input_and_accepts_completed_or_blocked() {
    let schema = cairn_installation::outcome::tool()["inputSchema"].clone();
    assert!(!jsonschema::is_valid(
        &schema,
        &json!({
            "status": "needs_input",
            "reason": "Need user input",
            "evidence": ["asked"],
        }),
    ));
    assert!(jsonschema::is_valid(
        &schema,
        &json!({
            "status": "blocked",
            "reason": "Missing deployment token.",
            "evidence": ["401 from deploy API"],
        }),
    ));
    assert!(jsonschema::is_valid(
        &schema,
        &json!({
            "status": "completed",
            "reason": "All checks passed.",
            "evidence": ["cargo test ok"],
        }),
    ));
}

#[tokio::test]
async fn automatic_clock_admission_requires_live_beacon_authority_for_all_owner_versions() {
    let app = App::new().await;
    let scheduled = now() - 3_600_000;
    let mut rules = Vec::new();
    for source in ["app", "publicMcp"] {
        let definition = schedule_rule_definition(
            "Scheduled review",
            &json!({ "type": "clock", "cron": "*/5 * * * *", "timezone": "UTC" }),
        );
        let (status, rule) = app
            .request(
                &app.owner,
                "POST",
                "/api/hook-rules",
                json!({ "definition": definition }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{rule}");
        let rule_id = text(&rule, "id").to_owned();
        rules.push(rule_id.clone());
        app.service
            .store
            .transaction(move |db| {
                db.0.execute(
                    "UPDATE hook_rule_schedules SET next_run=?1 WHERE rule_id=?2",
                    params![scheduled, rule_id],
                )?;
                db.0.execute(
                    "UPDATE hook_rule_versions SET source=?1 WHERE rule_id=?2",
                    params![source, rule_id],
                )?;
                Ok(())
            })
            .await
            .unwrap();
    }

    let contacted = Arc::new(tokio::sync::Notify::new());
    let revoke = Arc::new(tokio::sync::Notify::new());
    let route = axum::routing::get({
        let contacted = contacted.clone();
        let revoke = revoke.clone();
        move || async move {
            contacted.notify_one();
            revoke.notified().await;
            StatusCode::UNAUTHORIZED
        }
    });
    let (origin, beacon) =
        common::serve_locally(Router::new().route("/api/relay/{installation}/task-authors", route))
            .await;
    let identity = app
        .service
        .config
        .data_dir
        .join("installation-relay/identity.json");
    std::fs::write(
        &identity,
        json!({ "origin": origin, "installationId": id(), "token": "fixture-only" }).to_string(),
    )
    .unwrap();

    let bound = std::time::Duration::from_secs(3);
    tokio::time::timeout(bound, cairn_installation::rules::engine::tick(&app.service))
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(bound, contacted.notified())
        .await
        .unwrap();
    revoke.notify_one();
    for rule in rules {
        let (status, detail) = app
            .request(
                &app.owner,
                "GET",
                &format!("/api/hook-rules/{rule}"),
                Value::Null,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["nextRun"], scheduled);
    }
    let (_, chats) = app
        .request(&app.owner, "GET", "/api/chats", Value::Null)
        .await;
    assert!(chats.as_array().unwrap().is_empty());
    beacon.abort();
}
