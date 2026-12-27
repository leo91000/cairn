use super::*;

#[tokio::test]
async fn stale_disk_cleanup_requires_confirmed_management_on_both_tools() {
    use cairn_installation::nodes::LOCAL_NODE_ID;

    let root = TempDir::new().unwrap();
    common::managed_codex_home(&root.path().join("home"));
    let runner = axum::Router::new().fallback(|axum::Json(body): axum::Json<Value>| async move {
        axum::Json(json!({ "deleted": true, "retirementId": body["retirementId"] }))
    });
    let (runner_url, _runner) = common::serve_locally(runner).await;
    let s = Service::new(cairn_installation::config::Config {
        runner_url,
        ..common::config(root.path())
    })
    .await
    .unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    let (_, client) = active_run(&s, &enabled_main(&s).await).await;
    let token = common::relay_fixture::grant(&s, &["manage"]).await;
    let read = common::relay_fixture::grant(&s, &["read"]).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    s.store
        .put_node_fixture(json!({ "id": LOCAL_NODE_ID, "local": true }))
        .await
        .unwrap();

    let operation = "delete_stale_disks";
    let confirmed = json!({ "nodeId": LOCAL_NODE_ID, "confirm": true });
    let path = format!("/api/nodes/{LOCAL_NODE_ID}/stale-disks/delete");
    let member = common::RelayContext::new(
        &common::relay_fixture::member_context(&s, "cleanup-member").await,
    );
    let denied = member
        .authorize(common::request("POST", &path))
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(
        common::send(&app, denied).await.status(),
        StatusCode::FORBIDDEN
    );
    let (_, denied) = McpEndpoint::public(&app, &read)
        .call(operation, confirmed.clone())
        .await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");

    let owner = common::RelayContext::new(&common::relay_fixture::context(&s).await);
    for endpoint in [
        None,
        Some(McpEndpoint::public(&app, &token)),
        Some(McpEndpoint::installation(&app, client.token())),
    ] {
        let run = cairn_installation::config::id();
        let key = format!("{run}:{LOCAL_NODE_ID}");
        s.store
            .put(
                "node-volumes",
                json!({
                    "id": key, "runId": run, "nodeId": LOCAL_NODE_ID,
                    "materialized": true, "diskMiB": 256,
                }),
            )
            .await
            .unwrap();

        let operation_id = cairn_installation::config::id();
        let query = json!({ "nodeId": LOCAL_NODE_ID, "operationId": operation_id });
        let mut start = query.clone();
        start["confirm"] = true.into();
        let queued = if let Some(rpc) = &endpoint {
            for args in [
                json!({ "nodeId": LOCAL_NODE_ID }),
                json!({ "nodeId": LOCAL_NODE_ID, "confirm": false }),
            ] {
                let (_, refused) = rpc.call(operation, args).await;
                assert_eq!(refused["result"]["isError"], true, "{refused}");
                assert!(
                    s.store
                        .list("environment-retirements")
                        .await
                        .unwrap()
                        .is_empty()
                );
                assert!(s.store.get("node-volumes", &key).await.unwrap().is_some());
            }
            let (_, response) = rpc.call(operation, start.clone()).await;
            result(&response).clone()
        } else {
            let request = owner
                .authorize(common::request("POST", &path))
                .body(Body::from(start.to_string()))
                .unwrap();
            let response = common::send(&app, request).await;
            assert_eq!(response.status(), StatusCode::OK);
            common::read_json(response).await
        };
        assert_eq!(queued["operationId"], operation_id);
        assert_eq!(queued["pending"], 1);
        // A lost response must not require a second destructive call.
        let (_, duplicate) = McpEndpoint::public(&app, &token)
            .call(operation, start)
            .await;
        assert_eq!(result(&duplicate), &queued);
        assert_eq!(
            s.store.list("environment-retirements").await.unwrap().len(),
            1
        );
        s.retire_environments().await.unwrap();

        let status = "get_stale_disk_cleanup";
        let (_, refused) = McpEndpoint::public(&app, &read)
            .call(status, query.clone())
            .await;
        assert_eq!(refused["result"]["isError"], true);
        let released = if let Some(rpc) = endpoint {
            let (_, response) = rpc.call(status, query).await;
            result(&response).clone()
        } else {
            let path = format!("/api/nodes/{LOCAL_NODE_ID}/stale-disks/{operation_id}");
            let request = owner
                .authorize(common::request("GET", &path))
                .body(Body::empty())
                .unwrap();
            let response = common::send(&app, request).await;
            assert_eq!(response.status(), StatusCode::OK);
            common::read_json(response).await
        };
        assert_eq!(
            released,
            json!({
                "operationId": operation_id, "total": 1, "pending": 0, "retrying": 0,
                "freed": 1, "freedMiB": 256, "failed": 0,
            })
        );
        assert!(s.store.get("node-volumes", &key).await.unwrap().is_none());
    }
    s.agent_fixture(
        json!({ "access": { "installation": false } }),
        Some(MAIN_AGENT_ID),
    )
    .await
    .unwrap();
    let (status, _) = McpEndpoint::installation(&app, client.token())
        .call(operation, confirmed)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn build_cache_settings_have_http_and_both_mcp_parity() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let token = common::relay_fixture::grant(&s, &["read", "manage"]).await;
    let read = common::relay_fixture::grant(&s, &["read"]).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let owner = common::RelayContext::new(&common::relay_fixture::context(&s).await);
    let path = "/api/settings/build-cache";
    let request = owner
        .authorize(common::request("GET", path))
        .body(Body::empty())
        .unwrap();
    let mut settings = common::read_json(common::send(&app, request).await).await;
    assert_eq!(settings["localGiB"], 100);
    assert_eq!(settings["virtualMachines"], false);
    assert_eq!(settings["protectedNative"], false);
    settings["serverUrl"] = "https://cache.internal".into();
    settings["protectedNative"] = true.into();
    assert_eq!(settings["enabled"], false);
    settings["enabled"] = true.into();
    let (_, denied) = McpEndpoint::public(&app, &read)
        .call("save_build_cache_settings", settings.clone())
        .await;
    assert_eq!(denied["result"]["isError"], true);
    let request = owner
        .authorize(common::request("PUT", path))
        .body(Body::from(settings.to_string()))
        .unwrap();
    let response = common::send(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut current = common::read_json(response).await;
    let mut legacy = current.clone();
    legacy["localGiB"] = 200.into();
    for field in ["serverUrl", "protectedNative", "virtualMachines"] {
        legacy.as_object_mut().unwrap().remove(field);
    }
    let request = owner
        .authorize(common::request("PUT", path))
        .body(Body::from(legacy.to_string()))
        .unwrap();
    assert_eq!(
        common::send(&app, request).await.status(),
        StatusCode::CONFLICT
    );
    for rpc in [
        McpEndpoint::public(&app, &token),
        McpEndpoint::installation(&app, client.token()),
    ] {
        let (_, view) = rpc.call("get_build_cache_settings", json!({})).await;
        assert_eq!(result(&view), &current);
        current["localGiB"] = (current["localGiB"].as_u64().unwrap() + 1).into();
        current["virtualMachines"] = (current["virtualMachines"] != true).into();
        current["publish"] = current["virtualMachines"].clone();
        let (_, saved) = rpc.call("save_build_cache_settings", current.clone()).await;
        for field in ["serverUrl", "protectedNative", "virtualMachines", "publish"] {
            assert_eq!(result(&saved)[field], current[field]);
        }
        assert_eq!(result(&saved)["localGiB"], current["localGiB"]);
        current = result(&saved).clone();
    }
    current["serverUrl"] = "".into();
    current["protectedNative"] = false.into();
    let request = owner
        .authorize(common::request("PUT", path))
        .body(Body::from(current.to_string()))
        .unwrap();
    assert_eq!(common::send(&app, request).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn task_storage_limits_have_http_and_both_mcp_parity_without_agent_increases() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let agent_token = client.token();
    let owner_token = common::relay_fixture::grant(&s, &["read", "manage"]).await;
    let read_token = common::relay_fixture::grant(&s, &["read"]).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let owner = common::RelayContext::new(&common::relay_fixture::context(&s).await);
    let member = common::RelayContext::new(
        &common::relay_fixture::member_context(&s, "task-limit-member").await,
    );
    for method in ["GET", "PUT"] {
        let denied = member
            .authorize(common::request(method, "/api/settings/task-storage"))
            .body(Body::from(
                json!({ "maxDiskGiB": 200, "revision": "default" }).to_string(),
            ))
            .unwrap();
        assert_eq!(
            common::send(&app, denied).await.status(),
            StatusCode::FORBIDDEN
        );
    }

    let read = owner
        .authorize(common::request("GET", "/api/settings/task-storage"))
        .body(Body::empty())
        .unwrap();
    let response = common::send(&app, read).await;
    assert_eq!(response.status(), StatusCode::OK);
    let original = common::read_json(response).await;
    assert_eq!(original["maxDiskGiB"], 150);
    let command = json!({ "maxDiskGiB": 200, "revision": original["revision"] });
    let write = owner
        .authorize(common::request("PUT", "/api/settings/task-storage"))
        .body(Body::from(command.to_string()))
        .unwrap();
    let response = common::send(&app, write).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut current = common::read_json(response).await;
    assert_eq!(current["maxDiskGiB"], 200);
    let stale = owner
        .authorize(common::request("PUT", "/api/settings/task-storage"))
        .body(Body::from(command.to_string()))
        .unwrap();
    assert_eq!(
        common::send(&app, stale).await.status(),
        StatusCode::CONFLICT
    );

    for (rpc, maximum) in [
        (McpEndpoint::public(&app, &owner_token), 240),
        (McpEndpoint::installation(&app, agent_token), 150),
    ] {
        let (_, view) = rpc.call("get_task_storage_limits", json!({})).await;
        assert_eq!(result(&view), &current);
        let (_, saved) = rpc
            .call(
                "save_task_storage_limits",
                json!({
                    "maxDiskGiB": maximum, "revision": current["revision"],
                }),
            )
            .await;
        current = result(&saved).clone();
        assert_eq!(current["maxDiskGiB"], maximum);
    }

    for rpc in [
        McpEndpoint::installation(&app, agent_token),
        McpEndpoint::public(&app, &read_token),
    ] {
        let (_, denied) = rpc
            .call(
                "save_task_storage_limits",
                json!({
                    "maxDiskGiB": 151, "revision": current["revision"],
                }),
            )
            .await;
        assert_eq!(denied["result"]["isError"], true);
    }
    let (_, unchanged) = McpEndpoint::public(&app, &owner_token)
        .call("get_task_storage_limits", json!({}))
        .await;
    assert_eq!(result(&unchanged), &current);

    s.agent_fixture(
        json!({ "access": { "installation": false } }),
        Some(MAIN_AGENT_ID),
    )
    .await
    .unwrap();
    let (status, _) = McpEndpoint::installation(&app, agent_token)
        .call("get_task_storage_limits", json!({}))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn native_configuration_has_http_and_both_mcp_parity_with_live_scopes() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let agent_token = client.token();
    let owner_token = common::relay_fixture::grant(&s, &["read", "manage"]).await;
    let read_token = common::relay_fixture::grant(&s, &["read"]).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    for rpc in McpEndpoint::both(&app, &owner_token, agent_token) {
        let target = json!({ "provider": "opencode", "agentId": null });
        let (_, current) = rpc.call("get_coding_agent_configuration", target).await;
        let document = r#"{"compaction":{"auto":true}}"#;
        let command = json!({
            "provider": "opencode",
            "agentId": null,
            "revision": result(&current)["revision"],
            "document": document,
            "changes": [],
            "reset": false,
        });
        let (_, saved) = rpc.call("save_coding_agent_configuration", command).await;
        assert_eq!(
            result(&saved)["document"].as_str().unwrap().trim(),
            document
        );
    }

    let target = json!({ "provider": "codex", "agentId": null });
    for rpc in McpEndpoint::both(&app, &owner_token, agent_token) {
        let (_, current) = rpc
            .call("get_coding_agent_configuration", target.clone())
            .await;
        let revision = result(&current)["revision"].clone();
        let command = json!({ "provider": "codex", "agentId": null, "revision": revision, "document": "model_context_window = 1000000\n", "changes": [], "reset": false });
        let (_, preview) = rpc
            .call("preview_coding_agent_configuration", command.clone())
            .await;
        assert!(
            result(&preview)["document"]
                .as_str()
                .unwrap()
                .contains("1000000")
        );
        let (_, saved) = rpc.call("save_coding_agent_configuration", command).await;
        assert!(
            result(&saved)["document"]
                .as_str()
                .unwrap()
                .contains("1000000")
        );
        let request = common::request("POST", "/api/settings/coding-agents/read")
            .header("x-test-relay-token", &owner_token)
            .body(Body::from(target.to_string()))
            .unwrap();
        let response = common::send(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(common::read_json(response).await, *result(&saved));
    }
    let (_, current) = McpEndpoint::public(&app, &owner_token)
        .call("get_coding_agent_configuration", target)
        .await;
    let revision = result(&current)["revision"].clone();
    let command = json!({ "provider": "codex", "agentId": null, "revision": revision, "document": "model_context_window = 500000\n", "changes": [], "reset": false });
    let (_, refused) = McpEndpoint::public(&app, &read_token)
        .call("save_coding_agent_configuration", command)
        .await;
    assert_eq!(refused["result"]["isError"], true);
    let (_, unchanged) = McpEndpoint::installation(&app, agent_token)
        .call(
            "get_coding_agent_configuration",
            json!({ "provider": "codex", "agentId": null }),
        )
        .await;
    assert_eq!(result(&unchanged)["revision"], revision);

    for (provider, document) in [
        ("codex", "notify = ['blocked-callback']\n"),
        ("codex", "default_permissions = ':read-only'\n"),
        ("codex", "[permissions.readonly]\n"),
        (
            "codex",
            "[agents.reviewer]\nconfig_file = 'private-role-file.toml'\n",
        ),
        (
            "codex",
            "[hooks.state.callback]\ntrusted_hash = 'test-only'\n",
        ),
        ("codex", "[features]\nhooks = true\n"),
        ("codex", "[features]\ncodex_hooks = true\n"),
        (
            "codex",
            "[features]\ndefault_mode_request_user_input = true\n",
        ),
        (
            "claude",
            r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"blocked-callback"}]}]}}"#,
        ),
        (
            "claude",
            r#"{"env":{"CLAUDE_CODE_DISABLE_BACKGROUND_TASKS":"0"}}"#,
        ),
        ("opencode", r#"{"{env:RUNTIME_CONFIG_KEY}":{"rogue":{}}}"#),
        ("opencode", r#"{"permissions":{}}"#),
        ("opencode", r#"{"compaction":{"background":true}}"#),
        ("opencode", r#"{"tools":{"bash":false}}"#),
        ("opencode", r#"{"agents":{"build":{"permissions":{}}}}"#),
        ("opencode", r#"{"agent":{"build":{"permissions":{}}}}"#),
        ("opencode", r#"{"mode":{"build":{"permissions":{}}}}"#),
        (
            "opencode",
            r#"{"lsp":{"custom":{"command":["blocked-callback"]}}}"#,
        ),
        (
            "opencode",
            r#"{"formatter":{"custom":{"environment":{"NODE_OPTIONS":"blocked"}}}}"#,
        ),
        (
            "opencode",
            r#"{"agent":{"build":{"permission":{"*":"allow"}}}}"#,
        ),
        ("opencode", r#"{"agent":{"build":{"tools":{"*":true}}}}"#),
        (
            "opencode",
            r#"{"mode":{"build":{"permission":{"*":"allow"}}}}"#,
        ),
        ("opencode", r#"{"mode":{"build":{"tools":{"*":true}}}}"#),
    ] {
        let target = json!({ "provider": provider, "agentId": null });
        let (_, current) = McpEndpoint::public(&app, &owner_token)
            .call("get_coding_agent_configuration", target.clone())
            .await;
        let revision = result(&current)["revision"].clone();
        let command = json!({ "provider": provider, "agentId": null, "revision": revision, "document": document, "changes": [], "reset": false });
        for rpc in McpEndpoint::both(&app, &owner_token, agent_token) {
            let (_, refused) = rpc
                .call("save_coding_agent_configuration", command.clone())
                .await;
            assert_eq!(
                refused["result"]["isError"], true,
                "{provider}: {}",
                rpc.path
            );
        }
        let request = common::request("PUT", "/api/settings/coding-agents")
            .header("x-test-relay-token", &owner_token)
            .body(Body::from(command.to_string()))
            .unwrap();
        assert_eq!(
            common::send(&app, request).await.status(),
            StatusCode::BAD_REQUEST,
            "{provider}"
        );
        let (_, unchanged) = McpEndpoint::public(&app, &owner_token)
            .call("get_coding_agent_configuration", target)
            .await;
        assert_eq!(result(&unchanged)["revision"], revision);
    }
}

#[tokio::test]
async fn pending_recovery_can_be_inspected_and_cancelled_through_both_tool_interfaces() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let agent_token = client.token();
    let owner_token = common::relay_fixture::grant(&s, &["read", "run", "manage"]).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    for rpc in McpEndpoint::both(&app, &owner_token, agent_token) {
        let chat = s.chat_create(json!({})).await.unwrap();
        s.chat_send(
            chat["id"].as_str().unwrap(),
            json!({ "text": "Keep this request", "id": uuid::Uuid::new_v4().to_string() }),
        )
        .await
        .unwrap();
        s.chat_tick(&std::collections::HashSet::default())
            .await
            .unwrap();
        let chat = s.chat_detail(chat["id"].as_str().unwrap()).await.unwrap();
        let chat_id = chat["id"].as_str().unwrap();
        let retry = json!({
            "attempt": 2,
            "limit": 5,
            "nextAttemptAt": cairn_installation::config::now() + 60_000,
            "startedAt": cairn_installation::config::now(),
            "deadlineAt": cairn_installation::config::now() + 600_000,
            "cause": { "kind": "timeout", "message": "Temporary timeout", "startup": true },
        });
        s.store
            .change_run(
                chat_id,
                cairn_installation::runs::RunChanges::retry(Some(
                    serde_json::from_value(retry.clone()).unwrap(),
                )),
            )
            .await
            .unwrap();
        let (_, history) = rpc.call("get_chat", json!({ "chatId": chat_id })).await;
        assert_eq!(result(&history)["chat"]["execution"]["retry"], retry);
        let (status, response) = rpc.call("stop_chat", json!({ "chatId": chat_id })).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        result(&response);
        let stopped = s.store.run(chat_id).await.unwrap();
        assert_eq!(stopped["status"], RunStatus::Cancelled);
        assert!(stopped["retry"].is_null());
        let retained = s.chat_detail(chat_id).await.unwrap();
        assert_eq!(retained["messages"].as_array().unwrap().len(), 1);
        assert_eq!(retained["paused"], true);
    }
}

#[tokio::test]
async fn node_switch_controls_match_public_mcp_and_installation_tools_and_keep_their_grants() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (run, client) = active_run(&s, &main).await;
    let agent_token = client.token();
    let owner_token = common::relay_fixture::grant(&s, &["read", "manage"]).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let trusted = uuid::Uuid::new_v4().to_string();
    for rpc in McpEndpoint::both(&app, &owner_token, agent_token) {
        s.store
            .set(
                "native-authority",
                json!({
                    "observedAt": cairn_installation::config::now(),
                    "accounts": { (trusted.clone()): { "email": "owner@example.test" } },
                }),
                None,
            )
            .await
            .unwrap();
        let (_, callers) = rpc.call("list_native_callers", json!({})).await;
        assert_eq!(result(&callers)[0]["id"], trusted);
        let mut identities = Vec::new();
        for backend in ["firecracker", "native"] {
            let (_, response) = rpc
                .call(
                    "create_node_enrollment",
                    json!({
                        "name": "Desk", "backend": backend,
                    }),
                )
                .await;
            identities.push(enroll_management_node(&app, result(&response)).await);
        }
        let previous = identities[0]["nodeId"].as_str().unwrap();
        let next = identities[1]["nodeId"].as_str().unwrap();
        let (_, updated) = rpc
            .call(
                "update_node",
                json!({
                    "nodeId": next,
                    "node": {
                        "revision": s.get_node(next).await.unwrap().revision,
                        "name": "Trusted desktop", "tags": ["gpu"],
                        "limits": { "cpu": 2, "memoryMiB": 2048, "diskMiB": 8192 },
                        "slots": 6, "accepting": true,
                        "nativeEnabled": true, "nativeAccounts": [trusted],
                    },
                }),
            )
            .await;
        assert_eq!(result(&updated)["nativeEnabled"], true);
        assert_eq!(result(&updated)["capabilities"]["backend"], "native");
        // Browsers use the graphics card until someone turns it off, and a client that
        // does not know the setting leaves it alone.
        assert_eq!(result(&updated)["browserGpuDisabled"], false);
        for change in [Some(true), None, Some(false)] {
            let mut node = json!({
                "revision": s.get_node(next).await.unwrap().revision,
                "name": "Trusted desktop", "tags": ["gpu"],
                "limits": { "cpu": 2, "memoryMiB": 2048, "diskMiB": 8192 },
                "accepting": true,
            });
            if let Some(disabled) = change {
                node["browserGpuDisabled"] = disabled.into();
            }
            let (_, changed) = rpc
                .call("update_node", json!({ "nodeId": next, "node": node }))
                .await;
            assert_eq!(
                result(&changed)["browserGpuDisabled"],
                change.unwrap_or(true),
                "{changed}"
            );
        }
        let (_, preview) = rpc
            .call(
                "change_native_node_mode",
                json!({
                    "nodeId": next, "change": { "mode": "administrator" },
                }),
            )
            .await;
        let preview = result(&preview);
        assert!(
            preview["preview"]["warning"]
                .as_str()
                .unwrap()
                .contains("real host")
        );
        let (_, requested) = rpc.call("change_native_node_mode", json!({
            "nodeId": next, "change": { "mode": "administrator", "previewId": preview["previewId"], "confirm": true },
        })).await;
        if rpc.path == "/mcp-installation" {
            assert_eq!(result(&requested)["kind"], "awaitingOwner", "{requested}");
            assert!(s.node_boundary(next).await.unwrap()["nativeModeRequest"].is_null());
        } else {
            assert_eq!(
                result(&requested)["node"]["nativeModeStatus"],
                "pending",
                "{requested}"
            );
            assert_eq!(
                result(&requested)["node"]["nativeModeRequest"]["mode"],
                "administrator"
            );
        }

        let outdated = common::request("POST", "/internal/nodes/native-release")
            .header(
                "authorization",
                format!("Bearer {}", identities[1]["token"].as_str().unwrap()),
            )
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let response = common::send(&app, outdated).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let refusal = common::read_json(response).await;
        let (_, listed) = rpc.call("list_nodes", json!({})).await;
        let node = result(&listed)
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == next)
            .unwrap();
        assert_eq!(node["updateError"], refusal["error"]);
        assert_eq!(node["nativeAccounts"], json!([trusted]));
        assert_eq!(node["slots"], 6);
        s.store
            .update_run_boundary_fixture(
                run["chatId"].as_str().unwrap(),
                json!({ "pinnedNodeId": previous }),
            )
            .await
            .unwrap();
        let (_, refused) = rpc.call("revoke_node", json!({ "nodeId": previous })).await;
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        assert!(
            refused.to_string().contains("discardWorkingFiles: true"),
            "{refused}"
        );
        let (_, retired) = rpc
            .call(
                "revoke_node",
                json!({
                    "nodeId": previous, "releasePlacements": true, "discardWorkingFiles": true,
                }),
            )
            .await;
        assert_eq!(result(&retired)["node"]["revoked"], true);
        assert_eq!(result(&retired)["releasedPlacements"], 1);
        assert!(
            s.store.run(run["chatId"].as_str().unwrap()).await.unwrap()["pinnedNodeId"].is_null()
        );
        // Ordinary revocation preserves an explicit preference, as the owner UI does.
        s.store
            .update_run_boundary_fixture(
                run["chatId"].as_str().unwrap(),
                json!({ "preferredNodeId": next }),
            )
            .await
            .unwrap();
        let (_, retired) = rpc
            .call(
                "revoke_node",
                json!({ "nodeId": next, "discardWorkingFiles": true }),
            )
            .await;
        assert_eq!(result(&retired)["releasedPlacements"], 0);
        assert_eq!(
            s.store.run(run["chatId"].as_str().unwrap()).await.unwrap()["preferredNodeId"],
            next
        );
    }

    let read_token = common::relay_fixture::grant(&s, &["read"]).await;
    let (_, denied) = McpEndpoint::public(&app, &read_token)
        .call("create_node_enrollment", json!({ "name": "Denied" }))
        .await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    assert!(denied["result"]["_meta"]["mcp/www_authenticate"].is_string());
    s.agent_fixture(
        json!({ "name": "Main agent", "access": { "installation": false } }),
        Some(MAIN_AGENT_ID),
    )
    .await
    .unwrap();
    let (status, _) = McpEndpoint::installation(&app, agent_token)
        .call("create_node_enrollment", json!({ "name": "Denied" }))
        .await;
    assert!(matches!(
        status,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ));
}

#[tokio::test]
async fn node_storage_controls_share_persistence_and_permissions_across_both_tools() {
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let applied = Arc::new(Mutex::new(
        std::collections::BTreeMap::<String, Value>::new(),
    ));
    let applications = Arc::new(AtomicUsize::new(0));
    let configured = applied.clone();
    let counted = applications.clone();
    let controller = axum::Router::new().route(
        "/internal/execution/{node}/storage-policy",
        axum::routing::post(
            move |axum::extract::Path(node): axum::extract::Path<String>,
                  axum::Json(configuration): axum::Json<Value>| {
                let configured = configured.clone();
                let counted = counted.clone();
                async move {
                    counted.fetch_add(1, Ordering::SeqCst);
                    assert!(configuration["generation"].as_u64().unwrap() > 0);
                    configured
                        .lock()
                        .unwrap()
                        .insert(node, configuration["policy"].clone());
                    StatusCode::OK
                }
            },
        ),
    );
    let (url, server) = common::serve_locally(controller).await;
    let mut config = common::config(root.path());
    config.public_url = url;
    let s = Service::new(config).await.unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    // Synthetic successful AWS CLI responses; no real object store or credentials.
    std::fs::write(
        s.config.data_dir.join("storage-s3.json"),
        json!({ "bucket": "cairn-storage-test", "awsBinary": "/bin/true" }).to_string(),
    )
    .unwrap();
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;
    let agent_token = client.token();
    let owner_token = common::relay_fixture::grant(&s, &["read", "manage"]).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let policy = json!({
        "reserveMiB": 2048,
        "reservePercent": 7,
    });
    let mut last_node = String::new();
    for rpc in McpEndpoint::both(&app, &owner_token, agent_token) {
        let (_, invitation) = rpc
            .call(
                "create_node_enrollment",
                json!({ "name": "Storage host", "backend": "native" }),
            )
            .await;
        let identity = enroll_management_node(&app, result(&invitation)).await;
        let node = identity["nodeId"].as_str().unwrap();
        let (_, updated) = rpc.call("update_node_storage",
            json!({ "nodeId": node, "revision": s.get_node(node).await.unwrap().revision, "storage": policy }),
        )
        .await;
        assert_eq!(result(&updated)["storage"], policy);
        for removed in [
            "cacheMiB",
            "memoryCacheMiB",
            "backupSeconds",
            "maxDirtySeconds",
        ] {
            let mut obsolete = policy.clone();
            obsolete[removed] = 60.into();
            let revision = s.get_node(node).await.unwrap().revision;
            let (_, refused) = rpc
                .call(
                    "update_node_storage",
                    json!({
                        "nodeId": node,
                        "revision": revision,
                        "storage": obsolete,
                    }),
                )
                .await;
            assert_eq!(refused["result"]["isError"], true, "{removed}: {refused}");
            let stored = s.get_node(node).await.unwrap().storage;
            assert_eq!(serde_json::to_value(stored).unwrap(), policy);
        }
        let (_, listed) = rpc.call("list_nodes", json!({})).await;
        let saved = result(&listed)
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == node)
            .unwrap();
        assert_eq!(saved["storage"], policy);

        assert_eq!(applied.lock().unwrap().get(node), Some(&policy));

        last_node = node.to_owned();
    }
    let before = applications.load(Ordering::SeqCst);
    let read_token = common::relay_fixture::grant(&s, &["read"]).await;
    let (_, denied) = McpEndpoint::public(&app, &read_token)
        .call(
            "update_node_storage",
            json!({ "nodeId": last_node, "storage": policy }),
        )
        .await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    s.agent_fixture(
        json!({ "name": "Main agent", "access": { "installation": false } }),
        Some(MAIN_AGENT_ID),
    )
    .await
    .unwrap();
    let (status, _) = McpEndpoint::installation(&app, agent_token)
        .call(
            "update_node_storage",
            json!({ "nodeId": last_node, "storage": policy }),
        )
        .await;
    assert!(matches!(
        status,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ));
    assert_eq!(applications.load(Ordering::SeqCst), before);
    assert_eq!(applied.lock().unwrap().get(&last_node), Some(&policy));
    server.abort();
}

#[tokio::test]
async fn agent_catalog_accepts_current_providers_and_reasoning_through_native_mcp() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let token = client.token();
    let (_, catalog) = request(&s, token, "tools/list", json!({})).await;
    let tools = catalog["result"]["tools"].as_array().unwrap();
    assert_eq!(
        tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["search", "execute"]
    );
    let catalog = client
        .call(
            "search",
            json!({ "names": ["save_agent", "replace_agent"], "detail": "schema" }),
        )
        .await;
    let operations = result(&catalog)["operations"].as_array().unwrap();
    assert_eq!(operations.len(), 2);
    for name in ["save_agent", "replace_agent"] {
        let tool = operations.iter().find(|tool| tool["name"] == name).unwrap();
        let schema = &tool["inputSchema"]["definitions"]["AgentSettings"];
        assert_eq!(
            schema["properties"]["provider"]["pattern"],
            json!("^(codex|claude|opencode|antigravity)$")
        );
        assert!(schema["properties"]["reasoning"].get("enum").is_none());
    }

    let saved = client
        .call("save_agent", json!({ "name": "Default engine" }))
        .await;
    assert_eq!(result(&saved)["provider"], "codex");
    assert_eq!(result(&saved)["reasoning"], "high");

    for provider in ["codex", "claude", "opencode"] {
        let saved = client
            .call(
                "save_agent",
                json!({
                    "name": "Selected engine",
                    "provider": provider,
                    "model": if provider == "opencode" { "opencode/test-model" } else { "" },
                    "reasoning": if provider == "claude" { "max" } else { "future_effort-2" },
                }),
            )
            .await;
        let agent = result(&saved);
        assert_eq!(agent["provider"], provider);
        assert_eq!(
            agent["reasoning"],
            if provider == "claude" {
                "max"
            } else {
                "future_effort-2"
            }
        );
        assert_eq!(
            s.agent_snapshot(agent["id"].as_str().unwrap())
                .await
                .unwrap()["provider"],
            provider
        );
    }

    for invalid in [
        json!({ "provider": "unknown" }),
        json!({ "provider": null }),
        json!({ "reasoning": "INVALID" }),
        json!({ "reasoning": "a".repeat(41) }),
    ] {
        let mut args = json!({ "name": "Invalid profile" });
        args.as_object_mut()
            .unwrap()
            .extend(invalid.as_object().unwrap().clone());
        let rejected = client.call("save_agent", args).await;
        assert_eq!(rejected["result"]["isError"], true, "{rejected}");
    }
}

#[tokio::test]
async fn installation_followups_preserve_legacy_edits_and_reject_increased_autonomy() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let saved = s
        .agent_fixture(json!({ "name": "Monitor", "followupMode": "ask" }), None)
        .await
        .unwrap();
    let id = &saved["id"];
    let mut legacy = replacement(
        &s,
        json!({ "id": id, "agent": { "description": "Legacy edit" } }),
    )
    .await;
    legacy["settings"]
        .as_object_mut()
        .unwrap()
        .remove("followupMode");
    let edited = client.call("replace_agent", legacy).await;
    assert_eq!(result(&edited)["followupMode"], "ask");

    for mode in ["autonomous", "disabled", "ask"] {
        let response = client
            .call(
                "replace_agent",
                json!({ "id": id, "agent": { "followupMode": mode } }),
            )
            .await;
        if mode == "disabled" {
            assert_eq!(result(&response)["followupMode"], mode);
        } else {
            assert_eq!(response["result"]["isError"], true, "{response}");
        }
    }
    let current = s.agent_snapshot(id.as_str().unwrap()).await.unwrap();
    assert_eq!(current["followupMode"], "disabled");
}

#[tokio::test]
async fn agent_replacements_keep_explicit_settings_and_accept_new_engine_settings() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let saved = s
        .agent_fixture(
            json!({
                "name": "Restricted Claude",
                "provider": "claude",
                "reasoning": "max",
                "model": "claude-opus-4-6",
                "instructions": "Preserve these settings",
                "timeoutMinutes": 37,
                "access": { "nodes": [], "installation": true },
            }),
            None,
        )
        .await
        .unwrap();
    let original = &saved;
    let updated = client
        .call(
            "replace_agent",
            json!({
                "id": original["id"],
                "agent": { "description": "New description" },
            }),
        )
        .await;
    let agent = result(&updated);
    for field in [
        "provider",
        "reasoning",
        "model",
        "instructions",
        "timeoutMinutes",
        "access",
    ] {
        assert_eq!(agent[field], original[field], "{field}");
    }

    let updated = client
        .call(
            "replace_agent",
            json!({
                "id": original["id"],
                "agent": {
                    "provider": "opencode",
                    "model": "opencode/test-model",
                    "reasoning": "future_effort-2",
                    "access": {},
                },
            }),
        )
        .await;
    let agent = result(&updated);
    assert_eq!(agent["provider"], "opencode");
    assert_eq!(agent["reasoning"], "future_effort-2");
    assert_eq!(agent["access"]["nodes"], json!([]));
    assert_eq!(agent["access"]["installation"], true);

    let updated = client
        .call(
            "replace_agent",
            json!({
                "id": original["id"],
                "agent": { "reasoning": "" },
            }),
        )
        .await;
    assert_eq!(result(&updated)["reasoning"], "");
    assert_eq!(result(&updated)["provider"], "opencode");

    for patch in [
        json!({ "provider": "unknown" }),
        json!({ "provider": null }),
        json!({ "reasoning": "INVALID" }),
    ] {
        let before = s
            .agent_snapshot(original["id"].as_str().unwrap())
            .await
            .unwrap();
        let rejected = client
            .call(
                "replace_agent",
                json!({
                    "id": original["id"],
                    "agent": patch,
                }),
            )
            .await;
        assert_eq!(rejected["result"]["isError"], true, "{rejected}");
        assert_eq!(
            s.agent_snapshot(original["id"].as_str().unwrap())
                .await
                .unwrap(),
            before
        );
    }
}

