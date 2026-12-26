//! Resolving pull request conflicts with ordinary hook rules: GitHub's own deliveries,
//! as Beacon forwards them, reach the bundled GitHub package; rules read the pull
//! requests concerned and start or steer one conversation per pull request, once per
//! pair of commits. GitHub is simulated locally and no repository is written.
use crate::common;

use axum::{body::Body, http::StatusCode};
use cairn_installation::{
    api::dispatch,
    auth::{InstallationIdentity, InstallationRole},
    config::{MAIN_AGENT_ID, now},
    http::Input,
    plugins::{connections::Connection, registry, runtime},
    rules::engine,
    service::Service,
    validation::text,
};
use common::github::Github;
use serde_json::{Value, json};
use std::sync::Arc;
use tempfile::TempDir;

const OWNER: &str = "fixture-owner";

const DELIVERIES: &str =
    include_str!("../../beacon/tests/fixtures/github/pull-request-conflicts.json");

const B1: &str = "6dcb09b5b57875f334f61aebed695e2e4193db5e";
const B2: &str = "4f0d5a6e8e3c2b1a09f8e7d6c5b4a39281706f5e";
const H1: &str = "e5bd3914e2e596debea16f433f57875b5b90bcd6";
const H2: &str = "c3d4e5f60718293a4b5c6d7e8f9012a3b4c5d6e7";
const H3: &str = "9b8a7c6d5e4f30211a2b3c4d5e6f708192a3b4c5";
const H4: &str = "d1e2f3a4b5c6d7e8f90a1b2c3d4e5f6a7b8c9d0e";
const R1: &str = "0a1b2c3d4e5f60718293a4b5c6d7e8f901234567";

struct Fixture {
    _root: TempDir,
    s: Arc<Service>,
    github: Github,
    instance: String,
}

async fn fixture() -> Fixture {
    let root = TempDir::new().unwrap();
    common::managed_codex_home(&root.path().join("home"));
    let github = Github::start(root.path()).await;
    let s = Service::new(cairn_installation::config::Config {
        runner_url: "http://runner:4311".into(),
        ..common::config(root.path())
    })
    .await
    .unwrap();
    github.attach(&s);
    common::relay_fixture::claimed(&s).await.unwrap();
    for repository in ["octo/app", "octo/private"] {
        github.respond(
            &format!("repos/{repository}"),
            &json!({ "full_name": repository }),
        );
    }
    github.respond("users/ada", &json!({ "login": "ada" }));
    let saved = common::save_plugin(
        &s,
        "github",
        &json!({
            "name": "Rules", "enabled": true, "token": "gho_rules",
            "settings": { "watchRepositories": ["octo/app", "octo/private"] },
        }),
        None,
    )
    .await
    .unwrap();
    let instance = text(&saved, "id").to_owned();
    let f = Fixture {
        _root: root,
        s,
        github,
        instance,
    };
    f.restrict_to("octo/app").await;
    f
}

impl Fixture {
    async fn grants(&self, method: &str, body: Value) -> Value {
        dispatch(
            &self.s,
            &Input {
                method: method.into(),
                path: format!("/api/agents/{MAIN_AGENT_ID}/plugin-grants"),
                query: std::collections::HashMap::default(),
                headers: axum::http::HeaderMap::default(),
                body,
                identity: Some(InstallationIdentity::trusted(
                    InstallationRole::Owner,
                    OWNER,
                )),
            },
        )
        .await
        .unwrap()
    }

    /// The execution agent holds the hooks and reads it needs, for one repository only.
    async fn restrict_to(&self, repository: &str) {
        let resources = json!([{ "resourceType": "repository", "id": repository }]);
        let contributions: Vec<Value> = [
            ("hook", "pull-request-opened"),
            ("hook", "pull-request-reopened"),
            ("hook", "pull-request-synchronized"),
            ("hook", "pull-request-base-changed"),
            ("hook", "pushed"),
            ("tool", "github_pull_request"),
            ("tool", "github_open_pull_requests"),
            ("tool", "github_my_pull_request_conflicts"),
            ("tool", "github_confirm_pull_request_conflict"),
        ]
        .into_iter()
        .map(|(kind, name)| json!({ "kind": kind, "name": name, "resources": resources }))
        .collect();
        let current = self
            .grants("GET", json!({ "agentId": MAIN_AGENT_ID }))
            .await;
        self.grants(
            "PUT",
            json!({
                "agentId": MAIN_AGENT_ID,
                "revision": current["revision"],
                "grants": [{
                    "instanceId": self.instance,
                    "access": { "type": "selected", "contributions": contributions },
                }],
                "runCredentialInstances": [],
            }),
        )
        .await;
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let app = cairn_installation::http::router(self.s.clone())
            .await
            .unwrap();
        let request = common::request(method, path)
            .extension(InstallationIdentity::trusted(
                InstallationRole::Owner,
                OWNER,
            ))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = common::send(&app, request).await;
        (response.status(), common::read_json(response).await)
    }

