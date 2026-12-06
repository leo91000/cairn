//! Resolving pull request conflicts with ordinary hook rules: GitHub's own deliveries,
//! as Beacon forwards them, reach the bundled GitHub package; rules read the pull
//! requests concerned and start or steer one conversation per pull request, once per
//! pair of commits. GitHub is simulated locally and no repository is written.
mod common;

use axum::{body::Body, http::StatusCode};
use cairn_installation::{
    api::dispatch,
    auth::{InstallationIdentity, InstallationRole},
    config::MAIN_AGENT_ID,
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

fn read(id: &str) -> Value {
    json!({ "type": "action", "id": id, "action": {
        "type": "callTool", "instanceId": "", "tool": "github_pull_request",
        "input": { "repository": formula("repository"), "number": formula("number") },
    } })
}

fn list(id: &str) -> Value {
    json!({ "type": "action", "id": id, "action": {
        "type": "callTool", "instanceId": "", "tool": "github_open_pull_requests",
        "input": { "repository": formula("repository"), "base": formula("branch") },
    } })
}

fn wait() -> Value {
    json!({ "type": "action", "id": "computing", "action": {
        "type": "wait", "seconds": { "type": "literal", "value": 1 },
    } })
}

/// The rule for a pull request event: read it, read it once more while GitHub is still
/// comparing, and act only on a confirmed conflict.
fn pull_request_steps(instance: &str) -> Value {
    with_instance(
        json!([
            read("read"),
            {
                "type": "if", "id": "unknown",
                "condition": { "type": "compare", "left": formula("steps.read.mergeable"),
                    "operator": "equals", "right": { "type": "literal", "value": "unknown" } },
                "then": [wait(), read("reread"), resolve("again", "steps.reread")],
                "otherwise": [resolve("start", "steps.read")],
            },
        ]),
        instance,
    )
}

/// The rule for a push: the open pull requests merging into the pushed branch, even
/// when none of their own branches moved.
fn push_steps(instance: &str) -> Value {
    let each = |id: &str, source: &str| {
        json!({
            "type": "forEach", "id": format!("{id}Each"), "itemName": "pr",
            "items": formula(source),
            "body": [resolve(id, "pr")],
        })
    };
    with_instance(
        json!([{
            "type": "if", "id": "isBranch",
            "condition": { "type": "compare", "left": formula("branch"), "operator": "present" },
            "then": [
                list("list"),
                {
                    "type": "if", "id": "unknown",
                    "condition": { "type": "formula",
                        "expression": "steps.list.pullRequests.exists(p, p.mergeable == 'unknown')" },
                    "then": [wait(), list("relist"), each("again", "steps.relist.pullRequests")],
                    "otherwise": [each("start", "steps.list.pullRequests")],
                },
            ],
            "otherwise": [],
        }]),
        instance,
    )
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
    let mut rules = Vec::new();
    for hook in [
        "pull-request-opened",
        "pull-request-reopened",
        "pull-request-synchronized",
        "pull-request-base-changed",
    ] {
        rules.push(f.rule(hook, hook, pull_request_steps(&f.instance)).await);
    }
    let push = f
        .rule("Target pushed", "pushed", push_steps(&f.instance))
        .await;
    let mut session = f.session().await;

    // Two pull requests open together. GitHub is still comparing #12 at first; #14
    // conflicts, but its author is not followed.
    f.github.state(&json!({
        "pulls": {
            "octo/app#12": [pull(12, "ada", H1, B1, "UNKNOWN"), pull(12, "ada", H1, B1, "CONFLICTING")],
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
            "Resolve the merge conflict of https://github.com/octo/app/pull/12: head {H1}, base {B1}."
        )]
    );
    assert_eq!(f.reads("octo/app"), 3, "{:?}", f.github.calls());
    let opened = f.triggerings(&rules[0]).await;
    assert_eq!(opened.len(), 2, "{opened:?}");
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
    actions.extend(completed_actions(&f.triggerings(&rules[2]).await));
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
    let retargeted = f.triggerings(&rules[3]).await;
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
            pull(14, "mallory", H4, B1, "CONFLICTING"),
            pull(15, "ada", H1, B1, "MERGEABLE"),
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
    assert!(f.conversations().await.is_empty());
}
