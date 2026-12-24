//! Integration tests for managed Patchright browser access, encrypted persistent
//! browser profiles, Plan-turn enforcement, delegation coverage, and UI/MCP parity
//! (ADR-0101).
mod common;

use axum::{body::Body, http::StatusCode};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use cairn_installation::{
    auth::{InstallationIdentity, InstallationRole},
    plugins::agents,
    run_output,
    service::{self, Service},
};
use common::{AgentFixture, ChatRunFixture, node_fixture::StoreNodeFixture, relay_fixture};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;

const MEMBER: &str = "browser-member-account";

async fn service(root: &std::path::Path) -> Arc<Service> {
    let s = Service::new(common::config(root)).await.unwrap();
    std::fs::create_dir_all(&s.config.home).unwrap();
    relay_fixture::claimed(&s).await.unwrap();
    s
}

async fn http_call(
    app: &axum::Router,
    account: Option<&str>,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let identity = match account {
        Some(account) => InstallationIdentity::trusted(InstallationRole::Member, account),
        None => InstallationIdentity::trusted(InstallationRole::Owner, "fixture-owner"),
    };
    let mut builder = common::request(method, path).extension(identity);
    let request = if body.is_null() {
        builder.body(Body::empty()).unwrap()
    } else {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(body.to_string())).unwrap()
    };
    let response = common::send(app, request).await;
    (response.status(), common::read_json(response).await)
}

async fn mcp_call(
    app: &axum::Router,
    endpoint: &str,
    bearer: &str,
    name: &str,
    args: Value,
) -> Value {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": common::mcp_arguments(name, &args),
    });
    let request = common::request("POST", endpoint)
        .header("authorization", format!("Bearer {bearer}"))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = common::send(app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    common::read_json(response).await
}

async fn profile_channel(app: &axum::Router, bearer: &str, payload: Value) -> (StatusCode, Value) {
    let request = common::request("POST", "/browser-profile")
        .header("authorization", format!("Bearer {bearer}"))
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();
    let response = common::send(app, request).await;
    (response.status(), common::read_json(response).await)
}

async fn start_active_run(
    s: &Arc<Service>,
    agent_id: &str,
    provider: &str,
    plan: bool,
) -> (String, Value, String) {
    let (_chat, run) = s
        .chat_run_fixture(agent_id, None, "Check portal")
        .await
        .unwrap();
    let chat_id = run["chatId"].as_str().unwrap().to_owned();
    let provider_enum: cairn_contracts::AgentProvider =
        serde_json::from_value(json!(provider)).unwrap();
    let mut changes =
        cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running);
    changes.provider = Some(Some(provider_enum));
    if plan {
        changes.boundary = Some(json!({ "chatExecution": { "plan": true } }));
    }
    s.store.change_run(&chat_id, changes).await.unwrap();
    let stored = s.store.run(&chat_id).await.unwrap();
    let config = s.mcps.run_configuration(s, &stored).await.unwrap();
    let token = config["env"]["CAIRN_MCP_RUN_TOKEN"]
        .as_str()
        .unwrap()
        .to_owned();
    (chat_id, config, token)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[tokio::test]
