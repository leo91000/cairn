//! Trying a rule on events it did not receive: what it would do, without doing it.
// The helpers below nest JSON literals, which read better by value.
#![allow(clippy::needless_pass_by_value)]

use crate::{common, fixture, hooks};
use axum::http::StatusCode;
use cairn_installation::{
    config::{MAIN_AGENT_ID, now},
    rules::engine,
    validation::text,
};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

use common::agent_fixture::AgentFixture;
use fixture::Fixture;
use hooks::{MEMBER, OWNER, granted, queue_on};

/// An event its source sent `age` milliseconds ago, that no rule listened to.
async fn keep(f: &Fixture, external: &str, age: i64, payload: Value) {
    let (instance, external) = (f.instance.clone(), external.to_owned());
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "INSERT INTO plugin_hook_samples \
                 SELECT id,revision,?2,'message',?3,?4 FROM plugin_instances WHERE id=?1",
                rusqlite::params![instance, external, payload.to_string(), now() - age],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

fn from(author: &str) -> Value {
    json!({ "channel": "support", "author": author })
}

fn definition(f: &Fixture, steps: Value) -> Value {
    json!({
        "name": "Triage",
        "description": "",
        "trigger": { "type": "plugin", "instanceId": f.instance, "hook": "message" },
        "executionAgentId": MAIN_AGENT_ID,
        "steps": steps,
        "limits": { "triggeringsPerHour": 60, "conversationsPerHour": 5 },
    })
}

fn action(id: &str, action: Value) -> Value {
    json!({ "type": "action", "id": id, "label": "", "action": action })
}

fn literal(value: Value) -> Value {
    json!({ "type": "literal", "value": value })
}

fn post(f: &Fixture) -> Value {
    json!({
        "type": "callTool", "instanceId": f.instance, "tool": "grant_probe_post",
        "input": {
            "channel": literal(json!("support")),
            "author": { "type": "template", "text": "by {{author}}" },
        },
    })
}

fn start(prompt: Value) -> Value {
    json!({ "type": "startAgent", "agentId": MAIN_AGENT_ID, "prompt": prompt })
}

fn when_alice(then: Value) -> Value {
    json!([{
        "type": "if", "id": "known",
        "condition": {
            "type": "authorIn",
            "author": { "type": "formula", "expression": "author" },
            "people": [{ "resourceType": "person", "id": "alice" }],
        },
        "then": then,
        "otherwise": [],
    }])
}

async fn attempt(f: &Fixture, account: &str, body: Value) -> (StatusCode, Value) {
    f.post(account, "/api/hook-rules/try", body).await
}

async fn tried(f: &Fixture, definition: Value) -> Value {
    let (status, output) = attempt(f, OWNER, json!({ "definition": definition })).await;
    assert_eq!(status, StatusCode::OK, "{output}");
    output
}

fn kinds(trial: &Value) -> Vec<&str> {
    let actions = trial["actions"].as_array().unwrap();
    actions.iter().map(|action| text(action, "kind")).collect()
}

async fn rows(f: &Fixture, table: &'static str) -> i64 {
    f.s.store
        .read(move |db| {
            Ok(db
                .0
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get(0)
                })?)
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn a_new_rule_shows_what_it_would_do_with_recent_events_without_doing_it() {
    let f = granted().await;
    keep(&f, "old", 60_000, from("alice")).await;
    keep(&f, "other", 30_000, from("bob")).await;
    // The agent holds the support channel only.
    let general = json!({ "channel": "general", "author": "alice" });
    keep(&f, "general", 10_000, general).await;
    keep(&f, "expired", 8 * 86_400_000, from("alice")).await;

    let conversations = rows(&f, "conversations").await;
    let prompt = json!({ "type": "template", "text": "Help {{author}}" });
    let output = tried(
        &f,
        definition(&f, when_alice(json!([action("begin", start(prompt))]))),
    )
    .await;
    assert_eq!(output["withheld"], 1, "{output}");
    assert_eq!(output["truncated"], false);
    let trials = output["trials"].as_array().unwrap();
    assert_eq!(trials.len(), 2, "{output}");
    assert_eq!(trials[0]["event"]["payload"], from("bob"));
    assert_eq!(trials[0]["outcome"], "nothing");
    assert_eq!(trials[0]["actions"], json!([]));

    assert_eq!(trials[1]["event"]["payload"], from("alice"));
    assert_eq!(trials[1]["source"], "recent");
    assert_eq!(trials[1]["outcome"], "acts");
    assert_eq!(trials[1]["continues"], false);
    let begin = &trials[1]["actions"][0];
    assert_eq!(begin["kind"], "startAgent");
    assert_eq!(begin["agentId"], MAIN_AGENT_ID);
    assert_eq!(begin["input"]["prompt"], "Help alice");

    assert_eq!(rows(&f, "conversations").await, conversations);
    assert_eq!(rows(&f, "hook_rule_triggerings").await, 0);
}

#[tokio::test]
async fn a_trial_goes_on_after_known_results_and_stops_where_a_real_one_decides() {
    let f = granted().await;
    keep(&f, "one", 1000, from("alice")).await;
    let remember = json!({
        "type": "storeValue", "scope": "rule", "name": "last",
        "value": { "type": "formula", "expression": "author" },
    });
    let steps = |prompt: Value| {
        definition(
            &f,
            json!([
                action("remember", remember.clone()),
                action(
                    "pause",
                    json!({ "type": "wait", "seconds": literal(json!(60)) })
                ),
                action("post", post(&f)),
                action("begin", start(prompt)),
            ]),
        )
    };
    let output = tried(&f, steps(literal(json!("Go")))).await;
    let trial = &output["trials"][0];
    assert_eq!(
        kinds(trial),
        ["storeValue", "wait", "callTool", "startAgent"],
        "{output}"
    );
    assert_eq!(trial["continues"], false);

    let reply = json!({ "type": "template", "text": "Answer {{steps.post.id}}" });
    let output = tried(&f, steps(reply)).await;
    let trial = &output["trials"][0];
    assert_eq!(kinds(trial), ["storeValue", "wait", "callTool"], "{output}");
    assert_eq!(trial["continues"], true);
    assert_eq!(trial["actions"][2]["tool"], "grant_probe_post");
    assert_eq!(trial["actions"][2]["input"]["author"], "by alice");
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
    assert_eq!(rows(&f, "hook_rule_values").await, 0);

    // What does not read the result still runs before the trial stops.
    let decided = |expression: &str| {
        definition(
            &f,
            json!([
                action("post", post(&f)),
                action("notify", post(&f)),
                {
                    "type": "if", "id": "answered",
                    "condition": { "type": "formula", "expression": expression },
                    "then": [action("begin", start(literal(json!("Go"))))],
                    "otherwise": [],
                },
            ]),
        )
    };
    for expression in ["steps.post.ok", "toJson(steps).contains('cairn')"] {
        let output = tried(&f, decided(expression)).await;
        let trial = &output["trials"][0];
        assert_eq!(kinds(trial), ["callTool", "callTool"], "{output}");
        assert_eq!(trial["continues"], true);
    }

    let broken = json!({ "type": "formula", "expression": "author + 1" });
    let output = tried(&f, definition(&f, json!([action("begin", start(broken))]))).await;
    assert_eq!(output["trials"][0]["outcome"], "failed", "{output}");
    assert!(output["trials"][0]["error"].is_string());

    // What the engine would refuse once evaluated fails here too.
    let instant = json!({ "type": "wait", "seconds": { "type": "formula", "expression": "0" } });
    let steps = json!([
        action("pause", instant),
        action("begin", start(literal(json!("Go"))))
    ]);
    let output = tried(&f, definition(&f, steps)).await;
    assert_eq!(output["trials"][0]["outcome"], "failed", "{output}");
    assert_eq!(kinds(&output["trials"][0]), ["wait"]);

    let blank = action("begin", start(literal(json!(" "))));
    let output = tried(&f, definition(&f, json!([blank]))).await;
    assert_eq!(output["trials"][0]["outcome"], "failed", "{output}");
    assert_eq!(output["trials"][0]["error"], "The prompt is empty.");

    // Whether the first conversation still works is not known.
    let mut alone = start(literal(json!("Go")));
    alone["unlessRuleWorking"] = json!(true);
    let steps = json!([
        action("first", start(literal(json!("Go")))),
        action("second", alone)
    ]);
    let output = tried(&f, definition(&f, steps)).await;
    assert_eq!(kinds(&output["trials"][0]), ["startAgent"], "{output}");
    assert_eq!(output["trials"][0]["continues"], true);
}

#[tokio::test]
async fn an_input_its_tool_does_not_take_fails_in_a_trial_too() {
    let f = granted().await;
    keep(&f, "one", 1000, from("alice")).await;
    // Only known once it is evaluated: a rule cannot be saved with a wrong literal.
    let mut wrong = post(&f);
    wrong["input"]["channel"] = json!({ "type": "formula", "expression": "author == 'alice'" });
    let output = tried(&f, definition(&f, json!([action("post", wrong)]))).await;
    let trial = &output["trials"][0];
    assert_eq!(trial["outcome"], "failed", "{output}");
    assert!(text(trial, "error").contains("does not fit"), "{output}");
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_rule_that_examines_too_many_authors_fails_in_a_trial_too() {
    let f = granted().await;
    keep(&f, "one", 1000, from("alice")).await;
    for (count, outcome) in [(20, "acts"), (21, "failed")] {
        let authors: Vec<_> = (1..=count).collect();
        let steps = json!([
            {
                "type": "forEach", "id": "each", "itemName": "person",
                "items": { "type": "formula", "expression": format!("{authors:?}") },
                "body": [{
                    "type": "if", "id": "allowed",
                    "condition": {
                        "type": "authorQuota",
                        "author": { "type": "formula", "expression": "person" },
                        "limit": 2, "windowMinutes": 60,
                    },
                    "then": [], "otherwise": [],
                }],
            },
            action("post", post(&f)),
        ]);
        let output = tried(&f, definition(&f, steps)).await;
        let trial = &output["trials"][0];
        assert_eq!(trial["outcome"], outcome, "{output}");
        assert_eq!(
            text(trial, "error").contains("more than 20 authors"),
            count > 20,
            "{output}"
        );
    }
}

#[tokio::test]
async fn a_rule_written_as_code_is_tried_with_its_real_values() {
    let f = granted().await;
    f.s.code_mode.use_worker(env!("CARGO_BIN_EXE_cairn").into());
    keep(&f, "one", 2000, from("alice")).await;
    keep(&f, "two", 1000, from("bob")).await;
    let mut definition = definition(&f, json!([]));
    definition["handler"] = json!({
        "tools": [{ "instanceId": f.instance, "tool": "grant_probe_post" }],
        "startAgentId": MAIN_AGENT_ID,
    });
    definition["code"] = json!(format!(
        "if (payload.author !== 'alice' || values.muted) return;\n\
         await cairn.storeValue('last', payload.author);\n\
         const posted = await cairn.callTool('{}', 'grant_probe_post', {{ channel: 'support' }});\n\
         if (posted.ok) await cairn.startAgent({{ prompt: 'Follow up' }});",
        f.instance
    ));
    let output = tried(&f, definition.clone()).await;
    let trials = output["trials"].as_array().unwrap();
    assert_eq!(trials[0]["outcome"], "nothing", "{output}");
    assert_eq!(trials[1]["outcome"], "acts");
    assert_eq!(trials[1]["actions"].as_array().unwrap().len(), 2);
    assert_eq!(trials[1]["continues"], true);
    assert_eq!(f.posts.load(Ordering::SeqCst), 0);

    // A result nothing reads leaves the rest known; a caught error does not.
    for (code, expected, continues) in [
        (
            "await cairn.startAgent({ prompt: 'One' }); await cairn.startAgent({ prompt: 'Two' })",
            2,
            false,
        ),
        (
            "const one = await cairn.startAgent({ prompt: 'One' });\n\
             try { if (one.started) return } catch {}\n\
             await cairn.startAgent({ prompt: 'Two' })",
            1,
            true,
        ),
        (
            "await cairn.startAgent({ prompt: 'One' });\n\
             if (!await cairn.ruleConversationWorking()) await cairn.startAgent({ prompt: 'Two' })",
            1,
            true,
        ),
        (
            "const one = await cairn.startAgent({ prompt: 'One' });\n\
             try { one.id.trim() } catch { throw new Error('No conversation') }",
            1,
            true,
        ),
        (
            "if (Array.isArray(await cairn.startAgent({ prompt: 'One' }))) return;\n\
             await cairn.startAgent({ prompt: 'Two' })",
            1,
            true,
        ),
    ] {
        let mut other = definition.clone();
        other["code"] = json!(code);
        let output = tried(&f, other).await;
        let trial = &output["trials"][0];
        assert_eq!(kinds(trial).len(), expected, "{code}: {output}");
        assert_eq!(trial["continues"], continues, "{code}");
        assert_eq!(trial["outcome"], "acts");
    }

    // The saved rule remembers something: its edited version reads it.
    let (status, rule) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": definition, "enabled": false }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    let id = text(&rule, "id").to_owned();
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "INSERT INTO hook_rule_values VALUES(?1,'muted','true',0)",
                [id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let body = json!({ "ruleId": rule["id"], "definition": definition });
    let (status, output) = attempt(&f, OWNER, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{output}");
    assert_eq!(output["trials"][1]["outcome"], "nothing", "{output}");

    let (status, refused) = attempt(&f, MEMBER, body).await;
    assert!(status.is_client_error(), "{refused}");
    assert!(refused.get("trials").is_none());
}

#[tokio::test]
async fn a_trial_also_uses_events_the_creators_rules_received() {
    let f = granted().await;
    let steps = when_alice(json!([action("post", post(&f))]));
    let (status, rule) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": definition(&f, steps.clone()) }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    queue_on(&f, &f.instance, "received", from("alice")).await;
    engine::tick(&f.s).await.unwrap();
    assert_eq!(f.posts.load(Ordering::SeqCst), 1);

    let output = tried(&f, definition(&f, steps.clone())).await;
    assert_eq!(output["trials"].as_array().unwrap().len(), 1, "{output}");
    assert_eq!(output["trials"][0]["source"], "history");
    assert_eq!(output["trials"][0]["outcome"], "acts");

    // Several rules that received the same events leave room for the others.
    let (status, second) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": definition(&f, steps.clone()) }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    for count in 0..12 {
        let payload =
            json!({ "channel": "support", "author": "alice", "large": count.to_string() });
        queue_on(&f, &f.instance, &format!("shared-{count}"), payload).await;
    }
    for _ in 0..12 {
        engine::tick(&f.s).await.unwrap();
    }
    let posts = f.posts.load(Ordering::SeqCst);
    let output = tried(&f, definition(&f, steps.clone())).await;
    assert_eq!(output["trials"].as_array().unwrap().len(), 13, "{output}");

    // An agent of the installation has no rules of its own: it reads every triggering.
    let (status, chat) = f
        .post(OWNER, "/api/chats", json!({ "agentId": MAIN_AGENT_ID }))
        .await;
    assert_eq!(status, StatusCode::OK, "{chat}");
    let chat = text(&chat, "id");
    let (status, sent) = f
        .post(
            OWNER,
            &format!("/api/chats/{chat}/messages"),
            json!({ "id": cairn_installation::config::id(), "text": "Try my rule." }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let bearer = fixture::running_conversation(&f.s, chat).await;
    for input in [
        json!({ "definition": definition(&f, steps.clone()) }),
        json!({ "definition": definition(&f, steps.clone()), "ruleId": rule["id"] }),
    ] {
        let output = f
            .mcp("/mcp-installation", &bearer, "try_hook_rule", input)
            .await;
        let trials = &hooks::mcp_result(&output)["trials"];
        assert_eq!(trials.as_array().unwrap().len(), 13, "{output}");
        assert_eq!(trials[12]["outcome"], "acts");
    }

    // Newer events the agent may not receive never take the place of those it may.
    for count in 0..20 {
        let payload = json!({ "channel": "general", "author": "alice" });
        keep(&f, &format!("hidden-{count}"), -1000, payload).await;
    }
    let output = tried(&f, definition(&f, steps.clone())).await;
    assert_eq!(output["trials"].as_array().unwrap().len(), 13, "{output}");
    assert_eq!(output["withheld"], 20);

    // Without a creator, whether a conversation exists is not known, which is not nothing.
    let lookup = json!([{
        "type": "if", "id": "known",
        "condition": {
            "type": "conversationExists",
            "key": { "type": "template", "text": "support:{{author}}" },
        },
        "then": [action("post", post(&f))],
        "otherwise": [],
    }]);
    let input = json!({ "definition": definition(&f, lookup.clone()) });
    let output = f
        .mcp("/mcp-installation", &bearer, "try_hook_rule", input)
        .await;
    let trial = &hooks::mcp_result(&output)["trials"][0];
    assert_eq!(trial["outcome"], "unknown", "{output}");
    assert_eq!(trial["continues"], true);
    let output = tried(&f, definition(&f, lookup)).await;
    assert_eq!(output["trials"][0]["outcome"], "nothing", "{output}");

    // Also kept from its source, it stays one event.
    keep(&f, "received", 0, from("alice")).await;
    let output = tried(&f, definition(&f, steps.clone())).await;
    assert_eq!(output["trials"].as_array().unwrap().len(), 13, "{output}");
    assert_eq!(output["trials"][0]["source"], "recent");
    assert_eq!(f.posts.load(Ordering::SeqCst), posts);

    // Other events that say the same are not that one.
    for again in ["again", "once more"] {
        queue_on(&f, &f.instance, again, from("alice")).await;
        engine::tick(&f.s).await.unwrap();
    }
    let output = tried(&f, definition(&f, steps)).await;
    assert_eq!(output["trials"].as_array().unwrap().len(), 15, "{output}");

    // Nor do those another rule received in a channel this agent may not read.
    let (rule, instance) = (text(&second, "id").to_owned(), f.instance.clone());
    f.s.store
        .transaction(move |db| {
            for count in 0..20 {
                let event = json!({
                    "id": format!("elsewhere-{count}"), "hook": "message", "instanceId": instance,
                    "payload": {
                        "channel": "general", "author": "alice", "large": count.to_string(),
                    },
                    "receivedAt": now() + 1000, "payloadFields": [],
                });
                db.0.execute(
                    "INSERT INTO hook_rule_triggerings(id,rule_id,version,event_id,event,status,cursor,\
                     in_flight,actions,tool_calls,verify,created_at,updated_at,finished_at,recorded_bytes) \
                     VALUES(?1,?2,1,?1,?3,'completed','{}',0,0,0,0,?4,?4,?4,0)",
                    rusqlite::params![
                        cairn_installation::config::id(),
                        rule,
                        event.to_string(),
                        now() + 1000,
                    ],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let output = tried(
        &f,
        definition(&f, when_alice(json!([action("post", post(&f))]))),
    )
    .await;
    assert_eq!(output["trials"].as_array().unwrap().len(), 15, "{output}");
    assert_eq!(output["withheld"], 40);
}

#[tokio::test]
async fn a_schedule_is_tried_on_its_next_occurrences() {
    let f = granted().await;
    let mut schedule = definition(
        &f,
        json!([action(
            "begin",
            start(json!({ "type": "template", "text": "Report for {{payload.scheduledAt}}" }))
        )]),
    );
    schedule["trigger"] = json!({ "type": "clock", "cron": "0 9 * * *", "timezone": "UTC" });
    let output = tried(&f, schedule.clone()).await;
    let trials = output["trials"].as_array().unwrap();
    assert_eq!(trials.len(), 3, "{output}");
    assert!(trials.iter().all(|trial| trial["source"] == "upcoming"));
    let prompt = text(&trials[0]["actions"][0]["input"], "prompt");
    assert!(prompt.contains("T09:00:00"), "{prompt}");
    assert!(trials[0]["event"]["receivedAt"].as_i64() < trials[1]["event"]["receivedAt"].as_i64());

    schedule["trigger"]["cron"] = json!("never");
    let (status, refused) = attempt(&f, OWNER, json!({ "definition": schedule })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        text(&refused, "error").starts_with("Fix this rule before trying it"),
        "{refused}"
    );
}

#[tokio::test]
async fn an_event_of_a_conversation_the_creator_may_no_longer_use_is_withheld() {
    let f = granted().await;
    let mut definition = definition(&f, json!([action("begin", start(literal(json!("Go"))))]));
    definition["trigger"] = json!({ "type": "cairn", "hook": "replyReady" });
    common::relay_fixture::allow_member(&f.s, MEMBER, MAIN_AGENT_ID).await;
    let mut rules = Vec::new();
    for account in [OWNER, MEMBER] {
        let body = json!({ "definition": definition, "enabled": false });
        let (status, rule) = f.post(account, "/api/hook-rules", body).await;
        assert_eq!(status, StatusCode::OK, "{rule}");
        rules.push(text(&rule, "id").to_owned());
    }
    // An agent created later is the owner's alone.
    let private =
        f.s.agent_fixture(json!({ "name": "Private" }), None)
            .await
            .unwrap();
    let mut chats = Vec::new();
    for agent in [MAIN_AGENT_ID, text(&private, "id")] {
        let (status, chat) = f
            .post(OWNER, "/api/chats", json!({ "agentId": agent }))
            .await;
        assert_eq!(status, StatusCode::OK, "{chat}");
        chats.push(text(&chat, "id").to_owned());
    }
    let chat = chats[0].clone();
    f.s.store
        .transaction(move |db| {
            let events = [("kept", chats[0].as_str()), ("private", &chats[1]), ("gone", "gone")];
            for (rule, (external, chat)) in rules
                .iter()
                .flat_map(|rule| events.map(|event| (rule, event)))
            {
                let event = json!({
                    "id": external, "hook": "replyReady", "instanceId": null,
                    "payload": { "text": external }, "receivedAt": now(), "payloadFields": [],
                    "cairn": { "conversationId": chat, "depth": 0 },
                });
                db.0.execute(
                    "INSERT INTO hook_rule_triggerings(id,rule_id,version,event_id,event,status,cursor,\
                     in_flight,actions,tool_calls,verify,created_at,updated_at,finished_at,recorded_bytes) \
                     VALUES(?1,?2,1,?3,?4,'completed','{}',0,0,0,0,?5,?5,?5,0)",
                    rusqlite::params![
                        cairn_installation::config::id(),
                        rule,
                        external,
                        event.to_string(),
                        now(),
                    ],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();

    let shown = |output: &Value| {
        let trials = output["trials"].as_array().unwrap();
        let mut shown: Vec<_> = trials
            .iter()
            .map(|trial| text(&trial["event"]["payload"], "text").to_owned())
            .collect();
        shown.sort();
        shown
    };
    let output = tried(&f, definition.clone()).await;
    assert_eq!(output["withheld"], 1, "{output}");
    assert_eq!(shown(&output), ["kept", "private"]);
    let body = json!({ "definition": definition.clone() });
    let (status, output) = attempt(&f, MEMBER, body).await;
    assert_eq!(status, StatusCode::OK, "{output}");
    assert_eq!(output["withheld"], 2, "{output}");
    assert_eq!(shown(&output), ["kept"]);

    // An agent of the installation has no creator, and reads no more of what is gone.
    let (status, sent) = f
        .post(
            OWNER,
            &format!("/api/chats/{chat}/messages"),
            json!({ "id": cairn_installation::config::id(), "text": "Try my rule." }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let bearer = fixture::running_conversation(&f.s, &chat).await;
    let input = json!({ "definition": definition });
    let output = f
        .mcp("/mcp-installation", &bearer, "try_hook_rule", input)
        .await;
    let output = hooks::mcp_result(&output);
    assert_eq!(output["withheld"], 1, "{output}");
    assert_eq!(shown(output), ["kept", "private"]);
}

/// A conversation of the owner bound to `key`, as a rule leaves it.
async fn bind(f: &Fixture, key: &'static str, paused: bool) -> String {
    let (status, chat) = f
        .post(OWNER, "/api/chats", json!({ "agentId": MAIN_AGENT_ID }))
        .await;
    assert_eq!(status, StatusCode::OK, "{chat}");
    let chat = text(&chat, "id").to_owned();
    let bound = chat.clone();
    f.s.store
        .transaction(move |db| {
            let creator: String = db.0.query_row(
                "SELECT creator_account_id FROM hook_rules LIMIT 1",
                [],
                |row| row.get(0),
            )?;
            db.0.execute(
                "INSERT INTO hook_rule_conversations(chat_id,creator_account_id,key,agent_id,rule_id,origin,created_at) \
                 VALUES(?1,?2,?3,?4,'earlier','{}',1)",
                rusqlite::params![bound, creator, key, MAIN_AGENT_ID],
            )?;
            db.0.execute(
                "INSERT INTO hook_rule_conversation_deliveries VALUES(?1,'seen',1)",
                [&bound],
            )?;
            db.0.execute(
                "UPDATE conversations SET paused=?2 WHERE id=?1",
                rusqlite::params![bound, paused],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    chat
}

#[tokio::test]
async fn an_action_its_conversation_would_refuse_fails_in_a_trial_too() {
    let f = granted().await;
    keep(&f, "one", 1000, from("alice")).await;
    // The rule gives its creator's account to `bind`.
    let (status, rule) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": definition(&f, json!([action("post", post(&f))])), "enabled": false }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    let open = bind(&f, "open", false).await;
    let held = bind(&f, "held", true).await;
    bind(&f, "  ", false).await;

    let begin = |key: &str, extra: Value| {
        let mut start = start(literal(json!("Go")));
        start["key"] = literal(json!(key));
        for (name, value) in extra.as_object().unwrap() {
            start[name] = value.clone();
        }
        start
    };
    let on = |kind: &str, key: &str, field: &str| {
        let mut action = json!({ "type": kind, "key": literal(json!(key)) });
        if !field.is_empty() {
            action[field] = literal(json!("Hello"));
        }
        action
    };
    let mut store = on("storeValue", "nobody", "value");
    store["scope"] = json!("conversation");
    store["name"] = json!("last");

    for (first, error) in [
        (begin("open", json!({})), "already bound"),
        (
            on("steerConversation", "nobody", "message"),
            "No conversation is bound",
        ),
        (
            on("cancelConversation", "nobody", ""),
            "No conversation is bound",
        ),
        (
            on("answerQuestion", "nobody", "answer"),
            "No conversation is bound",
        ),
        (store, "No conversation is bound"),
        (
            on("steerConversation", "held", "message"),
            "waits for a person",
        ),
        (on("answerQuestion", "held", "answer"), "waits for a person"),
        (
            on("answerQuestion", "open", "answer"),
            "no pending question",
        ),
    ] {
        let output = tried(&f, definition(&f, json!([action("first", first.clone())]))).await;
        let trial = &output["trials"][0];
        assert_eq!(trial["outcome"], "failed", "{first}: {output}");
        assert!(text(trial, "error").contains(error), "{first}: {output}");
    }

    // An answer the question would refuse fails, another one is given.
    let question = json!({
        "id": "a".repeat(64), "blocking": false,
        "fields": [{
            "id": "color", "title": "Which color?",
            "options": [{ "id": "red", "label": "Red" }, { "id": "blue", "label": "Blue" }],
        }],
    });
    f.s.question_receive(&open, question).await.unwrap();
    let answer = |answer: Value| {
        json!([action(
            "first",
            json!({ "type": "answerQuestion", "key": literal(json!("open")), "answer": literal(answer) })
        )])
    };
    for (given, outcome) in [
        (json!(" "), "failed"),
        (json!({ "color": { "selected": ["green"] } }), "failed"),
        (json!({ "color": { "selected": ["blue"] } }), "acts"),
        (json!("Blue"), "acts"),
    ] {
        let output = tried(&f, definition(&f, answer(given.clone()))).await;
        assert_eq!(output["trials"][0]["outcome"], outcome, "{given}: {output}");
    }

    let steer = json!("steer");
    for first in [
        begin("free", json!({})),
        // Any text is a key to start with.
        begin(" ", json!({})),
        on("steerConversation", "  ", "message"),
        begin("open", json!({ "ifBound": steer })),
        on("steerConversation", "open", "message"),
        on("cancelConversation", "held", ""),
    ] {
        let output = tried(&f, definition(&f, json!([action("first", first.clone())]))).await;
        assert_eq!(output["trials"][0]["outcome"], "acts", "{first}: {output}");
        assert_eq!(output["trials"][0]["error"], Value::Null);
    }

    // A start that sends nothing is no action, and its result is known.
    let again = json!({ "deduplicationKey": literal(json!("seen")) });
    let mut silent = begin("open", again.clone());
    silent["prompt"] = literal(json!(" "));
    for (first, chat) in [
        (begin("open", again), &open),
        // As in the engine, before its text is read.
        (silent, &open),
        (begin("held", json!({ "ifBound": steer })), &held),
    ] {
        let output = tried(&f, definition(&f, json!([action("first", first.clone())]))).await;
        assert_eq!(
            output["trials"][0]["outcome"], "nothing",
            "{first}: {output}"
        );

        let told = json!({ "type": "template", "text": "{{steps.first.conversationId}}" });
        let steps = json!([action("first", first), action("second", start(told))]);
        let output = tried(&f, definition(&f, steps)).await;
        let trial = &output["trials"][0];
        assert_eq!(kinds(trial), ["startAgent"], "{output}");
        assert_eq!(trial["actions"][0]["input"]["prompt"], **chat);
        assert_eq!(trial["continues"], false);
    }

    // A value remembered on a conversation changes nothing else, and is known.
    let remember = |key: &str| {
        json!({
            "type": "storeValue", "scope": "conversation", "name": "last",
            "key": literal(json!(key)), "value": literal(json!("Blue")),
        })
    };
    let steps = json!([
        action("first", remember("held")),
        action("second", on("steerConversation", "held", "message"))
    ]);
    let output = tried(&f, definition(&f, steps)).await;
    assert_eq!(output["trials"][0]["outcome"], "failed", "{output}");
    let told = json!({ "type": "template", "text": "{{steps.first}}" });
    let steps = json!([
        action("first", remember("open")),
        action("second", start(told))
    ]);
    let output = tried(&f, definition(&f, steps)).await;
    let trial = &output["trials"][0];
    assert_eq!(kinds(trial), ["storeValue", "startAgent"], "{output}");
    assert_eq!(trial["actions"][1]["input"]["prompt"], "Blue");

    // What an earlier action would change is no longer known.
    for key in ["free", " "] {
        let steps = json!([
            action("first", begin(key, json!({}))),
            action("second", on("steerConversation", key, "message"))
        ]);
        let output = tried(&f, definition(&f, steps)).await;
        assert_eq!(kinds(&output["trials"][0]).len(), 2, "{output}");
        assert_eq!(output["trials"][0]["outcome"], "acts");
    }

    // What no conversation would take is still refused.
    let payload = json!({ "channel": "support", "author": "alice", "large": "x".repeat(40_000) });
    keep(&f, "large", 0, payload).await;
    let mut large = remember("free");
    large["value"] = json!({ "type": "template", "text": "{{large}}{{large}}" });
    let oversized_key = json!({
        "type": "steerConversation",
        "key": { "type": "template", "text": "{{large}}" },
        "message": literal(json!("Hello")),
    });
    for (second, error) in [
        (large, "at most 64 KiB"),
        (oversized_key, "conversation key"),
    ] {
        let steps = json!([
            action("first", begin("free", json!({}))),
            action("second", second)
        ]);
        let output = tried(&f, definition(&f, steps)).await;
        let trial = &output["trials"][0];
        assert_eq!(trial["outcome"], "failed", "{output}");
        assert!(text(trial, "error").contains(error), "{output}");
    }
}

#[tokio::test]
async fn a_value_the_rule_has_no_room_for_fails_in_a_trial_too() {
    let f = granted().await;
    keep(&f, "one", 1000, from("alice")).await;
    let (status, rule) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({ "definition": definition(&f, json!([action("post", post(&f))])), "enabled": false }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    let id = text(&rule, "id").to_owned();
    f.s.store
        .transaction(move |db| {
            for index in 0..16 {
                db.0.execute(
                    "INSERT INTO hook_rule_values VALUES(?1,?2,?3,0)",
                    rusqlite::params![
                        id,
                        format!("value{index}"),
                        json!("x".repeat(65_000)).to_string()
                    ],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();

    for (name, outcome) in [("another", "failed"), ("value0", "acts")] {
        let store = json!({
            "type": "storeValue", "scope": "rule", "name": name,
            "value": literal(json!("y".repeat(10_000))),
        });
        let body = json!({
            "ruleId": rule["id"],
            "definition": definition(&f, json!([action("remember", store)])),
        });
        let (status, output) = attempt(&f, OWNER, body).await;
        assert_eq!(status, StatusCode::OK, "{output}");
        assert_eq!(output["trials"][0]["outcome"], outcome, "{name}");
    }

    // Together with those the rule would have remembered on the same conversation before.
    let open = bind(&f, "open", false).await;
    f.s.store
        .transaction(move |db| {
            for index in 0..4 {
                db.0.execute(
                    "INSERT INTO hook_rule_conversation_values VALUES(?1,?2,?3,0)",
                    rusqlite::params![
                        open,
                        format!("value{index}"),
                        json!("x".repeat(60_000)).to_string()
                    ],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    for (first, outcome) in [("another", "failed"), ("value0", "acts")] {
        let store = |name: &str| {
            json!({
                "type": "storeValue", "scope": "conversation", "name": name,
                "key": literal(json!("open")), "value": literal(json!("y".repeat(12_000))),
            })
        };
        let steps = json!([action("one", store(first)), action("two", store("last"))]);
        let trial = &tried(&f, definition(&f, steps)).await["trials"][0];
        assert_eq!(trial["outcome"], outcome, "{first}");
        assert_eq!(kinds(trial), ["storeValue", "storeValue"], "{first}");
    }
}