#[tokio::test]
async fn model_speeds_and_agent_speeds_match_public_mcp_and_installation_tools() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let config = cairn_installation::config::Config {
        codex_bin: common::fixture("codex.mjs"),
        ..common::config(root.path())
    };
    let s = Service::new(config).await.unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;

    let internal = client.call("list_models", json!({})).await;
    let public = public_call(&s, &["read"], "list_models", json!({ "provider": "codex" })).await;
    assert_eq!(result(&internal), result(&public));
    let fast = result(&public)["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["model"] == "fixture-fast")
        .unwrap()
        .clone();
    assert_eq!(fast["serviceTiers"][0]["id"], "priority");
    assert_eq!(fast["serviceTiers"][0]["name"], "Fast");
    let denied = public_call(&s, &["run"], "list_models", json!({})).await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");

    let saved = client
        .call(
            "save_agent",
            json!({ "name": "Fast reviewer", "speed": "priority" }),
        )
        .await;
    let agent = result(&saved).clone();
    assert_eq!(agent["speed"], "priority");
    let kept = public_call(
        &s,
        &["manage"],
        "replace_agent",
        json!({ "id": agent["id"], "agent": { "description": "Keeps its speed" } }),
    )
    .await;
    assert_eq!(result(&kept)["speed"], "priority");
    let standard = client
        .call(
            "replace_agent",
            json!({ "id": agent["id"], "agent": { "speed": "standard" } }),
        )
        .await;
    assert_eq!(result(&standard)["speed"], "standard");

    // Speed belongs to Codex: other coding agents reject it, and switching drops it.
    let rejected = public_call(
        &s,
        &["manage"],
        "save_agent",
        json!({ "name": "Claude", "provider": "claude", "speed": "priority" }),
    )
    .await;
    assert_eq!(rejected["result"]["isError"], true, "{rejected}");
    let rejected = client
        .call(
            "replace_agent",
            json!({ "id": agent["id"], "agent": { "provider": "claude", "speed": "priority" } }),
        )
        .await;
    assert_eq!(rejected["result"]["isError"], true, "{rejected}");
    let switched = client.call("replace_agent",
        json!({ "id": agent["id"], "agent": { "provider": "claude", "reasoning": "max", "speed": "" } }),
    )
    .await;
    assert_eq!(result(&switched)["provider"], "claude");
    assert_eq!(result(&switched)["speed"], "");

    // A queued message keeps its speed through edits that do not send one, on both tools.
    let chat = s.chat_create(json!({})).await.unwrap();
    let chat_id = chat["id"].as_str().unwrap();
    s.chat_pause(chat_id, true).await.unwrap();
    let message_id = uuid::Uuid::new_v4().to_string();
    let sent = public_call(
        &s,
        &["run"],
        "send_chat_message",
        json!({
            "chatId": chat_id,
            "message": { "id": message_id, "text": "Next", "provider": "codex", "speed": "priority" },
        }),
    )
    .await;
    assert_eq!(result(&sent)["speed"], "priority", "{sent}");
    let edited = public_call(
        &s,
        &["run"],
        "edit_chat_message",
        json!({ "chatId": chat_id, "messageId": message_id, "message": { "text": "Reworded" } }),
    )
    .await;
    assert_eq!(result(&edited)["speed"], "priority", "{edited}");
    let edited = client
        .call(
            "edit_chat_message",
            json!({ "chatId": chat_id, "messageId": message_id, "message": { "text": "Again" } }),
        )
        .await;
    assert_eq!(result(&edited)["speed"], "priority", "{edited}");
    let standard = client.call("edit_chat_message",
        json!({ "chatId": chat_id, "messageId": message_id, "message": { "text": "Again", "speed": "standard" } }),
    )
    .await;
    assert_eq!(result(&standard)["speed"], "standard", "{standard}");
}