async fn access_browser_parity_and_non_expansion_across_http_public_mcp_and_installation_mcp() {
    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;
    let app = relay_fixture::router(s.clone()).await.unwrap();

    // New agent defaults access.browser to false.
    let worker = s
        .agent_fixture(json!({ "name": "Portal Watcher" }), None)
        .await
        .unwrap();
    let worker_id = worker["id"].as_str().unwrap().to_owned();
    assert_eq!(worker["access"]["browser"], false);

    // Owner enables browser on a second agent so we can also test reduction via cairn_installation.
    let enabled_agent = s
        .agent_fixture(
            json!({ "name": "Browser Agent", "access": { "browser": true } }),
            None,
        )
        .await
        .unwrap();
    let enabled_id = enabled_agent["id"].as_str().unwrap().to_owned();
    assert_eq!(enabled_agent["access"]["browser"], true);

    // Manager agent with installation management (no browser).
    let manager = s
        .agent_fixture(
            json!({ "name": "Installer", "access": { "installation": true } }),
            None,
        )
        .await
        .unwrap();
    let (_, _, installation_token) =
        start_active_run(&s, manager["id"].as_str().unwrap(), "codex", false).await;

    let public_read = relay_fixture::grant(&s, &["read"]).await;
    let public_manage = relay_fixture::grant(&s, &["read", "manage"]).await;

    // Status matches across HTTP owner, Public MCP (read), and cairn_installation.
    let (status, http_profile) = http_call(
        &app,
        None,
        "GET",
        &format!("/api/agents/{worker_id}/browser-profile"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{http_profile}");
    assert_eq!(http_profile["agentId"], worker_id);
    assert_eq!(http_profile["enabled"], false);
    assert_eq!(http_profile["hasProfile"], false);
    assert_eq!(http_profile["inUse"], false);
    assert_eq!(http_profile["sizeBytes"], 0);

    for (endpoint, token) in [
        ("/mcp", &public_read),
        ("/mcp-installation", &installation_token),
    ] {
        let reply = mcp_call(
            &app,
            endpoint,
            token,
            "get_agent_browser_profile",
            json!({ "agentId": worker_id }),
        )
        .await;
        assert_ne!(reply["result"]["isError"], true, "{reply}");
        assert_eq!(
            reply["result"]["structuredContent"]["result"], http_profile,
            "parity mismatch on {endpoint}"
        );
    }

    // Member account cannot read or delete browser profile via HTTP.
    relay_fixture::add_member(&s, MEMBER, "membership-browser").await;
    let (member_status, _) = http_call(
        &app,
        Some(MEMBER),
        "GET",
        &format!("/api/agents/{worker_id}/browser-profile"),
        Value::Null,
    )
    .await;
    assert_eq!(member_status, StatusCode::FORBIDDEN);
    let (member_del_status, _) = http_call(
        &app,
        Some(MEMBER),
        "DELETE",
        &format!("/api/agents/{worker_id}/browser-profile"),
        Value::Null,
    )
    .await;
    assert_eq!(member_del_status, StatusCode::FORBIDDEN);

    // Public MCP read-only grant cannot delete a browser profile.
    let read_delete = mcp_call(
        &app,
        "/mcp",
        &public_read,
        "delete_agent_browser_profile",
        json!({ "agentId": worker_id }),
    )
    .await;
    assert_eq!(read_delete["result"]["isError"], true, "{read_delete}");

    // cairn_installation cannot enable access.browser (non-expansion), neither on save nor replace.
    let expand_create = mcp_call(
        &app,
        "/mcp-installation",
        &installation_token,
        "save_agent",
        json!({
            "settings": {
                "name": "Unauthorized Browser",
                "provider": "codex",
                "access": { "browser": true },
            }
        }),
    )
    .await;
    assert_eq!(expand_create["result"]["isError"], true, "{expand_create}");

    let mut worker_settings = worker.clone();
    worker_settings["access"]["browser"] = json!(true);
    let expand_replace = mcp_call(
        &app,
        "/mcp-installation",
        &installation_token,
        "replace_agent",
        json!({
            "agentId": worker_id,
            "revision": worker["revision"],
            "settings": {
                "name": worker["name"],
                "provider": worker["provider"],
                "access": worker_settings["access"],
            }
        }),
    )
    .await;
    assert_eq!(
        expand_replace["result"]["isError"], true,
        "{expand_replace}"
    );

    // cairn_installation CAN reduce access.browser from true to false.
    let mut reduced_access = enabled_agent["access"].clone();
    reduced_access["browser"] = json!(false);
    let reduce_reply = mcp_call(
        &app,
        "/mcp-installation",
        &installation_token,
        "replace_agent",
        json!({
            "agentId": enabled_id,
            "revision": enabled_agent["revision"],
            "settings": {
                "name": enabled_agent["name"],
                "provider": enabled_agent["provider"],
                "access": reduced_access,
                "exclusiveNodes": [],
                "plugins": [],
            },
            "review": {
                "nativeNodeReviews": [],
                "reapproveDelegations": [],
            },
        }),
    )
    .await;
    assert_ne!(reduce_reply["result"]["isError"], true, "{reduce_reply}");
    assert_eq!(
        reduce_reply["result"]["structuredContent"]["result"]["access"]["browser"],
        false
    );

    // Public MCP manage scope can call delete_agent_browser_profile cleanly when empty.
    let public_del = mcp_call(
        &app,
        "/mcp",
        &public_manage,
        "delete_agent_browser_profile",
        json!({ "agentId": worker_id }),
    )
    .await;
    assert_ne!(public_del["result"]["isError"], true, "{public_del}");
    assert_eq!(
        public_del["result"]["structuredContent"]["result"],
        json!({ "agentId": worker_id, "deleted": false })
    );
}

#[tokio::test]
async fn run_configuration_and_prompt_inject_cairn_browser_for_all_providers_and_block_plan_turns()
{
    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;

    let enabled = s
        .agent_fixture(
            json!({ "name": "Browser Ready", "access": { "browser": true } }),
            None,
        )
        .await
        .unwrap();
    let enabled_id = enabled["id"].as_str().unwrap();

    let disabled = s
        .agent_fixture(
            json!({ "name": "No Browser", "access": { "browser": false } }),
            None,
        )
        .await
        .unwrap();
    let disabled_id = disabled["id"].as_str().unwrap();

    for provider in ["codex", "claude", "opencode", "antigravity"] {
        let provider_agent = s
            .agent_fixture(
                json!({
                    "name": format!("Browser Ready {provider}"),
                    "provider": provider,
                    "model": if provider == "opencode" { "openai/gpt-5" } else { "" },
                    "access": { "browser": true },
                }),
                None,
            )
            .await
            .unwrap();
        let (chat_id, cfg, _) =
            start_active_run(&s, provider_agent["id"].as_str().unwrap(), provider, false).await;
        match provider {
            "codex" => {
                assert_eq!(
                    cfg["codexConfig"]["cairn_browser"]["args"],
                    json!(["browser-mcp"]),
                    "missing cairn_browser in codexConfig: {cfg}"
                );
            }
            "claude" => {
                assert_eq!(
                    cfg["claudeMcps"]["mcpServers"]["cairn_browser"]["args"],
                    json!(["browser-mcp"]),
                    "missing cairn_browser in claudeMcps: {cfg}"
                );
            }
            "opencode" => {
                assert!(
                    cfg["opencodeConfig"]["mcp"]["cairn_browser"]["command"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|arg| arg == "browser-mcp"),
                    "missing cairn_browser in opencodeConfig: {cfg}"
                );
            }
            "antigravity" => {
                assert_eq!(
                    cfg["antigravityMcp"]["mcpServers"]["cairn_browser"]["args"],
                    json!(["browser-mcp"]),
                    "missing cairn_browser in antigravityMcp: {cfg}"
                );
            }
            _ => unreachable!(),
        }
        let stored = s.store.run(&chat_id).await.unwrap();
        let prompt = run_output::prompt(&agents::with_instructions(&s, &stored).await, false);
        assert!(prompt.contains("cairn_browser"), "{provider}: {prompt}");
        assert!(prompt.contains("Patchright"), "{provider}: {prompt}");
        assert!(
            prompt.contains("browser_fill secret"),
            "{provider}: {prompt}"
        );
        assert!(prompt.contains("CAPTCHA"), "{provider}: {prompt}");
        assert!(
            prompt.contains("solve it autonomously"),
            "{provider}: {prompt}"
        );
        assert!(prompt.contains("iframe"), "{provider}: {prompt}");
        s.mcps.revoke_run(&s, &chat_id).await.unwrap();
        s.store
            .change_run(
                &chat_id,
                cairn_installation::runs::RunChanges::finished(
                    cairn_contracts::RunStatus::Succeeded,
                    1,
                ),
            )
            .await
            .unwrap();
    }

    // Disabled agent gets neither MCP entry nor browser instructions.
    let (disabled_chat, disabled_cfg, _) = start_active_run(&s, disabled_id, "codex", false).await;
    assert!(disabled_cfg["codexConfig"].get("cairn_browser").is_none());
    let disabled_run = s.store.run(&disabled_chat).await.unwrap();
    let disabled_prompt =
        run_output::prompt(&agents::with_instructions(&s, &disabled_run).await, false);
    assert!(!disabled_prompt.contains("cairn_browser"));
    s.mcps.revoke_run(&s, &disabled_chat).await.unwrap();

    // Plan turns (ADR-0080) must omit cairn_browser and reject /browser-profile calls.
    let (plan_chat, plan_cfg, plan_token) = start_active_run(&s, enabled_id, "codex", true).await;
    assert!(plan_cfg["codexConfig"].get("cairn_browser").is_none());
    let plan_run = s.store.run(&plan_chat).await.unwrap();
    let plan_prompt = run_output::prompt(&agents::with_instructions(&s, &plan_run).await, false);
    assert!(!plan_prompt.contains("cairn_browser"));

    let app = relay_fixture::router(s.clone()).await.unwrap();
    let (plan_status, _) =
        profile_channel(&app, &plan_token, json!({ "action": "pull_start" })).await;
    assert_eq!(plan_status, StatusCode::FORBIDDEN);
    s.mcps.revoke_run(&s, &plan_chat).await.unwrap();
}

#[tokio::test]
async fn encrypted_profile_chunked_roundtrip_leases_live_revocation_and_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;
    let app = relay_fixture::router(s.clone()).await.unwrap();

    let agent = s
        .agent_fixture(
            json!({ "name": "Portal Runner", "access": { "browser": true } }),
            None,
        )
        .await
        .unwrap();
    let agent_id = agent["id"].as_str().unwrap().to_owned();

    // Start Run 1 and pull initial empty profile (acquires lease).
    let (chat1, _, token1) = start_active_run(&s, &agent_id, "codex", false).await;
    let (status, pull1) = profile_channel(&app, &token1, json!({ "action": "pull_start" })).await;
    assert_eq!(status, StatusCode::OK, "{pull1}");
    assert_eq!(pull1["totalBytes"], 0);
    let lease1 = pull1["leaseId"].as_str().unwrap().to_owned();

    // Status reports inUse = true; Run 2 gets 409; DELETE gets 409.
    let (_, in_use_status) = http_call(
        &app,
        None,
        "GET",
        &format!("/api/agents/{agent_id}/browser-profile"),
        Value::Null,
    )
    .await;
    assert_eq!(in_use_status["inUse"], true);

    let (chat2, _, token2) = start_active_run(&s, &agent_id, "codex", false).await;
    let (conflict_status, _) =
        profile_channel(&app, &token2, json!({ "action": "pull_start" })).await;
    assert_eq!(conflict_status, StatusCode::CONFLICT);

    let (del_conflict, _) = http_call(
        &app,
        None,
        "DELETE",
        &format!("/api/agents/{agent_id}/browser-profile"),
        Value::Null,
    )
    .await;
    assert_eq!(del_conflict, StatusCode::CONFLICT);

    // Push a >300 KiB payload across 2 chunks with a secret marker inside.
    let marker = b"SUPER_SECRET_SESSION_COOKIE_VALUE_987654321";
    let mut payload = vec![0x42u8; 310 * 1024];
    payload[1024..1024 + marker.len()].copy_from_slice(marker);
    let digest = sha256_hex(&payload);
    let chunk_size = 256 * 1024;

    let (start_status, start_out) = profile_channel(
        &app,
        &token1,
        json!({
            "action": "push_start",
            "leaseId": lease1,
            "totalBytes": payload.len(),
            "sha256": digest,
        }),
    )
    .await;
    assert_eq!(start_status, StatusCode::OK, "{start_out}");
    let upload_id = start_out["uploadId"].as_str().unwrap().to_owned();

    let mut offset = 0usize;
    while offset < payload.len() {
        let end = (offset + chunk_size).min(payload.len());
        let (chunk_status, chunk_out) = profile_channel(
            &app,
            &token1,
            json!({
                "action": "push_chunk",
                "leaseId": lease1,
                "uploadId": upload_id,
                "offset": offset,
                "data": STANDARD.encode(&payload[offset..end]),
            }),
        )
        .await;
        assert_eq!(chunk_status, StatusCode::OK, "{chunk_out}");
        offset = end;
    }

    let (commit_status, commit_out) = profile_channel(
        &app,
        &token1,
        json!({
            "action": "push_commit",
            "leaseId": lease1,
            "uploadId": upload_id,
            "release": false,
        }),
    )
    .await;
    assert_eq!(commit_status, StatusCode::OK, "{commit_out}");
    assert!(commit_out["sizeBytes"].as_u64().unwrap() >= payload.len() as u64);

    // Ciphertext file on disk must exist (keyed by immutable revision) and must NOT contain plaintext marker.
    let revision = commit_out["revision"].as_str().unwrap();
    let enc_path = s
        .config
        .data_dir
        .join("browser-profiles")
        .join(format!("{agent_id}.{revision}.enc"));
    let disk_bytes = std::fs::read(&enc_path).expect("encrypted profile on disk");
    assert_eq!(commit_out["sizeBytes"], disk_bytes.len() as u64);
    assert!(
        !disk_bytes
            .windows(marker.len())
            .any(|window| window == marker),
        "encrypted browser profile on disk leaked plaintext session data!"
    );
    // Heartbeat renews the lease and validates live authority.
    let (hb_status, hb_out) = profile_channel(
        &app,
        &token1,
        json!({ "action": "heartbeat", "leaseId": lease1 }),
    )
    .await;
    assert_eq!(hb_status, StatusCode::OK, "{hb_out}");
    assert_eq!(hb_out["ok"], true);

    // Release Run 1 lease.
    let (rel_status, _) = profile_channel(
        &app,
        &token1,
        json!({ "action": "release", "leaseId": lease1 }),
    )
    .await;
    assert_eq!(rel_status, StatusCode::OK);
    s.mcps.revoke_run(&s, &chat1).await.unwrap();

    // Run 2 now pulls the multi-chunk profile and reconstructs exact bytes.
    let (pull2_status, pull2) =
        profile_channel(&app, &token2, json!({ "action": "pull_start" })).await;
    assert_eq!(pull2_status, StatusCode::OK, "{pull2}");
    let lease2 = pull2["leaseId"].as_str().unwrap().to_owned();
    assert_eq!(pull2["totalBytes"], payload.len() as u64);
    assert_eq!(pull2["sha256"], digest);
    assert!(pull2["nextOffset"].as_u64().is_some());

    let mut reconstructed = STANDARD.decode(pull2["data"].as_str().unwrap()).unwrap();
    let mut next_offset = pull2["nextOffset"].as_u64();
    while let Some(offset) = next_offset {
        let (chunk_status, chunk) = profile_channel(
            &app,
            &token2,
            json!({
                "action": "pull_chunk",
                "leaseId": lease2,
                "offset": offset,
            }),
        )
        .await;
        assert_eq!(chunk_status, StatusCode::OK, "{chunk}");
        let bytes = STANDARD.decode(chunk["data"].as_str().unwrap()).unwrap();
        reconstructed.extend_from_slice(&bytes);
        next_offset = chunk["nextOffset"].as_u64();
    }
    assert_eq!(reconstructed, payload);

    // Live revocation: owner disables access.browser -> Run 2 immediately loses channel access.
    let mut disabled_access = agent["access"].clone();
    disabled_access["browser"] = json!(false);
    let (put_status, updated) = http_call(
        &app,
        None,
        "PUT",
        &format!("/api/agents/{agent_id}"),
        json!({
            "agentId": agent_id,
            "revision": agent["revision"],
            "settings": {
                "name": agent["name"],
                "provider": agent["provider"],
                "access": disabled_access,
                "exclusiveNodes": [],
                "plugins": [],
            },
            "review": {
                "nativeNodeReviews": [],
                "reapproveDelegations": [],
            },
        }),
    )
    .await;
    assert_eq!(put_status, StatusCode::OK, "{updated}");

    let (revoked_status, _) =
        profile_channel(&app, &token2, json!({ "action": "pull_start" })).await;
    assert_eq!(revoked_status, StatusCode::FORBIDDEN);

    // Revoking Run 2 releases the lease so deletion succeeds and wipes the file.
    s.mcps.revoke_run(&s, &chat2).await.unwrap();
    let (del_status, del_out) = http_call(
        &app,
        None,
        "DELETE",
        &format!("/api/agents/{agent_id}/browser-profile"),
        Value::Null,
    )
    .await;
    assert_eq!(del_status, StatusCode::OK, "{del_out}");
    assert_eq!(del_out, json!({ "agentId": agent_id, "deleted": true }));
    assert!(
        !enc_path.exists(),
        "encrypted profile file should be removed"
    );
}

#[tokio::test]
async fn delegation_coverage_checks_browser_and_delete_agent_cleans_up_profile_file() {
    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;
    let app = relay_fixture::router(s.clone()).await.unwrap();

    let parent_no_browser = s
        .agent_fixture(
            json!({ "name": "Parent No Browser", "access": { "browser": false, "delegation": true } }),
            None,
        )
        .await
        .unwrap();
    let parent_with_browser = s
        .agent_fixture(
            json!({ "name": "Parent With Browser", "access": { "browser": true, "delegation": true } }),
            None,
        )
        .await
        .unwrap();
    let child_browser = s
        .agent_fixture(
            json!({ "name": "Child Browser", "access": { "browser": true } }),
            None,
        )
        .await
        .unwrap();

    // Coverage check: parent without browser cannot cover child with browser.
    assert!(
        !service::covers(&parent_no_browser, &child_browser),
        "agent without browser must not cover agent with browser"
    );
    assert!(
        service::covers(&parent_with_browser, &child_browser),
        "agent with browser must cover child with browser"
    );

    // Create a profile for a disposable agent, then delete the agent -> encrypted file must be deleted.
    let disposable = s
        .agent_fixture(
            json!({ "name": "Disposable Browser", "access": { "browser": true } }),
            None,
        )
        .await
        .unwrap();
    let disp_id = disposable["id"].as_str().unwrap().to_owned();
    let (chat_id, _, token) = start_active_run(&s, &disp_id, "codex", false).await;
    let (p_status, p_out) = profile_channel(&app, &token, json!({ "action": "pull_start" })).await;
    assert_eq!(p_status, StatusCode::OK, "{p_out}");
    let lease_id = p_out["leaseId"].as_str().unwrap().to_owned();
    let small = b"small-browser-archive-bytes";
    let (commit_status, commit_out) = profile_channel(
        &app,
        &token,
        json!({
            "action": "push_commit",
            "leaseId": lease_id,
            "release": true,
            "totalBytes": small.len(),
            "sha256": sha256_hex(small),
            "data": STANDARD.encode(small),
        }),
    )
    .await;
    assert_eq!(commit_status, StatusCode::OK, "{commit_out}");
    s.mcps.revoke_run(&s, &chat_id).await.unwrap();
    s.store
        .change_run(
            &chat_id,
            cairn_installation::runs::RunChanges::finished(
                cairn_contracts::RunStatus::Succeeded,
                1,
            ),
        )
        .await
        .unwrap();

    let disp_rev = commit_out["revision"].as_str().unwrap();
    let enc_path = s
        .config
        .data_dir
        .join("browser-profiles")
        .join(format!("{disp_id}.{disp_rev}.enc"));
    assert!(enc_path.exists());

    // Finish run and delete chat so agent is unused, then delete agent.
    s.store
        .change_run(
            &chat_id,
            cairn_installation::runs::RunChanges::finished(
                cairn_contracts::RunStatus::Succeeded,
                1,
            ),
        )
        .await
        .unwrap();
    let (chat_del, chat_del_body) = http_call(
        &app,
        None,
        "DELETE",
        &format!("/api/chats/{chat_id}"),
        json!({ "confirm": true }),
    )
    .await;
    assert_eq!(chat_del, StatusCode::OK, "{chat_del_body}");

    // If the profile cannot be set aside, the agent is not deleted and its profile stays.
    let profiles_dir = s.config.data_dir.join("browser-profiles");
    std::fs::set_permissions(
        &profiles_dir,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o500),
    )
    .unwrap();
    let enforced = std::fs::write(profiles_dir.join("probe"), b"").is_err();
    if enforced {
        let (blocked, blocked_body) = http_call(
            &app,
            None,
            "DELETE",
            &format!("/api/agents/{disp_id}"),
            Value::Null,
        )
        .await;
        assert_eq!(blocked, StatusCode::INTERNAL_SERVER_ERROR, "{blocked_body}");
        assert!(s.store.agent(&disp_id).await.unwrap().is_some());
        assert!(enc_path.exists());
    }
    std::fs::set_permissions(
        &profiles_dir,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
    )
    .unwrap();
    let _ = std::fs::remove_file(profiles_dir.join("probe"));

    let (agent_del, _) = http_call(
        &app,
        None,
        "DELETE",
        &format!("/api/agents/{disp_id}"),
        Value::Null,
    )
    .await;
    assert_eq!(agent_del, StatusCode::OK);
    assert!(
        !enc_path.exists(),
        "deleting agent must remove encrypted browser profile file"
    );

    // Files left by an agent that no longer exists are removed at the next start.
    let orphan = profiles_dir.join(format!("{disp_id}.{disp_rev}.enc.deleting"));
    std::fs::write(&orphan, b"leftover").unwrap();
    let child_id = child_browser["id"].as_str().unwrap();
    let kept = profiles_dir.join(format!("{child_id}.enc"));
    std::fs::write(&kept, b"live-agent").unwrap();
    // A live agent without a recorded profile keeps no staged file either.
    let committed_deletion =
        profiles_dir.join(format!("{child_id}.{}.enc.deleting", uuid::Uuid::new_v4()));
    std::fs::write(&committed_deletion, b"deleted-revision").unwrap();
    let _restarted = service(root.path()).await;
    for _ in 0..100 {
        if !orphan.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        !orphan.exists(),
        "orphaned profile files are swept at start"
    );
    for _ in 0..100 {
        if !committed_deletion.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        !committed_deletion.exists(),
        "staged files of a committed deletion are swept"
    );
    assert!(kept.exists(), "a live agent's profile is kept");
}

