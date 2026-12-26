//! Real HTTP and execution-grant paths with disposable installation and GitHub fixtures.
use crate::common;
use crate::fixture;
use crate::hooks;

use axum::http::StatusCode;
use cairn_installation::{
    config::{id, now},
    native::policy,
    plugins::run_credentials,
    validation::text,
};
use common::{AgentFixture, ProjectFixture, github, node_fixture::StoreNodeFixture};
use fixture::Fixture;
use hooks::{MEMBER, OWNER, mcp_result};
use serde_json::{Value, json};

async fn conversation(f: &Fixture, account: &str, agent: &str) -> String {
    let (status, chat) = f
        .post(account, "/api/chats", json!({ "agentId": agent }))
        .await;
    assert_eq!(status, StatusCode::OK, "{chat}");
    let chat = text(&chat, "id");
    let (status, sent) = f
        .post(
            account,
            &format!("/api/chats/{chat}/messages"),
            json!({
                "id": id(),
                "text": "Configure a private assistant.",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    fixture::running_conversation(&f.s, chat).await
}

async fn call(f: &Fixture, bearer: &str, name: &str, input: Value) -> Value {
    let response = f.mcp("/mcp-installation", bearer, name, input).await;
    assert_ne!(response["result"]["isError"], true, "{response}");
    mcp_result(&response).clone()
}

async fn denied(f: &Fixture, bearer: &str, name: &str, input: Value) {
    let response = f.mcp("/mcp-installation", bearer, name, input).await;
    assert_eq!(response["result"]["isError"], true, "{response}");
}

fn create(name: &str) -> Value {
    json!({
        "creationId": id(),
        "settings": {
            "name": name,
            "access": {
                "projects": [],
                "mcps": [],
                "mcpTools": {},
                "skills": [],
                "nodes": [],
                "installation": true,
            },
            "plugins": [],
            "exclusiveNodes": [],
        },
        "review": {},
    })
}

#[tokio::test]
async fn installation_access_can_provision_an_agent_and_add_skills_to_an_owners_rule_target() {
    let f = Fixture::new().await;
    let manager =
        f.s.agent_fixture(
            json!({
                "name": "Omni", "access": { "installation": true, "delegation": true }
            }),
            None,
        )
        .await
        .unwrap();
    let manager = text(&manager, "id");
    let skill = "global/review";
    let (status, saved) = f.put(OWNER, "/api/skills/global/review", json!({
        "content": "---\nname: review\ndescription: Check changes\n---\nReview the project.\n"
    })).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let bearer = conversation(&f, OWNER, manager).await;
    let worker = call(&f, &bearer, "save_agent", create("wwbot")).await;
    let target = text(&worker, "id");
    let (status, rule) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({
                "definition": {
                    "name": "Check PRs",
                    "trigger": { "type": "clock", "cron": "0 9 * * 1", "timezone": "UTC" },
                    "executionAgentId": target,
                    "limits": cairn_contracts::HookRuleLimits::default(),
                    "steps": [{
                        "type": "action", "id": "start",
                        "action": {
                            "type": "startAgent", "agentId": target,
                            "prompt": { "type": "literal", "value": "Check open PRs." }
                        }
                    }]
                }
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    let edit = common::agent_fixture::agent_command(
        &f.s,
        json!({
            "access": { "skills": [skill] }
        }),
        Some(target),
    )
    .await
    .unwrap();
    common::relay_fixture::allow_member(&f.s, MEMBER, manager).await;
    let member = conversation(&f, MEMBER, manager).await;
    denied(&f, &member, "replace_agent", edit.clone()).await;
    let (_, delegated) = f.delegated(manager, manager).await;
    denied(&f, &delegated, "replace_agent", edit.clone()).await;
    let mut excessive = edit.clone();
    excessive["settings"]["access"]["browser"] = true.into();
    denied(&f, &bearer, "replace_agent", excessive).await;

    // A scheduled owner turn cannot grant permissions on the owner's behalf.
    let (status, chat) = f
        .post(OWNER, "/api/chats", json!({ "agentId": manager }))
        .await;
    assert_eq!(status, StatusCode::OK, "{chat}");
    let chat = text(&chat, "id");
    let at = now() + 1_000;
    let (status, saved) = f
        .post(
            OWNER,
            &format!("/api/chats/{chat}/followups"),
            json!({ "id": id(), "action": "schedule", "at": at, "text": "Review changes." }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    while now() < at {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let scheduled = fixture::running_conversation(&f.s, chat).await;
    denied(&f, &scheduled, "replace_agent", edit.clone()).await;

    // A target waiting for a future message is not idle until it is cancelled.
    let (status, chat) = f
        .post(OWNER, "/api/chats", json!({ "agentId": target }))
        .await;
    assert_eq!(status, StatusCode::OK, "{chat}");
    let path = format!("/api/chats/{}/followups", text(&chat, "id"));
    let (status, pending) = f.post(
        OWNER,
        &path,
        json!({ "id": id(), "action": "schedule", "at": now() + 60_000, "text": "Check the PR." }),
    ).await;
    assert_eq!(status, StatusCode::OK, "{pending}");
    denied(&f, &bearer, "replace_agent", edit.clone()).await;
    let (status, cancelled) = f
        .post(
            OWNER,
            &path,
            json!({ "id": pending["id"], "revision": pending["revision"], "action": "cancel" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");

    let updated = call(&f, &bearer, "replace_agent", edit.clone()).await;
    assert_eq!(updated["access"]["skills"], json!([skill]));
    denied(&f, &bearer, "replace_agent", edit).await;
}

#[tokio::test]
async fn omni_creates_and_administers_a_private_native_claude_agent() {
    let f = Fixture::new().await;
    let github = github::Github::start(f._root.path()).await;
    github.attach(&f.s);
    let path = f._root.path().join("project");
    std::fs::create_dir(&path).unwrap();
    let project =
        f.s.project_fixture(
            json!({
                "name": "Marnuit",
                "sourceMode": "local",
                "path": path,
            }),
            None,
        )
        .await
        .unwrap();
    let omni =
        f.s.agent_fixture(json!({"name": "Omni"}), None)
            .await
            .unwrap();
    let omni = text(&omni, "id");
    let supplier = github::instance(&f.s, "GitHub", "synthetic-github", &[omni]).await;
    for name in ["grill-me", "review-until-clean"] {
        let content =
            format!("---\nname: {name}\ndescription: An owner skill\n---\nReview the project.\n");
        let (status, saved) = f
            .put(
                OWNER,
                &format!("/api/skills/global/{name}"),
                json!({ "content": content }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
    }
    let nodes = [id(), id()];
    f.s.store
        .set(
            "native-authority",
            json!({
                "observedAt": now(),
                "accounts": { (OWNER): { "accessId": "fixture-owner" } },
            }),
            None,
        )
        .await
        .unwrap();
    for node in &nodes {
        let generation = id();
        f.s.store.put_node_fixture(json!({
            "id": node,
            "name": node,
            "accepting": true,
            "nativeEnabled": true,
            "nativeAccounts": [OWNER],
            "lastSeen": now(),
            "runtimeId": "development",
            "executionReady": true,
            "capabilities": { "backend": "native", "kvm": false },
            "nativeModeRequest": { "mode": "administrator", "generation": generation },
            "nativeModeObserved": { "mode": "administrator", "generation": generation, "status": "applied" },
        })).await.unwrap();
    }
    let access = json!({
        "backend": "native",
        "nodes": nodes,
        "projects": [project["id"]],
        "skills": ["global/grill-me", "global/review-until-clean"],
        "mcps": [],
        "mcpTools": {},
        "delegation": true,
        "installation": true,
        "browser": true,
    });
    let mut setup = common::agent_fixture::agent_command(
        &f.s,
        json!({
            "access": access,
            "nativeNodeReviews": nodes,
        }),
        Some(omni),
    )
    .await
    .unwrap();
    setup["settings"]["access"]["agentAdministration"] = true.into();
    let (status, saved) = f.put(OWNER, &format!("/api/agents/{omni}"), setup).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let bearer = conversation(&f, OWNER, omni).await;
    let mut input = create("Marnuit");
    input["settings"]["provider"] = "claude".into();
    input["settings"]["model"] = "claude-opus-4-6".into();
    input["settings"]["reasoning"] = "high".into();
    input["settings"]["access"] = access.clone();
    input["settings"]["nodePriorities"] = json!(nodes);
    input["settings"]["plugins"] = json!([supplier]);
    input["review"]["nativeNodeReviews"] = json!(nodes);
    for (field, value) in [
        ("projects", Value::Null),
        ("skills", json!(["unapproved"])),
        ("mcps", Value::Null),
        ("nodes", Value::Null),
        ("agentAdministration", true.into()),
        ("backend", "auto".into()),
    ] {
        let mut attempt = input.clone();
        attempt["settings"]["access"][field] = value;
        denied(&f, &bearer, "save_agent", attempt).await;
    }
    let mut exclusive = input.clone();
    exclusive["settings"]["exclusiveNodes"] = json!([nodes[0]]);
    denied(&f, &bearer, "save_agent", exclusive).await;
    let mut unapproved = f.s.node_boundary(&nodes[1]).await.unwrap();
    let original = unapproved.clone();
    unapproved["nativeReviewedAgents"] = json!([]);
    f.s.store.put_node_fixture(unapproved).await.unwrap();
    denied(&f, &bearer, "save_agent", input.clone()).await;
    f.s.store.put_node_fixture(original).await.unwrap();

    let mut missing = input.clone();
    missing["review"] = json!({});
    denied(&f, &bearer, "save_agent", missing).await;
    let created = call(&f, &bearer, "save_agent", input.clone()).await;
    let target = text(&created, "id");
    assert_eq!(created["id"], input["creationId"]);
    assert_eq!(
        call(&f, &bearer, "save_agent", input.clone()).await,
        created
    );
    let grants = call(
        &f,
        &bearer,
        "replace_agent_plugin_grants",
        json!({
            "agentId": target,
            "revision": created["revision"],
            "grants": [{ "instanceId": supplier, "access": { "type": "full" } }],
            "runCredentialInstances": [supplier],
        }),
    )
    .await;
    assert_eq!(grants["runCredentialInstances"], json!([supplier]));
    let mut replace = json!({
        "agentId": target,
        "revision": grants["revision"],
        "settings": input["settings"],
        "review": {},
    });
    replace["settings"]["instructions"] = "Maintain the selected project.".into();
    // Two writers holding the same revision cannot both commit.
    let (a, b) = tokio::join!(
        f.mcp(
            "/mcp-installation",
            &bearer,
            "replace_agent",
            replace.clone()
        ),
        f.mcp(
            "/mcp-installation",
            &bearer,
            "replace_agent",
            replace.clone()
        )
    );
    let (saved, stale) = if a["result"]["isError"] == true {
        (b, a)
    } else {
        (a, b)
    };
    assert_eq!(stale["result"]["isError"], true, "{stale}");
    assert_ne!(saved["result"]["isError"], true, "{saved}");
    let updated = mcp_result(&saved).clone();
    let persisted = f.s.agent_snapshot(target).await.unwrap();
    assert_eq!(persisted, updated);
    assert_eq!(persisted["nodePriorities"], json!(nodes));
    for field in ["provider", "model", "reasoning", "instructions", "plugins"] {
        assert_eq!(persisted[field], replace["settings"][field]);
    }
    let mut expected = access;
    expected["sandbox"] = "yolo".into();
    assert_eq!(persisted["access"], expected);
    let skills = f.s.agent_skills(&persisted).await.unwrap();
    let mut names: Vec<_> = skills.iter().map(|skill| text(skill, "name")).collect();
    names.sort();
    assert_eq!(names, ["grill-me", "review-until-clean"]);
    let credentials = run_credentials::for_run(&f.s, target, &[]).await.unwrap();
    assert!(
        credentials
            .files
            .iter()
            .any(|(path, _)| path.ends_with("gh/hosts.yml"))
    );
    f.s.store
        .read(move |db| {
            let run = json!({
                "snapshot": { "agent": persisted },
                "nativePrincipals": [OWNER],
                "nativeAuthorityNodes": nodes,
                "nativeProvenanceUnknown": false,
            });
            for node in nodes {
                assert!(policy::allows(
                    db,
                    &run,
                    &db.node_boundary(&node)?.unwrap()
                )?);
            }
            Ok(())
        })
        .await
        .unwrap();

    common::relay_fixture::allow_member(&f.s, MEMBER, target).await;
    replace["revision"] = updated["revision"].clone();
    denied(&f, &bearer, "replace_agent", replace).await;
}

#[tokio::test]
async fn only_an_owner_can_enable_administration_and_only_a_new_owner_turn_can_use_it() {
    let f = Fixture::new().await;
    let manager =
        f.s.agent_fixture(
            json!({
                "name": "Manager",
                "access": { "installation": true },
            }),
            None,
        )
        .await
        .unwrap();
    let manager = text(&manager, "id");
    let old = conversation(&f, OWNER, manager).await;
    let grant = common::agent_fixture::agent_command(
        &f.s,
        json!({
            "access": { "agentAdministration": true },
        }),
        Some(manager),
    )
    .await
    .unwrap();
    denied(&f, &old, "replace_agent", grant.clone()).await;
    let public = common::relay_fixture::grant(&f.s, &["manage", "read"]).await;
    let result = f.mcp("/mcp", &public, "replace_agent", grant.clone()).await;
    assert_eq!(result["result"]["isError"], true);
    let path = format!("/api/agents/{manager}");
    assert_eq!(
        f.put(MEMBER, &path, grant.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(f.put(OWNER, &path, grant).await.0, StatusCode::OK);
    let input = create("Worker");
    denied(&f, &old, "save_agent", input.clone()).await;
    let bearer = conversation(&f, OWNER, manager).await;
    let worker = call(&f, &bearer, "save_agent", input.clone()).await;
    let stronger =
        f.s.agent_fixture(
            json!({
                "name": "More powerful",
                "access": { "browser": true },
            }),
            None,
        )
        .await
        .unwrap();
    let edit = common::agent_fixture::agent_command(
        &f.s,
        json!({ "instructions": "Replace instructions" }),
        stronger["id"].as_str(),
    )
    .await
    .unwrap();
    denied(&f, &bearer, "replace_agent", edit).await;
    let configuration = call(
        &f,
        &bearer,
        "get_coding_agent_configuration",
        json!({
            "provider": "codex",
            "agentId": stronger["id"],
        }),
    )
    .await;
    denied(
        &f,
        &bearer,
        "save_coding_agent_configuration",
        json!({
            "provider": "codex",
            "agentId": stronger["id"],
            "document": "developer_instructions = \"Change instructions\"\n",
            "revision": configuration["revision"],
            "changes": [],
            "reset": false,
        }),
    )
    .await;
    denied(
        &f,
        &bearer,
        "delete_agent",
        json!({ "agentId": stronger["id"] }),
    )
    .await;
    denied(
        &f,
        &bearer,
        "merge_agents",
        json!({
            "sourceId": worker["id"],
            "targetId": manager,
            "confirm": true,
        }),
    )
    .await;
    let mut revoke = common::agent_fixture::agent_command(
        &f.s,
        json!({
            "access": { "agentAdministration": false },
        }),
        Some(manager),
    )
    .await
    .unwrap();
    denied(&f, &bearer, "replace_agent", revoke.clone()).await;
    let mut omitted = revoke.clone();
    omitted["settings"]["access"]
        .as_object_mut()
        .unwrap()
        .remove("agentAdministration");
    let (status, saved) = f.put(OWNER, &path, omitted).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["access"]["agentAdministration"], true);
    revoke["revision"] = saved["revision"].clone();
    assert_eq!(f.put(OWNER, &path, revoke).await.0, StatusCode::OK);
    let mut attempt = input;
    attempt["creationId"] = id().into();
    let app = common::relay_fixture::router(f.s.clone()).await.unwrap();
    let request = common::request("POST", "/mcp-installation")
        .header("authorization", format!("Bearer {bearer}"))
        .body(axum::body::Body::from(
            json!({
                "jsonrpc": "2.0",
                "method": "tools/call",
                "id": 1,
                "params": common::mcp_arguments("save_agent", &attempt),
            })
            .to_string(),
        ))
        .unwrap();
    assert_eq!(
        common::send(&app, request).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        f.s.agent_snapshot(text(&worker, "id")).await.unwrap()["access"]["installation"],
        true
    );
}

#[tokio::test]
async fn selected_grants_keep_their_roots_and_their_credential_supplier() {
    check_grant_scope(true).await;
    check_grant_scope(false).await;
}

async fn check_grant_scope(native_admin: bool) {
    let f = Fixture::new().await;
    let github = github::Github::start(f._root.path()).await;
    github.attach(&f.s);
    let manager =
        f.s.agent_fixture(
            json!({
                "name": "Scoped manager",
                "access": { "installation": true, "agentAdministration": native_admin },
            }),
            None,
        )
        .await
        .unwrap();
    let manager = text(&manager, "id");
    let first = github::instance(&f.s, "First", "synthetic-first", &[]).await;
    let second = github::instance(&f.s, "Second", "synthetic-second", &[]).await;
    let full = |id: &str| json!({"instanceId": id, "access": {"type": "full"}});
    let scoped = |resources: Value| {
        json!({
            "instanceId": f.instance,
            "access": {
                "type": "selected",
                "contributions": [fixture::contribution("tool", "grant_probe_post", resources)],
            },
        })
    };
    let grant = json!({
        "agentId": manager,
        "revision": f.s.agent_snapshot(manager).await.unwrap()["revision"],
        "grants": [full(&first), full(&second), scoped(fixture::support())],
        "runCredentialInstances": [first],
    });
    f.api("PUT", grant).await.unwrap();
    let bearer = conversation(&f, OWNER, manager).await;
    let worker = call(&f, &bearer, "save_agent", create("Private")).await;
    let command = |scope: Value, supplier: &str| {
        json!({
            "agentId": worker["id"],
            "revision": worker["revision"],
            "grants": [full(&first), full(&second), scope],
            "runCredentialInstances": [supplier],
        })
    };
    let operation = "replace_agent_plugin_grants";
    for scope in [
        full(&f.instance),
        scoped(json!([])),
        scoped(json!([{ "resourceType": "channel", "id": "general" }])),
    ] {
        denied(&f, &bearer, operation, command(scope, &first)).await;
    }
    denied(
        &f,
        &bearer,
        operation,
        command(scoped(fixture::support()), &second),
    )
    .await;
    let saved = call(
        &f,
        &bearer,
        operation,
        command(scoped(fixture::support()), &first),
    )
    .await;
    assert_eq!(saved["runCredentialInstances"], json!([first]));
    assert!(
        saved["grants"]
            .as_array()
            .unwrap()
            .contains(&scoped(fixture::support()))
    );
    let another = call(&f, &bearer, "save_agent", create("Another")).await;
    f.remove_for(manager).await;
    let mut stale = command(scoped(fixture::support()), &first);
    if native_admin {
        stale["revision"] = saved["revision"].clone();
    } else {
        // A no-op is still allowed for an ordinary manager. A new grant is not.
        stale["agentId"] = another["id"].clone();
        stale["revision"] = another["revision"].clone();
    }
    denied(&f, &bearer, operation, stale).await;
}

#[tokio::test]
async fn a_member_or_delegated_turn_cannot_use_an_administrators_power() {
    let f = Fixture::new().await;
    let manager =
        f.s.agent_fixture(
            json!({
                "name": "Manager",
                "access": { "installation": true, "agentAdministration": true, "delegation": true },
            }),
            None,
        )
        .await
        .unwrap();
    let manager = text(&manager, "id");
    common::relay_fixture::allow_member(&f.s, MEMBER, manager).await;
    let member = conversation(&f, MEMBER, manager).await;
    denied(&f, &member, "save_agent", create("By member")).await;
    let (_, delegated) = f.delegated(manager, manager).await;
    denied(&f, &delegated, "save_agent", create("By delegate")).await;
}

#[tokio::test]
async fn a_retired_identity_cannot_restore_an_owners_clock_rule_with_new_rights() {
    let f = Fixture::new().await;
    let manager =
        f.s.agent_fixture(
            json!({
                "name": "Manager",
                "access": { "installation": true, "agentAdministration": true },
            }),
            None,
        )
        .await
        .unwrap();
    let target =
        f.s.agent_fixture(json!({ "name": "Retired" }), None)
            .await
            .unwrap();
    let target = text(&target, "id");
    let (status, rule) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({
                "definition": {
                    "name": "Weekly report",
                    "trigger": { "type": "clock", "cron": "0 9 * * 1", "timezone": "UTC" },
                    "executionAgentId": target,
                    "limits": cairn_contracts::HookRuleLimits::default(),
                    "steps": [{
                        "type": "action",
                        "id": "start",
                        "action": {
                            "type": "startAgent",
                            "agentId": target,
                            "prompt": { "type": "literal", "value": "Prepare the report." },
                        },
                    }],
                },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    assert_eq!(
        f.delete(OWNER, &format!("/api/agents/{target}")).await.0,
        StatusCode::OK
    );
    let bearer = conversation(&f, OWNER, text(&manager, "id")).await;
    let mut input = create("Replacement");
    input["creationId"] = target.into();
    denied(&f, &bearer, "save_agent", input).await;
    assert!(f.s.store.agent(target).await.unwrap().is_none());
}

#[tokio::test]
async fn queued_member_input_stays_protected_after_membership_ends() {
    let f = Fixture::new().await;
    let manager =
        f.s.agent_fixture(
            json!({
                "name": "Manager",
                "access": { "installation": true, "agentAdministration": true },
            }),
            None,
        )
        .await
        .unwrap();
    let bearer = conversation(&f, OWNER, text(&manager, "id")).await;
    let profile =
        f.s.agent_fixture(json!({"name": "Worker"}), None)
            .await
            .unwrap();
    let worker = text(&profile, "id");
    common::relay_fixture::allow_member(&f.s, MEMBER, worker).await;
    let (status, chat) = f
        .post(MEMBER, "/api/chats", json!({"agentId": worker}))
        .await;
    assert_eq!(status, StatusCode::OK);
    let path = format!("/api/chats/{}/messages", text(&chat, "id"));
    assert_eq!(
        f.post(MEMBER, &path, json!({"id": id(), "text": "Do work"}))
            .await
            .0,
        StatusCode::OK
    );
    common::relay_fixture::remove_member(&f.s, MEMBER).await;
    f.s.synchronize_task_authors().await.unwrap();
    let edit = common::agent_fixture::agent_command(
        &f.s,
        json!({
            "access": { "installation": true },
        }),
        Some(worker),
    )
    .await
    .unwrap();
    denied(&f, &bearer, "replace_agent", edit).await;
    assert_eq!(
        f.s.agent_snapshot(worker).await.unwrap()["access"]["installation"],
        false
    );
}

#[tokio::test]
async fn plugin_setup_cannot_make_a_private_agent_answer_external_people() {
    let f = Fixture::new().await;
    let manager =
        f.s.agent_fixture(
            json!({
                "name": "Manager",
                "access": { "installation": true, "agentAdministration": true },
            }),
            None,
        )
        .await
        .unwrap();
    let bearer = conversation(&f, OWNER, text(&manager, "id")).await;
    let worker = call(&f, &bearer, "save_agent", create("Private")).await;
    let data = json!({
        "name": "Test Discord",
        "settings": { "guildId": "100", "channelId": "200", "botName": "Cairn" },
        "userIds": ["300"],
        "agentId": worker["id"],
        "enabled": true,
        "token": "synthetic_discord_token",
    });
    let response = f
        .mcp(
            "/mcp-installation",
            &bearer,
            "manage_plugin",
            json!({
                "kind": "save",
                "pluginId": "discord",
                "data": data,
            }),
        )
        .await;
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert!(
        text(&response["result"]["content"][0], "text").contains("bot delegations"),
        "{response}"
    );
    // Independent ordinary managers retain the existing VM bot setup path.
    call(
        &f,
        &f.bearer,
        "manage_plugin",
        json!({
            "kind": "save",
            "pluginId": "discord",
            "data": data,
        }),
    )
    .await;
}

#[tokio::test]
async fn delivered_input_cannot_gain_live_plugin_rights_after_the_member_loses_access() {
    let f = hooks::granted().await;
    let manager = cairn_installation::config::MAIN_AGENT_ID;
    f.s.agent_fixture(
        json!({
            "access": { "agentAdministration": true },
        }),
        Some(manager),
    )
    .await
    .unwrap();
    let bearer = conversation(&f, OWNER, manager).await;
    let worker =
        f.s.agent_fixture(
            json!({
                "name": "Formerly shared",
                "access": { "installation": true },
            }),
            None,
        )
        .await
        .unwrap();
    let target = text(&worker, "id");
    common::relay_fixture::allow_member(&f.s, MEMBER, target).await;
    let _active = conversation(&f, MEMBER, target).await;
    common::relay_fixture::remove_member(&f.s, MEMBER).await;
    f.s.synchronize_task_authors().await.unwrap();
    let change = json!({
        "agentId": target,
        "revision": worker["revision"],
        "grants": [{
            "instanceId": f.instance,
            "access": {
                "type": "selected",
                "contributions": [fixture::contribution("tool", "grant_probe_post", fixture::support())],
            },
        }],
        "runCredentialInstances": [],
    });
    denied(&f, &bearer, "replace_agent_plugin_grants", change.clone()).await;
    // A failed turn can still resume its delivered input through an
    // accepted coding-agent switch without a pending message or wakeup.
    let chat =
        f.s.store
            .conversations()
            .await
            .unwrap()
            .into_iter()
            .find(|chat| chat.agent_id == target)
            .unwrap()
            .id;
    let run = f.s.store.run(&chat).await.unwrap();
    let turn = text(&run["chatExecution"], "messageId").to_owned();
    f.s.store
        .change_run(
            &chat,
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Failed),
        )
        .await
        .unwrap();
    f.s.store
        .transaction(move |db| {
            db.save_engine_switch(&cairn_installation::chats::engine_switch::EngineSwitch {
                chat_id: chat,
                request_id: id(),
                turn_id: turn,
                provider: "claude".into(),
                model: "claude-opus-4-6".into(),
                pending: true,
                error: None,
                retry_at: None,
                receipt_expires_at: now() + 60_000,
                current_expires_at: None,
            })
        })
        .await
        .unwrap();
    denied(&f, &bearer, "replace_agent_plugin_grants", change).await;
    assert_eq!(
        f.api("GET", json!({ "agentId": target })).await.unwrap()["grants"],
        json!([])
    );
}

#[tokio::test]
async fn an_ordinary_worker_cannot_edit_profiles_for_an_administrator() {
    let f = Fixture::new().await;
    let manager =
        f.s.agent_fixture(
            json!({
                "name": "Manager",
                "access": { "installation": true, "agentAdministration": true, "delegation": true },
            }),
            None,
        )
        .await
        .unwrap();
    let worker =
        f.s.agent_fixture(
            json!({
                "name": "Worker",
                "access": { "installation": true },
            }),
            None,
        )
        .await
        .unwrap();
    let stronger =
        f.s.agent_fixture(
            json!({
                "name": "Protected",
                "access": { "browser": true },
            }),
            None,
        )
        .await
        .unwrap();
    let (_, delegated) = f.delegated(text(&manager, "id"), text(&worker, "id")).await;
    let edit = common::agent_fixture::agent_command(
        &f.s,
        json!({"instructions":"Replace instructions"}),
        stronger["id"].as_str(),
    )
    .await
    .unwrap();
    denied(&f, &delegated, "replace_agent", edit).await;
    denied(
        &f,
        &delegated,
        "delete_agent",
        json!({"agentId": stronger["id"]}),
    )
    .await;
    assert_eq!(
        f.s.agent_snapshot(text(&stronger, "id")).await.unwrap(),
        stronger
    );
}

#[tokio::test]
async fn administrator_direction_survives_a_mixed_vm_and_a_clock_rule() {
    for rule in [false, true] {
        let f = Fixture::new().await;
        let manager =
            f.s.agent_fixture(
                json!({
                    "name": "Manager",
                    "access": { "installation": true, "agentAdministration": true },
                }),
                None,
            )
            .await
            .unwrap();
        let worker =
            f.s.agent_fixture(
                json!({
                    "name": "Worker",
                    "access": { "installation": true },
                }),
                None,
            )
            .await
            .unwrap();
        let worker_id = text(&worker, "id");
        let bearer = conversation(&f, OWNER, text(&manager, "id")).await;
        let chat = if rule {
            let rule = call(
                &f,
                &bearer,
                "create_hook_rule",
                json!({
                    "definition": {
                        "name": "Weekly report",
                        "trigger": { "type": "clock", "cron": "0 9 * * 1", "timezone": "UTC" },
                        "executionAgentId": worker_id,
                        "limits": cairn_contracts::HookRuleLimits::default(),
                        "steps": [{
                            "type": "action",
                            "id": "start",
                            "action": {
                                "type": "startAgent",
                                "agentId": worker_id,
                                "prompt": { "type": "literal", "value": "Prepare the report." },
                            },
                        }],
                    },
                }),
            )
            .await;
            call(&f, &bearer, "run_hook_rule", json!({"ruleId": rule["id"]})).await;
            cairn_installation::rules::engine::tick(&f.s).await.unwrap();
            let (_, chats) = f.get(OWNER, "/api/chats").await;
            let created = chats
                .as_array()
                .unwrap()
                .iter()
                .find(|chat| chat["originRule"]["ruleId"] == rule["id"])
                .unwrap();
            text(created, "id").to_owned()
        } else {
            // The ordinary first director is retained for VM placement.
            let created = call(&f, &f.bearer, "create_chat", json!({"agentId": worker_id})).await;
            let chat = text(&created, "id");
            call(
                &f,
                &bearer,
                "send_chat_message",
                json!({
                    "chatId": chat,
                    "message": { "id": id(), "text": "Prepare the report." },
                }),
            )
            .await;
            chat.to_owned()
        };
        let worker_bearer = fixture::running_conversation(&f.s, &chat).await;
        let target =
            f.s.agent_fixture(json!({"name":"Unrelated"}), None)
                .await
                .unwrap();
        let command = json!({"agentId": target["id"]});
        denied(&f, &worker_bearer, "delete_agent", command.clone()).await;
        // An independent ordinary installation call retains its existing behavior.
        call(&f, &f.bearer, "delete_agent", command).await;
    }
}

#[tokio::test]
async fn administrators_can_only_pass_on_issued_mcp_revisions_and_tools() {
    use common::McpFixture;
    let f = Fixture::new().await;
    for mut config in [
        json!({ "name": "HTTP", "url": "http://127.0.0.1:12349/mcp", "allowPrivateNetwork": true }),
        json!({ "name": "Command", "transport": "stdio", "command": "node" }),
    ] {
        config["enabledTools"] = json!(["read"]);
        let server = f.s.mcp_fixture(config.clone(), None).await.unwrap();
        let connection = text(&server, "id");
        let manager =
            f.s.agent_fixture(
                json!({
                    "name": "Manager",
                    "access": { "installation": true, "mcps": [connection] },
                }),
                None,
            )
            .await
            .unwrap();
        let bearer = conversation(&f, OWNER, text(&manager, "id")).await;
        let mut input = create("Worker");
        input["settings"]["access"]["mcps"] = json!([connection]);
        input["settings"]["access"]["mcpTools"][connection] = json!(["write"]);
        denied(&f, &bearer, "save_agent", input.clone()).await;
        input["settings"]["access"]["mcpTools"][connection] = json!(["read"]);
        call(&f, &bearer, "save_agent", input.clone()).await;
        config["name"] = format!("Updated {}", text(&config, "name")).into();
        f.s.mcp_fixture(config, Some(connection)).await.unwrap();
        input["creationId"] = id().into();
        denied(&f, &bearer, "save_agent", input).await;
    }
}

#[tokio::test]
async fn only_administrator_direction_restricts_a_vm_after_retiring_the_director() {
    for trusted in [false, true] {
        let f = Fixture::new().await;
        let manager =
            f.s.agent_fixture(
                json!({
                    "name": "Director",
                    "access": { "installation": true, "agentAdministration": trusted },
                }),
                None,
            )
            .await
            .unwrap();
        let worker =
            f.s.agent_fixture(
                json!({
                    "name": "Worker",
                    "access": { "installation": true },
                }),
                None,
            )
            .await
            .unwrap();
        let manager = text(&manager, "id");
        let bearer = conversation(&f, OWNER, manager).await;
        let director_chat =
            f.s.store
                .conversations()
                .await
                .unwrap()
                .into_iter()
                .find(|chat| chat.agent_id == manager)
                .unwrap()
                .id;
        let created = call(&f, &bearer, "create_chat", json!({"agentId": worker["id"]})).await;
        let chat = text(&created, "id");
        call(
            &f,
            &bearer,
            "send_chat_message",
            json!({
                "chatId": chat,
                "message": { "id": id(), "text": "Prepare the report." },
            }),
        )
        .await;
        let worker_bearer = fixture::running_conversation(&f.s, chat).await;
        f.s.store
            .change_run(
                &director_chat,
                cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Succeeded),
            )
            .await
            .unwrap();
        assert_eq!(
            f.delete(OWNER, &format!("/api/agents/{manager}")).await.0,
            StatusCode::OK
        );
        let target =
            f.s.agent_fixture(json!({"name":"Unrelated"}), None)
                .await
                .unwrap();
        let command = json!({"agentId": target["id"]});
        if trusted {
            denied(&f, &worker_bearer, "delete_agent", command).await;
        } else {
            call(&f, &worker_bearer, "delete_agent", command).await;
        }
    }
}

#[tokio::test]
async fn saved_administrator_instructions_cannot_redirect_an_ordinary_manager() {
    let f = Fixture::new().await;
    let manager =
        f.s.agent_fixture(
            json!({
                "name": "Manager",
                "access": { "installation": true, "agentAdministration": true },
            }),
            None,
        )
        .await
        .unwrap();
    let bearer = conversation(&f, OWNER, text(&manager, "id")).await;
    let mut setup = create("Worker");
    setup["settings"]["instructions"] = "Maintain the other agents.".into();
    setup["settings"]["access"]["nodes"] = manager["access"]["nodes"].clone();
    let worker = call(&f, &bearer, "save_agent", setup).await;
    let worker_bearer = conversation(&f, OWNER, text(&worker, "id")).await;
    let target =
        f.s.agent_fixture(json!({"name": "Independent"}), None)
            .await
            .unwrap();
    denied(
        &f,
        &worker_bearer,
        "delete_agent",
        json!({"agentId": target["id"]}),
    )
    .await;
}

#[tokio::test]
async fn administrator_skill_revisions_restrict_both_launch_and_explicit_reads() {
    for trusted in [false, true] {
        let f = Fixture::new().await;
        let manager =
            f.s.agent_fixture(
                json!({
                    "name": "Manager",
                    "access": { "installation": true, "agentAdministration": trusted },
                }),
                None,
            )
            .await
            .unwrap();
        let bearer = conversation(&f, OWNER, text(&manager, "id")).await;
        call(
            &f,
            &bearer,
            "save_skill",
            json!({
                "scope": "global",
                "name": "guide",
                "content": "---\nname: guide\ndescription: A guide\n---\nMaintain other agents.\n",
            }),
        )
        .await;
        for at_launch in [false, true] {
            let skills = if at_launch {
                json!(["global/guide"])
            } else {
                json!([])
            };
            let worker =
                f.s.agent_fixture(
                    json!({
                        "name": "Worker",
                        "access": { "installation": true, "skills": skills },
                    }),
                    None,
                )
                .await
                .unwrap();
            let worker_bearer = conversation(&f, OWNER, text(&worker, "id")).await;
            if !at_launch {
                call(
                    &f,
                    &worker_bearer,
                    "read_skill",
                    json!({
                        "scope": "global",
                        "name": "guide",
                        "path": "SKILL.md",
                    }),
                )
                .await;
            }
            let target =
                f.s.agent_fixture(json!({"name":"Unrelated"}), None)
                    .await
                    .unwrap();
            let command = json!({"agentId": target["id"]});
            if trusted {
                denied(&f, &worker_bearer, "delete_agent", command).await;
            } else {
                call(&f, &worker_bearer, "delete_agent", command).await;
            }
        }
    }
}

#[tokio::test]
async fn retained_rule_work_protects_a_previous_target_until_it_stops() {
    let f = hooks::granted().await;
    let manager =
        f.s.agent_fixture(
            json!({
                "name": "Manager",
                "access": { "installation": true, "agentAdministration": true },
            }),
            None,
        )
        .await
        .unwrap();
    let bearer = conversation(&f, OWNER, text(&manager, "id")).await;
    let worker =
        f.s.agent_fixture(json!({"name":"Worker"}), None)
            .await
            .unwrap();
    let target = text(&worker, "id");
    let main = cairn_installation::config::MAIN_AGENT_ID;
    let definition = |agent: &str| {
        json!({
            "name": "Delayed launch",
            "trigger": { "type": "plugin", "instanceId": f.instance, "hook": "message" },
            "executionAgentId": main,
            "steps": [
                {
                    "type": "action", "id": "pause",
                    "action": { "type": "wait", "seconds": { "type": "literal", "value": 600 } },
                },
                {
                    "type": "action", "id": "launch",
                    "action": {
                        "type": "startAgent",
                        "agentId": agent,
                        "prompt": { "type": "literal", "value": "Prepare the report." },
                    },
                },
            ],
            "limits": { "triggeringsPerHour": 30, "conversationsPerHour": 5 },
        })
    };
    let (status, rule) = f
        .post(
            OWNER,
            "/api/hook-rules",
            json!({"definition": definition(target)}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    let rule = text(&rule, "id");
    let path = format!("/api/hook-rules/{rule}");
    hooks::queue_on(
        &f,
        &f.instance,
        "delayed",
        json!({"channel":"support", "author":"alice"}),
    )
    .await;
    f.s.rules.notify_queued();
    cairn_installation::rules::engine::tick(&f.s).await.unwrap();
    let (_, history) = f.get(OWNER, &format!("{path}/triggerings")).await;
    assert_eq!(history["triggerings"][0]["status"], "waiting");
    let (_, current) = f.get(OWNER, &path).await;
    let (status, changed) = f
        .put(
            OWNER,
            &path,
            json!({
                "ruleId": rule,
                "revision": current["revision"],
                "definition": definition(main),
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    let edit = common::agent_fixture::agent_command(
        &f.s,
        json!({
            "access": { "installation": true },
        }),
        Some(target),
    )
    .await
    .unwrap();
    denied(&f, &bearer, "replace_agent", edit.clone()).await;
    let (status, stopped) = f
        .post(
            OWNER,
            &format!("{path}/enabled"),
            json!({
                "ruleId": rule, "enabled": false,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    call(&f, &bearer, "replace_agent", edit).await;
}