#[tokio::test]
async fn installation_access_is_opt_in_and_complete_profile_replacements_preserve_it() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = s.agent_snapshot(MAIN_AGENT_ID).await.unwrap();
    let (_, disabled) = active_run(&s, &main).await;
    assert!(
        disabled.config["codexConfig"]
            .get("cairn_installation")
            .is_none()
    );
    assert!(
        disabled.config["claudeMcps"]["mcpServers"]
            .get("cairn_installation")
            .is_none()
    );
    assert_eq!(
        request(&s, "invalid", "tools/list", json!({})).await.0,
        StatusCode::UNAUTHORIZED
    );

    let enabled = enabled_main(&s).await;
    let (_, client) = active_run(&s, &enabled).await;
    assert_eq!(
        client.config["codexConfig"]["cairn_installation"]["url"],
        "http://localhost:4310/mcp-installation"
    );
    assert!(client.config.get("claudeMcps").is_none());
    let claude = s
        .agent_fixture(
            json!({
                "name": "Claude", "provider": "claude",
                "access": { "installation": true },
            }),
            None,
        )
        .await
        .unwrap();
    let (_, claude_client) = active_run(&s, &claude).await;
    assert!(claude_client.config.get("codexConfig").is_none());
    assert_eq!(
        claude_client.config["claudeMcps"]["mcpServers"]["cairn_installation"]["url"],
        "http://localhost:4310/mcp-installation"
    );
    let token = client.token();
    assert!(
        client.config["redactions"]
            .as_array()
            .unwrap()
            .contains(&json!(token))
    );
    let saved = s
        .agent_fixture(
            json!({ "name": "Older editor", "access": { "nodes": null } }),
            Some(MAIN_AGENT_ID),
        )
        .await
        .unwrap();
    assert_eq!(saved["access"]["installation"], true);
    assert_eq!(
        request(&s, token, "tools/list", json!({})).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn installation_catalog_exposes_clock_rules_and_conversation_controls() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (run, client) = active_run(&s, &main).await;
    let token = client.token();
    let (_, catalog) = request(&s, token, "tools/list", json!({})).await;
    let native = catalog["result"]["tools"].as_array().unwrap();
    assert_eq!(
        native
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["search", "execute"]
    );
    assert!(native.iter().all(|tool| tool.get("_meta").is_none()));
    assert!(serde_json::to_vec(native).unwrap().len() < 6000);
    let mut tools = Vec::new();
    let mut offset = 0;
    loop {
        let page = client
            .call(
                "search",
                json!({ "detail": "schema", "limit": 20, "offset": offset }),
            )
            .await;
        tools.extend(result(&page)["operations"].as_array().unwrap().clone());
        let Some(next) = result(&page)["nextOffset"].as_u64() else {
            break;
        };
        offset = next;
    }
    for name in [
        "run_hook_rule",
        "preview_schedule",
        "snooze_chat",
        "get_chat",
        "delete_agent",
    ] {
        assert!(tools.iter().any(|tool| tool["name"] == name), "{name}");
    }
    for removed in [
        "list_tasks",
        "get_task",
        "create_task",
        "update_task",
        "replace_task",
        "set_task_state",
        "delete_task",
        "list_task_activity",
        "run_task",
        "list_runs",
        "get_run",
        "cancel_run",
        "cleanup_run",
        "resume_run",
        "retry_run",
        "convert_run_to_chat",
        "set_outcome_aside",
    ] {
        assert!(
            !tools.iter().any(|tool| tool["name"] == removed),
            "{removed}"
        );
    }
    let mut public_names = std::collections::BTreeSet::from([
        "list_chat_attachments",
        "read_chat_attachment",
        "get_chat_backend_migration",
        "migrate_chat_backend",
        "manage_live_session",
    ]);
    let installed_names: std::collections::BTreeSet<_> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    public_names.extend([
        "list_mcps",
        "create_mcp",
        "update_mcp",
        "probe_mcp",
        "test_mcp",
        "disconnect_mcp",
        "delete_mcp",
        "begin_mcp_connection",
        "mcp_connection_status",
        "cancel_mcp_connection",
    ]);
    public_names.extend([
        "get_conversation_retention",
        "set_conversation_retention",
        "get_chat_coding_agent_options",
        "switch_chat_coding_agent",
        "list_chats",
        "get_chat",
        "create_chat",
        "fork_chat",
        "send_chat_message",
        "edit_chat_message",
        "resolve_chat_delivery",
        "delete_chat_message",
        "rename_chat",
        "set_chat_paused",
        "stop_chat",
        "resume_chat_wait",
        "compact_chat",
        "update_chat_followup",
        "update_chat_goal",
        "delete_chat",
        "resume_chat",
        "read_chat_history",
        "read_chat_activity",
        "read_chat_timeline",
        "read_chat_content",
    ]);
    public_names.extend(["get_chat_share", "set_chat_share", "revoke_chat_share"]);
    public_names.insert("upload_chat_attachment");
    public_names.extend([
        "list_chat_artifacts",
        "read_chat_artifact",
        "set_chat_artifact_visibility",
        "delete_chat_artifacts",
    ]);
    public_names.insert("manage_plugin");
    public_names.extend([
        "list_plugins",
        "list_plugin_resources",
        "resolve_plugin_resource",
        "install_plugin_package",
        "approve_plugin_package",
        "activate_plugin_package",
        "delete_plugin_package",
        "list_plugin_programs",
        "prepare_plugin_program",
        "get_plugin_operation",
        "get_plugin_resource_operation",
        "cancel_plugin_operation",
    ]);
    public_names.extend([
        "get_conversation_placement",
        "configure_conversation_placement",
        "move_to_node",
        "get_node_move_operation",
        "cancel_node_move_operation",
        "release_node_reservation",
        "list_nodes",
        "list_native_callers",
        "create_node_enrollment",
        "update_node",
        "change_native_node_mode",
        "update_node_storage",
        "delete_stale_disks",
        "get_stale_disk_cleanup",
        "revoke_node",
        "set_agent_avatar",
        "list_agents",
        "get_agent",
        "get_agent_plugin_grants",
        "replace_agent_plugin_grants",
        "save_agent",
        "replace_agent",
        "preview_agent",
        "merge_agents",
        "delete_agent",
        "get_agent_avatar_configuration",
        "list_agent_accounts",
        "get_agent_browser_profile",
        "delete_agent_browser_profile",
        "generate_agent_avatar",
        "preview_schedule",
        "list_projects",
        "get_project",
        "save_project",
        "replace_project",
        "delete_project",
    ]);
    public_names.extend([
        "list_chat_questions",
        "answer_chat_question",
        "cancel_chat_question",
        "list_chat_side_questions",
        "ask_chat_side_question",
        "cancel_chat_side_question",
        "list_models",
        "list_coding_agent_accounts",
        "get_coding_agent_account_sign_in",
        "list_coding_agent_account_providers",
        "replace_coding_agent_account",
        "order_coding_agent_accounts",
        "refresh_coding_agent_accounts",
        "connect_coding_agent_account",
        "reconnect_coding_agent_account",
        "replace_coding_agent_account_key",
        "submit_coding_agent_account_code",
        "cancel_coding_agent_account_sign_in",
        "delete_coding_agent_account",
    ]);
    public_names.extend([
        "mark_read",
        "snooze_chat",
        "get_installation_settings",
        "get_coding_agent_configuration",
        "preview_coding_agent_configuration",
        "save_coding_agent_configuration",
        "get_installation_overview",
        "list_audit",
        "get_node_runtime_settings",
        "save_node_runtime_settings",
        "get_build_cache_settings",
        "save_build_cache_settings",
        "get_task_storage_limits",
        "save_task_storage_limits",
        "get_chat_plan_settings",
        "save_chat_plan_settings",
        "import_project",
        "list_source_projects",
        "list_skills",
        "read_skill",
        "save_skill",
        "edit_skill_files",
        "stage_skill_upload",
        "import_skill",
        "delete_skill",
        "export_skill_archive",
        "get_skill_source_status",
        "update_skill_source",
        "forget_skill_source",
        "list_hook_rules",
        "get_hook_rule",
        "list_hook_rule_versions",
        "list_hook_rule_triggerings",
        "list_hook_rule_runs",
        "get_hook_rule_triggering",
        "get_hook_rule_catalog",
        "validate_hook_rule",
        "try_hook_rule",
        "create_hook_rule",
        "replace_hook_rule",
        "set_hook_rule_enabled",
        "set_hook_rule_emergency_pause",
        "lift_hook_rule_budget",
        "run_hook_rule",
        "duplicate_hook_rule",
        "list_hook_rule_templates",
        "install_hook_rule_template",
        "delete_hook_rule",
    ]);
    assert_eq!(installed_names, public_names);
    assert!(tools.iter().all(|tool| tool.get("_meta").is_none()));
    let deletion = tools
        .iter()
        .find(|tool| tool["name"] == "delete_agent")
        .unwrap();
    assert_eq!(deletion["annotations"]["destructiveHint"], true);
    assert_eq!(deletion["annotations"]["readOnlyHint"], false);

    let (target, _) = active_run(&s, &main).await;
    let queued_id = target["chatId"].clone();
    s.store
        .change_run(
            queued_id.as_str().unwrap(),
            cairn_installation::runs::RunChanges::status(RunStatus::Queued),
        )
        .await
        .unwrap();
    let cancelled = client
        .call("stop_chat", json!({ "chatId": queued_id }))
        .await;
    assert_eq!(result(&cancelled)["paused"], true);
    assert_eq!(
        s.store.run(queued_id.as_str().unwrap()).await.unwrap()["status"],
        RunStatus::Cancelled
    );
    // The engine's own retries and usage limits read as the app shows them.
    let engine =
        json!({ "type": "engine.retry", "attempt": 2, "maxRetries": 10, "reason": "overloaded" });
    s.store
        .event(
            run["chatId"].as_str().unwrap(),
            &EventKind::EngineRetry,
            "retry",
            Some(engine.clone()),
        )
        .await
        .unwrap();
    let history = client
        .call("get_chat", json!({ "chatId": run["chatId"] }))
        .await;
    assert_eq!(result(&history)["chat"]["id"], run["chatId"]);
    assert_eq!(
        result(&history)["chat"]["execution"]["chatId"],
        run["chatId"]
    );
    let window = client
        .call(
            "read_chat_history",
            json!({
                "chatId": run["chatId"], "history": result(&history)["history"],
            }),
        )
        .await;
    assert_ne!(window["result"]["isError"], true);
    assert!(
        result(&window)["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|record| record["event"]["type"] == "engine.retry"
                && record["event"]["payload"] == engine)
    );
    // The timeline gives agents the same interpreted card the apps present.
    let timeline = client
        .call("read_chat_timeline", json!({ "chatId": run["chatId"] }))
        .await;
    let cards = result(&timeline)["entries"].as_array().unwrap().clone();
    let card = cards
        .iter()
        .find(|page| page["entry"]["content"]["notice"]["code"] == "engineRetry")
        .unwrap();
    assert_eq!(card["kind"], "complete");
    assert_eq!(
        card["entry"]["content"]["notice"]["engineRetry"],
        json!({"attempt": 2, "maxRetries": 10, "reason": "overloaded", "httpStatus": null, "delayMs": null, "noResponse": false})
    );
    assert_eq!(card["entry"]["content"]["notice"]["prominent"], true);
    let chunk = client
        .call("read_chat_content", json!({ "chatId": run["chatId"] }))
        .await;
    assert_eq!(result(&chunk)["chatId"], run["chatId"]);

    // A subagent's steps and a folded run read as the apps open them, summarized.
    let chat_id = run["chatId"].as_str().unwrap();
    for (index, item) in [
        json!({"id": "agent", "type": "subagent", "name": "Reviewer", "status": "in_progress"}),
        json!({"id": "step", "parent_id": "agent", "type": "command_execution", "command": "cargo test", "aggregated_output": "x".repeat(4_000), "exit_code": 0, "status": "completed"}),
        json!({"id": "own", "type": "command_execution", "command": "ls", "aggregated_output": "a\nb", "exit_code": 0, "status": "completed"}),
    ]
    .into_iter()
    .enumerate()
    {
        s.store
            .event(
                chat_id,
                &EventKind::ItemCompleted,
                &format!("item {index}"),
                Some(json!({ "type": "item.completed", "item": item })),
            )
            .await
            .unwrap();
    }
    let chat_detail = client.call("get_chat", json!({ "chatId": chat_id })).await;
    let history = result(&chat_detail)["history"].as_str().unwrap().to_owned();
    let all = client
        .call(
            "read_chat_history",
            json!({ "chatId": chat_id, "history": history }),
        )
        .await;
    let ids: Vec<i64> = ["agent", "step", "own"]
        .iter()
        .map(|item| {
            result(&all)["events"]
                .as_array()
                .unwrap()
                .iter()
                .find(|record| record["event"]["payload"]["item"]["id"] == *item)
                .unwrap()["event"]["id"]
                .as_i64()
                .unwrap()
        })
        .collect();
    let steps = client
        .call(
            "read_chat_activity",
            json!({ "chatId": chat_id, "parentIds": ["agent"] }),
        )
        .await;
    let steps = result(&steps);
    assert_eq!(steps["hasMore"], false);
    let step = &steps["events"].as_array().unwrap()[0];
    assert_eq!(step["id"], ids[1]);
    assert_eq!(step["payload"]["item"]["detail_omitted"], true);
    assert!(step["payload"]["item"].get("aggregated_output").is_none());
    let own = client
        .call(
            "read_chat_activity",
            json!({ "chatId": chat_id, "after": ids[0] - 1, "before": ids[2] + 1 }),
        )
        .await;
    let own: Vec<Value> = result(&own)["events"].as_array().unwrap().clone();
    assert_eq!(
        own.iter()
            .map(|event| event["id"].clone())
            .collect::<Vec<_>>(),
        [json!(ids[0]), json!(ids[2])]
    );
    for public in [false, true] {
        let args = json!({ "chatId": chat_id, "parentIds": ["agent"] });
        let response = if public {
            public_call(&s, &["read"], "read_chat_activity", args).await
        } else {
            client.call("read_chat_activity", args).await
        };
        assert_eq!(result(&response)["events"][0]["id"], ids[1]);
    }
    let invalid = client
        .call(
            "read_chat_activity",
            json!({ "chatId": chat_id, "after": 5, "before": 5 }),
        )
        .await;
    assert_eq!(invalid["result"]["isError"], true);
}