#[tokio::test]
async fn a_retried_pull_with_the_same_acquisition_key_takes_back_its_own_lease() {
    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;
    let app = relay_fixture::router(s.clone()).await.unwrap();
    let agent = s
        .agent_fixture(
            json!({ "name": "Retry Runner", "access": { "browser": true } }),
            None,
        )
        .await
        .unwrap();
    let agent_id = agent["id"].as_str().unwrap().to_owned();
    let (_, _, token) = start_active_run(&s, &agent_id, "codex", false).await;
    let key = "6f1c2a4e-acquisition-key-0001";

    let (first, first_body) = profile_channel(
        &app,
        &token,
        json!({ "action": "pull_start", "acquisitionKey": key }),
    )
    .await;
    assert_eq!(first, StatusCode::OK, "{first_body}");
    // The response was lost: the same process retries with the same key.
    let (retry, retry_body) = profile_channel(
        &app,
        &token,
        json!({ "action": "pull_start", "acquisitionKey": key }),
    )
    .await;
    assert_eq!(retry, StatusCode::OK, "{retry_body}");
    assert_ne!(retry_body["leaseId"], first_body["leaseId"]);
    // Without the key, or with another one, the lease stays exclusive.
    for body in [
        json!({ "action": "pull_start" }),
        json!({ "action": "pull_start", "acquisitionKey": "another-acquisition-key-0002" }),
    ] {
        let (status, _) = profile_channel(&app, &token, body).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    // Another conversation never takes the lease, even with the same key.
    let (_, _, other) = start_active_run(&s, &agent_id, "codex", false).await;
    let (status, _) = profile_channel(
        &app,
        &other,
        json!({ "action": "pull_start", "acquisitionKey": key }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    // The first lease was replaced: only the retried one is valid.
    let (stale, _) = profile_channel(
        &app,
        &token,
        json!({ "action": "heartbeat", "leaseId": first_body["leaseId"] }),
    )
    .await;
    assert_eq!(stale, StatusCode::CONFLICT);
    let (live, live_body) = profile_channel(
        &app,
        &token,
        json!({ "action": "heartbeat", "leaseId": retry_body["leaseId"] }),
    )
    .await;
    assert_eq!(live, StatusCode::OK, "{live_body}");
}

#[tokio::test]
async fn unauthorized_delete_returns_403_while_leased_and_merge_or_installation_mcp_deletes_profile_files()
 {
    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;
    let app = relay_fixture::router(s.clone()).await.unwrap();

    let source = s
        .agent_fixture(
            json!({ "name": "Source Browser", "access": { "browser": true } }),
            None,
        )
        .await
        .unwrap();
    let source_id = source["id"].as_str().unwrap().to_owned();
    let target = s
        .agent_fixture(
            json!({ "name": "Target Browser", "access": { "browser": true } }),
            None,
        )
        .await
        .unwrap();
    let target_id = target["id"].as_str().unwrap().to_owned();

    let manager = s
        .agent_fixture(
            json!({ "name": "Installer", "access": { "installation": true } }),
            None,
        )
        .await
        .unwrap();
    let (_, _, installation_token) =
        start_active_run(&s, manager["id"].as_str().unwrap(), "codex", false).await;

    // Seed a profile on source and keep lease held during member unauthorized check.
    let (chat_id, _, token) = start_active_run(&s, &source_id, "codex", false).await;
    let (p_status, p_out) = profile_channel(&app, &token, json!({ "action": "pull_start" })).await;
    assert_eq!(p_status, StatusCode::OK, "{p_out}");
    let lease_id = p_out["leaseId"].as_str().unwrap().to_owned();

    // Member attempting DELETE while profile is leased must get 403 Forbidden (not 409).
    relay_fixture::add_member(&s, MEMBER, "membership-browser-2").await;
    let (member_status, _) = http_call(
        &app,
        Some(MEMBER),
        "DELETE",
        &format!("/api/agents/{source_id}/browser-profile"),
        Value::Null,
    )
    .await;
    assert_eq!(member_status, StatusCode::FORBIDDEN);

    let archive = b"encrypted-session-payload";
    let (commit_status, commit_out) = profile_channel(
        &app,
        &token,
        json!({
            "action": "push_commit",
            "leaseId": lease_id,
            "release": true,
            "totalBytes": archive.len(),
            "sha256": sha256_hex(archive),
            "data": STANDARD.encode(archive),
        }),
    )
    .await;
    assert_eq!(commit_status, StatusCode::OK, "{commit_out}");
    s.mcps.revoke_run(&s, &chat_id).await.unwrap();
    s.store
        .change_run(
            &chat_id,
            cairn_installation::runs::RunChanges::finished(
                cairn_contracts::RunStatus::Succeeded,
                1,
            ),
        )
        .await
        .unwrap();

    let source_rev = commit_out["revision"].as_str().unwrap();
    let source_enc = s
        .config
        .data_dir
        .join("browser-profiles")
        .join(format!("{source_id}.{source_rev}.enc"));
    assert!(source_enc.exists());

    // cairn_installation deletes the non-empty idle profile cleanly.
    let del_reply = mcp_call(
        &app,
        "/mcp-installation",
        &installation_token,
        "delete_agent_browser_profile",
        json!({ "agentId": source_id }),
    )
    .await;
    assert_ne!(del_reply["result"]["isError"], true, "{del_reply}");
    assert_eq!(
        del_reply["result"]["structuredContent"]["result"],
        json!({ "agentId": source_id, "deleted": true })
    );
    assert!(!source_enc.exists());

    // Re-seed profile on source, finish its chat, and merge source into target -> removes source .enc.
    let (chat2, _, token2) = start_active_run(&s, &source_id, "codex", false).await;
    let (_, p2) = profile_channel(&app, &token2, json!({ "action": "pull_start" })).await;
    let lease2 = p2["leaseId"].as_str().unwrap().to_owned();
    let (c2, c2_out) = profile_channel(
        &app,
        &token2,
        json!({
            "action": "push_commit",
            "leaseId": lease2,
            "release": true,
            "totalBytes": archive.len(),
            "sha256": sha256_hex(archive),
            "data": STANDARD.encode(archive),
        }),
    )
    .await;
    assert_eq!(c2, StatusCode::OK);
    let source_rev2 = c2_out["revision"].as_str().unwrap();
    let source_enc2 = s
        .config
        .data_dir
        .join("browser-profiles")
        .join(format!("{source_id}.{source_rev2}.enc"));
    s.mcps.revoke_run(&s, &chat2).await.unwrap();
    s.store
        .change_run(
            &chat2,
            cairn_installation::runs::RunChanges::finished(
                cairn_contracts::RunStatus::Succeeded,
                2,
            ),
        )
        .await
        .unwrap();
    assert!(source_enc2.exists());

    let (merge_status, merge_body) = http_call(
        &app,
        None,
        "POST",
        &format!("/api/agents/{source_id}/merge"),
        json!({
            "sourceId": source_id,
            "targetId": target_id,
            "confirm": true,
        }),
    )
    .await;
    assert_eq!(merge_status, StatusCode::OK, "{merge_body}");
    assert!(
        !source_enc2.exists(),
        "merging agent must remove source encrypted browser profile file"
    );
}

#[tokio::test]
async fn hook_rule_launched_conversation_inherits_cairn_browser_and_instructions() {
    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;
    s.code_mode.use_worker(env!("CARGO_BIN_EXE_cairn").into());
    let app = relay_fixture::router(s.clone()).await.unwrap();

    let watcher = s
        .agent_fixture(
            json!({
                "name": "Daily Portal Watcher",
                "access": { "browser": true },
            }),
            None,
        )
        .await
        .unwrap();
    let watcher_id = watcher["id"].as_str().unwrap().to_owned();

    let (create_status, created) = http_call(
        &app,
        None,
        "POST",
        "/api/hook-rules",
        json!({
            "definition": {
                "name": "Daily portal check",
                "trigger": { "type": "clock", "cron": "0 8 * * *", "timezone": "UTC" },
                "executionAgentId": watcher_id,
                "limits": { "triggeringsPerHour": 2, "conversationsPerHour": 2 },
                "steps": [],
                "handler": { "tools": [] },
                "code": "await cairn.startAgent({ prompt: 'Check Indy and SIE portals' });",
            },
            "enabled": true,
        }),
    )
    .await;
    assert_eq!(create_status, StatusCode::OK, "{created}");
    let rule_id = created["id"].as_str().unwrap().to_owned();

    // Agent preview must report the configured hook rule in hookRules audience data.
    let watcher_current = s.store.agent(&watcher_id).await.unwrap().unwrap();
    let (preview_status, preview_body) = http_call(
        &app,
        None,
        "POST",
        &format!("/api/agents/{watcher_id}/preview"),
        json!({
            "agentId": watcher_id,
            "revision": watcher_current.revision,
            "settings": watcher_current.settings,
            "review": {},
        }),
    )
    .await;
    assert_eq!(preview_status, StatusCode::OK, "{preview_body}");
    assert_eq!(
        preview_body["hookRules"],
        json!(["Daily portal check"]),
        "preview_agent must return hookRules that use this agent: {preview_body}"
    );

    let (run_status, triggered) = http_call(
        &app,
        None,
        "POST",
        &format!("/api/hook-rules/{rule_id}/run"),
        json!({ "ruleId": rule_id }),
    )
    .await;
    assert_eq!(run_status, StatusCode::OK, "{triggered}");
    cairn_installation::rules::engine::tick(&s).await.unwrap();
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();

    // Find the conversation created by the rule and verify cairn_browser + default instructions.
    let (chats_status, chats) = http_call(&app, None, "GET", "/api/chats", Value::Null).await;
    assert_eq!(chats_status, StatusCode::OK, "{chats}");
    let chat_id = chats
        .as_array()
        .unwrap()
        .iter()
        .find(|chat| chat["agentId"] == watcher_id)
        .and_then(|chat| chat["id"].as_str())
        .expect("rule must create a conversation for the browser-enabled agent");
    let (detail_status, detail) = http_call(
        &app,
        None,
        "GET",
        &format!("/api/chats/{chat_id}"),
        Value::Null,
    )
    .await;
    assert_eq!(detail_status, StatusCode::OK, "{detail}");
    let run_id = detail["execution"]["chatId"]
        .as_str()
        .expect("rule conversation must have an execution run");
    let rule_run = s.store.run(run_id).await.unwrap();
    let cfg = s.mcps.run_configuration(&s, &rule_run).await.unwrap();
    assert_eq!(
        cfg["codexConfig"]["cairn_browser"]["args"],
        json!(["browser-mcp"]),
        "hook-rule run must receive cairn_browser MCP server: {cfg}"
    );
    let prompt = run_output::prompt(&agents::with_instructions(&s, &rule_run).await, false);
    assert!(
        prompt.contains("cairn_browser") && prompt.contains("Patchright"),
        "hook-rule run prompt must instruct agent to use Patchright browser by default: {prompt}"
    );
}

#[tokio::test]
async fn delegated_run_browser_profile_revocation_cross_run_bearer_and_vm_no_sandbox_env() {
    let dir = tempfile::tempdir().unwrap();
    let s = service(dir.path()).await;
    let app = cairn_installation::http::router(s.clone()).await.unwrap();

    let parent = s
        .agent_fixture(
            json!({
                "name": "Browser Coordinator",
                "access": { "browser": true, "delegation": true },
            }),
            None,
        )
        .await
        .unwrap();
    let parent_id = parent["id"].as_str().unwrap().to_owned();
    let child = s
        .agent_fixture(
            json!({
                "name": "Browser Worker",
                "access": { "browser": true },
            }),
            None,
        )
        .await
        .unwrap();
    let child_id = child["id"].as_str().unwrap().to_owned();

    // 1. Firecracker VM runs propagate CAIRN_BROWSER_NO_SANDBOX=1 to cairn_browser MCP env.
    let (parent_chat, _, parent_token) = start_active_run(&s, &parent_id, "codex", false).await;
    let mut vm_run = s.store.run(&parent_chat).await.unwrap();
    vm_run["snapshot"]["agent"]["access"]["nodes"] = Value::Null;
    let vm_cfg = s.mcps.run_configuration(&s, &vm_run).await.unwrap();
    assert_eq!(
        vm_cfg["codexConfig"]["cairn_browser"]["env"]["CAIRN_BROWSER_NO_SANDBOX"], "1",
        "Firecracker VM MCP config must pass CAIRN_BROWSER_NO_SANDBOX=1: {vm_cfg}"
    );

    // 2. Bogus bearer is rejected on /browser-profile, and push_start distinguishes 400 vs 413.
    let (bad_status, _) = profile_channel(
        &app,
        "not-a-valid-run-token",
        json!({ "action": "pull_start" }),
    )
    .await;
    assert_eq!(bad_status, StatusCode::UNAUTHORIZED);
    let (zero_status, _) = profile_channel(
        &app,
        &parent_token,
        json!({ "action": "push_start", "leaseId": "x", "totalBytes": 0, "sha256": "0".repeat(64) }),
    )
    .await;
    assert_eq!(zero_status, StatusCode::BAD_REQUEST);
    let (huge_status, _) = profile_channel(
        &app,
        &parent_token,
        json!({
            "action": "push_start",
            "leaseId": "x",
            "totalBytes": cairn_installation::browser_profiles::MAX_PROFILE_BYTES + 1,
            "sha256": "0".repeat(64),
        }),
    )
    .await;
    assert_eq!(huge_status, StatusCode::PAYLOAD_TOO_LARGE);

    // 3. Cross-agent delegation to a DIFFERENT browser-enabled agent must be refused (profile boundary).
    let cross_denied = cairn_installation::delegation::delegate(
        &s,
        &parent_token,
        &json!({
            "task": "Try to cross into Browser Worker's persistent profile",
            "agentId": child_id,
        }),
    )
    .await;
    assert_eq!(
        cross_denied.unwrap_err().status,
        403,
        "cross-agent delegation must not cross another agent's browser profile boundary"
    );

    // Self-delegation (same agent, same browser profile) succeeds.
    let delegated = cairn_installation::delegation::delegate(
        &s,
        &parent_token,
        &json!({
            "task": "Verify portal status using Patchright",
            "agentId": parent_id,
        }),
    )
    .await
    .unwrap();
    let child_chat = delegated["chatId"]
        .as_str()
        .expect("delegate_task must return child chatId")
        .to_owned();

    // Start the delegated child run and verify it can lease & commit its encrypted browser profile.
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    s.store
        .change_run(
            &child_chat,
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
        )
        .await
        .unwrap();
    let child_run = s.store.run(&child_chat).await.unwrap();
    let child_cfg = s.mcps.run_configuration(&s, &child_run).await.unwrap();
    let child_token = child_cfg["env"]["CAIRN_MCP_RUN_TOKEN"]
        .as_str()
        .unwrap()
        .to_owned();

    let (pull_ok, pull_body) =
        profile_channel(&app, &child_token, json!({ "action": "pull_start" })).await;
    assert_eq!(pull_ok, StatusCode::OK, "{pull_body}");
    let lease_id = pull_body["leaseId"].as_str().unwrap().to_owned();

    // Cross-run bearer: parent's token cannot release or heartbeat child's lease.
    let (cross_status, _) = profile_channel(
        &app,
        &parent_token,
        json!({ "action": "release", "leaseId": lease_id }),
    )
    .await;
    assert_eq!(cross_status, StatusCode::OK);
    assert!(
        s.browser_profiles.is_in_use(&parent_id),
        "parent token must not release child's browser profile lease"
    );
    let (cross_hb, _) = profile_channel(
        &app,
        &parent_token,
        json!({ "action": "heartbeat", "leaseId": lease_id }),
    )
    .await;
    assert_eq!(cross_hb, StatusCode::CONFLICT);

    // Revoke requester's (parent's) access.browser -> delegated child's live heartbeat & commit fail 403.
    let parent_current = s.store.agent(&parent_id).await.unwrap().unwrap();
    let mut updated_settings = serde_json::to_value(&parent_current.settings).unwrap();
    updated_settings["access"]["browser"] = json!(false);
    let (revoke_status, revoke_body) = http_call(
        &app,
        None,
        "PUT",
        &format!("/api/agents/{parent_id}"),
        json!({
            "agentId": parent_id,
            "revision": parent_current.revision,
            "settings": updated_settings,
            "review": {},
        }),
    )
    .await;
    assert_eq!(revoke_status, StatusCode::OK, "{revoke_body}");

    let (hb_denied, _) = profile_channel(
        &app,
        &child_token,
        json!({ "action": "heartbeat", "leaseId": lease_id }),
    )
    .await;
    assert_eq!(hb_denied, StatusCode::FORBIDDEN);

    let payload = b"delegated-profile-bytes";
    let (denied_status, denied_body) = profile_channel(
        &app,
        &child_token,
        json!({
            "action": "push_commit",
            "leaseId": lease_id,
            "release": true,
            "totalBytes": payload.len(),
            "sha256": sha256_hex(payload),
            "data": STANDARD.encode(payload),
        }),
    )
    .await;
    assert_eq!(
        denied_status,
        StatusCode::FORBIDDEN,
        "revoking requester access.browser must block delegated child's /browser-profile commit: {denied_body}"
    );

    // 4. Native runs must NOT force CAIRN_BROWSER_NO_SANDBOX=1 (unlike Firecracker VM runs).
    let mut native_run = s.store.run(&parent_chat).await.unwrap();
    native_run["snapshot"]["agent"]["access"]["backend"] = json!("native");
    native_run["snapshot"]["agent"]["access"]["browser"] = json!(true);
    let native_cfg = s.mcps.run_configuration(&s, &native_run).await.unwrap();
    assert!(
        native_cfg["codexConfig"]["cairn_browser"]["env"]
            .get("CAIRN_BROWSER_NO_SANDBOX")
            .is_none(),
        "native runs must not unconditionally force CAIRN_BROWSER_NO_SANDBOX=1: {native_cfg}"
    );

    // Only a native node with its switch on offers its graphics card.
    let gpu = async |run: &Value, backend: &str, disabled: bool| {
        let node = s
            .store
            .put_node_fixture(json!({
                "capabilities": { "backend": backend },
                "browserGpuDisabled": disabled,
            }))
            .await
            .unwrap();
        let mut checkpoint = s
            .store
            .checkpoint_boundary(&parent_chat)
            .await
            .unwrap()
            .unwrap_or_else(|| json!({}));
        checkpoint["nodeId"] = node["id"].clone();
        s.store
            .save_checkpoint_boundary(&parent_chat, checkpoint)
            .await
            .unwrap();
        let cfg = s.mcps.run_configuration(&s, run).await.unwrap();
        cfg["codexConfig"]["cairn_browser"]["env"]["CAIRN_BROWSER_GPU"].clone()
    };
    assert!(
        native_cfg["codexConfig"]["cairn_browser"]["env"]
            .get("CAIRN_BROWSER_GPU")
            .is_none(),
        "a run without a node has no graphics card: {native_cfg}"
    );
    assert_eq!(gpu(&native_run, "native", false).await, "1");
    assert_eq!(gpu(&native_run, "native", true).await, Value::Null);
    assert_eq!(gpu(&vm_run, "firecracker", false).await, Value::Null);

    // 5. Direct SQLite MCP grant revocation (e.g. conversation deletion / expiration / recovery)
    // immediately prunes the stale lease for status, delete, and subsequent conversations.
    let child_chat_for_revoke = child_chat.clone();
    s.store
        .transaction(move |db| db.revoke_mcp_run(&child_chat_for_revoke))
        .await
        .unwrap();
    let (status_code, status_body) = http_call(
        &app,
        None,
        "GET",
        &format!("/api/agents/{parent_id}/browser-profile"),
        Value::Null,
    )
    .await;
    assert_eq!(status_code, StatusCode::OK, "{status_body}");
    assert_eq!(
        status_body["inUse"], false,
        "stale lease from directly revoked run must be pruned immediately: {status_body}"
    );

    let (del_status, del_body) = http_call(
        &app,
        None,
        "DELETE",
        &format!("/api/agents/{parent_id}/browser-profile"),
        Value::Null,
    )
    .await;
    assert_eq!(
        del_status,
        StatusCode::OK,
        "deleting profile after direct run revocation must not 409: {del_body}"
    );

    // 6. Artifact export refuses managed browser profile paths even under /tmp,
    // while continuing to allow ordinary workspace files starting with `cairn-browser-`.
    let tmp_profile_dir = tempfile::Builder::new()
        .prefix("cairn-browser-profile-")
        .tempdir_in("/tmp")
        .unwrap();
    let cookies_file = tmp_profile_dir.path().join("Cookies");
    std::fs::write(&cookies_file, b"secret-cookie-db").unwrap();
    let export_err =
        cairn_installation::artifacts::file::open_export(&cookies_file, tmp_profile_dir.path())
            .await
            .unwrap_err();
    assert_eq!(
        export_err.status, 403,
        "artifact export must forbid cairn-browser-profile-* paths"
    );

    let workspace_dir = tempfile::tempdir().unwrap();
    let report_file = workspace_dir.path().join("cairn-browser-report.pdf");
    std::fs::write(&report_file, b"%PDF-1.4\n").unwrap();
    let allowed =
        cairn_installation::artifacts::file::open_export(&report_file, workspace_dir.path())
            .await
            .expect("ordinary cairn-browser-* deliverable in workspace must be allowed");
    assert_eq!(allowed.metadata().unwrap().len(), 9);
}

#[tokio::test]
async fn interrupted_commit_keeps_profile_consistent_and_failed_delete_preserves_and_retries() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;
    let app = relay_fixture::router(s.clone()).await.unwrap();

    let agent = s
        .agent_fixture(
            json!({ "name": "Resilient Browser", "access": { "browser": true } }),
            None,
        )
        .await
        .unwrap();
    let agent_id = agent["id"].as_str().unwrap().to_owned();

    // Seed initial profile revision 1.
    let (chat1, _, token1) = start_active_run(&s, &agent_id, "codex", false).await;
    let (_, p1) = profile_channel(&app, &token1, json!({ "action": "pull_start" })).await;
    let lease1 = p1["leaseId"].as_str().unwrap().to_owned();
    let v1 = b"initial-profile-v1";
    let (c1_status, _) = profile_channel(
        &app,
        &token1,
        json!({
            "action": "push_commit",
            "leaseId": lease1,
            "release": true,
            "totalBytes": v1.len(),
            "sha256": sha256_hex(v1),
            "data": STANDARD.encode(v1),
        }),
    )
    .await;
    assert_eq!(c1_status, StatusCode::OK);
    s.mcps.revoke_run(&s, &chat1).await.unwrap();
    s.store
        .change_run(
            &chat1,
            cairn_installation::runs::RunChanges::finished(
                cairn_contracts::RunStatus::Succeeded,
                1,
            ),
        )
        .await
        .unwrap();

    // Start a second run, initiate push_commit, and abort the caller future mid-flight.
    let (chat2, _, token2) = start_active_run(&s, &agent_id, "codex", false).await;
    let (_, p2) = profile_channel(&app, &token2, json!({ "action": "pull_start" })).await;
    let lease2 = p2["leaseId"].as_str().unwrap().to_owned();
    let v2 = b"updated-profile-v2";
    let app_clone = app.clone();
    let token2_clone = token2.clone();
    let commit_task = tokio::spawn(async move {
        profile_channel(
            &app_clone,
            &token2_clone,
            json!({
                "action": "push_commit",
                "leaseId": lease2,
                "release": true,
                "totalBytes": v2.len(),
                "sha256": sha256_hex(v2),
                "data": STANDARD.encode(v2),
            }),
        )
        .await
    });
    tokio::task::yield_now().await;
    commit_task.abort();
    let _ = commit_task.await;
    // Allow any detached commit task to finish cleanly.
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    s.mcps.revoke_run(&s, &chat2).await.unwrap();
    s.store
        .change_run(
            &chat2,
            cairn_installation::runs::RunChanges::finished(
                cairn_contracts::RunStatus::Succeeded,
                1,
            ),
        )
        .await
        .unwrap();

    // Subsequent pull MUST succeed and decrypt either v1 or v2 cleanly (never missing ciphertext!).
    let (chat3, _, token3) = start_active_run(&s, &agent_id, "codex", false).await;
    let (p3_status, p3_out) =
        profile_channel(&app, &token3, json!({ "action": "pull_start" })).await;
    assert_eq!(
        p3_status,
        StatusCode::OK,
        "profile must remain readable after aborted commit: {p3_out}"
    );
    let pulled_bytes = STANDARD.decode(p3_out["data"].as_str().unwrap()).unwrap();
    assert!(
        pulled_bytes == v1 || pulled_bytes == v2,
        "pulled profile must be intact v1 or v2"
    );
    let lease3 = p3_out["leaseId"].as_str().unwrap().to_owned();
    let (rel_status, _) = profile_channel(
        &app,
        &token3,
        json!({ "action": "release", "leaseId": lease3 }),
    )
    .await;
    assert_eq!(rel_status, StatusCode::OK);
    s.mcps.revoke_run(&s, &chat3).await.unwrap();
    s.store
        .change_run(
            &chat3,
            cairn_installation::runs::RunChanges::finished(
                cairn_contracts::RunStatus::Succeeded,
                1,
            ),
        )
        .await
        .unwrap();

    // Make browser-profiles directory read-only (0500) -> DELETE must report error AND keep profile intact.
    // (Skip chmod assertion only if running as uid 0 where root bypasses 0500.)
    if unsafe { libc::geteuid() } != 0 {
        let profiles_dir = s.config.data_dir.join("browser-profiles");
        std::fs::set_permissions(&profiles_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let (fail_status, fail_body) = http_call(
            &app,
            None,
            "DELETE",
            &format!("/api/agents/{agent_id}/browser-profile"),
            Value::Null,
        )
        .await;
        std::fs::set_permissions(&profiles_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            fail_status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "read-only profile dir must report deletion failure: {fail_body}"
        );

        // Metadata and ciphertext must still be intact before retry.
        let (st_status, st_body) = http_call(
            &app,
            None,
            "GET",
            &format!("/api/agents/{agent_id}/browser-profile"),
            Value::Null,
        )
        .await;
        assert_eq!(st_status, StatusCode::OK);
        assert_eq!(st_body["hasProfile"], true);

        // Retry after restoring 0700 succeeds and removes the encrypted file.
        let (ok_status, ok_body) = http_call(
            &app,
            None,
            "DELETE",
            &format!("/api/agents/{agent_id}/browser-profile"),
            Value::Null,
        )
        .await;
        assert_eq!(ok_status, StatusCode::OK, "{ok_body}");
        assert_eq!(ok_body["deleted"], true);
    }
}

#[tokio::test]
async fn preview_hook_rules_includes_directs_by_key_and_preserves_distinct_same_name_rules() {
    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;
    let app = relay_fixture::router(s.clone()).await.unwrap();

    let agent_a = s
        .agent_fixture(
            json!({ "name": "Agent A", "access": { "browser": false } }),
            None,
        )
        .await
        .unwrap();
    let agent_a_id = agent_a["id"].as_str().unwrap().to_owned();
    let agent_b = s
        .agent_fixture(
            json!({ "name": "Agent B", "access": { "browser": false } }),
            None,
        )
        .await
        .unwrap();
    let agent_b_id = agent_b["id"].as_str().unwrap().to_owned();

    // Bind a conversation key owned by fixture-owner to a chat running Agent A.
    let (keyed_chat, _, _) = start_active_run(&s, &agent_a_id, "codex", false).await;
    let chat_for_key = keyed_chat.clone();
    let agent_a_for_key = agent_a_id.clone();
    s.store
        .transaction(move |db| {
            db.0.execute(
                "INSERT INTO hook_rule_conversations(chat_id, creator_account_id, key, agent_id, rule_id, origin, created_at) \
                 VALUES(?1, 'fixture-owner', 'shared-key', ?2, 'seed-rule', '{}', 1)",
                rusqlite::params![chat_for_key, agent_a_for_key],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    // Create TWO distinct hook rules with identical name "Daily Check" targeting Agent A directly,
    // plus ONE rule executed by Agent B that starts-or-steers by key (which reaches Agent A!).
    for (idx, body) in [
        json!({
            "definition": {
                "name": "Daily Check",
                "trigger": { "type": "clock", "cron": "0 8 * * *", "timezone": "UTC" },
                "executionAgentId": agent_a_id,
                "limits": { "triggeringsPerHour": 2, "conversationsPerHour": 2 },
                "steps": [],
                "handler": { "tools": [] },
                "code": "await cairn.startAgent({ prompt: 'a1' });"
            },
            "enabled": true
        }),
        json!({
            "definition": {
                "name": "Daily Check",
                "trigger": { "type": "clock", "cron": "0 9 * * *", "timezone": "UTC" },
                "executionAgentId": agent_a_id,
                "limits": { "triggeringsPerHour": 2, "conversationsPerHour": 2 },
                "steps": [],
                "handler": { "tools": [] },
                "code": "await cairn.startAgent({ prompt: 'a2' });"
            },
            "enabled": true
        }),
        json!({
            "definition": {
                "name": "Key Steerer",
                "trigger": { "type": "clock", "cron": "0 10 * * *", "timezone": "UTC" },
                "executionAgentId": agent_b_id,
                "limits": { "triggeringsPerHour": 2, "conversationsPerHour": 2 },
                "steps": [{
                    "type": "action",
                    "id": "steer",
                    "action": {
                        "type": "startAgent",
                        "agentId": agent_b_id,
                        "prompt": { "type": "literal", "value": "steer" },
                        "key": { "type": "literal", "value": "shared-key" },
                        "ifBound": "steer",
                        "deduplicationKey": { "type": "literal", "value": "dedup-1" }
                    }
                }]
            },
            "enabled": true
        }),
    ]
    .into_iter()
    .enumerate()
    {
        let (st, res) = http_call(&app, None, "POST", "/api/hook-rules", body).await;
        assert_eq!(st, StatusCode::OK, "rule {idx} failed: {res}");
    }

    let current_a = s.store.agent(&agent_a_id).await.unwrap().unwrap();
    let mut updated_settings = serde_json::to_value(&current_a.settings).unwrap();
    updated_settings["access"]["browser"] = json!(true);
    let (prev_status, prev_body) = http_call(
        &app,
        None,
        "POST",
        &format!("/api/agents/{agent_a_id}/preview"),
        json!({
            "agentId": agent_a_id,
            "revision": current_a.revision,
            "settings": updated_settings,
            "review": {},
        }),
    )
    .await;
    assert_eq!(prev_status, StatusCode::OK, "{prev_body}");
    assert_eq!(
        prev_body["hookRules"],
        json!(["Daily Check", "Daily Check", "Key Steerer"]),
        "preview.hookRules must include directs_by_key rules and preserve distinct identically named rules: {prev_body}"
    );
}

#[tokio::test]
async fn same_conversation_lease_exclusivity_deleting_recovery_and_browser_only_revocation_unlock()
{
    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;
    let app = relay_fixture::router(s.clone()).await.unwrap();

    let agent = s
        .agent_fixture(
            json!({ "name": "Lease & Recovery Agent", "access": { "browser": true } }),
            None,
        )
        .await
        .unwrap();
    let agent_id = agent["id"].as_str().unwrap().to_owned();

    // 1. Seed a profile and keep its lease active.
    let (chat1, _, token1) = start_active_run(&s, &agent_id, "codex", false).await;
    let (p1_status, p1_out) =
        profile_channel(&app, &token1, json!({ "action": "pull_start" })).await;
    assert_eq!(p1_status, StatusCode::OK, "{p1_out}");
    let lease1 = p1_out["leaseId"].as_str().unwrap().to_owned();

    // 2. A second pull_start from the SAME conversation MUST be rejected 409 (never hijack lease1).
    let (same_chat_status, same_chat_out) =
        profile_channel(&app, &token1, json!({ "action": "pull_start" })).await;
    assert_eq!(
        same_chat_status,
        StatusCode::CONFLICT,
        "overlapping MCP process in same conversation must not hijack active lease: {same_chat_out}"
    );

    // Commit revision 1 and release lease1.
    let v1 = b"recoverable-profile-bytes";
    let (c1_status, c1_out) = profile_channel(
        &app,
        &token1,
        json!({
            "action": "push_commit",
            "leaseId": lease1,
            "release": true,
            "totalBytes": v1.len(),
            "sha256": sha256_hex(v1),
            "data": STANDARD.encode(v1),
        }),
    )
    .await;
    assert_eq!(c1_status, StatusCode::OK, "{c1_out}");
    let rev1 = c1_out["revision"].as_str().unwrap().to_owned();

    // 3. Simulate a crash right after staging `.deleting` before SQLite committed the delete:
    // next pull_start must auto-recover the `.deleting` file back to `.enc` and decrypt cleanly!
    let enc_path = s
        .config
        .data_dir
        .join("browser-profiles")
        .join(format!("{agent_id}.{rev1}.enc"));
    let deleting_path = s
        .config
        .data_dir
        .join("browser-profiles")
        .join(format!("{agent_id}.{rev1}.enc.deleting"));
    std::fs::rename(&enc_path, &deleting_path).unwrap();
    assert!(!enc_path.exists());

    let (p2_status, p2_out) =
        profile_channel(&app, &token1, json!({ "action": "pull_start" })).await;
    assert_eq!(
        p2_status,
        StatusCode::OK,
        "pull_start must recover interrupted .deleting ciphertext: {p2_out}"
    );
    assert_eq!(
        STANDARD.decode(p2_out["data"].as_str().unwrap()).unwrap(),
        v1
    );
    assert!(
        enc_path.exists(),
        "recovered ciphertext must be restored at .enc"
    );
    let lease2 = p2_out["leaseId"].as_str().unwrap().to_owned();

    // 4. Disable ONLY access.browser while chat1 is STILL RUNNING (run is NOT revoked/stopped!).
    // Status must prune the stale lease immediately (inUse: false), revoked run can still
    // surrender via `release`, and DELETE succeeds 200 OK without waiting for chat1 to finish!
    let current = s.store.agent(&agent_id).await.unwrap().unwrap();
    let mut updated = serde_json::to_value(&current.settings).unwrap();
    updated["access"]["browser"] = json!(false);
    let (put_status, put_body) = http_call(
        &app,
        None,
        "PUT",
        &format!("/api/agents/{agent_id}"),
        json!({
            "agentId": agent_id,
            "revision": current.revision,
            "settings": updated,
            "review": {},
        }),
    )
    .await;
    assert_eq!(put_status, StatusCode::OK, "{put_body}");

    // Revoked run's heartbeat is rejected 403, while explicit surrender (`release`) is permitted.
    let (hb_status, _) = profile_channel(
        &app,
        &token1,
        json!({ "action": "heartbeat", "leaseId": lease2 }),
    )
    .await;
    assert_eq!(hb_status, StatusCode::FORBIDDEN);
    let (rel_status, rel_body) = profile_channel(
        &app,
        &token1,
        json!({ "action": "release", "leaseId": lease2 }),
    )
    .await;
    assert_eq!(rel_status, StatusCode::OK, "{rel_body}");

    // Even if the client never called release, status + DELETE prune the revoked lease immediately
    // while chat1 is still Running.
    let (st_status, st_body) = http_call(
        &app,
        None,
        "GET",
        &format!("/api/agents/{agent_id}/browser-profile"),
        Value::Null,
    )
    .await;
    assert_eq!(st_status, StatusCode::OK, "{st_body}");
    assert_eq!(st_body["inUse"], false, "{st_body}");

    let (del_status, del_body) = http_call(
        &app,
        None,
        "DELETE",
        &format!("/api/agents/{agent_id}/browser-profile"),
        Value::Null,
    )
    .await;
    assert_eq!(
        del_status,
        StatusCode::OK,
        "DELETE must succeed after access.browser is revoked even while chat1 is still running: {del_body}"
    );
    assert_eq!(del_body["deleted"], true);
    let _ = chat1;
}

#[tokio::test]
async fn deleting_an_agent_with_an_open_browser_is_refused_before_touching_its_profile() {
    let root = tempfile::tempdir().unwrap();
    let s = service(root.path()).await;
    let app = relay_fixture::router(s.clone()).await.unwrap();
    let agent = s
        .agent_fixture(
            json!({ "name": "Busy Browser", "access": { "browser": true } }),
            None,
        )
        .await
        .unwrap();
    let agent_id = agent["id"].as_str().unwrap().to_owned();
    let (_, _, token) = start_active_run(&s, &agent_id, "codex", false).await;
    let (_, pulled) = profile_channel(&app, &token, json!({ "action": "pull_start" })).await;
    let lease_id = pulled["leaseId"].as_str().unwrap().to_owned();
    let commit = |bytes: &[u8]| {
        json!({
            "action": "push_commit",
            "leaseId": lease_id,
            "release": false,
            "totalBytes": bytes.len(),
            "sha256": sha256_hex(bytes),
            "data": STANDARD.encode(bytes),
        })
    };
    let (status, first) = profile_channel(&app, &token, commit(b"open-browser-profile")).await;
    assert_eq!(status, StatusCode::OK, "{first}");

    let (refused, body) = http_call(
        &app,
        None,
        "DELETE",
        &format!("/api/agents/{agent_id}"),
        Value::Null,
    )
    .await;
    assert_eq!(refused, StatusCode::CONFLICT, "{body}");
    let profiles_dir = s.config.data_dir.join("browser-profiles");
    let staged = std::fs::read_dir(&profiles_dir)
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.ends_with(".deleting"))
        .count();
    assert_eq!(staged, 0, "the open browser's profile is never set aside");
    // The open browser can still save.
    let (status, second) = profile_channel(&app, &token, commit(b"later-save")).await;
    assert_eq!(status, StatusCode::OK, "{second}");
}
