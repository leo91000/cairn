use super::*;

#[tokio::test]
async fn both_mcp_endpoints_steer_by_default_and_keep_explicit_queue_out_of_the_inbox() {
    for internal in [false, true] {
        let root = TempDir::new().unwrap();
        let (s, client, target) = main_client_with_target(&root).await;
        let chat_id = text(&target, "chatId");
        common::set_checkpoint(
            &s.store,
            chat_id,
            json!({ "launched": true, "launchedTurn": "current" }),
        )
        .await;
        s.store
            .update_run_boundary(
                chat_id,
                json!({ "chatExecution": { "messageId": "current" } }),
            )
            .await
            .unwrap();
        let invoke = client.caller(internal, &["run"]);
        let queued = invoke(
            "send_chat_message",
            json!({
                "chatId": chat_id,
                "message": { "id": uuid::Uuid::new_v4(), "text": "Later", "mode": "queue" },
            }),
        )
        .await;
        assert_eq!(result(&queued)["mode"], "queue");

        let args = json!({
            "chatId": chat_id,
            "message": { "id": uuid::Uuid::new_v4(), "text": "Change the merge rule now" },
        });
        let sent = invoke("send_chat_message", args.clone()).await;
        assert_eq!(result(&sent)["mode"], "steer");
        assert_eq!(result(&sent)["steeringFallback"], false);
        assert_eq!(result(&queued)["steeringFallback"], false);

        s.chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        let path = s
            .config
            .data_dir
            .join("runs")
            .join(chat_id)
            .join("chat-input/messages.json");
        let inbox: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0]["id"], args["message"]["id"]);
        assert_eq!(inbox[0]["inboxTurn"], "current");

        s.store
            .change_run(
                chat_id,
                cairn_installation::runs::RunChanges::status(RunStatus::Succeeded),
            )
            .await
            .unwrap();
        let retry = invoke("send_chat_message", args).await;
        assert_eq!(result(&retry)["mode"], "steer");
        assert_eq!(result(&retry)["status"], "sending");
    }
}

#[tokio::test]
async fn both_mcp_endpoints_report_queue_fallback_without_retargeting_retries() {
    use cairn_installation::runs::RunChanges;

    let root = TempDir::new().unwrap();
    let (s, client, target) = main_client_with_target(&root).await;
    let chat_id = text(&target, "chatId");
    common::set_checkpoint(&s.store, chat_id, json!({ "launched": true })).await;
    for internal in [false, true] {
        let invoke = client.caller(internal, &["run"]);
        let schema = invoke(
            "search",
            json!({
                "names": ["send_chat_message"],
                "detail": "schema",
            }),
        )
        .await;
        let operation = &result(&schema)["operations"][0];
        let mode =
            &operation["inputSchema"]["definitions"]["ChatMessageInput"]["properties"]["mode"];
        assert_eq!(mode["default"], "steer");

        s.store
            .change_run(chat_id, RunChanges::status(RunStatus::Queued))
            .await
            .unwrap();
        let request = json!({
            "chatId": chat_id,
            "message": { "id": uuid::Uuid::new_v4(), "text": "While preparing", "mode": "steer" },
        });
        let pending = invoke("send_chat_message", request.clone()).await;
        assert_eq!(result(&pending)["mode"], "queue");
        assert_eq!(result(&pending)["steeringFallback"], true);

        s.store
            .change_run(chat_id, RunChanges::status(RunStatus::Running))
            .await
            .unwrap();
        let retry = invoke("send_chat_message", request).await;
        assert_eq!(result(&retry), result(&pending));

        let changed = invoke(
            "send_chat_message",
            json!({
                "chatId": chat_id,
                "message": { "id": uuid::Uuid::new_v4(), "text": "Another model", "model": "other" },
            }),
        ).await;
        assert_eq!(result(&changed)["mode"], "queue");
        assert_eq!(result(&changed)["steeringFallback"], true);
    }
}

#[tokio::test]
async fn http_keeps_its_queue_default_while_mcp_waits_for_provider_launch() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (target, _) = active_run(&s, &main).await;
    let chat_id = text(&target, "chatId");
    let send = || {
        public_call(
            &s,
            &["run"],
            "send_chat_message",
            json!({
                "chatId": chat_id,
                "message": { "id": uuid::Uuid::new_v4(), "text": "Guide this turn" },
            }),
        )
    };
    common::set_checkpoint(&s.store, chat_id, json!({ "launched": false })).await;
    let preparing = send().await;
    assert_eq!(result(&preparing)["mode"], "queue");
    assert_eq!(result(&preparing)["steeringFallback"], true);

    common::set_checkpoint(&s.store, chat_id, json!({ "launched": true })).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let owner = common::RelayContext::new(&common::relay_fixture::context(&s).await);
    let request = owner
        .authorize(common::request(
            "POST",
            &format!("/api/chats/{chat_id}/messages"),
        ))
        .body(Body::from(
            json!({
                "id": uuid::Uuid::new_v4(),
                "text": "From the app",
            })
            .to_string(),
        ))
        .unwrap();
    let response = common::send(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let saved = common::read_json(response).await;
    assert_eq!(saved["mode"], "queue");
    assert!(saved.get("steeringFallback").is_none());
    assert_eq!(result(&send().await)["mode"], "steer");
}

#[tokio::test]
async fn plugin_setup_is_available_on_both_endpoints_without_granting_private_accounts() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let saved = common::save_plugin(
        &s,
        "onepassword",
        &json!({
            "name": "Private", "enabled": true, "secrets": { "token": "ops_fixture_private" },
        }),
        None,
    )
    .await
    .unwrap();
    for internal in [false, true] {
        let read = client.caller(internal, &["read"]);
        let manage = client.caller(internal, &["manage"]);
        let list = read("list_plugins", json!({})).await;
        assert!(
            result(&list)["packages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["id"] == "gmail")
        );
        assert!(!list.to_string().contains("ops_fixture_private"));
        let args = json!({ "pluginId": "gmail", "kind": "setup" });
        let setup = manage("manage_plugin", args).await;
        assert!(
            result(&setup)["callbackUrl"]
                .as_str()
                .unwrap()
                .ends_with("/plugins/oauth/callback")
        );
        let forbidden = json!({
            "pluginId": "onepassword",
            "kind": "save",
            "instanceId": saved["id"],
            "data": { "agentIds": [MAIN_AGENT_ID] },
        });
        let denied = manage("manage_plugin", forbidden).await;
        assert_eq!(denied["result"]["isError"], true, "{denied}");
    }
    let denied = client
        .call(
            "manage_plugin",
            json!({ "pluginId": "onepassword", "kind": "view", "instanceId": saved["id"] }),
        )
        .await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    let bypass = client.call("manage_plugin",
        json!({ "pluginId": "onepassword", "kind": "form", "data": { "instance": saved["id"] } }),
    )
    .await;
    assert_eq!(bypass["result"]["isError"], true, "{bypass}");
    assert_eq!(
        s.instance_fixture(saved["id"].as_str().unwrap())
            .await
            .unwrap()["agentIds"],
        json!([])
    );
}