#[tokio::test]
async fn delete_agent_removes_an_unused_profile_and_preserves_completed_history() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let agent = s
        .agent_fixture(json!({ "name": "Retired maintainer" }), None)
        .await
        .unwrap();
    let id = agent["id"].as_str().unwrap();
    let (run, _) = active_run(&s, &agent).await;
    s.store
        .change_run(
            run["chatId"].as_str().unwrap(),
            cairn_installation::runs::RunChanges::status(RunStatus::Succeeded),
        )
        .await
        .unwrap();
    s.store
        .transaction({
            let id = id.to_owned();
            move |db| {
                db.set(
                    &format!("agent-avatar:{id}"),
                    &json!({ "status": "ready" }),
                    None,
                )?;
                // A plugin instance (such as a 1Password service account) granting it.
                let mut instance = cairn_installation::plugins::connections::Connection::draft(
                    "00000000-0000-4000-8000-000000000099",
                    "onepassword",
                    json!({}),
                    Vec::new(),
                );
                instance.name = "Fixture".into();
                instance.revision = "r1".into();
                {
                    db.save_plugin_version(&instance.plugin_id, "fixture", &"0".repeat(64))?;
                    db.save_plugin_instance(&instance)
                }?;
                for agent_id in [id.as_str(), MAIN_AGENT_ID] {
                    let mut agent = db.agent(agent_id)?.unwrap();
                    agent
                        .settings
                        .plugins
                        .push("00000000-0000-4000-8000-000000000099".into());
                    db.save_agent(&agent)?;
                }
                Ok(())
            }
        })
        .await
        .unwrap();

    let deleted = client.call("delete_agent", json!({ "id": id })).await;
    assert_eq!(result(&deleted)["deleted"], true);
    assert!(s.store.agent_snapshot(id).await.unwrap().is_none());
    assert!(
        s.store
            .kv(&format!("agent-avatar:{id}"))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        s.store
            .instance_fixture("00000000-0000-4000-8000-000000000099")
            .await
            .unwrap()
            .unwrap()["agentIds"],
        json!([MAIN_AGENT_ID])
    );
    assert_eq!(
        s.store.run(run["chatId"].as_str().unwrap()).await.unwrap()["snapshot"]["agent"]["id"],
        id
    );
    let missing = client.call("delete_agent", json!({ "id": id })).await;
    assert_eq!(missing["result"]["isError"], true);
}