    async fn rule(&self, name: &str, hook: &str, steps: Value) -> String {
        let (status, rule) = self
            .call(
                "POST",
                "/api/hook-rules",
                json!({ "definition": {
                    "name": name,
                    "trigger": { "type": "plugin", "instanceId": self.instance, "hook": hook },
                    "executionAgentId": MAIN_AGENT_ID,
                    "steps": steps,
                    "limits": { "triggeringsPerHour": 60, "conversationsPerHour": 10 },
                } }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{rule}");
        text(&rule, "id").to_owned()
    }

    async fn clock_rule(&self, steps: Value) -> String {
        self.clock_rule_with_budget(steps, 10).await
    }

    async fn clock_rule_with_budget(&self, steps: Value, triggerings: usize) -> String {
        let (status, rule) = self
            .call(
                "POST",
                "/api/hook-rules",
                json!({ "definition": {
                    "name": "Scan my pull requests each half hour",
                    "trigger": { "type": "clock", "at": now() + 3_600_000, "timezone": "UTC" },
                    "executionAgentId": MAIN_AGENT_ID,
                    "steps": steps,
                    "limits": { "triggeringsPerHour": triggerings, "conversationsPerHour": 40 },
                } }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{rule}");
        text(&rule, "id").to_owned()
    }

    async fn run_clock(&self, rule: &str) {
        let (status, receipt) = self
            .call(
                "POST",
                &format!("/api/hook-rules/{rule}/run"),
                json!({ "ruleId": rule }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{receipt}");
        self.settle().await;
    }

    async fn allow_account_scan(&self) {
        let current = self
            .grants("GET", json!({ "agentId": MAIN_AGENT_ID }))
            .await;
        self.grants(
            "PUT",
            json!({
                "agentId": MAIN_AGENT_ID,
                "revision": current["revision"],
                "grants": [{
                    "instanceId": self.instance,
                    "access": { "type": "selected", "contributions": [
                        { "kind": "tool", "name": "github_my_pull_request_conflicts", "resources": [] },
                        { "kind": "tool", "name": "github_confirm_pull_request_conflict", "resources": [] },
                    ] },
                }],
                "runCredentialInstances": [],
            }),
        )
        .await;
    }

    /// Installs the GitHub package's pull request conflict template for `ada`, and
    /// returns its rules by hook.
    async fn install_reference(&self) -> std::collections::BTreeMap<String, String> {
        let (status, installed) = self
            .call(
                "POST",
                "/api/hook-rules/templates/install",
                json!({
                    "instanceId": self.instance,
                    "template": "pull-request-conflicts",
                    "parameters": {
                        "agent": MAIN_AGENT_ID,
                        "people": [{ "resourceType": "person", "id": "ada" }],
                        "settle": 1,
                    },
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{installed}");
        let rules: std::collections::BTreeMap<_, _> = installed["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|rule| {
                assert_eq!(rule["blocks"], json!([]), "{rule}");
                (
                    text(&rule["definition"]["trigger"], "hook").to_owned(),
                    text(rule, "id").to_owned(),
                )
            })
            .collect();
        assert_eq!(rules.len(), 5, "{installed}");
        rules
    }

    async fn connection(&self) -> Connection {
        self.s
            .store
            .plugin_instance(&self.instance)
            .await
            .unwrap()
            .unwrap()
    }

    /// Delivers what Beacon forwarded for these fixture deliveries, as one relay batch,
    /// and lets the package turn them into hooks.
    async fn deliver(&self, session: &mut cairn_plugin_host::Session, notes: &[&str]) {
        let connection = self.connection().await;
        let fixture: Value = serde_json::from_str(DELIVERIES).unwrap();
        for note in notes {
            let delivery = fixture["deliveries"]
                .as_array()
                .unwrap()
                .iter()
                .find(|delivery| delivery["note"] == *note)
                .unwrap_or_else(|| panic!("no delivery {note}"));
            let mut payload = delivery["forwarded"].clone();
            assert!(payload.is_object(), "Beacon forwards no hook for {note}");
            payload["receivedAt"] = json!(1_796_600_000);
            common::provider_event(
                &self.s.store,
                &connection,
                "provider-webhook",
                json!({
                    "id": format!("github:{}", text(delivery, "id")),
                    "name": delivery["name"],
                    "repository": delivery["body"]["repository"]["full_name"],
                    "payload": payload,
                }),
            )
            .await;
        }
        runtime::pump(&self.s, &connection, session).await.unwrap();
    }

    async fn session(&self) -> cairn_plugin_host::Session {
        let connection = self.connection().await;
        let package = registry::active(&self.s, "github").await.unwrap();
        let worker = std::path::PathBuf::from(env!("CARGO_BIN_EXE_cairn"));
        let mut session = self
            .s
            .plugins
            .host
            .start(&worker, &package.manifest, &package.source)
            .await
            .unwrap();
        runtime::begin(&self.s, &connection, &mut session)
            .await
            .unwrap();
        session
    }

    async fn conversations(&self) -> Vec<(String, String)> {
        self.s
            .store
            .read(|db| {
                Ok(db
                    .0
                    .prepare(
                        "SELECT key,chat_id FROM hook_rule_conversations WHERE key IS NOT NULL ORDER BY key",
                    )?
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await
            .unwrap()
    }

    async fn messages(&self, chat: &str) -> Vec<String> {
        let detail = self.s.chat_detail(chat).await.unwrap();
        detail["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| text(message, "text").to_owned())
            .collect()
    }

    async fn triggerings(&self, rule: &str) -> Vec<Value> {
        let (status, listed) = self
            .call(
                "GET",
                &format!("/api/hook-rules/{rule}/triggerings"),
                Value::Null,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let mut details = Vec::new();
        for triggering in listed["triggerings"].as_array().unwrap() {
            let (_, detail) = self
                .call(
                    "GET",
                    &format!("/api/hook-rule-triggerings/{}", text(triggering, "id")),
                    Value::Null,
                )
                .await;
            details.push(detail);
        }
        details
    }

    /// Runs the rules, then those whose wait ended, as the engine's own clock would.
    async fn settle(&self) {
        engine::tick(&self.s).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        engine::tick(&self.s).await.unwrap();
    }

    fn reads(&self, owner_name: &str) -> usize {
        self.github
            .calls()
            .iter()
            .filter(|call| {
                call["path"] == "graphql"
                    && format!(
                        "{}/{}",
                        text(&call["body"]["variables"], "owner"),
                        text(&call["body"]["variables"], "name")
                    ) == owner_name
            })
            .count()
    }
}

#[tokio::test]
async fn scheduled_scan_finds_own_conflicts_across_pages_without_webhooks() {
    let f = fixture().await;
    let clock_rule = f
        .clock_rule(with_instance(
            json!([
                { "type": "action", "id": "scan", "action": {
                    "type": "callTool", "instanceId": "", "tool": "github_my_pull_request_conflicts",
                    "input": { "owners": { "type": "literal", "value": ["octo"] } },
                } },
                { "type": "forEach", "id": "conflicts", "itemName": "pr",
                    "items": formula("steps.scan.pullRequests"),
                    "body": [confirm_candidate(), {
                        "type": "if", "id": "confirmed", "condition": {
                            "type": "formula", "expression": "steps.confirm.confirmed"
                        }, "then": resolve("start", "pr")["then"], "otherwise": [],
                    }],
                },
            ]),
            &f.instance,
        ))
        .await;

    // A grant limited to one repository does not authorize an account-wide tool.
    f.run_clock(&clock_rule).await;
    assert_eq!(f.triggerings(&clock_rule).await[0]["status"], "failed");
    assert!(f.conversations().await.is_empty());

    f.allow_account_scan().await;
    let visible = |head, clean_base| {
        let mut nodes: Vec<_> = (1..=104)
            .map(|number| viewer_pull(number, "ada", H1, "MERGEABLE", "octo/app"))
            .collect();
        let mut archived = viewer_pull(109, "ada", H2, "CONFLICTING", "octo/archive");
        archived["repository"]["isArchived"] = json!(true);
        let mut stale = viewer_pull(111, "ada", H2, "CONFLICTING", "octo/app");
        stale["headRef"]["target"]["oid"] = json!(H3);
        let mut changed_base = viewer_pull(113, "ada", H2, "CONFLICTING", "octo/app");
        changed_base["baseRef"]["target"]["oid"] = json!(B2);
        let mut incomplete = viewer_pull(114, "ada", H2, "CONFLICTING", "octo/app");
        incomplete["baseRef"] = json!({});
        let mut previous_comparison = viewer_pull(119, "ada", H2, "MERGEABLE", "octo/asset");
        previous_comparison["baseRef"]["target"]["oid"] = json!(B2);
        nodes.extend([
            withheld(
                viewer_pull(105, "ada", head, "CONFLICTING", "octo/app"),
                "potentialMergeCommit",
            ),
            viewer_pull(106, "ada", H2, "UNKNOWN", "octo/app"),
            viewer_pull(107, "ada", H2, "CONFLICTING", "other/app"),
            viewer_pull(108, "mallory", H2, "CONFLICTING", "octo/app"),
            archived,
            viewer_pull(110, "ada", H2, "CONFLICTING", "octo/asset"),
            stale,
            withheld(
                viewer_pull(112, "ada", H2, "CONFLICTING", "octo/app"),
                "headRef",
            ),
            changed_base,
            incomplete,
            viewer_pull(115, "ada", H2, "CONFLICTING", "octo/app"),
            viewer_pull(116, "ada", H2, "CONFLICTING", "octo/app"),
            viewer_pull(117, "ada", H2, "CONFLICTING", "octo/app"),
            viewer_pull(118, "ada", H2, "CONFLICTING", "octo/app"),
            previous_comparison,
            withheld(
                viewer_pull(120, "ada", H2, "MERGEABLE", "octo/asset"),
                "potentialMergeCommit",
            ),
        ]);
        json!({ "user": { "login": "ada" }, "myPulls": nodes, "removeLiveHead": 117,
            "denyPullConfirmation": "repos/octo/app/pulls/118", "liveClean": if clean_base {Some(113)} else {None},
            "liveConflict": 119 })
    };
    f.github.state(&visible(H2, true));
    confirm_reply(&f.github, "octo/app", 105, H2, B1, false);
    confirm_reply(&f.github, "octo/asset", 110, H2, B1, false);
    confirm_reply(&f.github, "octo/app", 113, H2, B1, false);
    let mut archived_after_scan = confirmation(H2, B1, Some(false));
    archived_after_scan["base"]["repo"]["archived"] = json!(true);
    f.github
        .respond("repos/octo/app/pulls/115", &archived_after_scan);
    f.github
        .respond("repos/octo/app/pulls/116", &confirmation(H2, B1, None));
    confirm_reply(&f.github, "octo/app", 117, H2, B1, false);
    confirm_reply(&f.github, "octo/asset", 119, H2, B1, false);
    confirm_reply(&f.github, "octo/asset", 120, H2, B1, true);
    f.run_clock(&clock_rule).await;
    let chats = f.conversations().await;
    assert_eq!(chats.len(), 3, "{chats:?}");
    assert_eq!(chats[0].0, "github:octo/app#105");
    assert_eq!(chats[1].0, "github:octo/asset#110");
    assert_eq!(chats[2].0, "github:octo/asset#119");
    let triggerings = f.triggerings(&clock_rule).await;
    let actions = completed_actions(&triggerings[..1]);
    let scan = &actions[0].1;
    assert_eq!(scan["viewer"], "ada");
    assert_eq!(scan["checked"], 115);
    assert_eq!(scan["unknown"], 4);
    assert_eq!(scan["unreadable"], 2);
    assert_eq!(scan["truncated"], false);
    let confirmations: Vec<_> = actions
        .iter()
        .filter(|(step, _)| step == "confirm")
        .map(|(_, result)| text(result, "status"))
        .collect();
    assert_eq!(
        confirmations,
        [
            "conflicting",
            "unavailable",
            "conflicting",
            "unavailable",
            "pending",
            "unavailable",
            "pending",
            "unavailable",
            "unavailable",
            "conflicting",
            "mergeable"
        ]
    );

    confirm_reply(&f.github, "octo/app", 113, H2, B2, true);
    f.run_clock(&clock_rule).await;
    assert_eq!(f.conversations().await, chats);
    assert_eq!(f.messages(&chats[0].1).await.len(), 1);
    assert_eq!(f.messages(&chats[1].1).await.len(), 1);

    f.github.state(&visible(H3, true));
    confirm_reply(&f.github, "octo/app", 105, H3, B1, false);
    f.run_clock(&clock_rule).await;
    assert_eq!(f.conversations().await, chats);
    assert_eq!(f.messages(&chats[0].1).await.len(), 2);
    assert_eq!(f.messages(&chats[1].1).await.len(), 1);
    // Both live refs match and GitHub now reports a conflict, although REST's base SHA is still old.
    f.github.state(&visible(H3, false));
    confirm_reply(&f.github, "octo/app", 113, H2, B1, false);
    f.run_clock(&clock_rule).await;
    assert!(
        f.conversations()
            .await
            .iter()
            .any(|(key, _)| key == "github:octo/app#113")
    );
}

#[test]
fn scheduled_scan_stops_at_the_first_page_or_time_limit() {
    // Give only this in-memory copy of the bundled scan a controlled clock.
    let mut source = registry::builtin("github").unwrap().source;
    source.modules.get_mut("pulls.luau").unwrap().insert_str(
        0,
        "local os = { time = function() return cairn.call('clock', {}) end }\n",
    );
    let runtime =
        cairn_plugin_runtime::Runtime::load_package(source, std::time::Duration::from_secs(30))
            .unwrap();
    let event = json!({
        "tool": "github_my_pull_request_conflicts",
        "input": { "owners": ["octo"], "limit": 30 },
    });

    for (deadline_page, next) in [(14, "420"), (21, "600")] {
        let mut pages = 0;
        let scan = runtime
            .dispatch("tool", &event, move |method, args| match method {
                "clock" => Ok(json!(match pages {
                    0 => 0,
                    n if n < deadline_page => 14,
                    _ => 15,
                })),
                "storage.list" => Ok(json!([])),
                "http.request" => {
                    assert_eq!(args["json"]["variables"]["first"], 30);
                    pages += 1;
                    assert!(pages <= 20);
                    let end = pages * 30;
                    let nodes: Vec<_> = (end - 29..=end)
                        .map(|n| viewer_pull(n, "ada", H2, "CONFLICTING", "other/app"))
                        .collect();
                    Ok(json!({
                        "status": 200,
                        "json": { "data": { "viewer": {
                            "login": "ada",
                            "pullRequests": {
                                "nodes": nodes,
                                "pageInfo": { "hasNextPage": true, "endCursor": end.to_string() },
                            },
                        } } },
                    }))
                }
                _ => panic!("unexpected call: {method}"),
            })
            .unwrap();
        assert_eq!(scan["truncated"], true);
        assert_eq!(scan["nextCursor"], next);
    }
}

#[tokio::test]
async fn scheduled_scan_continues_across_read_and_conflict_limits() {
    const FILTERED: usize = 1000;
    const TOTAL: usize = FILTERED + 101;
    const LIMIT: usize = 30;

    let f = fixture().await;
    f.allow_account_scan().await;
    let steps = with_instance(
        json!([
            { "type": "action", "id": "scan", "action": {
                "type": "callTool", "instanceId": "", "tool": "github_my_pull_request_conflicts",
                "input": {
                    "owners": { "type": "literal", "value": ["octo"] },
                    "cursor": formula("'cursor' in values ? values.cursor : ''"),
                    "limit": { "type": "literal", "value": LIMIT },
                },
            } },
            { "type": "action", "id": "advance", "action": {
                "type": "storeValue", "scope": "rule", "name": "cursor",
                "value": formula("steps.scan.nextCursor"),
            } },
        ]),
        &f.instance,
    );
    // Allow one invocation per page, plus one to check that the scan restarts.
    let clock_rule = f
        .clock_rule_with_budget(steps, TOTAL.div_ceil(LIMIT) + 1)
        .await;
    let nodes: Vec<_> = (1..=TOTAL)
        .map(|number| {
            let repo = if number <= FILTERED {
                "other/app"
            } else {
                "octo/app"
            };
            viewer_pull(number as u64, "ada", H2, "CONFLICTING", repo)
        })
        .collect();
    f.github
        .state(&json!({ "user": { "login": "ada" }, "myPulls": nodes }));

    // The real worker can exhaust its time budget before reaching 20 pages.
    // Derive the exact continuation and candidates from the pages it read.
    let mut offset = 0;
    let mut restarted = false;
    loop {
        f.github.clear_calls();
        let started = now() / 1000;
        f.run_clock(&clock_rule).await;
        let elapsed = now() / 1000 - started;

        let triggerings = f.triggerings(&clock_rule).await;
        assert_eq!(triggerings[0]["status"], "completed", "{triggerings:?}");
        let scan = &completed_actions(&triggerings[..1])[0].1;

        let calls = f.github.calls();
        assert!((1..=20).contains(&calls.len()));
        let mut expected = Vec::new();
        for call in &calls {
            let variables = &call["body"]["variables"];
            assert_eq!(call["path"], "graphql");
            let after = (offset > 0).then(|| offset.to_string());
            assert_eq!(variables["after"], json!(after));

            let first = LIMIT - expected.len();
            assert!(first > 0 && offset < nodes.len());
            assert_eq!(variables["first"], first);
            let end = (offset + first).min(nodes.len());
            expected.extend(offset.max(FILTERED) + 1..=end);
            offset = end;
        }

        let numbers: Vec<_> = scan["pullRequests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pr| &pr["number"])
            .collect();
        assert_eq!(numbers, expected);

        let more = offset < nodes.len();
        if more && expected.len() < LIMIT && calls.len() < 20 {
            assert!(elapsed >= 15, "scan stopped early after {elapsed}s");
        }
        let next = if more {
            offset.to_string()
        } else {
            String::new()
        };
        assert_eq!(scan["truncated"], more);
        assert_eq!(scan["nextCursor"], next);

        if restarted {
            break;
        }
        if !more {
            restarted = true;
            offset = 0;
        }
    }
}

#[tokio::test]
async fn scheduled_scan_resumes_after_a_deferred_page_with_bounded_dispatch() {
    let f = fixture().await;
    f.allow_account_scan().await;
    let rule = f.clock_rule(with_instance(json!([
        { "type": "action", "id": "scan", "action": {
            "type": "callTool", "instanceId": "", "tool": "github_my_pull_request_conflicts",
            "input": {
                "owners": { "type": "literal", "value": ["octo"] },
                "limit": { "type": "literal", "value": 2 },
                "cursor": formula("'cursor' in values ? values.cursor : ''"),
            },
        } },
        { "type": "forEach", "id": "candidates", "itemName": "pr",
            "items": formula("steps.scan.pullRequests"),
            "body": [confirm_candidate(), {
                "type": "if", "id": "confirmed", "condition": {
                    "type": "formula", "expression": "steps.confirm.confirmed"
                }, "then": [resolve("start", "pr")], "otherwise": [],
            }],
        },
        { "type": "action", "id": "advance", "action": {
            "type": "storeValue", "scope": "rule", "name": "cursor",
            "value": formula("steps.scan.nextCursor"),
        } },
    ]), &f.instance)).await;
    let nodes: Vec<_> = (1..=5)
        .map(|number| {
            let state = if number <= 2 {
                "MERGEABLE"
            } else {
                "CONFLICTING"
            };
            viewer_pull(number, "ada", H2, state, "octo/app")
        })
        .collect();
    for number in 3..=5 {
        confirm_reply(&f.github, "octo/app", number, H2, B1, false);
    }
    for (defer, total, next) in [(Some(2), 0, "2"), (None, 2, "4"), (None, 3, "")] {
        f.github.state(
            &json!({ "user": { "login": "ada" }, "myPulls": nodes, "myPullDeferCursor": defer,
                "throttleFirstPullConfirmation": "repos/octo/app/pulls/3" }),
        );
        f.run_clock(&rule).await;
        if total == 2 {
            common::eventually(
                std::time::Duration::from_secs(12),
                std::time::Duration::from_millis(50),
                async || {
                    engine::tick(&f.s).await.unwrap();
                    (f.triggerings(&rule).await[0]["status"] == "completed").then_some(())
                },
            )
            .await;
            let calls = f.github.calls();
            let confirmations: Vec<_> = calls
                .iter()
                .filter_map(|call| call["path"].as_str())
                .filter(|path| path.starts_with("repos/octo/app/pulls/"))
                .collect();
            assert_eq!(
                confirmations,
                [
                    "repos/octo/app/pulls/3",
                    "repos/octo/app/pulls/3",
                    "repos/octo/app/pulls/4"
                ]
            );
        }
        let triggers = f.triggerings(&rule).await;
        assert_eq!(triggers[0]["status"], "completed", "{triggers:?}");
        let scan = &completed_actions(&triggers[..1])[0].1;
        assert_eq!(scan["nextCursor"], next);
        assert_eq!(scan["deferredSeconds"].as_i64(), defer.map(|_| 30));
        assert_eq!(f.conversations().await.len(), total);
    }
}

#[tokio::test]
async fn scheduled_confirmation_honors_a_secondary_limit_without_timing_headers() {
    let f = fixture().await;
    f.allow_account_scan().await;
    let rule = f.clock_rule(with_instance(json!([
        { "type": "action", "id": "scan", "action": {
            "type": "callTool", "instanceId": "", "tool": "github_my_pull_request_conflicts",
            "input": { "owners": { "type": "literal", "value": ["octo"] } },
        } },
        { "type": "forEach", "id": "candidates", "itemName": "pr",
            "items": formula("steps.scan.pullRequests"), "body": [confirm_candidate()],
        },
    ]), &f.instance)).await;
    f.github.state(&json!({
        "user": { "login": "ada" },
        "myPulls": [viewer_pull(12, "ada", H2, "CONFLICTING", "octo/app"),
            viewer_pull(13, "ada", H2, "CONFLICTING", "octo/app")],
        "secondaryPullConfirmationLimit": "repos/octo/app/pulls/12",
    }));
    let start = now();
    f.run_clock(&rule).await;
    let triggerings = f.triggerings(&rule).await;
    assert_eq!(triggerings[0]["status"], "retrying", "{triggerings:?}");
    assert!(triggerings[0]["resumesAt"].as_i64().unwrap() >= start + 61_000);
    assert!(
        !f.github
            .calls()
            .iter()
            .any(|call| call["path"] == "repos/octo/app/pulls/13")
    );
    f.github.clear_calls();
    f.run_clock(&rule).await;
    let triggerings = f.triggerings(&rule).await;
    assert_eq!(triggerings[0]["status"], "retrying", "{triggerings:?}");
    assert!(f.github.calls().is_empty(), "{:?}", f.github.calls());

    // Let the recorded secondary cooldown elapse without a real-minute wait.
    // A headerless GraphQL refusal on the same connection must double it.
    let instance = f.instance.clone();
    f.s.store
        .transaction(move |db| {
            let keys = db.plugin_storage_keys(&instance)?;
            let recorded = keys
                .iter()
                .find(|key| key.starts_with("pullRequestReadThrottle:"))
                .unwrap();
            let (_, delay) = recorded.rsplit_once(':').unwrap();
            assert_eq!(delay, "60");
            db.remove_plugin_storage(&instance, recorded)?;
            let expired = now() / 1000 - 1;
            db.save_plugin_storage(
                &instance,
                &format!("pullRequestReadThrottle:{expired}:{delay}"),
                &json!(true),
            )
        })
        .await
        .unwrap();
    f.github.state(&json!({ "graphqlSecondaryLimited": true }));
    let start = now();
    f.run_clock(&rule).await;
    let triggerings = f.triggerings(&rule).await;
    assert_eq!(triggerings[0]["status"], "retrying", "{triggerings:?}");
    assert!(triggerings[0]["resumesAt"].as_i64().unwrap() >= start + 121_000);
}

#[tokio::test]
async fn scheduled_scan_honors_the_later_of_primary_reset_and_retry_after() {
    let f = fixture().await;
    f.allow_account_scan().await;
    let rule = f.clock_rule(with_instance(json!([
        { "type": "action", "id": "scan", "action": {
            "type": "callTool", "instanceId": "", "tool": "github_my_pull_request_conflicts",
            "input": { "owners": { "type": "literal", "value": ["octo"] } },
        } },
    ]), &f.instance)).await;
    f.github.state(&json!({ "graphqlPrimaryLimited": true }));
    let start = now();
    f.run_clock(&rule).await;
    let triggerings = f.triggerings(&rule).await;
    assert_eq!(triggerings[0]["status"], "retrying", "{triggerings:?}");
    assert!(triggerings[0]["resumesAt"].as_i64().unwrap() >= start + 899_000);

    // An in-flight request can finish after the long reset was recorded.
    let instance = f.instance.clone();
    let short = now() / 1000 + 5;
    f.s.store
        .transaction(move |db| {
            db.save_plugin_storage(
                &instance,
                &format!("pullRequestReadThrottle:{short}"),
                &json!(true),
            )
        })
        .await
        .unwrap();
    f.github.clear_calls();
    f.run_clock(&rule).await;
    let triggerings = f.triggerings(&rule).await;
    assert_eq!(triggerings[0]["status"], "retrying", "{triggerings:?}");
    assert!(triggerings[0]["resumesAt"].as_i64().unwrap() >= start + 899_000);
    assert!(f.github.calls().is_empty(), "{:?}", f.github.calls());
}

#[tokio::test]
async fn scheduled_confirmation_requires_account_scope_and_the_connected_author() {
    let f = fixture().await;
    let mut action = confirm_candidate();
    action["action"]["input"] = json!({
        "repository": { "type": "literal", "value": "octo/app" },
        "number": { "type": "literal", "value": 12 },
        "headSha": { "type": "literal", "value": H2 },
        "baseSha": { "type": "literal", "value": B1 },
        "author": { "type": "literal", "value": "mallory" },
    });
    let rule = f
        .clock_rule(with_instance(json!([action]), &f.instance))
        .await;
    f.github.state(&json!({
        "user": { "login": "ada" },
        "myPulls": [viewer_pull(12, "mallory", H2, "CONFLICTING", "octo/app")],
    }));
    confirm_reply(&f.github, "octo/app", 12, H2, B1, false);
    f.github.clear_calls();
    f.run_clock(&rule).await;
    assert_eq!(f.triggerings(&rule).await[0]["status"], "failed");
    assert!(f.github.calls().is_empty(), "{:?}", f.github.calls());

    f.allow_account_scan().await;
    f.run_clock(&rule).await;
    let triggerings = f.triggerings(&rule).await;
    assert_eq!(triggerings[0]["status"], "completed", "{triggerings:?}");
    assert_eq!(
        completed_actions(&triggerings[..1])[0].1,
        json!({ "confirmed": false, "status": "unavailable" })
    );
    assert!(
        !f.github
            .calls()
            .iter()
            .any(|call| call["path"] == "repos/octo/app/pulls/12"),
        "{:?}",
        f.github.calls()
    );
}

fn confirm_candidate() -> Value {
    json!({ "type": "action", "id": "confirm", "action": {
        "type": "callTool", "instanceId": "", "tool": "github_confirm_pull_request_conflict",
        "input": {
            "repository": formula("pr.repository"), "number": formula("pr.number"),
            "headSha": formula("pr.headSha"), "baseSha": formula("pr.baseSha"),
            "author": formula("pr.authorLogin"),
        },
    }})
}

fn confirm_reply(github: &Github, repo: &str, pr: u64, head: &str, base: &str, mergeable: bool) {
    github.respond(
        &format!("repos/{repo}/pulls/{pr}"),
        &confirmation(head, base, Some(mergeable)),
    );
}

fn confirmation(head: &str, base: &str, mergeable: Option<bool>) -> Value {
    json!({
        "state": "open", "user": { "login": "ada" }, "mergeable": mergeable,
        "head": { "sha": head, "repo": { "archived": false } },
        "base": { "sha": base, "repo": { "archived": false } },
    })
}

fn viewer_pull(number: u64, author: &str, head: &str, mergeable: &str, repo: &str) -> Value {
    let mut pr = pull(number, author, head, B1, mergeable);
    pr["repository"] = json!({ "nameWithOwner": repo, "isArchived": false });
    pr["headRepository"]["isArchived"] = json!(false);
    pr["headRef"] = json!({ "target": { "oid": head } });
    if mergeable == "MERGEABLE" {
        pr["potentialMergeCommit"] =
            json!({ "parents": { "nodes": [{ "oid": B1 }, { "oid": head }] } });
    }
    pr
}

/// A pull request as GitHub's GraphQL API answers. Its recorded base commit is the
/// opening one; the base branch's current commit is `base`.
fn pull(number: u64, author: &str, head: &str, base: &str, mergeable: &str) -> Value {
    let (head_ref, base_ref) = match number {
        12 => ("feature/rules", "main"),
        13 => ("backport/rules", "release"),
        _ => ("mallory/patch", "main"),
    };
    json!({
        "number": number, "title": format!("Pull request {number}"),
        "url": format!("https://github.com/octo/app/pull/{number}"),
        "state": "OPEN", "isDraft": false, "mergeable": mergeable,
        "updatedAt": "2026-12-06T09:00:00Z", "author": { "login": author },
        "headRefName": head_ref, "headRefOid": head,
        "baseRefName": base_ref, "baseRefOid": B1,
        "baseRef": { "target": { "oid": base } },
        "headRepository": { "nameWithOwner": "octo/app" },
    })
}

/// The pull request with `field` withheld by GitHub, as for a SAML-protected fork.
fn withheld(mut pull: Value, field: &str) -> Value {
    pull["$withheld"] = field.into();
    pull
}

fn formula(expression: &str) -> Value {
    json!({ "type": "formula", "expression": expression })
}

fn template(text: &str) -> Value {
    json!({ "type": "template", "text": text })
}

/// Starts or steers the conversation of the pull request `pr` (an expression), once per
/// pair of commits, when it is open, in conflict and opened by a followed person.
fn resolve(id: &str, pr: &str) -> Value {
    json!({
        "type": "if", "id": format!("{id}Owned"),
        "condition": { "type": "all", "conditions": [
            { "type": "compare", "left": formula(&format!("{pr}.conflicting")), "operator": "equals",
              "right": { "type": "literal", "value": true } },
            { "type": "authorIn", "author": formula(&format!("{pr}.authorLogin")),
              "people": [{ "resourceType": "person", "id": "ada" }] },
        ] },
        "then": [{ "type": "action", "id": id, "action": {
            "type": "startAgent", "agentId": MAIN_AGENT_ID,
            "prompt": template(&format!(
                "Resolve the merge conflict of {{{{{pr}.url}}}}: head {{{{{pr}.headSha}}}}, base {{{{{pr}.baseSha}}}}."
            )),
            "key": template(&format!("github:{{{{{pr}.repository}}}}#{{{{{pr}.number}}}}")),
            "author": formula(&format!("{pr}.authorLogin")),
            "ifBound": "steer",
            "deduplicationKey": template(&format!("{{{{{pr}.headSha}}}}:{{{{{pr}.baseSha}}}}")),
        } }],
        "otherwise": [],
    })
}

fn with_instance(mut steps: Value, instance: &str) -> Value {
    fn visit(value: &mut Value, instance: &str) {
        match value {
            Value::Object(fields) => {
                if fields.get("type") == Some(&json!("callTool")) {
                    fields.insert("instanceId".into(), instance.into());
                }
                fields.values_mut().for_each(|value| visit(value, instance));
            }
            Value::Array(items) => items.iter_mut().for_each(|value| visit(value, instance)),
            _ => {}
        }
    }
    visit(&mut steps, instance);
    steps
}

fn completed_actions(triggerings: &[Value]) -> Vec<(String, Value)> {
    triggerings
        .iter()
        .flat_map(|triggering| triggering["steps"].as_array().cloned().unwrap_or_default())
        .filter(|step| step["status"] == "completed")
        .map(|step| (text(&step, "nodeId").to_owned(), step["result"].clone()))
        .collect()
}

#[tokio::test]
async fn native_deliveries_start_one_conversation_per_conflicting_pull_request_and_pair() {
    let f = fixture().await;
    // The reference configuration: the package's own rule template.
    let rules = f.install_reference().await;
    let push = rules["pushed"].clone();
    let mut session = f.session().await;

    // Two pull requests open together. GitHub is still comparing #12 at first; #14
    // conflicts, but its author is not followed.
    f.github.state(&json!({
        "pulls": {
            // Its fork's organization withholds the head repository: the rest still reads.
            "octo/app#12": [pull(12, "ada", H1, B1, "UNKNOWN"), withheld(pull(12, "ada", H1, B1, "CONFLICTING"), "headRepository")],
            "octo/app#14": [pull(14, "mallory", H4, B1, "CONFLICTING")],
        },
    }));
    f.deliver(
        &mut session,
        &[
            "Opened by an owner of the rule",
            "Opened by someone the rule does not follow",
        ],
    )
    .await;
    // GitHub retries a delivery it saw time out: the same delivery ID changes nothing.
    f.deliver(&mut session, &["Opened by an owner of the rule"])
        .await;
    f.settle().await;
    let conversations = f.conversations().await;
    assert_eq!(conversations.len(), 1, "{conversations:?}");
    let (key, chat) = conversations[0].clone();
    assert_eq!(key, "github:octo/app#12");
    assert_eq!(
        f.messages(&chat).await,
        [format!(
            "Resolve the merge conflict of https://github.com/octo/app/pull/12 (feature/rules into main): update the branch so that it merges cleanly, then push. Seen at head {H1}, base {B1}: check the current state first, as a later message may already supersede these commits."
        )]
    );
    // The author is checked on the event first: #14 is never read.
    assert_eq!(f.reads("octo/app"), 2, "{:?}", f.github.calls());
    // The unfollowed author's triggering ends without action and is not kept.
    let opened = f.triggerings(&rules["pull-request-opened"]).await;
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert!(
        opened
            .iter()
            .all(|triggering| triggering["status"] == "completed")
    );

    // The target branch moves and #12's own branch is updated in the same batch: the
    // push rule finds #12 through its target branch, the pull request rule through its
    // update, and both see the same new pair. The conversation receives it once.
    f.github.state(&json!({
        "pulls": { "octo/app#12": [pull(12, "ada", H2, B2, "CONFLICTING")] },
        "openPulls": { "octo/app:main": [[
            pull(12, "ada", H2, B2, "CONFLICTING"),
            pull(14, "mallory", H4, B2, "CONFLICTING"),
        ]] },
    }));
    f.deliver(
        &mut session,
        &[
            "The target branch moves; no source branch does",
            "The source branch is updated",
        ],
    )
    .await;
    f.settle().await;
    assert_eq!(f.conversations().await, [(key.clone(), chat.clone())]);
    let messages = f.messages(&chat).await;
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(
        messages[1].contains(&format!("head {H2}, base {B2}")),
        "{messages:?}"
    );
    let mut actions = completed_actions(&f.triggerings(&push).await);
    actions.extend(completed_actions(
        &f.triggerings(&rules["pull-request-synchronized"]).await,
    ));
    let deliveries: Vec<_> = actions
        .iter()
        .filter(|(node, _)| node == "start" || node == "again")
        .map(|(_, result)| result.clone())
        .collect();
    assert_eq!(deliveries.len(), 2, "{actions:?}");
    assert_eq!(
        deliveries
            .iter()
            .filter(|result| result["duplicate"] == true)
            .count(),
        1,
        "{deliveries:?}"
    );
    assert!(
        deliveries
            .iter()
            .all(|result| result["conversationId"] == chat.as_str() && result["started"] == false)
    );

    // Another pull request is retargeted while GitHub never finishes comparing it: one
    // more read, then nothing.
    f.github.state(&json!({
        "pulls": { "octo/app#13": [pull(13, "ada", H3, R1, "UNKNOWN")] },
    }));
    f.deliver(&mut session, &["Another pull request is retargeted"])
        .await;
    f.settle().await;
    assert_eq!(f.conversations().await.len(), 1);
    let retargeted = f.triggerings(&rules["pull-request-base-changed"]).await;
    assert_eq!(retargeted[0]["status"], "completed", "{retargeted:?}");
    assert_eq!(
        completed_actions(&retargeted)
            .iter()
            .map(|(node, _)| node.as_str())
            .collect::<Vec<_>>(),
        ["read", "computing", "reread"]
    );

    // A repository outside the execution agent's grant never reaches the rules, and
    // nothing reads its pull requests.
    let connection = f.connection().await;
    common::provider_event(
        &f.s.store,
        &connection,
        "provider-webhook",
        json!({
            "id": "github:private-push", "name": "push", "repository": "octo/private",
            "payload": { "ref": "refs/heads/main", "before": B1, "after": B2,
                "sender": { "login": "ada" }, "receivedAt": 1_796_600_000 },
        }),
    )
    .await;
    runtime::pump(&f.s, &connection, &mut session)
        .await
        .unwrap();
    f.settle().await;
    assert_eq!(f.reads("octo/private"), 0);
    let pushes = f.triggerings(&push).await;
    assert_eq!(pushes.len(), 1, "{pushes:?}");
}

#[tokio::test]
async fn reads_outside_the_grant_or_unconfirmed_stop_before_any_agent() {
    let f = fixture().await;
    // A rule reading another repository than the event's: Cairn refuses the call.
    let rule = f
        .rule(
            "Reads elsewhere",
            "pull-request-opened",
            with_instance(
                json!([{ "type": "action", "id": "read", "action": {
                    "type": "callTool", "instanceId": "", "tool": "github_pull_request",
                    "input": { "repository": { "type": "literal", "value": "octo/private" },
                        "number": formula("number") },
                } }]),
                &f.instance,
            ),
        )
        .await;
    let listing = f
        .rule(
            "Lists",
            "pull-request-synchronized",
            with_instance(
                json!([{ "type": "action", "id": "list", "action": {
                    "type": "callTool", "instanceId": "", "tool": "github_open_pull_requests",
                    "input": { "repository": formula("repository"), "base": formula("base"),
                        "limit": { "type": "literal", "value": 3 } },
                } }, resolve("start", "steps.list.pullRequests[0]")]),
                &f.instance,
            ),
        )
        .await;
    let mut session = f.session().await;
    let merged = {
        let mut merged = pull(12, "ada", H2, B1, "CONFLICTING");
        merged["state"] = json!("MERGED");
        merged
    };
    f.github.state(&json!({
        "openPulls": { "octo/app:main": [[
            merged,
            json!("unreadable"),
            pull(14, "mallory", H4, B1, "CONFLICTING"),
            withheld(pull(15, "ada", H1, B1, "MERGEABLE"), "headRepository"),
            pull(16, "ada", H1, B1, "CONFLICTING"),
        ]] },
    }));
    f.deliver(
        &mut session,
        &[
            "Opened by an owner of the rule",
            "The source branch is updated",
        ],
    )
    .await;
    f.settle().await;

    let refused = f.triggerings(&rule).await;
    assert_eq!(refused[0]["status"], "failed", "{refused:?}");
    assert_eq!(f.reads("octo/private"), 0);

    // Pages of up to 50 stop at the limit and say more exist. A merged pull request is
    // never conflicting, whatever GitHub's last comparison said.
    let listed = f.triggerings(&listing).await;
    let actions = completed_actions(&listed);
    let result = &actions[0].1;
    assert_eq!(result["truncated"], true, "{result}");
    assert_eq!(result["unreadable"], 1, "{result}");
    assert_eq!(result["pullRequests"].as_array().unwrap().len(), 3);
    let first = &result["pullRequests"][0];
    assert_eq!(
        (
            first["state"].clone(),
            first["mergeable"].clone(),
            first["conflicting"].clone()
        ),
        (json!("merged"), json!("conflicting"), json!(false))
    );
    assert_eq!(first["baseSha"], B1);
    assert_eq!(result["pullRequests"][2]["mergeable"], "mergeable");
    assert!(
        result["pullRequests"][2]["headRepository"].is_null(),
        "{result}"
    );
    assert!(f.conversations().await.is_empty());
}