#[tokio::test]
async fn installation_agents_can_turn_owner_only_switches_off_but_never_on() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let saved = common::save_plugin(
        &s,
        "onepassword",
        &json!({
            "name": "Shared", "enabled": true, "secrets": { "token": "ops_fixture" },
            "agentIds": [MAIN_AGENT_ID],
        }),
        None,
    )
    .await
    .unwrap();
    let save = |allow_write: bool, revision: &Value| {
        json!({
            "pluginId": "onepassword", "kind": "save", "instanceId": saved["id"],
            "data": {
                "name": "Shared", "enabled": true, "revision": revision,
                "settings": { "allowWrite": allow_write },
            },
        })
    };

    // Writing widens what granted agents may do: only the owner turns it on.
    let widened = client
        .call("manage_plugin", save(true, &saved["revision"]))
        .await;
    assert_eq!(widened["result"]["isError"], true, "{widened}");
    assert!(widened.to_string().contains("Only the owner"), "{widened}");
    let created = client
        .call(
            "manage_plugin",
            json!({
                "pluginId": "onepassword", "kind": "save",
                "data": {
                    "name": "Another", "enabled": true, "secrets": { "token": "ops_fixture" },
                    "settings": { "allowWrite": true },
                },
            }),
        )
        .await;
    assert_eq!(created["result"]["isError"], true, "{created}");
    assert!(created.to_string().contains("Only the owner"), "{created}");
    let current = s
        .instance_fixture(saved["id"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(current["settings"]["allowWrite"], false);

    let allowed = public_call(
        &s,
        &["manage"],
        "manage_plugin",
        save(true, &current["revision"]),
    )
    .await;
    let allowed = &result(&allowed)["instance"];
    assert_eq!(allowed["settings"]["allowWrite"], true, "{allowed}");
    // Nor may it point the owner's approval at another service account.
    let mut swapped = save(true, &allowed["revision"]);
    swapped["data"]["secrets"] = json!({ "token": "ops_fixture_wider" });
    let swapped = client.call("manage_plugin", swapped).await;
    assert_eq!(swapped["result"]["isError"], true, "{swapped}");
    assert!(
        swapped.to_string().contains("change the credential"),
        "{swapped}"
    );
    let unchanged = client
        .call("manage_plugin", save(true, &allowed["revision"]))
        .await;
    let unchanged = &result(&unchanged)["instance"];
    assert_eq!(unchanged["settings"]["allowWrite"], true, "{unchanged}");

    let reduced = client
        .call("manage_plugin", save(false, &unchanged["revision"]))
        .await;
    assert_eq!(
        result(&reduced)["instance"]["settings"]["allowWrite"],
        false,
        "{reduced}"
    );
}

#[tokio::test]
async fn both_mcp_endpoints_can_pause_and_delete_instances_pending_package_reapproval() {
    use cairn_installation::{
        plugins::{connections, registry},
        validation::text,
    };
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    s.plugins
        .use_worker(std::path::PathBuf::from(env!("CARGO_BIN_EXE_cairn")));
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;
    let installed = common::package_install(
        &s,
        &json!({
            "manifest": {
                "id": "pausable", "name": "Pausable", "version": "1.0.0",
                "apiVersion": 2, "capabilities": [],
            },
            "source": "return {}",
        }),
    )
    .await
    .unwrap();
    common::package_approve(&s, "pausable", "1.0.0", text(&installed, "digest"))
        .await
        .unwrap();
    let mut instances = Vec::new();
    for (internal, name) in [(false, "Public"), (true, "Built-in")] {
        let saved = common::save_plugin(
            &s,
            "pausable",
            &json!({ "name": name, "enabled": true }),
            None,
        )
        .await
        .unwrap();
        instances.push((internal, saved["id"].as_str().unwrap().to_owned()));
    }

    std::fs::write(
        root.path().join("data/plugins/pausable/1.0.0/main.luau"),
        "return {} -- changed after approval",
    )
    .unwrap();
    assert!(registry::active(&s, "pausable").await.is_err());
    for (internal, id) in instances {
        let manage = client.caller(internal, &["manage"]);
        assert!(connections::get(&s, "pausable", &id).await.unwrap().enabled);
        let paused = manage(
            "manage_plugin",
            json!({
                "pluginId": "pausable", "kind": "enabled", "instanceId": id,
                "data": { "enabled": false },
            }),
        )
        .await;
        assert_eq!(result(&paused)["instance"]["enabled"], false, "{paused}");
        assert!(!connections::get(&s, "pausable", &id).await.unwrap().enabled);

        let removed = manage(
            "manage_plugin",
            json!({ "pluginId": "pausable", "kind": "delete", "instanceId": id }),
        )
        .await;
        assert_eq!(result(&removed)["deleted"], true, "{removed}");
        assert!(s.store.plugin_instance(&id).await.unwrap().is_none());
    }
}

#[tokio::test]
async fn both_mcp_endpoints_list_current_chat_account_waits() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (target, client) = active_run(&s, &main).await;
    let chat_id = text(&target, "chatId");
    for required in [None, Some(cairn_contracts::AgentProvider::Codex)] {
        s.store
            .change_run(
                chat_id,
                cairn_installation::runs::RunChanges {
                    account_wait_reason: Some(Some(
                        "Waiting for a Codex account with available usage.".into(),
                    )),
                    account_required: Some(required),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let detail = s.chat_detail(chat_id).await.unwrap();
        for internal in [false, true] {
            let read = client.caller(internal, &["read"]);
            let response = read("list_chats", json!({})).await;
            let listed = &result(&response)["chats"][0];
            assert_eq!(
                listed["accountWaitReason"],
                detail["execution"]["accountWaitReason"]
            );
            assert_eq!(
                listed["accountRequired"],
                detail["execution"]["accountRequired"]
            );
            assert_eq!(listed["accountWaitReason"], detail["accountWaitReason"]);
            assert_eq!(listed["accountRequired"], detail["accountRequired"]);
            assert!(listed["execution"].is_null());
            assert_eq!(listed["messages"], json!([]));
        }
    }
    s.store
        .change_run(
            chat_id,
            cairn_installation::runs::RunChanges {
                account_wait_reason: Some(None),
                account_required: Some(None),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let cleared = s.chat_detail(chat_id).await.unwrap();
    assert!(cleared["accountWaitReason"].is_null());
    assert!(cleared["accountRequired"].is_null());
}

#[tokio::test]
async fn a_renamed_conversation_keeps_its_title_through_its_first_message() {
    for internal in [false, true] {
        let root = TempDir::new().unwrap();
        let (s, client) = main_client(&root).await;
        let invoke = client.caller(internal, &["read", "manage", "run"]);
        let created = invoke("create_chat", json!({})).await;
        let chat_id = result(&created)["id"].as_str().unwrap().to_owned();
        invoke(
            "set_chat_paused",
            json!({ "chatId": chat_id, "paused": true }),
        )
        .await;
        let revision = s
            .store
            .conversation_boundary(&chat_id)
            .await
            .unwrap()
            .unwrap()["revision"]
            .clone();
        let renamed = invoke(
            "rename_chat",
            json!({ "chatId": chat_id, "title": "Release notes", "revision": revision }),
        )
        .await;
        assert_eq!(result(&renamed)["title"], "Release notes");
        let sent = invoke(
            "send_chat_message",
            json!({
                "chatId": chat_id,
                "message": {
                    "id": uuid::Uuid::new_v4(),
                    "text": "Draft the notes for 0.53",
                },
            }),
        )
        .await;
        assert_eq!(result(&sent)["status"], "queued", "{sent}");
        // The first message no longer names a conversation a person already named.
        assert_eq!(
            s.store
                .conversation_boundary(&chat_id)
                .await
                .unwrap()
                .unwrap()["title"],
            "Release notes"
        );
        assert!(
            s.store
                .kv(&format!("chat-title-manual:{chat_id}"))
                .await
                .unwrap()
                .is_some(),
            "a manual title ends automatic titles"
        );
    }
}

#[tokio::test]
async fn both_mcp_endpoints_resolve_uncertain_delivery_once_without_losing_files() {
    for internal in [false, true] {
        let root = TempDir::new().unwrap();
        let (s, client) = main_client(&root).await;
        let invoke = client.caller(internal, &["read", "manage", "run"]);
        let created = invoke("create_chat", json!({})).await;
        let chat = result(&created)["id"].as_str().unwrap();
        invoke("set_chat_paused", json!({"chatId":chat, "paused":true})).await;
        let file = uuid::Uuid::new_v4();
        let uploaded = invoke(
            "upload_chat_attachment",
            json!({
                "chatId": chat, "attachmentId": file, "name":"only.txt", "data":"QQ==",
            }),
        )
        .await;
        let source = uuid::Uuid::new_v4();
        let request =
            json!({"chatId":chat, "message":{"id":source,"attachmentIds":[file],"mode":"queue"}});
        let sent = invoke("send_chat_message", request.clone()).await;
        assert_eq!(result(&sent)["attachments"][0], result(&uploaded).clone());
        let resolve = json!({"chatId":chat, "messageId":source,"resend":true});
        assert_eq!(
            invoke("resolve_chat_delivery", resolve.clone()).await["result"]["isError"],
            true
        );
        let mut uncertain = result(&sent).clone();
        uncertain["status"] = "cancelled".into();
        let ignore = uuid::Uuid::new_v4();
        s.store
            .transaction(move |db| {
                db.put_message(&uncertain)?;
                uncertain["id"] = ignore.to_string().into();
                db.put_message(&uncertain)?;
                Ok(())
            })
            .await
            .unwrap();
        let denied = public_call(&s, &["read"], "resolve_chat_delivery", resolve.clone()).await;
        assert_eq!(denied["result"]["isError"], true);
        let first = invoke("resolve_chat_delivery", resolve.clone()).await;
        let retry = invoke("resolve_chat_delivery", resolve).await;
        let new_id = &result(&first)["resentMessageId"];
        assert!(new_id.is_string());
        assert_ne!(new_id, &json!(source));
        assert_eq!(result(&retry), result(&first));
        let dismissed = invoke(
            "resolve_chat_delivery",
            json!({"chatId":chat,"messageId":ignore,"resend":false}),
        )
        .await;
        assert!(result(&dismissed)["resentMessageId"].is_null());
        let stale = invoke(
            "resolve_chat_delivery",
            json!({"chatId":chat,"messageId":ignore,"resend":true}),
        )
        .await;
        assert_eq!(stale["result"]["isError"], true);
        let duplicate = invoke("send_chat_message", request).await;
        assert_eq!(duplicate["result"]["isError"], true);
        let advice = duplicate["result"]["content"][0]["text"].as_str().unwrap();
        assert!(advice.contains("Do not retry with a new ID"), "{advice}");
        assert!(
            advice.contains("resolve_chat_delivery only on explicit request"),
            "{advice}"
        );
        let detail = s.chat_detail(chat).await.unwrap();
        assert_eq!(detail["paused"], true);
        assert_eq!(detail["messages"].as_array().unwrap().len(), 1);
        let view = invoke("get_chat", json!({ "chatId": chat })).await;
        let resolved = result(&view)["chat"]["resolvedDeliveryIds"]
            .as_array()
            .unwrap();
        assert_eq!(resolved.len(), 2);
        assert!(resolved.contains(&json!(source)));
        assert!(resolved.contains(&json!(ignore)));
        assert_eq!(&detail["messages"][0]["id"], new_id);
        assert_eq!(detail["messages"][0]["attachments"][0]["id"], json!(file));
    }
}

#[tokio::test]
async fn both_mcp_endpoints_manage_chat_queues_and_lifecycle() {
    for internal in [false, true] {
        let root = TempDir::new().unwrap();
        let (s, client) = main_client(&root).await;
        let invoke = client.caller(internal, &["read", "manage", "run"]);
        let retention = invoke("get_conversation_retention", json!({})).await;
        assert_eq!(result(&retention)["inactivityDays"], 7);
        assert_eq!(result(&retention)["nativeReserveGiB"], 64);
        let retention = invoke(
            "set_conversation_retention",
            json!({ "inactivityDays": 14, "nativeReserveGiB": 97 }),
        )
        .await;
        assert_eq!(result(&retention)["inactivityDays"], 14);
        assert_eq!(result(&retention)["nativeReserveGiB"], 97);
        let legacy = invoke(
            "set_conversation_retention",
            json!({ "inactivityDays": 14 }),
        )
        .await;
        assert_eq!(result(&legacy)["nativeReserveGiB"], 97);
        let invalid = invoke(
            "set_conversation_retention",
            json!({ "inactivityDays": 14, "nativeReserveGiB": 65536 }),
        )
        .await;
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(
            s.conversation_retention().await.unwrap()["inactivityDays"],
            14
        );
        let invalid = invoke(
            "set_conversation_retention",
            json!({ "inactivityDays": -1 }),
        )
        .await;
        assert_eq!(invalid["result"]["isError"], true);
        let invalid = invoke(
            "set_conversation_retention",
            json!({ "inactivityDays": 36501 }),
        )
        .await;
        assert_eq!(invalid["result"]["isError"], true);
        let denied = public_call(
            &s,
            &["read"],
            "set_conversation_retention",
            json!({ "inactivityDays": 0, "nativeReserveGiB": 0 }),
        )
        .await;
        assert_eq!(denied["result"]["isError"], true);
        assert_eq!(
            s.conversation_retention().await.unwrap(),
            json!({ "inactivityDays": 14, "nativeReserveGiB": 97 })
        );
        let created = invoke("create_chat", json!({})).await;
        let chat_id = result(&created)["id"].as_str().unwrap();
        assert_eq!(result(&created)["agentId"], MAIN_AGENT_ID);
        s.store
            .set(
                &format!("chat-error:{chat_id}"),
                json!("Preparation requires attention"),
                None,
            )
            .await
            .unwrap();
        let failed = invoke("get_chat", json!({ "chatId": chat_id })).await;
        assert_eq!(
            result(&failed)["chat"]["error"],
            "Preparation requires attention"
        );
        assert_eq!(
            s.chat_detail(chat_id).await.unwrap()["error"],
            "Preparation requires attention"
        );
        let pause = invoke(
            "set_chat_paused",
            json!({ "chatId": chat_id, "paused": true }),
        )
        .await;
        assert_eq!(result(&pause)["paused"], true);
        let message_id = "ABCDEFAB-CDEF-4ABC-8DEF-ABCDEFABCDE1";
        let attachment_id = "ABCDEFAB-CDEF-4ABC-8DEF-ABCDEFABCDE2";
        let uploaded = invoke(
            "upload_chat_attachment",
            json!({
                "chatId": chat_id, "attachmentId": attachment_id,
                "name": "uppercase.txt", "data": "QQ==",
            }),
        )
        .await;
        assert_eq!(result(&uploaded)["id"], attachment_id);
        // Both public MCP and the built-in tool retain the acceptance precondition;
        // neither may discard it and queue an ordinary request on a missing proposal.
        let stale = invoke(
            "send_chat_message",
            json!({
                "chatId": chat_id,
                "message": {
                    "id": uuid::Uuid::new_v4(), "text": "Implement the plan you proposed.",
                    "planApproval": {"sourceId":"missing:1", "revision":"stale"},
                },
            }),
        )
        .await;
        assert_eq!(stale["result"]["isError"], true, "{stale}");
        assert!(
            s.chat_detail(chat_id).await.unwrap()["messages"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let args = json!({
            "chatId": chat_id,
            "message": { "id": message_id, "text": "First message", "attachmentIds": [attachment_id] },
        });
        let sent = invoke("send_chat_message", args.clone()).await;
        assert_eq!(result(&sent)["id"], message_id);
        assert_eq!(result(&sent)["attachments"][0]["id"], attachment_id);
        assert_eq!(result(&sent)["status"], "queued");
        let retry = invoke("send_chat_message", args).await;
        assert_eq!(result(&sent), result(&retry));
        let changed = invoke(
            "edit_chat_message",
            json!({
                "chatId": chat_id, "messageId": message_id, "message": { "text": "Edited" },
            }),
        )
        .await;
        assert_eq!(result(&changed)["text"], "Edited");
        let renamed = invoke(
            "rename_chat",
            json!({ "chatId": chat_id, "title": "  Gestion Cairn  ", "revision": s.store.conversation_boundary(chat_id).await.unwrap().unwrap()["revision"] }),
        )
        .await;
        assert_eq!(result(&renamed)["title"], "Gestion Cairn");
        let blank = invoke(
            "rename_chat",
            json!({
                "chatId": chat_id,
                "title": "   ",
                "revision": result(&renamed)["revision"].as_str().unwrap(),
            }),
        )
        .await;
        assert_eq!(blank["result"]["isError"], true, "{blank}");
        assert!(blank.to_string().contains("nonempty title"), "{blank}");
        let listed = invoke("list_chats", json!({ "limit": 1 })).await;
        assert_eq!(result(&listed)["chats"][0]["id"], chat_id);
        let detail = invoke("get_chat", json!({ "chatId": chat_id })).await;
        assert_eq!(result(&detail)["messages"][0]["message"]["text"], "Edited");
        assert!(result(&detail)["chat"]["execution"].is_null());
        let resumed = invoke(
            "set_chat_paused",
            json!({ "chatId": chat_id, "paused": false }),
        )
        .await;
        assert_eq!(result(&resumed)["paused"], false);
        let stopped = invoke("stop_chat", json!({ "chatId": chat_id })).await;
        assert_eq!(result(&stopped)["paused"], true);
        assert_eq!(
            invoke("delete_chat", json!({ "chatId": chat_id })).await["result"]["isError"],
            true
        );
        let removed = invoke(
            "delete_chat_message",
            json!({ "chatId": chat_id, "messageId": message_id }),
        )
        .await;
        assert_eq!(result(&removed)["deleted"], true);
        let deleted = invoke("delete_chat", json!({ "chatId": chat_id })).await;
        assert_eq!(result(&deleted)["lifecycle"], "deleted");
        let listed = invoke("list_chats", json!({})).await;
        assert!(
            result(&listed)["chats"]
                .as_array()
                .unwrap()
                .iter()
                .all(|chat| chat["id"] != chat_id)
        );
        let removed = invoke("list_chats", json!({ "view": "trash" })).await;
        assert_eq!(removed["result"]["isError"], true);
        let rejected = invoke(
            "send_chat_message",
            json!({
                "chatId": chat_id, "message": { "id": uuid::Uuid::new_v4(), "text": "Deleted" },
            }),
        )
        .await;
        assert_eq!(rejected["result"]["isError"], true);
    }
}

#[tokio::test]
async fn chat_tools_preserve_scopes_caller_defaults_and_revocation() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let agent = s
        .agent_fixture(
            json!({
                "name": "Delegated manager", "access": { "installation": true, "projects": [] },
            }),
            None,
        )
        .await
        .unwrap();
    let (run, client) = active_run(&s, &agent).await;
    let created = client.call("create_chat", json!({})).await;
    let chat_id = result(&created)["id"].as_str().unwrap();
    assert_eq!(result(&created)["agentId"], agent["id"]);
    for (name, args) in [
        ("create_chat", json!({})),
        (
            "rename_chat",
            json!({ "chatId": chat_id, "title": "Denied" }),
        ),
        (
            "send_chat_message",
            json!({ "chatId": chat_id, "message": { "id": uuid::Uuid::new_v4(), "text": "Denied" } }),
        ),
        ("delete_chat", json!({ "chatId": chat_id })),
    ] {
        let denied = public_call(&s, &["read"], name, args).await;
        assert_eq!(denied["result"]["isError"], true, "{denied}");
        assert!(denied["result"]["_meta"]["mcp/www_authenticate"].is_string());
    }
    let read = public_call(&s, &["read"], "get_chat", json!({ "chatId": chat_id })).await;
    assert_eq!(result(&read)["chat"]["id"], chat_id);
    s.store
        .change_run(
            run["chatId"].as_str().unwrap(),
            cairn_installation::runs::RunChanges::cancel_requested_at(Some(1)),
        )
        .await
        .unwrap();
    let token = client.token();
    for name in [
        "list_chats",
        "create_chat",
        "get_chat",
        "list_chat_artifacts",
        "stop_chat",
    ] {
        assert_eq!(
            request(
                &s,
                token,
                "tools/call",
                json!({ "name": name, "arguments": {} })
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
    }
}

#[tokio::test]
async fn chat_file_tools_read_private_artifacts_and_attachments_in_bounded_chunks() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let root = TempDir::new().unwrap();
    let (s, client, target) = main_client_with_target(&root).await;
    let chat_id = text(&target, "chatId");
    let artifact_id = uuid::Uuid::new_v4().to_string();
    let data = (0..220_000).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    let digest = {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(&data))
    };
    let record = json!({
        "id": artifact_id, "chatId": target["chatId"], "key": "report", "version": 1,
        "title": "Private report", "name": "report.bin", "size": data.len(),
        "digest": digest, "visibility": "private", "createdAt": 1,
    });
    let artifact_record = common::deliverable(chat_id, &artifact_id, &record);
    s.store
        .transaction(move |db| db.insert_artifact(&artifact_record))
        .await
        .unwrap();
    tokio::fs::create_dir_all(s.config.data_dir.join("artifacts"))
        .await
        .unwrap();
    tokio::fs::write(
        s.config.data_dir.join("artifacts").join(&artifact_id),
        &data,
    )
    .await
    .unwrap();
    // Retention keeps originals and their authorization contracts on both MCP interfaces.
    s.store
        .change_run(
            chat_id,
            cairn_installation::runs::RunChanges {
                status: Some(RunStatus::Succeeded),
                finished_at: Some(Some(1)),
                recovery_pending: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut expired = s
        .store
        .conversation_boundary(chat_id)
        .await
        .unwrap()
        .unwrap();
    expired["lastActivityAt"] = 1.into();
    s.store.save_conversation_boundary(expired).await.unwrap();
    s.cleanup_conversations().await.unwrap();
    assert_eq!(
        s.chat_detail(chat_id).await.unwrap()["environmentExpired"],
        true
    );
    let detail = client.call("get_chat", json!({ "chatId": chat_id })).await;
    assert_eq!(result(&detail)["chat"]["environmentExpired"], true);
    let detail = public_call(&s, &["read"], "get_chat", json!({ "chatId": chat_id })).await;
    assert_eq!(result(&detail)["chat"]["environmentExpired"], true);
    for cause in ["inactivity", "node-change", "node-revocation"] {
        s.store
            .change_run_fixture(chat_id, json!({ "environmentExpirationCause": cause }))
            .await
            .unwrap();
        assert_eq!(
            s.chat_detail(chat_id).await.unwrap()["environmentExpirationCause"],
            cause
        );
        for internal in [true, false] {
            let read = client.caller(internal, &["read"]);
            let detail = read("get_chat", json!({ "chatId": chat_id })).await;
            assert_eq!(result(&detail)["chat"]["environmentExpirationCause"], cause);
            let list = read("list_chats", json!({})).await;
            let chat = result(&list)["chats"]
                .as_array()
                .unwrap()
                .iter()
                .find(|chat| chat["id"] == chat_id)
                .unwrap();
            assert_eq!(chat["environmentExpirationCause"], cause);
        }
    }
    let listed = client
        .call("list_chat_artifacts", json!({ "chatId": chat_id }))
        .await;
    assert_eq!(result(&listed)["artifacts"][0]["visibility"], "private");
    let public_file = public_call(
        &s,
        &["read"],
        "read_chat_artifact",
        json!({
            "chatId": chat_id, "artifactId": artifact_id,
        }),
    )
    .await;
    assert_eq!(result(&public_file)["totalBytes"], data.len());
    let denied_share = public_call(
        &s,
        &["read"],
        "set_chat_artifact_visibility",
        json!({
            "chatId": chat_id, "artifactId": artifact_id, "visibility": "public",
        }),
    )
    .await;
    assert_eq!(denied_share["result"]["isError"], true);
    let mut offset = 0;
    let mut received = Vec::new();
    loop {
        let chunk = client
            .call(
                "read_chat_artifact",
                json!({
                    "chatId": chat_id, "artifactId": artifact_id, "offset": offset,
                }),
            )
            .await;
        let chunk = result(&chunk);
        let bytes = STANDARD.decode(chunk["data"].as_str().unwrap()).unwrap();
        assert!(bytes.len() <= 192 * 1024);
        received.extend(bytes);
        let Some(next) = chunk["nextOffset"].as_u64() else {
            break;
        };
        offset = next;
    }
    assert_eq!(received, data);
    let shared = client
        .call(
            "set_chat_artifact_visibility",
            json!({
                "chatId": chat_id, "artifactId": artifact_id, "visibility": "public",
            }),
        )
        .await;
    assert!(
        result(&shared)["publicUrl"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:")
    );
    let private = client
        .call(
            "set_chat_artifact_visibility",
            json!({
                "chatId": chat_id, "artifactId": artifact_id, "visibility": "private",
            }),
        )
        .await;
    assert!(result(&private)["publicUrl"].is_null());
    let other = s.chat_create(json!({})).await.unwrap();
    let denied = client
        .call(
            "read_chat_artifact",
            json!({
                "chatId": other["id"], "artifactId": artifact_id,
            }),
        )
        .await;
    assert_eq!(denied["result"]["isError"], true);
    let attachment_id = uuid::Uuid::new_v4().to_string();
    let upload = json!({
        "chatId": chat_id, "attachmentId": attachment_id, "name": "note.txt",
        "data": STANDARD.encode("Bonjour à tous"),
    });
    let uploaded = client.call("upload_chat_attachment", upload.clone()).await;
    let retried = client.call("upload_chat_attachment", upload).await;
    assert_eq!(result(&uploaded), result(&retried));
    let attachments = client
        .call("list_chat_attachments", json!({ "chatId": chat_id }))
        .await;
    assert_eq!(result(&attachments)["attachments"][0]["id"], attachment_id);
    let downloaded = client
        .call(
            "read_chat_attachment",
            json!({ "chatId": chat_id, "attachmentId": attachment_id }),
        )
        .await;
    assert_eq!(
        STANDARD
            .decode(result(&downloaded)["data"].as_str().unwrap())
            .unwrap(),
        "Bonjour à tous".as_bytes()
    );
    let stopped = client.call("stop_chat", json!({ "chatId": chat_id })).await;
    assert_eq!(result(&stopped)["paused"], true);
    assert_eq!(
        s.store.run(chat_id).await.unwrap()["status"],
        RunStatus::Succeeded
    );
}

#[tokio::test]
async fn chat_questions_redact_private_answers_and_content_chunks_detect_changes() {
    let root = TempDir::new().unwrap();
    let (s, client, target) = main_client_with_target(&root).await;
    let chat_id = text(&target, "chatId").to_owned();
    let question_id = "a".repeat(64);
    s.question_receive(
        &chat_id,
        json!({
            "id": question_id, "blocking": true,
            "fields": [{ "id": "secret", "title": "Private value", "secret": true }],
        }),
    )
    .await
    .unwrap();
    let questions = client
        .call("list_chat_questions", json!({ "chatId": chat_id }))
        .await;
    assert_eq!(result(&questions)["questions"][0]["status"], "pending");
    let answer = json!({
        "chatId": chat_id, "questionId": question_id,
        "answer": { "id": uuid::Uuid::new_v4().to_string().to_uppercase(), "answers": { "secret": { "selected": [], "comment": "fixture-private-answer" } } },
    });
    let answered = client.call("answer_chat_question", answer.clone()).await;
    assert_eq!(result(&answered)["status"], "answering");
    let repeated = client.call("answer_chat_question", answer).await;
    assert_eq!(result(&answered), result(&repeated));
    for tool in ["get_chat", "read_chat_content", "list_chat_questions"] {
        let response = client.call(tool, json!({ "chatId": chat_id })).await;
        result(&response);
        assert!(
            !response.to_string().contains("fixture-private-answer"),
            "{tool} exposed a private answer"
        );
    }
    let obsolete = "b".repeat(64);
    s.question_receive(&chat_id, json!({
        "id": obsolete, "blocking": false, "fields": [{ "id": "note", "title": "Still useful?" }],
    })).await.unwrap();
    let withdrawn = client
        .call(
            "cancel_chat_question",
            json!({ "chatId": chat_id, "questionId": obsolete }),
        )
        .await;
    assert_eq!(result(&withdrawn)["status"], "cancelled");
    // Populate a long, entirely delivered history so pagination is limited by bytes,
    // independently of the undelivered-message queue limit.
    let chat_key = chat_id.clone();
    s.store
        .transaction(move |db| {
            for i in 0..8 {
                db.put_message(&json!({
                    "id": uuid::Uuid::new_v4(), "chatId": chat_key,
                    "text": "é".repeat(50_000), "status": "delivered", "createdAt": i,
                }))?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let first = client.call("get_chat", json!({ "chatId": chat_id })).await;
    assert_eq!(result(&first)["hasMore"], true);
    let mut offset = 0;
    let mut messages = Vec::new();
    loop {
        let response = client
            .call("get_chat", json!({ "chatId": chat_id, "offset": offset }))
            .await;
        messages.extend(result(&response)["messages"].as_array().unwrap().clone());
        let Some(next) = result(&response)["nextOffset"].as_u64() else {
            break;
        };
        offset = next;
    }
    assert_eq!(messages.len(), 9);
    assert_eq!(messages[8]["message"]["text"], "Private answer");
    let mut offset = 0;
    let mut checksum = Value::Null;
    let mut content = String::new();
    loop {
        let mut args = json!({ "chatId": chat_id, "offset": offset });
        if !checksum.is_null() {
            args["sha256"] = checksum.clone();
        }
        let response = client.call("read_chat_content", args).await;
        let chunk = result(&response);
        checksum = chunk["sha256"].clone();
        content.push_str(chunk["data"].as_str().unwrap());
        let Some(next) = chunk["nextOffset"].as_u64() else {
            break;
        };
        offset = next;
    }
    let decoded: Value = serde_json::from_str(&content).unwrap();
    assert_eq!(decoded["messages"].as_array().unwrap().len(), 9);
    let renamed = client.call("rename_chat",
        json!({ "chatId": chat_id, "title": "Changed snapshot", "revision": s.store.conversation_boundary(&chat_id).await.unwrap().unwrap()["revision"] }),
    )
    .await;
    result(&renamed);
    let stale = client
        .call(
            "read_chat_content",
            json!({ "chatId": chat_id, "offset": 1, "sha256": checksum }),
        )
        .await;
    assert_eq!(stale["result"]["isError"], true);
}

#[tokio::test]
async fn deleted_conversations_reject_timeline_content_on_both_mcp_surfaces() {
    let root = TempDir::new().unwrap();
    let (s, client, target) = main_client_with_target(&root).await;
    let chat_id = text(&target, "chatId").to_owned();
    s.store
        .event(
            &chat_id,
            &EventKind::EngineRetry,
            "retry",
            Some(json!({"type":"engine.retry", "attempt":1, "reason":"overloaded"})),
        )
        .await
        .unwrap();
    s.store
        .change_run(
            &chat_id,
            cairn_installation::runs::RunChanges::status(RunStatus::Failed),
        )
        .await
        .unwrap();

    let timeline = client
        .call("read_chat_timeline", json!({"chatId": chat_id}))
        .await;
    let entry = result(&timeline)["entries"][0]["entry"].clone();
    let entry_id = entry["id"].as_str().unwrap().to_owned();
    let inputs = [
        json!({"chatId":chat_id, "entryId":entry_id}),
        json!({"chatId":chat_id, "entryId":entry_id, "timelineSnapshot":entry}),
    ];
    for input in &inputs {
        result(&client.call("read_chat_content", input.clone()).await);
        result(&public_call(&s, &["read"], "read_chat_content", input.clone()).await);
    }

    let deleted = client.call("delete_chat", json!({"chatId":chat_id})).await;
    assert_eq!(result(&deleted)["lifecycle"], "deleted");
    for input in inputs {
        let installation = client.call("read_chat_content", input.clone()).await;
        let public = public_call(&s, &["read"], "read_chat_content", input).await;
        assert_eq!(installation["result"]["isError"], true);
        assert_eq!(public["result"]["isError"], true);
    }
}

#[tokio::test]
async fn timeline_page_counts_the_complete_wrapper_at_the_byte_limit() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (run, client) = active_run(&s, &main).await;
    let chat_id = run["chatId"].as_str().unwrap();
    let record =
        |text: String| json!({"item": {"id":"bounded-reply", "type":"agent_message", "text":text}});
    s.store
        .event(
            chat_id,
            &EventKind::ItemUpdated,
            "x",
            Some(record("x".into())),
        )
        .await
        .unwrap();
    let first = client
        .call("read_chat_timeline", json!({"chatId": chat_id}))
        .await;
    let entry = result(&first)["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|page| page["entry"]["content"]["itemId"] == "bounded-reply")
        .unwrap()["entry"]
        .clone();
    let entry_bytes = serde_json::to_vec(&entry).unwrap().len();
    let text = "x".repeat(256 * 1024 - 2 - entry_bytes + 1 - 10);
    s.store
        .event(
            chat_id,
            &EventKind::ItemUpdated,
            &text,
            Some(record(text.clone())),
        )
        .await
        .unwrap();
    for internal in [true, false] {
        let read = client.caller(internal, &["read"]);
        let response = read("read_chat_timeline", json!({ "chatId": chat_id })).await;
        let entries = result(&response)["entries"].as_array().unwrap();
        assert!(serde_json::to_vec(entries).unwrap().len() <= 256 * 1024);
        assert!(entries.iter().any(|page| page["kind"] == "truncated"));
    }
}

#[tokio::test]
async fn both_mcp_endpoints_fork_running_chats_without_reusing_the_session() {
    for internal in [false, true] {
        let root = TempDir::new().unwrap();
        let (s, client, source) = main_client_with_target(&root).await;
        let chat = text(&source, "chatId");
        let invoke = client.caller(internal, &["manage", "read", "run"]);
        s.store
            .change_run_fixture(chat, json!({ "sessionId": "source-session" }))
            .await
            .unwrap();
        s.store
            .event(
                chat,
                &EventKind::ChatUser,
                "First request",
                Some(json!({
                    "messageId": cairn_installation::config::id(),
                    "text": "First request",
                    "createdAt": 1,
                })),
            )
            .await
            .unwrap();
        let reply = "Reply\n```cairn-ui\n{\"summary\":\"Forecast\",\"nodes\":[]}\n```\nConclusion";
        s.store
            .event(
                chat,
                &EventKind::ItemCompleted,
                reply,
                Some(json!({
                    "item": { "id": "reply", "type": "agent_message", "text": reply },
                })),
            )
            .await
            .unwrap();
        s.store
            .event(
                chat,
                &EventKind::ChatUser,
                "Answered a private question.",
                Some(json!({
                    "messageId": cairn_installation::config::id(),
                    "text": "private value",
                    "createdAt": 2,
                })),
            )
            .await
            .unwrap();
        let question = cairn_installation::config::id();
        let answer = "My answers to your questions:\n\n[{\"question\":\"Where?\",\"selected\":[],\"comment\":\"Here\"}]";
        s.store
            .event(
                chat,
                &EventKind::ChatUser,
                answer,
                Some(json!({
                    "messageId": cairn_installation::config::id(),
                    "questionId": question,
                    "text": answer,
                    "createdAt": 3,
                })),
            )
            .await
            .unwrap();
        s.chat_send(
            chat,
            json!({
                "id": cairn_installation::config::id(),
                "text": "Still queued",
            }),
        )
        .await
        .unwrap();

        let before = s.chat_detail(chat).await.unwrap();
        let args = json!({ "chatId": chat, "requestId": cairn_installation::config::id() });
        let denied = public_call(&s, &["run", "read"], "fork_chat", args.clone()).await;
        assert_eq!(denied["result"]["isError"], true);
        let created = invoke("fork_chat", args.clone()).await;
        let fork = text(result(&created), "id");
        assert_ne!(fork, chat);
        assert_eq!(result(&invoke("fork_chat", args.clone()).await)["id"], fork);
        let detail = result(&invoke("get_chat", json!({ "chatId": fork })).await).clone();
        assert!(detail["chat"]["execution"].is_null());
        assert!(detail["history"].is_string());
        assert_eq!(detail["messages"].as_array().unwrap().len(), 3);
        assert!(
            s.chat_detail(fork).await.unwrap()["questions"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(!detail.to_string().contains("private value"));
        let timeline = invoke("read_chat_timeline", json!({ "chatId": fork })).await;
        assert_eq!(
            result(&timeline)["entries"][1]["entry"]["content"]["text"],
            "Reply\n```text\nForecast\n```\nConclusion"
        );
        let copied = &result(&timeline)["entries"][3]["entry"]["content"];
        assert_eq!(copied["text"], answer);
        assert!(copied["questionId"].is_string());
        assert_ne!(copied["questionId"], question);

        let mut invalid = args;
        invalid["eventId"] = result(&timeline)["entries"][0]["entry"]["source"].clone();
        assert_eq!(
            invoke("fork_chat", invalid.clone()).await["result"]["isError"],
            true
        );
        invalid["requestId"] = cairn_installation::config::id().into();
        assert_eq!(
            invoke("fork_chat", invalid).await["result"]["isError"],
            true
        );
        assert_eq!(s.chat_detail(chat).await.unwrap(), before);

        s.chat_send(
            fork,
            json!({
                "id": cairn_installation::config::id(),
                "text": "Continue independently",
            }),
        )
        .await
        .unwrap();
        s.chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        let started = invoke("get_chat", json!({ "chatId": fork })).await;
        assert_ne!(result(&started)["history"], detail["history"]);
        let execution = s.store.run(fork).await.unwrap();
        assert!(execution["sessionId"].is_null());
        let context = text(&execution["chatExecution"], "context");
        assert!(context.contains("First request") && context.contains("Reply"));
        assert!(!context.contains("private value") && !context.contains("Still queued"));
        assert_eq!(
            s.store.run(chat).await.unwrap()["sessionId"],
            "source-session"
        );
    }
}

#[tokio::test]
async fn both_read_tools_export_only_the_selected_reply_table() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (run, client) = active_run(&s, &main).await;
    let chat = text(&run, "chatId");
    let source = "| Train | Fare |\n| --- | --- |\n| **T01** | =1 |";
    s.store
        .event(
            chat,
            &EventKind::ItemUpdated,
            source,
            Some(json!({
                "item": {
                    "id": "csv-test",
                    "type": "agent_message",
                    "text": source,
                },
            })),
        )
        .await
        .unwrap();

    for internal in [false, true] {
        let read = client.caller(internal, &["read"]);
        let page = read("read_chat_timeline", json!({ "chatId": chat })).await;
        let entry = result(&page)["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["entry"]["content"]["itemId"] == "csv-test")
            .unwrap()["entry"]
            .clone();
        let args = json!({
            "chatId": chat,
            "entryId": entry["id"],
            "tableIndex": 0,
        });
        let response = read("read_chat_content", args.clone()).await;
        assert_eq!(result(&response)["format"], "csv");
        assert_eq!(
            result(&response)["data"],
            "\"Train\",\"Fare\"\r\n\"T01\",\"'=1\""
        );

        let mut missing = args.clone();
        missing["tableIndex"] = json!(1);
        assert_eq!(
            read("read_chat_content", missing).await["result"]["isError"],
            true
        );

        let mut stale = args;
        stale["sha256"] = json!("0".repeat(64));
        assert_eq!(
            read("read_chat_content", stale).await["result"]["isError"],
            true
        );
    }
}

#[tokio::test]
async fn review_lists_and_personal_authority_are_consistent_on_both_management_tools() {
    let root = TempDir::new().unwrap();
    let (s, client, target) = main_client_with_target(&root).await;
    let chat_id = text(&target, "chatId");
    let list = json!({ "chatId": chat_id, "action": "list" });
    let public = public_call(&s, &["read"], "read_chat_review", list.clone()).await;
    let installed = client.call("read_chat_review", list).await;
    assert_eq!(result(&public), &json!({ "revisions": [] }));
    assert_eq!(result(&installed), result(&public));

    let mutation = json!({
        "action": "mark",
        "chatId": chat_id,
        "revision": cairn_installation::config::id(),
        "path": "main.rs",
        "read": true,
    });
    let denied = public_call(&s, &["read"], "read_chat_review", mutation.clone()).await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    let denied = public_call(&s, &["read"], "update_chat_review", mutation.clone()).await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    let denied = client.call("update_chat_review", mutation).await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    assert!(
        denied
            .to_string()
            .contains("no personal account delegation"),
        "{denied}"
    );
}

async fn captured_review(s: &Service, chat: &str) -> String {
    use cairn_installation::config::id;
    use rusqlite::params;

    let chat = chat.to_owned();
    s.store
        .transaction(move |db| {
            let project = db.save_project(
                &serde_json::from_value(json!({
                    "id": id(),
                    "name": "Checkout",
                    "path": "/checkout",
                    "origin": "",
                    "createdAt": 1,
                    "revision": id(),
                }))?,
                None,
            )?;
            let revision = id();
            let metadata = json!({
                "revision": revision,
                "turnId": id(),
                "projectId": project.id.to_string(),
                "projectName": project.settings.name,
                "kind": "turn",
                "createdAt": "2026-03-04T00:00:00Z",
                "status": "completed",
                "provisional": false,
                "base": "a".repeat(40),
                "head": "b".repeat(40),
                "warnings": [],
                "count": 1,
            });
            db.0.execute(
                "INSERT INTO review_revisions VALUES(?,?,?,?,'turn',?)",
                params![
                    revision,
                    chat,
                    project.id.to_string(),
                    project.revision,
                    metadata.to_string()
                ],
            )?;
            let file = json!({
                "path": "main.rs",
                "kind": "added",
                "newMode": "100755",
                "newNoNewline": true,
                "binary": false,
                "truncated": false,
                "added": 1,
                "removed": 0,
            });
            let lines = json!([{ "newLine": 1, "text": "fn main() {}" }]);
            db.0.execute(
                "INSERT INTO review_files VALUES(?1,'main.rs',?2,?2,?3,?4)",
                params![
                    revision,
                    "a".repeat(64),
                    file.to_string(),
                    lines.to_string()
                ],
            )?;
            Ok(revision)
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn review_of_a_completed_native_chat_survives_node_disable_but_send_requires_admission() {
    use cairn_installation::config::id;

    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let mut node = s
        .store
        .put_node_fixture(json!({
            "id": id(),
            "runtimeId": "development",
            "capabilities": { "backend": "native" },
            "nativeEnabled": true,
            "nativeAccounts": [],
        }))
        .await
        .unwrap();
    let agent = s
        .agent_fixture(
            json!({
                "name": "Native reviewer",
                "access": { "backend": "native", "nodes": [node["id"]] },
            }),
            None,
        )
        .await
        .unwrap();
    let chat = id();
    common::add_run(
        &s.store,
        &json!({
            "chatId": chat,
            "nodeId": node["id"],
            "status": "succeeded",
            "createdAt": 0,
            "snapshot": { "agent": agent },
        }),
    )
    .await;
    let revision = captured_review(&s, &chat).await;
    node["nativeEnabled"] = false.into();
    s.store.put_node_fixture(node).await.unwrap();

    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let owner = common::RelayContext::new(&common::relay_fixture::context(&s).await);
    let path = format!("/api/chats/{chat}/review");
    let request = |action: &str| json!({ "chatId": chat, "action": action, "revision": revision });
    let member = common::relay_fixture::member_context(&s, "ungranted-reader").await;
    let member = common::RelayContext::new(&member);
    let (status, denied) = account_http(&app, &member, "POST", &path, request("open")).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");

    for action in ["list", "open", "file", "guide"] {
        let mut args = request(action);
        if action == "file" {
            args["path"] = "main.rs".into();
        }
        let (status, response) = account_http(&app, &owner, "POST", &path, args.clone()).await;
        assert_eq!(status, StatusCode::OK, "{action}: {response}");
        for internal in [false, true] {
            let read = client.caller(internal, &["read"]);
            let rpc = read("read_chat_review", args.clone()).await;
            assert_eq!(result(&rpc), &response, "{action}");
        }
    }

    let comment = id();
    let mut mark = request("mark");
    mark["path"] = "main.rs".into();
    mark["read"] = true.into();
    let draft = json!({
        "chatId": chat,
        "action": "draft",
        "revision": revision,
        "id": comment,
        "path": "main.rs",
        "line": 1,
        "side": "new",
        "comment": "Handle startup errors",
    });
    for args in [mark, draft] {
        let (status, response) = account_http(&app, &owner, "POST", &path, args.clone()).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let rpc = public_call(&s, &["manage"], "update_chat_review", args).await;
        assert_eq!(result(&rpc), &response);
    }
    let opened = public_call(&s, &["read"], "read_chat_review", request("open")).await;
    assert_eq!(result(&opened)["files"][0]["read"], true);
    assert_eq!(result(&opened)["drafts"][0]["id"], comment);

    let mut send = request("send");
    send["version"] = result(&opened)["version"].clone();
    let (status, denied) = account_http(&app, &owner, "POST", &path, send.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    let denied = public_call(&s, &["run"], "send_chat_review", send).await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    let retained = public_call(&s, &["read"], "read_chat_review", request("open")).await;
    assert_eq!(result(&retained), result(&opened));

    let mut remove = request("remove");
    remove["id"] = comment.into();
    let (status, removed) = account_http(&app, &owner, "POST", &path, remove.clone()).await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["drafts"], json!([]));
    let rpc = public_call(&s, &["manage"], "update_chat_review", remove).await;
    assert_eq!(result(&rpc), &removed);
}

#[tokio::test]
async fn review_tools_share_patches_but_only_the_reader_can_submit_their_batch_once() {
    let root = TempDir::new().unwrap();
    let (s, client, target) = main_client_with_target(&root).await;
    let chat = text(&target, "chatId");
    let revision = captured_review(&s, chat).await;
    let request = |action: &str| json!({ "chatId": chat, "action": action, "revision": revision });
    for internal in [false, true] {
        let read = client.caller(internal, &["read"]);
        let listed = read(
            "read_chat_review",
            json!({ "chatId": chat, "action": "list" }),
        )
        .await;
        assert_eq!(result(&listed)["revisions"][0]["revision"], revision);

        let opened = read("read_chat_review", request("open")).await;
        assert_eq!(result(&opened)["files"][0]["newMode"], "100755");
        assert_eq!(result(&opened)["files"][0]["newNoNewline"], true);

        let mut file = request("file");
        file["path"] = "main.rs".into();
        let patch = read("read_chat_review", file).await;
        assert_eq!(result(&patch)["lines"][0]["text"], "fn main() {}");

        let guide = read("read_chat_review", request("guide")).await;
        assert_eq!(result(&guide)["revision"]["revision"], revision);
        assert!(text(result(&guide), "guide").contains("main.rs:1"));
    }

    let mut mark = request("mark");
    mark["path"] = "main.rs".into();
    mark["read"] = true.into();
    let marked = public_call(&s, &["manage"], "update_chat_review", mark).await;
    assert_eq!(result(&marked)["files"][0]["read"], true);

    let mut draft = request("draft");
    cairn_installation::store::merge(
        &mut draft,
        &json!({
            "id": cairn_installation::config::id(),
            "path": "main.rs",
            "side": "new",
            "line": 1,
            "comment": "Handle startup errors",
        }),
    );
    let saved = public_call(&s, &["manage"], "update_chat_review", draft).await;
    let reopened = public_call(&s, &["read"], "read_chat_review", request("open")).await;
    assert_eq!(result(&reopened), result(&saved));
    assert_eq!(result(&reopened)["drafts"][0]["excerpt"], "fn main() {}");
    assert_eq!(result(&reopened)["files"][0]["read"], true);

    let shared = client.call("read_chat_review", request("open")).await;
    assert_eq!(result(&shared)["drafts"], json!([]));
    assert_eq!(result(&shared)["files"][0]["read"], false);
    assert_eq!(result(&shared)["version"], "");

    let mut send = request("send");
    send["version"] = result(&saved)["version"].clone();
    let denied = client.call("send_chat_review", send.clone()).await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    let denied = public_call(&s, &["manage"], "send_chat_review", send.clone()).await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");

    for _ in 0..2 {
        let sent = public_call(&s, &["run"], "send_chat_review", send.clone()).await;
        assert_eq!(result(&sent)["drafts"], json!([]));
    }
    let chat = chat.to_owned();
    let messages = s
        .store
        .read(move |db| db.conversation_messages(&chat))
        .await
        .unwrap();
    assert_eq!(messages.len(), 1);
    assert!(messages[0].text.contains("Handle startup errors"));
}

#[tokio::test]
async fn both_mcp_endpoints_block_sensitive_text_without_a_review_override() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let sample = "ghp_0123456789abcdefghij";
    for internal in [false, true] {
        let invoke = client.caller(internal, &["manage", "run"]);
        let schema = invoke(
            "search",
            json!({
                "names": ["send_chat_message", "edit_chat_message"],
                "detail": "schema",
            }),
        )
        .await;
        assert!(!result(&schema).to_string().contains("allowSensitiveText"));

        let created = invoke("create_chat", json!({})).await;
        let chat = &result(&created)["id"];
        let id = uuid::Uuid::new_v4();
        let queued = invoke(
            "send_chat_message",
            json!({
                "chatId": chat,
                "message": { "id": id, "text": "Untouched", "mode": "queue" },
            }),
        )
        .await;
        assert_eq!(result(&queued)["status"], "queued");

        for mut message in [
            json!({ "text": sample }),
            json!({ "text": sample, "allowSensitiveText": true }),
        ] {
            let edit = invoke(
                "edit_chat_message",
                json!({ "chatId": chat, "messageId": id, "message": message }),
            )
            .await;
            message["id"] = json!(uuid::Uuid::new_v4());
            let send = invoke(
                "send_chat_message",
                json!({ "chatId": chat, "message": message }),
            )
            .await;
            for response in [edit, send] {
                assert_eq!(response["result"]["isError"], true);
                assert!(!response.to_string().contains(sample));
            }
        }

        for (operation, input) in [
            (
                "ask_chat_side_question",
                json!({
                    "chatId": chat,
                    "question": { "id": id, "text": sample },
                }),
            ),
            (
                "answer_chat_question",
                json!({
                    "chatId": chat,
                    "questionId": "question",
                    "answer": { "id": id, "answers": { "field": { "comment": sample } } },
                }),
            ),
            (
                "update_chat_followup",
                json!({
                    "chatId": chat,
                    "id": id,
                    "action": "schedule",
                    "at": cairn_installation::config::now() + 60_000,
                    "text": sample,
                }),
            ),
        ] {
            let response = invoke(operation, input).await;
            assert_eq!(response["result"]["isError"], true);
            assert!(response.to_string().contains("Possible secret"));
            assert!(!response.to_string().contains(sample));
        }
        let detail = s.chat_detail(chat.as_str().unwrap()).await.unwrap();
        assert_eq!(detail["messages"].as_array().unwrap().len(), 1);
        assert_eq!(detail["messages"][0]["text"], "Untouched");
        assert!(!detail.to_string().contains(sample));
    }
}

#[tokio::test]
async fn app_false_positive_confirmation_is_scoped_to_one_send_or_edit() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let created = client.call("create_chat", json!({})).await;
    let chat = text(result(&created), "id");
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let owner = common::RelayContext::new(&common::relay_fixture::context(&s).await);
    let id = uuid::Uuid::new_v4();
    let path = format!("/api/chats/{chat}/messages");
    for (method, path, mut body) in [
        (
            "POST",
            path.clone(),
            json!({ "id": id, "text": "ghp_0123456789abcdefghij" }),
        ),
        (
            "PUT",
            format!("{path}/{id}"),
            json!({ "text": "sk-test-0123456789abcdefghij" }),
        ),
    ] {
        let (status, error) = account_http(&app, &owner, method, &path, body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error["code"], "sensitive_text");
        assert!(!error.to_string().contains("0123456789abcdefghij"));
        let detail = s.chat_detail(chat).await.unwrap();
        assert!(!detail.to_string().contains(text(&body, "text")));

        body["allowSensitiveText"] = true.into();
        let (status, sent) = account_http(&app, &owner, method, &path, body.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(sent["text"], body["text"]);
        assert!(sent.get("allowSensitiveText").is_none());
    }
}