#[tokio::test]
async fn delete_agent_rejects_main_task_references_and_active_work() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;
    let main_delete = client
        .call("delete_agent", json!({ "id": MAIN_AGENT_ID }))
        .await;
    assert_eq!(main_delete["result"]["isError"], true);
    assert_eq!(
        main_delete["result"]["content"][0]["text"],
        "The main agent cannot be removed."
    );

    let agent = s
        .agent_fixture(json!({ "name": "Assigned maintainer" }), None)
        .await
        .unwrap();
    let id = agent["id"].as_str().unwrap();

    let (_run, _) = active_run(&s, &agent).await;
    let busy = client.call("delete_agent", json!({ "id": id })).await;
    assert_eq!(busy["result"]["isError"], true);
    assert_eq!(
        busy["result"]["content"][0]["text"],
        "This item has active work. Cancel or wait for the run first."
    );
    assert!(s.store.agent_snapshot(id).await.unwrap().is_some());
}

#[tokio::test]
async fn delete_agent_cannot_use_a_revoked_installation_grant() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (run, client) = active_run(&s, &main).await;
    let agent = s
        .agent_fixture(json!({ "name": "Keep this profile" }), None)
        .await
        .unwrap();
    s.mcps
        .revoke_run(&s, run["chatId"].as_str().unwrap())
        .await
        .unwrap();
    let token = client.token();
    let (status, _) = request(
        &s,
        token,
        "tools/call",
        json!({
            "name": "delete_agent",
            "arguments": { "agentId": agent["id"] },
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(
        s.store
            .agent_snapshot(agent["id"].as_str().unwrap())
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn merge_agents_cannot_use_a_revoked_installation_grant() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (run, client) = active_run(&s, &main).await;
    let agent = s
        .agent_fixture(json!({ "name": "Keep this profile" }), None)
        .await
        .unwrap();
    s.mcps
        .revoke_run(&s, run["chatId"].as_str().unwrap())
        .await
        .unwrap();
    let token = client.token();
    let (status, _) = request(
        &s,
        token,
        "tools/call",
        common::mcp_arguments(
            "merge_agents",
            &json!({
                "sourceId": agent["id"], "targetId": MAIN_AGENT_ID, "confirm": true,
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(
        s.store
            .agent_snapshot(agent["id"].as_str().unwrap())
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn installation_access_manages_resources_and_other_agents_work() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = s.agent_snapshot(MAIN_AGENT_ID).await.unwrap();
    let (foreign, _) = active_run(&s, &main).await;
    let manager = s
        .agent_fixture(
            json!({
                "name": "Manager",
                "access": {
                    "installation": true,
                    "projects": [],
                    "skills": [],
                    "mcps": [],
                    "sandbox": "read-only"
                }
            }),
            None,
        )
        .await
        .unwrap();
    let (_, client) = active_run(&s, &manager).await;

    let saved = client
        .call("save_agent", json!({ "name": "Created through MCP" }))
        .await;
    let agent = result(&saved);
    let updated = client
        .call(
            "replace_agent",
            json!({
                "id": agent["id"],
                "agent": { "description": "Updated through MCP" }
            }),
        )
        .await;
    assert_eq!(result(&updated)["description"], "Updated through MCP");
    let agents = client.call("list_agents", json!({})).await;
    assert!(
        result(&agents)["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == MAIN_AGENT_ID)
    );

    let project_path = root.path().join("managed-project");
    std::fs::create_dir(&project_path).unwrap();
    let project = client.call("save_project",
        json!({
            "settings": { "name": "Managed project", "path": project_path, "sourceMode": "local" }
        }),
    )
    .await;
    let project_id = result(&project)["id"].clone();
    let projects = client.call("list_projects", json!({})).await;
    assert!(
        result(&projects)["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == project_id)
    );

    let connection = client
        .call(
            "create_mcp",
            json!({
                "name": "Managed connection",
                "url": "https://example.com/mcp",
                "enabled": false
            }),
        )
        .await;
    let connection_id = result(&connection)["id"].clone();
    let updated = client
        .call(
            "update_mcp",
            json!({
                "id": connection_id,
                "revision": result(&connection)["revision"],
                "connection": {
                    "name": "Renamed connection",
                    "url": "https://example.com/mcp",
                    "enabled": false,
                    "enabledTools": null,
                    "allowPrivateNetwork": false,
                    "transport": "http",
                    "command": "",
                    "args": [],
                    "auth": "none",
                    "clientId": "",
                    "scopes": ""
                }
            }),
        )
        .await;
    assert_eq!(result(&updated)["name"], "Renamed connection");
    let connections = client.call("list_mcps", json!({})).await;
    assert!(
        result(&connections)["mcps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == connection_id)
    );
    let disconnected = client
        .call("disconnect_mcp", json!({ "id": connection_id }))
        .await;
    assert_eq!(result(&disconnected)["completed"], true);
    let deleted = client
        .call("delete_mcp", json!({ "id": connection_id }))
        .await;
    assert_eq!(result(&deleted)["completed"], true);
    let connections = client.call("list_mcps", json!({})).await;
    assert!(result(&connections)["mcps"].as_array().unwrap().is_empty());

    let chats = client.call("list_chats", json!({})).await;
    assert!(
        result(&chats)["chats"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == foreign["chatId"])
    );
    for name in ["get_chat", "read_chat_content"] {
        let read = client
            .call(name, json!({ "chatId": foreign["chatId"] }))
            .await;
        result(&read);
    }
    let cancelled = client
        .call("stop_chat", json!({ "chatId": foreign["chatId"] }))
        .await;
    assert_eq!(result(&cancelled)["paused"], true);
}

#[tokio::test]
async fn installation_access_can_save_global_and_project_skills() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let manager = s
        .agent_fixture(
            json!({
                "name": "Skill author",
                "access": {
                    "installation": true,
                    "projects": [],
                    "skills": [],
                    }
            }),
            None,
        )
        .await
        .unwrap();
    let (_, client) = active_run(&s, &manager).await;
    let project_path = root.path().join("project");
    std::fs::create_dir(&project_path).unwrap();
    let project = s
        .project_fixture(
            json!({
                "name": "Skill project",
                "path": project_path,
                "sourceMode": "local"
            }),
            None,
        )
        .await
        .unwrap();
    let project_id = project["id"].clone();

    let content = "---\nname: independent-review\ndescription: Review until clean.\n---\n\nReview, fix, and repeat.\n";
    s.store
        .write(|db| {
            db.save_conversation_boundary(&json!({ "id": "another-device" }))?;
            db.put_message(&json!({
                "id": "skill-usage",
                "chatId": "another-device",
                "text": "$independent-review $independent-review",
                "status": "delivered",
                "createdAt": 1,
            }))?;
            Ok(())
        })
        .await
        .unwrap();
    for scope in [None, Some(project_id.clone())] {
        let mut args = json!({ "name": "independent-review", "content": content });
        let mut list = json!({});
        if let Some(project_id) = scope {
            args["scope"] = project_id.clone();
            list["scope"] = project_id;
        }
        let saved = client.call("save_skill", args).await;
        result(&saved);
        let skills = client.call("list_skills", list).await;
        assert!(
            result(&skills)
                .as_array()
                .unwrap()
                .iter()
                .any(|skill| skill["name"] == "independent-review"
                    && skill["content"] == content
                    && skill["usageCount"] == 1)
        );
    }

    let invalid = client
        .call(
            "save_skill",
            json!({
                "name": "invalid",
                "content": "Missing required frontmatter"
            }),
        )
        .await;
    assert_eq!(invalid["result"]["isError"], true);
    let unknown = client.call("unknown_tool", json!({})).await;
    assert_eq!(unknown["result"]["isError"], true);
    assert_eq!(unknown["result"]["content"][0]["text"], "Unknown operation");
}

#[tokio::test]
async fn management_discovery_and_legacy_teardown_are_fenced_by_revocation() {
    use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
    use std::{
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
        time::Duration,
    };
    use tokio::sync::Notify;

    for legacy in [false, true] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        let main = enabled_main(&s).await;
        let (run, client) = active_run(&s, &main).await;
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let blocked = Arc::new(AtomicBool::new(false));
        let deletions = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            "/mcp",
            post({
                let started = started.clone();
                let release = release.clone();
                let blocked = blocked.clone();
                move |Json(request): Json<Value>| {
                    let started = started.clone();
                    let release = release.clone();
                    let blocked = blocked.clone();
                    async move {
                        if legacy && request["method"] == "server/discover" {
                            return StatusCode::BAD_REQUEST.into_response();
                        }
                        if request["method"] == "notifications/initialized" {
                            return StatusCode::ACCEPTED.into_response();
                        }
                        let result = match text(&request, "method") {
                            "server/discover" => json!({
                                "supportedVersions": ["2026-07-28"],
                                "capabilities": {"tools": {}}
                            }),
                            "initialize" => json!({
                                "protocolVersion": "2025-11-25",
                                "capabilities": {"tools": {}}
                            }),
                            method => {
                                assert_eq!(method, "tools/list");
                                if blocked.load(Ordering::SeqCst) {
                                    started.notify_one();
                                    release.notified().await;
                                }
                                json!({"tools": []})
                            }
                        };
                        let mut response = Json(json!({
                            "jsonrpc": "2.0",
                            "id": request["id"],
                            "result": result
                        }))
                        .into_response();
                        if legacy {
                            response
                                .headers_mut()
                                .insert("mcp-session-id", "fixture-session".parse().unwrap());
                        }
                        response
                    }
                }
            })
            .delete({
                let deletions = deletions.clone();
                move || {
                    let deletions = deletions.clone();
                    async move {
                        deletions.fetch_add(1, Ordering::SeqCst);
                        StatusCode::NO_CONTENT
                    }
                }
            }),
        );
        let (origin, server) = common::serve_locally(app).await;
        let connection = s
            .mcp_fixture(
                json!({
                    "name":"Delayed discovery",
                    "url":format!("{origin}/mcp"),
                    "allowPrivateNetwork":true,
                    "auth":"bearer",
                    "token":"synthetic-teardown-token"
                }),
                None,
            )
            .await
            .unwrap();
        let id = connection["id"].as_str().unwrap();
        // Authorized legacy sessions still send DELETE, and modern ones remain stateless.
        s.mcps.test(&s, id).await.unwrap();
        assert_eq!(deletions.swap(0, Ordering::SeqCst), usize::from(legacy));
        let before = s.mcps.list(&s).await.unwrap();
        blocked.store(true, Ordering::SeqCst);
        let pending = tokio::spawn({
            let client = client.clone();
            async move {
                client
                    .call("test_mcp", json!({"id":connection["id"]}))
                    .await
            }
        });
        tokio::time::timeout(Duration::from_secs(10), started.notified())
            .await
            .unwrap();
        s.mcps
            .revoke_run(&s, run["chatId"].as_str().unwrap())
            .await
            .unwrap();
        release.notify_one();
        let response = tokio::time::timeout(Duration::from_secs(10), pending)
            .await
            .unwrap()
            .unwrap();
        server.abort();
        assert_eq!(response["result"]["isError"], true, "{response}");
        assert_eq!(
            deletions.load(Ordering::SeqCst),
            0,
            "A revoked grant must not send a remote teardown request"
        );
        assert_eq!(s.mcps.list(&s).await.unwrap(), before);
    }
}

#[tokio::test]
async fn management_oauth_refresh_cannot_save_credentials_after_revocation() {
    use axum::{Json, Router, routing::post};
    use std::time::Duration;
    use tokio::sync::Notify;

    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (run, client) = active_run(&s, &main).await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let app = Router::new().route(
        "/token",
        post({
            let started = started.clone();
            let release = release.clone();
            move || {
                let started = started.clone();
                let release = release.clone();
                async move {
                    started.notify_one();
                    release.notified().await;
                    Json(json!({
                        "access_token": "fixture-refreshed",
                        "token_type": "Bearer",
                        "expires_in": 3600
                    }))
                }
            }
        }),
    );
    let (origin, server) = common::serve_locally(app).await;
    let connection = s
        .mcp_fixture(
            json!({
                "name": "Delayed OAuth refresh",
                "url": format!("{origin}/mcp"),
                "allowPrivateNetwork": true,
                "auth": "oauth",
                "clientId": "fixture-client"
            }),
            None,
        )
        .await
        .unwrap();
    let id = connection["id"].as_str().unwrap().to_owned();
    let credentials = json!({
        "tokens": {
            "access_token": "fixture-expired",
            "refresh_token": "fixture-refresh",
            "token_type": "Bearer"
        },
        "tokenExpiresAt": 1,
        "discovery": {
            "authorizationServerUrl": origin,
            "resourceMetadataUrl": format!("{origin}/resource"),
            "resourceMetadata": { "resource": format!("{origin}/mcp") },
            "authorizationServerMetadata": { "token_endpoint": format!("{origin}/token") }
        }
    });
    let replacement: cairn_installation::mcps::record::McpSecrets =
        serde_json::from_value(credentials.clone()).unwrap();
    s.mcps
        .update_secrets(&s, &id, |secrets| *secrets = replacement)
        .await
        .unwrap();
    let before = s.mcps.list(&s).await.unwrap();
    let pending = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .call("test_mcp", json!({ "id": connection["id"] }))
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(10), started.notified())
        .await
        .unwrap();
    s.mcps
        .revoke_run(&s, run["chatId"].as_str().unwrap())
        .await
        .unwrap();
    release.notify_one();
    let response = tokio::time::timeout(Duration::from_secs(10), pending)
        .await
        .unwrap()
        .unwrap();
    server.abort();
    assert_eq!(response["result"]["isError"], true, "{response}");
    // Assert equality without printing even fixture credentials on failure.
    assert!(
        serde_json::to_value(s.mcps.server_secrets(&s, &id).await.unwrap()).unwrap() == credentials
    );
    assert_eq!(s.mcps.list(&s).await.unwrap(), before);
}

#[tokio::test]
async fn run_grants_enforce_revocation_completion_and_chat_turn_binding() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (run, client) = active_run(&s, &main).await;
    let token = client.token();
    let id = run["chatId"].as_str().unwrap();
    s.store
        .update_run_boundary_fixture(id, json!({ "chatExecution": { "messageId": "new-turn" } }))
        .await
        .unwrap();
    assert_eq!(
        request(&s, token, "tools/list", json!({})).await.0,
        StatusCode::UNAUTHORIZED
    );
    s.store
        .update_run_boundary_fixture(id, json!({ "chatExecution": null }))
        .await
        .unwrap();
    s.agent_fixture(
        json!({ "name": "Main", "access": { "installation": false } }),
        Some(MAIN_AGENT_ID),
    )
    .await
    .unwrap();
    assert_eq!(
        request(&s, token, "tools/list", json!({})).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, _) = request(
        &s,
        token,
        "tools/call",
        json!({
            "name": "save_skill",
            "arguments": {
                "name": "revoked",
                "content": "---\nname: revoked\ndescription: Must not be saved.\n---\n"
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(!root.path().join("home/.agents/skills/revoked").exists());
    enabled_main(&s).await;
    s.store
        .change_run(
            id,
            cairn_installation::runs::RunChanges::status(RunStatus::Succeeded),
        )
        .await
        .unwrap();
    assert_eq!(
        request(&s, token, "tools/list", json!({})).await.0,
        StatusCode::UNAUTHORIZED
    );
    s.store
        .change_run(
            id,
            cairn_installation::runs::RunChanges {
                status: Some(RunStatus::Running),
                cancel_requested_at: Some(Some(1)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        request(&s, token, "tools/list", json!({})).await.0,
        StatusCode::UNAUTHORIZED
    );
    s.store
        .change_run(
            id,
            cairn_installation::runs::RunChanges::cancel_requested_at(None),
        )
        .await
        .unwrap();
    s.mcps.revoke_run(&s, id).await.unwrap();
    assert_eq!(
        request(&s, token, "tools/list", json!({})).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn workspace_grants_do_not_acquire_installation_access_and_vm_channels_bind_the_run() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (run, client) = active_run(&s, &main).await;
    let token = client.token();
    let key = hex_digest(token);
    let mut grant = s.store.mcp_run_grant(&key).await.unwrap().unwrap();
    grant.installation = false;
    s.store
        .transaction(move |db| db.save_mcp_run_grant(&key, &grant, None))
        .await
        .unwrap();
    assert_eq!(
        request(&s, token, "tools/list", json!({})).await.0,
        StatusCode::UNAUTHORIZED
    );

    let client = RunClient::new(&s, &run).await;
    let token = client.token();
    let home = root.path().join("channel");
    let _channel = channel::serve(&s, &home, run["chatId"].as_str().unwrap())
        .await
        .unwrap();
    let http = reqwest::Client::builder()
        .unix_socket(home.join("cairn-mcp.sock"))
        .build()
        .unwrap();
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });
    let send = |token: &str| {
        http.post("http://localhost/mcp-installation")
            .bearer_auth(token)
            .json(&body)
    };
    let response = send(token).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert!(response.json::<Value>().await.unwrap()["result"]["tools"].is_array());
    let (_, other) = active_run(&s, &main).await;
    let other_token = other.token();
    assert_eq!(
        send(other_token).send().await.unwrap().status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
}
