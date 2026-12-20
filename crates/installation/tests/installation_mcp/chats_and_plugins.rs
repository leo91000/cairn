use super::*;

#[tokio::test]
async fn interactive_reply_preview_is_a_read_on_both_mcp_endpoints() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (run, client) = active_run(&s, &main).await;
    let chat = text(&run, "chatId");
    let file_id = cairn_installation::config::id();
    let data = "name,cost\na,42";
    let file = common::deliverable(
        chat,
        &file_id,
        &json!({
            "name":"report.csv","size":data.len(),"digest":hex_digest(data),
            "mediaType":"text/plain; charset=utf-8","kind":"code",
        }),
    );
    let directory = s.config.data_dir.join("artifacts");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join(&file_id), data).unwrap();
    s.store
        .transaction(move |db| db.insert_artifact(&file))
        .await
        .unwrap();

    let name = "preview_interactive_reply";
    let source = json!({
        "version": 1,
        "id": "ci",
        "summary": "Estimate",
        "nodes": [
            { "kind": "toggle", "id": "fast", "label": "Parallel", "value": true },
            {
                "kind": "bar", "id": "duration", "label": "Time", "unit": "min",
                "value": ["if", ["get", "fast"], 10, 18], "max": 18,
            },
        ],
    })
    .to_string();
    let denied = public_call(&s, &["run"], name, json!({})).await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    for internal in [false, true] {
        let invoke = client.caller(internal, &["read"]);
        let bound = json!({
            "version":1,"id":"refs","summary":"Status",
            "nodes":[
                {"id":"who","kind":"select","label":"Agent","bind":[{"kind":"agent","id":MAIN_AGENT_ID}]},
                {"id":"state","kind":"text","bind":[{"kind":"conversation","id":chat}]},
                {"id":"cost","kind":"table","label":"Cost","columns":[
                    {"id":"name","label":"Name","type":"string"},
                    {"id":"cost","label":"Cost","type":"number"}
                ],"bind":[{"kind":"artifact","id":file_id,"chatId":chat}]}
            ]
        });
        let response = invoke(name, json!({"source":bound.to_string()})).await;
        let materialized = result(&response);
        let nodes = &materialized["preview"]["nodes"];
        assert_eq!(
            nodes[0]["options"][0]["resource"],
            format!("agent:{MAIN_AGENT_ID}"),
            "{response}"
        );
        assert!(nodes[1]["help"].as_str().unwrap().contains(chat));
        assert_eq!(nodes[2]["rows"][0]["cells"], json!(["a", 42]));
        assert!(
            !materialized["markdown"]
                .as_str()
                .unwrap()
                .contains("\"bind\"")
        );
        let edited = invoke(
            name,
            json!({
                "source": source,
                "values": { "fast": false },
            }),
        )
        .await;
        assert_eq!(result(&edited)["preview"]["nodes"][1]["value"], 18);
        assert_eq!(
            result(&edited)["markdown"],
            format!("```cairn-ui\n{source}\n```")
        );
        let original = invoke(name, json!({ "source": source })).await;
        assert_eq!(result(&original)["preview"]["nodes"][1]["value"], 10);
        assert_eq!(result(&edited)["markdown"], result(&original)["markdown"]);
    }
}

#[tokio::test]
async fn both_previews_keep_plan_mode_when_the_execution_is_truncated() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;
    let (target, _) = active_run(&s, &main).await;
    let chat_id = text(&target, "chatId");
    let mut execution = target["chatExecution"].clone();
    execution["plan"] = true.into();
    s.store
        .update_run_boundary(chat_id, json!({"chatExecution": execution}))
        .await
        .unwrap();
    s.store
        .change_run(
            chat_id,
            cairn_installation::runs::RunChanges {
                summary: Some("x".repeat(300_000)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let source = json!({
        "version":1,"id":"state","summary":"Status",
        "nodes":[{"id":"summary","kind":"text","bind":[{"kind":"plan","id":chat_id}]}]
    });
    for internal in [false, true] {
        let invoke = client.caller(internal, &["read"]);
        let bounded = invoke("get_chat", json!({"chatId":chat_id})).await;
        assert!(result(&bounded)["chat"]["execution"].is_null());
        let answer = invoke(
            "preview_interactive_reply",
            json!({"source":source.to_string()}),
        )
        .await;
        let markdown = result(&answer)["markdown"].as_str().unwrap();
        assert!(markdown.contains("plan turn yes"), "{markdown}");
    }
}

#[tokio::test]
async fn both_previews_include_revalidated_group_progress() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;
    let (target, _) = active_run(&s, &main).await;
    let chat_id = text(&target, "chatId");
    let mut chat = s.conversation_boundary(chat_id).await.unwrap();
    chat["wakeup"] = json!(common::run_fixture::complete_wakeup_fixture(&json!({
        "messageId":target["chatExecution"]["messageId"],
        "condition":{"type":"group","mode":"all","conditions":[{"type":"delay","seconds":1},{"type":"delay","seconds":60}]},
        "members":[{"observation":{"type":"delay","state":"completed"}},{}]
    })));
    s.store.save_conversation_boundary(chat).await.unwrap();
    let source = json!({
        "version":1,"id":"state","summary":"Status",
        "nodes":[
            {"id":"summary","kind":"text","bind":[{"kind":"wait","id":chat_id}]},
            {"id":"detail","kind":"json","label":"Progress","bind":[{"kind":"wait","id":chat_id}]}
        ]
    });
    for internal in [false, true] {
        let invoke = client.caller(internal, &["read"]);
        let answer = invoke(
            "preview_interactive_reply",
            json!({"source":source.to_string()}),
        )
        .await;
        let markdown = result(&answer)["markdown"].as_str().unwrap();
        assert!(markdown.contains("pending · 1/2"), "{markdown}");
        assert!(
            markdown.contains(r#""members":["completed","pending"]"#),
            "{markdown}"
        );
    }
}

#[tokio::test]
async fn both_mcp_endpoints_steer_by_default_and_keep_explicit_queue_out_of_the_inbox() {
    for internal in [false, true] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        let main = enabled_main(&s).await;
        let (_, client) = active_run(&s, &main).await;
        let (target, _) = active_run(&s, &main).await;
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
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;
    let (target, _) = active_run(&s, &main).await;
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
        let list = if internal {
            client.call("list_plugins", json!({})).await
        } else {
            public_call(&s, &["read"], "list_plugins", json!({})).await
        };
        assert!(
            result(&list)["packages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["id"] == "gmail")
        );
        assert!(!list.to_string().contains("ops_fixture_private"));
        let args = json!({ "pluginId": "gmail", "kind": "setup" });
        let setup = if internal {
            client.call("manage_plugin", args).await
        } else {
            public_call(&s, &["manage"], "manage_plugin", args).await
        };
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
        let denied = if internal {
            client.call("manage_plugin", forbidden).await
        } else {
            public_call(&s, &["manage"], "manage_plugin", forbidden).await
        };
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
    let saved = common::save_plugin(
        &s,
        "pausable",
        &json!({
            "name": "Pause me", "enabled": true,
        }),
        None,
    )
    .await
    .unwrap();
    std::fs::write(
        root.path().join("data/plugins/pausable/1.0.0/main.luau"),
        "return {} -- changed after approval",
    )
    .unwrap();
    assert!(registry::active(&s, "pausable").await.is_err());
    for internal in [false, true] {
        let args = json!({
            "pluginId": "pausable", "kind": "enabled", "instanceId": saved["id"],
            "data": { "enabled": false },
        });
        let paused = if internal {
            client.call("manage_plugin", args).await
        } else {
            public_call(&s, &["manage"], "manage_plugin", args).await
        };
        assert_eq!(result(&paused)["instance"]["enabled"], false, "{paused}");
    }
    let removed = client
        .call(
            "manage_plugin",
            json!({
                "pluginId": "pausable", "kind": "delete", "instanceId": saved["id"],
            }),
        )
        .await;
    assert_ne!(removed["result"]["isError"], true, "{removed}");
    assert!(
        connections::get(&s, "pausable", text(&saved, "id"))
            .await
            .is_err()
    );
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
            let response = if internal {
                client.call("list_chats", json!({})).await
            } else {
                public_call(&s, &["read"], "list_chats", json!({})).await
            };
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
        assert_eq!(result(&retention)["nativeStartReserve"], 2);
        let retention = invoke(
            "set_conversation_retention",
            json!({ "inactivityDays": 14, "nativeStartReserve": 4 }),
        )
        .await;
        assert_eq!(result(&retention)["inactivityDays"], 14);
        assert_eq!(result(&retention)["nativeStartReserve"], 4);
        let legacy = invoke(
            "set_conversation_retention",
            json!({ "inactivityDays": 14 }),
        )
        .await;
        assert_eq!(result(&legacy)["nativeStartReserve"], 4);
        let invalid = invoke(
            "set_conversation_retention",
            json!({ "inactivityDays": 14, "nativeStartReserve": 5 }),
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
            json!({ "inactivityDays": 0, "nativeStartReserve": 0 }),
        )
        .await;
        assert_eq!(denied["result"]["isError"], true);
        assert_eq!(
            s.conversation_retention().await.unwrap(),
            json!({ "inactivityDays": 14, "nativeStartReserve": 4 })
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
        assert_eq!(
            invoke("rename_chat", json!({ "chatId": chat_id, "title": "   " })).await["result"]["isError"],
            true
        );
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
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;
    let (target, _) = active_run(&s, &main).await;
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
            .update_run_boundary_fixture(chat_id, json!({ "environmentExpirationCause": cause }))
            .await
            .unwrap();
        assert_eq!(
            s.chat_detail(chat_id).await.unwrap()["environmentExpirationCause"],
            cause
        );
        for public in [false, true] {
            let detail = if public {
                public_call(&s, &["read"], "get_chat", json!({ "chatId": chat_id })).await
            } else {
                client.call("get_chat", json!({ "chatId": chat_id })).await
            };
            assert_eq!(result(&detail)["chat"]["environmentExpirationCause"], cause);
            let list = if public {
                public_call(&s, &["read"], "list_chats", json!({})).await
            } else {
                client.call("list_chats", json!({})).await
            };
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
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;
    let (target, _) = active_run(&s, &main).await;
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
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;
    let (target, _) = active_run(&s, &main).await;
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
    for public in [false, true] {
        let args = json!({"chatId":chat_id});
        let response = if public {
            public_call(&s, &["read"], "read_chat_timeline", args).await
        } else {
            client.call("read_chat_timeline", args).await
        };
        let entries = result(&response)["entries"].as_array().unwrap();
        assert!(serde_json::to_vec(entries).unwrap().len() <= 256 * 1024);
        assert!(entries.iter().any(|page| page["kind"] == "truncated"));
    }
}

#[tokio::test]
async fn both_mcp_endpoints_fork_running_chats_without_reusing_the_session() {
    for internal in [false, true] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        let main = enabled_main(&s).await;
        let (_, client) = active_run(&s, &main).await;
        let (source, _) = active_run(&s, &main).await;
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

/// Who first reached an eligible conversation (ADR-0075), if anyone did.
async fn reached_by(s: &Arc<Service>, chat: &str) -> Option<String> {
    let chat = chat.to_owned();
    s.store
        .read(move |db| {
            Ok(db.0.query_row(
                "SELECT reached_by FROM conversation_writers WHERE chat_id=?",
                [&chat],
                |row| row.get::<_, Option<String>>(0),
            )?)
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn reply_workspaces_route_reads_and_writes_on_both_mcp_endpoints() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (run, client) = active_run(&s, &main).await;
    let chat = text(&run, "chatId").to_owned();
    // An eligible conversation that no other writer has reached yet.
    let eligible = chat.clone();
    s.store
        .transaction(move |db| {
            db.0.execute(
                "INSERT INTO conversation_writers(chat_id,account_id,agent_id,plugin_instructions,created_at) VALUES(?,NULL,?,'',0)",
                rusqlite::params![eligible, MAIN_AGENT_ID],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let call = |internal: bool, name: &'static str, args: Value| {
        let invoke = client.caller(internal, &["read", "manage"]);
        let chat = chat.clone();
        async move { invoke(name, json!({ "chatId": chat, "args": args })).await }
    };
    let refused = |response: &Value| response["result"]["isError"] == true;
    for internal in [false, true] {
        // The guide and policy are installation text: reading them records no
        // other writer in the agent's conversation (ADR-0075).
        let guide = call(internal, "read_reply_workspace", json!({ "op": "guide" })).await;
        assert!(
            result(&guide)["data"]["notebook"]
                .as_str()
                .unwrap()
                .contains("Reply notebook")
        );
        assert_eq!(reached_by(&s, &chat).await, None);
        // An operation read of the agent's own chat is an own-chat read, as with get_chat.
        call(
            internal,
            "read_reply_workspace",
            json!({ "op": "query", "kind": "plan" }),
        )
        .await;
        assert_eq!(reached_by(&s, &chat).await, None);

        // Each tool carries only its own kind of operation.
        let block = if internal {
            "agent_block"
        } else {
            "public_block"
        };
        let publish = json!({
            "op": "publish", "requestId": uuid::Uuid::new_v4(), "blockId": block,
            "expectedRevision": 0, "text": "Shared excerpt",
        });
        assert!(refused(
            &call(internal, "read_reply_workspace", publish.clone()).await
        ));
        assert!(refused(
            &call(internal, "manage_reply_workspace", json!({ "op": "list" })).await
        ));

        let published = call(internal, "manage_reply_workspace", publish).await;
        let shared = result(&published)["data"]["shared"].as_array().unwrap();
        let mine = shared.iter().find(|v| v["blockId"] == block).unwrap();
        assert_eq!(
            mine["author"].as_str().unwrap().starts_with("agent:"),
            internal
        );

        // Views, comments and decisions come from other writers: the agent tool
        // records the read. A public grant is not an agent execution.
        let listed = call(internal, "read_reply_workspace", json!({ "op": "list" })).await;
        assert_eq!(
            result(&listed)["data"]["shared"].as_array().unwrap().len(),
            shared.len()
        );
        assert_eq!(
            reached_by(&s, &chat).await.as_deref(),
            internal.then_some("agent")
        );

        // Only a person in the apps decides, writes artifacts or changes the policy.
        let decide = json!({
            "op": "decide", "requestId": uuid::Uuid::new_v4(), "blockId": block,
            "expectedRevision": mine["revision"], "text": "Approved",
        });
        assert!(refused(
            &call(internal, "manage_reply_workspace", decide).await
        ));
        let configure = json!({ "op": "configure", "revision": "", "enabled": false, "maxBytes": 10, "maxItems": 1 });
        assert!(refused(
            &call(internal, "manage_reply_workspace", configure).await
        ));
        let policy = call(internal, "read_reply_workspace", json!({ "op": "policy" })).await;
        assert_eq!(result(&policy)["data"]["enabled"], true);
    }

    // Public MCP scope challenges advertise every missing scope and omit challenges on
    // actor-only or wrong-tool refusals that no scope can lift.
    let publish_args = json!({
        "chatId": chat,
        "args": {
            "op": "publish",
            "requestId": uuid::Uuid::new_v4(),
            "blockId": "scoped_block",
            "expectedRevision": 0,
            "text": "Scoped",
        },
    });
    let missing_both =
        public_call(&s, &["run"], "manage_reply_workspace", publish_args.clone()).await;
    assert_eq!(missing_both["result"]["isError"], true, "{missing_both}");
    assert!(
        missing_both["result"]["_meta"]["mcp/www_authenticate"]
            .as_str()
            .unwrap_or_default()
            .contains("scope=\"read manage\""),
        "{missing_both}"
    );
    let missing_read = public_call(&s, &["manage"], "manage_reply_workspace", publish_args).await;
    assert_eq!(missing_read["result"]["isError"], true, "{missing_read}");
    assert!(
        missing_read["result"]["_meta"]["mcp/www_authenticate"]
            .as_str()
            .unwrap_or_default()
            .contains("scope=\"read\""),
        "{missing_read}"
    );
    for args in [
        json!({
            "op": "decide",
            "requestId": uuid::Uuid::new_v4(),
            "blockId": "public_block",
            "expectedRevision": 1,
            "text": "Approved",
        }),
        json!({
            "op": "configure",
            "revision": "",
            "enabled": false,
            "maxBytes": 10,
            "maxItems": 1,
        }),
        json!({
            "op": "list",
        }),
    ] {
        let unliftable = public_call(
            &s,
            &["manage"],
            "manage_reply_workspace",
            json!({
                "chatId": chat,
                "args": args,
            }),
        )
        .await;
        assert_eq!(unliftable["result"]["isError"], true, "{unliftable}");
        assert!(
            unliftable["result"]["_meta"]["mcp/www_authenticate"].is_null(),
            "{unliftable}"
        );
    }
}
