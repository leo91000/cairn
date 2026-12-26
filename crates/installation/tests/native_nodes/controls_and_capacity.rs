use super::*;

#[tokio::test]
async fn delegated_native_administration_requires_the_requesters_current_review() {
    let mut f = Fixture::with_workspace(true).await;
    f.agent["access"]["delegation"] = true.into();
    f.agent["access"]["nodes"] = Value::Null;
    f.service
        .store
        .put_agent_fixture(f.agent.clone())
        .await
        .unwrap();

    let mut administrator = f.node.clone();
    administrator["id"] = id().into();
    administrator["name"] = "Administrative host".into();
    f.service
        .store
        .put_node_fixture(administrator.clone())
        .await
        .unwrap();
    let target = f
        .service
        .agent_fixture(
            json!({
                "name": "Reviewed target",
                "access": { "backend": "native", "nodes": [administrator["id"]] },
            }),
            None,
        )
        .await
        .unwrap();
    let (_, parent) = f.conversation().await;
    let parent = f
        .service
        .store
        .change_run(
            text(&parent, "chatId"),
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Running),
                placement: Some(Box::new(
                    cairn_installation::nodes::run_placement::PlacementChanges {
                        node_id: Some(
                            serde_json::from_value(serde_json::json!(f.node["id"])).unwrap(),
                        ),
                        ..Default::default()
                    },
                )),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let parent = f.service.store.run(&parent.chat_id).await.unwrap();
    let configuration = f
        .service
        .mcps
        .run_configuration(&f.service, &parent)
        .await
        .unwrap();
    let token = text(&configuration["env"], "CAIRN_MCP_RUN_TOKEN");

    let generation = id();
    administrator["nativeModeRequest"] =
        json!({ "mode": "administrator", "generation": generation });
    administrator["nativeModeObserved"] = json!({
        "mode": "administrator", "generation": generation, "status": "applied",
    });
    administrator["nativeReviewedAgents"] = json!([target["id"]]);
    f.service
        .store
        .put_node_fixture(administrator.clone())
        .await
        .unwrap();
    let input = json!({ "task": "Review on the administrative host", "agentId": target["id"] });
    let error = cairn_installation::delegation::delegate(&f.service, token, &input)
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::FORBIDDEN);

    administrator["nativeReviewedAgents"] = json!([target["id"], f.agent["id"]]);
    f.service
        .store
        .put_node_fixture(administrator.clone())
        .await
        .unwrap();
    let task = cairn_installation::delegation::delegate(&f.service, token, &input)
        .await
        .unwrap();
    f.service.chat_tick(&HashSet::new()).await.unwrap();
    let child = f.service.chat_detail(text(&task, "chatId")).await.unwrap()["execution"].clone();
    let check = |node: Value| {
        let child = child.clone();
        f.service
            .store
            .read(move |db| policy::allows(db, &child, &node))
    };
    assert!(check(administrator.clone()).await.unwrap());

    administrator["nativeReviewedAgents"] = json!([target["id"]]);
    f.service
        .store
        .put_node_fixture(administrator.clone())
        .await
        .unwrap();
    assert!(
        !check(administrator).await.unwrap(),
        "Removing the requester's review revokes its child's administrator admission"
    );
}

#[tokio::test]
async fn task_delegation_has_its_own_revocable_native_authority() {
    let mut f = Fixture::with_workspace(true).await;
    f.agent["access"]["delegation"] = true.into();
    f.service
        .store
        .put_agent_fixture(f.agent.clone())
        .await
        .unwrap();
    let (_, parent) = f.conversation().await;
    let parent = f
        .service
        .store
        .change_run(
            text(&parent, "chatId"),
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
        )
        .await
        .unwrap();
    let parent = f.service.store.run(&parent.chat_id).await.unwrap();
    let configuration = f
        .service
        .mcps
        .run_configuration(&f.service, &parent)
        .await
        .unwrap();
    let task = cairn_installation::delegation::delegate(
        &f.service,
        text(&configuration["env"], "CAIRN_MCP_RUN_TOKEN"),
        &json!({ "task": "Review on the authorized native node" }),
    )
    .await
    .unwrap();
    let child_id = text(&task, "chatId");
    let child = f.service.conversation_boundary(child_id).await.unwrap();
    assert_eq!(child["nativeParentChatId"], parent["chatId"]);
    assert_eq!(child["nativeParentAccess"], "delegation");
    assert_eq!(child["nativeAuthorityNodes"], json!([f.node["id"]]));
    f.service.chat_tick(&HashSet::new()).await.unwrap();
    let child = f.service.chat_detail(child_id).await.unwrap()["execution"].clone();
    assert_eq!(child["nativeParentAccess"], "delegation");

    let check = |run: Value| {
        let node = f.node.clone();
        f.service
            .store
            .read(move |db| policy::allows(db, &run, &node))
    };
    assert!(check(child.clone()).await.unwrap());
    let mut management_child = child.clone();
    management_child["nativeParentAccess"] = Value::Null;
    assert!(
        !check(management_child).await.unwrap(),
        "Management-created and historical edges still require installation access"
    );

    // A human follow-up preserves the capability that authorized the parent edge.
    policy::CALLER
        .scope(
            Some(TRUSTED.into()),
            f.service.chat_send(
                child_id,
                json!({ "id": id(), "text": "Also inspect the tests" }),
            ),
        )
        .await
        .unwrap();
    let continued = f.service.conversation_boundary(child_id).await.unwrap();
    assert_eq!(continued["nativeParentAccess"], "delegation");

    let mut revoked = f.agent.clone();
    revoked["access"]["delegation"] = false.into();
    revoked["access"]["installation"] = true.into();
    f.service.store.put_agent_fixture(revoked).await.unwrap();
    assert!(
        !check(child.clone()).await.unwrap(),
        "Installation access cannot replace revoked task delegation"
    );
    f.service
        .store
        .put_agent_fixture(f.agent.clone())
        .await
        .unwrap();
    assert!(check(child.clone()).await.unwrap());
    f.service
        .store
        .update_run_boundary_fixture(
            text(&parent, "chatId"),
            json!({ "nativeAuthorityNodes": [] }),
        )
        .await
        .unwrap();
    assert!(
        !check(child).await.unwrap(),
        "The parent's node ceiling remains live"
    );
}

#[tokio::test]
async fn side_questions_check_native_access_without_changing_execution_provenance() {
    let f = Fixture::new().await;
    let mut agent = f.agent.clone();
    agent["provider"] = "claude".into();
    f.service.store.put_agent_fixture(agent).await.unwrap();
    let (chat, run) = f.conversation().await;
    let chat_id = chat["id"].as_str().unwrap();
    let run_id = run["chatId"].as_str().unwrap();
    f.service
        .store
        .change_run(
            run_id,
            cairn_installation::runs::RunChanges::status(
                cairn_installation::run_status::RunStatus::Running,
            ),
        )
        .await
        .unwrap();
    f.service
        .side_questions_available(run_id, true)
        .await
        .unwrap();
    let before_chat = f.service.conversation_boundary(chat_id).await.unwrap();
    let before_run = f.service.store.run(run_id).await.unwrap();
    let mut node = f.node.clone();
    node["nativeAccounts"] = json!([TRUSTED, OTHER]);
    f.service
        .store
        .put_node_fixture(node.clone())
        .await
        .unwrap();

    let question_id = id();
    let path = format!("/api/chats/{chat_id}/side-questions");
    let (status, response) = f
        .owner_call("POST", &path, json!({ "id": question_id, "text": "Why?" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    let (status, response) = f
        .owner_call("POST", &format!("{path}/{question_id}/cancel"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    let after_chat = f.service.conversation_boundary(chat_id).await.unwrap();
    let after_run = f.service.store.run(run_id).await.unwrap();
    for key in [
        "nativePrincipals",
        "nativeAuthorityNodes",
        "nativeParentChatId",
        "nativeParentAccess",
        "nativePluginGrants",
        "nativeProvenanceUnknown",
    ] {
        assert_eq!(after_chat[key], before_chat[key], "chat {key}");
        assert_eq!(after_run[key], before_run[key], "run {key}");
    }

    let director = f
        .service
        .agent_fixture(
            json!({ "name": "Side question caller", "access": { "installation": true } }),
            None,
        )
        .await
        .unwrap();
    let mut parent = f.run();
    parent["snapshot"]["agent"] = director;
    parent["status"] = "running".into();
    parent["nativePrincipals"] = json!([OTHER]);
    add_conversation_run_fixture(&f.service.store, &mut parent).await;
    let configuration = f
        .service
        .mcps
        .run_configuration(&f.service, &parent)
        .await
        .unwrap();
    let delegated_id = id();
    let asked = delegated_call(
        &f,
        &configuration,
        "ask_chat_side_question",
        json!({
            "chatId": chat_id, "question": { "id": delegated_id, "text": "Why this way?" },
        }),
    )
    .await;
    assert_ne!(asked["result"]["isError"], true, "{asked}");
    let cancelled = delegated_call(
        &f,
        &configuration,
        "cancel_chat_side_question",
        json!({
            "chatId": chat_id, "sideQuestionId": delegated_id,
        }),
    )
    .await;
    assert_ne!(cancelled["result"]["isError"], true, "{cancelled}");
    let delegated_chat = f.service.conversation_boundary(chat_id).await.unwrap();
    let delegated_run = f.service.store.run(run_id).await.unwrap();
    for key in [
        "nativePrincipals",
        "nativeAuthorityNodes",
        "nativeParentChatId",
        "nativeParentAccess",
        "nativePluginGrants",
        "nativeProvenanceUnknown",
    ] {
        assert_eq!(
            delegated_chat[key], before_chat[key],
            "delegated chat {key}"
        );
        assert_eq!(delegated_run[key], before_run[key], "delegated run {key}");
    }

    node["nativeAccounts"] = json!([TRUSTED]);
    f.service.store.put_node_fixture(node).await.unwrap();
    let (status, _) = f
        .owner_call("POST", &path, json!({ "id": id(), "text": "Denied" }))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn rejected_native_mutations_do_not_become_historical_directors() {
    let f = Fixture::new().await;
    let (chat, run) = f.conversation().await;
    let (chat_id, run_id) = (
        chat["id"].as_str().unwrap(),
        run["chatId"].as_str().unwrap(),
    );
    let mut node = f.node.clone();
    node["nativeAccounts"] = json!([TRUSTED, OTHER]);
    f.service
        .store
        .put_node_fixture(node.clone())
        .await
        .unwrap();
    let mutations = [
        (
            "POST",
            format!("/api/chats/{chat_id}/coding-agent"),
            json!({ "requestId": id(), "turnId": "stale-turn", "provider": "claude" }),
            StatusCode::CONFLICT,
        ),
        (
            "POST",
            format!("/api/chats/{chat_id}/messages"),
            json!({ "id": "invalid", "text": "Rejected" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "POST",
            format!("/api/chats/{chat_id}/messages"),
            json!({ "id": id(), "text": "x".repeat(50_001) }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "POST",
            format!("/api/chats/{chat_id}/unsupported"),
            json!({}),
            StatusCode::NOT_FOUND,
        ),
        (
            "POST",
            format!("/api/chats/{chat_id}/resume"),
            json!({}),
            StatusCode::CONFLICT,
        ),
        (
            "POST",
            format!("/api/chats/{chat_id}/questions/{}/cancel", id()),
            json!({}),
            StatusCode::NOT_FOUND,
        ),
        (
            "PUT",
            format!("/api/nodes/placement/{run_id}"),
            json!({ "unsupported": true }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "POST",
            format!("/api/nodes/placement/{run_id}/move"),
            json!({ "nodeId": node["id"], "cpu": 1 }),
            StatusCode::BAD_REQUEST,
        ),
    ];
    for (method, path, body, expected) in mutations {
        let (status, response) = f.owner_call(method, &path, body).await;
        assert_eq!(status, expected, "{method} {path}: {response}");
        let current_chat = f.service.conversation_boundary(chat_id).await.unwrap();
        let current_run = f.service.store.run(run_id).await.unwrap();
        for key in [
            "nativePrincipals",
            "nativeAuthorityNodes",
            "nativeParentChatId",
            "nativeProvenanceUnknown",
        ] {
            assert_eq!(current_chat[key], chat[key], "{path}: chat {key}");
            assert_eq!(current_run[key], run[key], "{path}: run {key}");
        }
    }

    // The MCP control path must also keep rejected resumes out of provenance.
    let director = f
        .service
        .agent_fixture(
            json!({ "name": "Other director", "access": { "installation": true } }),
            None,
        )
        .await
        .unwrap();
    let mut parent = f.run();
    parent["snapshot"]["agent"] = director;
    parent["status"] = "running".into();
    parent["nativePrincipals"] = json!([OTHER]);
    add_conversation_run_fixture(&f.service.store, &mut parent).await;
    let configuration = f
        .service
        .mcps
        .run_configuration(&f.service, &parent)
        .await
        .unwrap();
    let response = delegated_call(
        &f,
        &configuration,
        "resume_chat",
        json!({ "chatId": chat_id }),
    )
    .await;
    assert_eq!(response["result"]["isError"], true, "{response}");
    let current_chat = f.service.conversation_boundary(chat_id).await.unwrap();
    let current_run = f.service.store.run(run_id).await.unwrap();
    for key in [
        "nativePrincipals",
        "nativeAuthorityNodes",
        "nativeParentChatId",
        "nativeProvenanceUnknown",
    ] {
        assert_eq!(current_chat[key], chat[key], "MCP chat {key}");
        assert_eq!(current_run[key], run[key], "MCP run {key}");
    }

    // Revoking a rejected caller must leave the original person's work authorized.
    node["nativeAccounts"] = json!([TRUSTED]);
    f.service
        .store
        .put_node_fixture(node.clone())
        .await
        .unwrap();
    let record = current_run;
    let target = node.clone();
    assert!(
        f.service
            .store
            .read(move |db| policy::allows(db, &record, &target))
            .await
            .unwrap()
    );

    // A successful unpause records the accepted director in the same effect.
    node["nativeAccounts"] = json!([TRUSTED, OTHER]);
    f.service
        .store
        .put_node_fixture(node.clone())
        .await
        .unwrap();
    f.service.chat_pause(chat_id, true).await.unwrap();
    let (status, response) = f
        .owner_call(
            "POST",
            &format!("/api/chats/{chat_id}/pause"),
            json!({ "paused": false }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    let directed = f.service.store.run(run_id).await.unwrap();
    assert_eq!(directed["nativePrincipals"], json!([TRUSTED, OTHER]));
    assert!(response.get("nativePrincipals").is_none());
    let saved = f.service.conversation_boundary(chat_id).await.unwrap();
    assert_eq!(saved["nativePrincipals"], directed["nativePrincipals"]);
    node["nativeAccounts"] = json!([TRUSTED]);
    f.service
        .store
        .put_node_fixture(node.clone())
        .await
        .unwrap();
    assert!(
        !f.service
            .store
            .read(move |db| policy::allows(db, &directed, &node))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn native_stop_controls_remain_available_without_host_admission() {
    for action in ["pause", "stop-active", "stop"] {
        let f = Fixture::new().await;
        let (mut chat, run) = f.conversation().await;
        let chat_id = chat["id"].as_str().unwrap().to_owned();
        let run_id = run["chatId"].as_str().unwrap().to_owned();
        if action == "stop" {
            f.service
                .store
                .change_run(
                    &run_id,
                    cairn_installation::runs::RunChanges::status(
                        cairn_contracts::RunStatus::Succeeded,
                    ),
                )
                .await
                .unwrap();
            chat["wakeup"] = serde_json::to_value(common::run_fixture::complete_wakeup_fixture(
                &json!({"id":"saved-wait","wakeAt":now()+60_000,"reason":"Saved continuation"}),
            ))
            .unwrap();
            f.service
                .store
                .save_conversation_boundary(chat)
                .await
                .unwrap();
        }
        let mut node = f.node.clone();
        node["nativeEnabled"] = false.into();
        node["nativeAccounts"] = json!([]);
        f.service.store.put_node_fixture(node).await.unwrap();
        // Execution-reducing controls must succeed when a refresh would fail.
        common::relay_fixture::native_authority_unavailable(&f.service).await;
        f.service
            .store
            .set(
                "native-authority",
                json!({ "observedAt": 0, "accounts": {} }),
                None,
            )
            .await
            .unwrap();
        let path = if action == "pause" {
            format!("/api/chats/{chat_id}/pause")
        } else {
            format!("/api/chats/{chat_id}/stop")
        };
        let (status, response) = f
            .call(&f.other, "POST", &path, json!({ "paused": true }))
            .await;
        assert_eq!(status, StatusCode::OK, "{action}: {response}");
        let chat = f.service.conversation_boundary(&chat_id).await.unwrap();
        let run = f.service.store.run(&run_id).await.unwrap();
        assert_eq!(chat["nativePrincipals"], json!([TRUSTED]));
        assert_eq!(run["nativePrincipals"], json!([TRUSTED]));
        assert_eq!(chat["paused"], true);
        if action == "stop" {
            assert!(chat["wakeup"].is_null());
        }
        if action == "stop-active" {
            assert_eq!(run["status"], "cancelled");
        }
        if action == "pause" {
            f.service
                .store
                .set(
                    "native-authority",
                    json!({ "observedAt": now(), "accounts": { OTHER: {} } }),
                    None,
                )
                .await
                .unwrap();
            let (status, response) = f
                .call(&f.other, "POST", &path, json!({ "paused": false }))
                .await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "unpause must still fail closed: {response}"
            );
            assert_eq!(
                f.service.conversation_boundary(&chat_id).await.unwrap()["paused"],
                true
            );
        }
    }
}

#[tokio::test]
async fn a_goal_can_be_paused_and_cleared_without_host_admission() {
    let f = Fixture::new().await;
    let (chat, _) = f.conversation().await;
    let chat_id = chat["id"].as_str().unwrap();
    rusqlite::Connection::open(f.service.config.data_dir.join("manager.db"))
        .unwrap()
        .execute(
            "INSERT INTO conversation_goals VALUES(?,'','Ship it','active',NULL,0,1,1,1,NULL)",
            [chat_id],
        )
        .unwrap();
    let path = format!("/api/chats/{chat_id}/goal");
    let input = |action: &str| json!({ "chatId": chat_id, "action": action });

    // Execution-reducing controls must succeed when a refresh would fail.
    common::relay_fixture::native_authority_unavailable(&f.service).await;
    for (accounts, action, expected) in [
        (json!({}), "pause", StatusCode::OK),
        (json!({ OTHER: {} }), "resume", StatusCode::FORBIDDEN),
        (json!({}), "clear", StatusCode::OK),
    ] {
        f.service
            .store
            .set(
                "native-authority",
                json!({ "observedAt": now(), "accounts": accounts }),
                None,
            )
            .await
            .unwrap();
        let (status, response) = f.call(&f.other, "POST", &path, input(action)).await;
        assert_eq!(status, expected, "{action}: {response}");
        let goal = &f.service.chat_detail(chat_id).await.unwrap()["goal"];
        assert_eq!(
            goal["status"],
            if action == "clear" {
                Value::Null
            } else {
                json!("paused")
            }
        );
    }
}

#[tokio::test]
async fn accepted_native_run_controls_retain_the_director_on_the_chat_and_run() {
    for action in ["resume", "placement"] {
        let f = Fixture::new().await;
        let (chat, run) = f.conversation().await;
        let (chat_id, run_id) = (
            chat["id"].as_str().unwrap(),
            run["chatId"].as_str().unwrap(),
        );
        assert_eq!(chat["id"], run["chatId"]);
        let mut node = f.node.clone();
        node["nativeAccounts"] = json!([TRUSTED, OTHER]);
        f.service
            .store
            .put_node_fixture(node.clone())
            .await
            .unwrap();
        let (method, path, body) = if action == "resume" {
            f.service
                .store
                .change_run(
                    run_id,
                    cairn_installation::runs::RunChanges::status(
                        cairn_contracts::RunStatus::Cancelled,
                    ),
                )
                .await
                .unwrap();
            ("POST", format!("/api/chats/{chat_id}/resume"), json!({}))
        } else {
            (
                "PUT",
                format!("/api/nodes/placement/{run_id}"),
                json!({ "selection":{ "pinnedNodeId": node["id"] } }),
            )
        };
        let (status, response) = f.owner_call(method, &path, body).await;
        assert_eq!(status, StatusCode::OK, "{action}: {response}");
        let chat = f.service.conversation_boundary(chat_id).await.unwrap();
        let run = f.service.store.run(run_id).await.unwrap();
        assert_eq!(
            chat["nativePrincipals"],
            json!([TRUSTED, OTHER]),
            "{action}"
        );
        assert_eq!(
            run["nativePrincipals"], chat["nativePrincipals"],
            "{action}"
        );
        node["nativeAccounts"] = json!([TRUSTED]);
        f.service
            .store
            .put_node_fixture(node.clone())
            .await
            .unwrap();
        assert!(
            !f.service
                .store
                .read(move |db| policy::allows(db, &run, &node))
                .await
                .unwrap(),
            "{action}"
        );
    }
}

#[tokio::test]
async fn selected_native_agent_requires_a_trusted_human_on_every_message() {
    let f = Fixture::new().await;
    let (status, _) = f
        .call(
            &f.other,
            "POST",
            "/api/chats",
            json!({ "agentId": f.agent["id"] }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, chat) = f
        .call(
            &f.trusted,
            "POST",
            "/api/chats",
            json!({ "agentId": f.agent["id"] }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let path = format!("/api/chats/{}/messages", chat["id"].as_str().unwrap());
    let (status, _) = f
        .call(
            &f.other,
            "POST",
            &path,
            json!({ "text": "Run on the host", "nativePrincipals": [TRUSTED] }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = f
        .call(
            &f.trusted,
            "POST",
            &path,
            json!({ "id": id(), "text": "Build the project" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    // Internal callers and plugins do not inherit a human's authority by choosing their agent.
    let rejected = f
        .service
        .chat_send(
            chat["id"].as_str().unwrap(),
            json!({ "id": id(), "text": "Unscoped native work" }),
        )
        .await
        .unwrap_err();
    assert_eq!(rejected.status, 403);
}

#[tokio::test]
async fn native_placement_works_without_kvm_or_fuse_and_never_falls_back_to_a_vm() {
    let f = Fixture::new().await;
    let run = f.run();
    common::add_run(&f.service.store, &run).await;
    let attempt = id();
    let placement = placement::reserve(&f.service, &run, &attempt)
        .await
        .unwrap();
    assert_eq!(placement["nodeId"], f.node["id"]);
    placement::release(&f.service, &attempt).await.unwrap();
    let mut node = f.node.clone();
    node["nativeEnabled"] = false.into();
    f.service.store.put_node_fixture(node).await.unwrap();
    assert!(placement::check(&f.service, &run).await.is_err());
}

#[tokio::test]
async fn retained_conversations_exhaust_the_shared_native_admission_budget() {
    let f = Fixture::new().await;
    let mut node = f.node.clone();
    node["limits"]["diskMiB"] = (64 * 1024).into();
    node["usage"] = json!({ "diskMiB": 20 * 1024 });
    f.service
        .store
        .put_node_fixture(node.clone())
        .await
        .unwrap();
    let first = f.run();
    common::add_run(&f.service.store, &first).await;
    let attempt = id();
    placement::reserve(&f.service, &first, &attempt)
        .await
        .unwrap();
    placement::release(&f.service, &attempt).await.unwrap();
    // Heartbeats include all retained conversations, not just a running slot.
    node["usage"] = json!({ "diskMiB": 40 * 1024 });
    f.service.store.put_node_fixture(node).await.unwrap();
    let next = f.run();
    common::add_run(&f.service.store, &next).await;
    assert!(placement::reserve(&f.service, &next, &id()).await.is_err());
}

#[tokio::test]
async fn native_admission_retains_allowances_below_the_configured_budget_minimum() {
    for (budget, allowance) in [(256, 128), (264, 136)] {
        let f = Fixture::new().await;
        let mut node = f.node.clone();
        node["limits"]["diskMiB"] = budget.into();
        node["diskCapacity"] = json!({
            "capturedAt": now(),
            "usedBytes": 0,
            "freeBytes": 900 * 1024 * 1024 * 1024u64,
            "ownedBytes": {},
            "retainedBytes": {},
            "requests": [],
        });
        f.service.store.put_node_fixture(node).await.unwrap();
        let run = f.run();
        common::add_run(&f.service.store, &run).await;
        let attempt = id();

        let selected = placement::reserve(&f.service, &run, &attempt)
            .await
            .unwrap();
        assert_eq!(selected["resources"]["diskMiB"], allowance);
        assert_eq!(
            f.service
                .store
                .attempt(&attempt)
                .await
                .unwrap()
                .unwrap()
                .resources
                .disk_mi_b,
            allowance
        );
        placement::release(&f.service, &attempt).await.unwrap();
        let retained = f.service.store.attempt(&attempt).await.unwrap().unwrap();
        assert!(retained.released);
        assert_eq!(retained.resources.disk_mi_b, allowance);
    }
}

#[tokio::test]
async fn native_same_node_resume_reuses_retained_capacity_on_a_small_pool() {
    let f = Fixture::new().await;
    let mut node = f.node.clone();
    node["limits"]["diskMiB"] = 32768.into();
    node["diskCapacity"] = json!({ "capturedAt": now(), "usedBytes": 0,
        "freeBytes": 900 * 1024 * 1024 * 1024u64, "ownedBytes": {}, "retainedBytes": {}, "requests": [] });
    f.service
        .store
        .put_node_fixture(node.clone())
        .await
        .unwrap();
    let mut run = f.run();
    common::add_run(&f.service.store, &run).await;
    let first = id();
    let selected = placement::reserve(&f.service, &run, &first).await.unwrap();
    assert_eq!(selected["resources"]["diskMiB"], 32_640);
    // From its first placement, a native volume records the directory allowance,
    // as every later placement does, rather than a VM image's headroom.
    let volume_id = format!("{}:{}", text(&run, "chatId"), text(&node, "id"));
    let placed = f
        .service
        .store
        .get("node-volumes", &volume_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(placed["storageMode"], "native");
    assert_eq!(placed["diskMiB"], 32_640);
    let attempt = f.service.store.attempt(&first).await.unwrap().unwrap();
    assert_eq!(attempt.additional_disk_mi_b, 32_640);
    common::set_checkpoint(
        &f.service.store,
        text(&run, "chatId"),
        json!({
            "nodeId": node["id"], "runnerId": first, "resources": selected["resources"],
        }),
    )
    .await;
    placement::materialize(&f.service, &first).await.unwrap();
    placement::release(&f.service, &first).await.unwrap();
    let mut volume = f
        .service
        .store
        .get("node-volumes", &volume_id)
        .await
        .unwrap()
        .unwrap();
    volume["materialized"] = true.into();
    volume["storageMode"] = "native".into();
    volume["diskMiB"] = 256.into();
    f.service.store.put("node-volumes", volume).await.unwrap();
    node["diskCapacity"]["usedBytes"] = (256 * 1024 * 1024u64).into();
    node["diskCapacity"]["retainedBytes"] = json!({ text(&run, "chatId"): 256 * 1024 * 1024u64 });
    f.service.store.put_node_fixture(node).await.unwrap();
    run["status"] = "queued".into();
    run["finishedAt"] = Value::Null;
    run["recoveryPending"] = true.into();
    f.service
        .store
        .change_run_fixture(text(&run, "chatId"), run.clone())
        .await
        .unwrap();
    placement::check(&f.service, &run).await.unwrap();
    let selected = placement::reserve(&f.service, &run, &id()).await.unwrap();
    assert_eq!(selected["resources"]["diskMiB"], 32_640);
}

#[tokio::test]
async fn native_disk_growth_is_idempotent_and_competes_atomically_with_admission() {
    let f = Fixture::new().await;
    let gib = 1024 * 1024 * 1024u64;
    let mut node = f.node.clone();
    node["slots"] = 4.into();
    node["limits"]["diskMiB"] = (76 * 1024).into();
    node["capabilities"]["diskTotalMiB"] = (1024 * 1024).into();
    node["capabilities"]["diskMiB"] = (900 * 1024).into();
    f.service
        .store
        .put_node_fixture(node.clone())
        .await
        .unwrap();
    let token = auth::token();
    f.service
        .store
        .set(
            &format!("node-token:{}", auth::digest(&token)),
            node["id"].clone(),
            None,
        )
        .await
        .unwrap();
    let mut attempts = Vec::new();
    let mut runs = Vec::new();
    for _ in 0..2 {
        let mut run = f.run();
        run["status"] = "running".into();
        run["resources"] = json!({ "cpu": 2, "memoryMiB": 4096, "diskMiB": 32768 });
        common::add_run(&f.service.store, &run).await;
        let attempt = id();
        placement::reserve(&f.service, &run, &attempt)
            .await
            .unwrap();
        common::set_checkpoint(
            &f.service.store,
            text(&run, "chatId"),
            json!({ "nodeId": node["id"], "runnerId": attempt }),
        )
        .await;
        attempts.push(attempt);
        runs.push(run);
    }
    let body = json!({
        "backend": "native", "executionReady": true, "dataRoot": "/fixture",
        "runtimeId": "development",
        "capabilities": node["capabilities"], "pool": { "capacity": 4 },
        "sharedResources": true, "budget": { "slots": 4, "limits": node["limits"] },
        "nativeMode": { "mode": "protected", "generation": null, "status": "applied" },
        "usage": { "memoryMiB": 0, "diskMiB": 16384, "diskBytes": 16 * gib },
        "diskGrowth": { "capturedAt": now(), "usedBytes": 16 * gib, "freeBytes": 900 * gib,
            "stamp": { "bootId": node["id"], "bootMs": 1 },
            "exclusivePoolUsage": {
                "unownedPoolBytes": 0, "outsidePoolBytes": 0, "usablePoolBytes": 900 * gib,
                "matchedAttempts": attempts,
            },
            "ownedBytes": { &attempts[0]: 8 * gib, &attempts[1]: 8 * gib },
            "requests": [
                { "attemptId": attempts[0], "currentMiB": 32768 },
                { "attemptId": attempts[1], "currentMiB": 32768 },
            ] },
    });
    for _ in 0..2 {
        let request = Request::builder()
            .method("POST")
            .uri("/internal/nodes/heartbeat")
            .header("host", common::HOST)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = common::send(&f.router, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let reply = read_json(response).await;
        assert_eq!(
            reply["diskGrowth"]["grants"][0]["allowanceMiB"], 40960,
            "{reply}"
        );
        assert_eq!(
            reply["diskGrowth"]["grants"][1]["allowanceMiB"], 32768,
            "{reply}"
        );
    }
    assert_eq!(
        f.service
            .get_node(text(&node, "id"))
            .await
            .unwrap()
            .usage
            .unwrap()
            .disk_bytes,
        Some(16 * gib),
        "Retain the exact disk bytes emitted by native Controller::usage"
    );
    assert_eq!(
        f.service.store.run(text(&runs[0], "chatId")).await.unwrap()["resources"]["diskMiB"],
        40960
    );
    let mut incoming = f.run();
    incoming["resources"] = json!({"cpu": 2, "memoryMiB": 4096, "diskMiB": 24576});
    common::add_run(&f.service.store, &incoming).await;
    assert!(
        placement::reserve(&f.service, &incoming, &id())
            .await
            .is_err()
    );
    placement::release(&f.service, &attempts[0]).await.unwrap();
    placement::release(&f.service, &attempts[0]).await.unwrap();
    assert!(
        placement::reserve(&f.service, &incoming, &id())
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn reactive_native_disk_growth_respects_current_project_access() {
    let f = Fixture::new().await;
    let gib = 1u64 << 30;
    let mut node = f.node.clone();
    node["limits"]["diskMiB"] = (96 * 1024).into();
    f.service
        .store
        .put_node_fixture(node.clone())
        .await
        .unwrap();
    let token = auth::token();
    f.service
        .store
        .set(
            &format!("node-token:{}", auth::digest(&token)),
            node["id"].clone(),
            None,
        )
        .await
        .unwrap();
    let mut run = f.run();
    run["status"] = "running".into();
    run["resources"] = json!({ "cpu": 2, "memoryMiB": 4096, "diskMiB": 32768 });
    add_conversation_run_fixture(&f.service.store, &mut run).await;
    let run_id = text(&run, "chatId").to_owned();
    let attempt = id();
    placement::reserve(&f.service, &run, &attempt)
        .await
        .unwrap();
    common::set_checkpoint(&f.service.store, &run_id, json!({
        "nodeId": node["id"], "runnerId": attempt,
        "heldEnvironment": { "attempt": attempt, "generation": id(), "expiresAt": now() + 60_000 },
    })).await;
    f.service
        .store
        .transaction({
            let run_id = run_id.clone();
            let attempt = attempt.clone();
            move |db| {
                db.change_run(
                    &run_id,
                    cairn_installation::runs::RunChanges::status(
                        cairn_contracts::RunStatus::Waiting,
                    ),
                )?;
                db.0.execute(
                    "INSERT INTO background_jobs VALUES('request',?,?,?,'fixture',NULL)",
                    [run_id, attempt, id()],
                )?;
                Ok(())
            }
        })
        .await
        .unwrap();

    let heartbeat = async |current: u64| {
        let body = json!({
            "backend": "native", "executionReady": true,
            "dataRoot": "/fixture", "runtimeId": "development", "capabilities": node["capabilities"],
            "nativeMode": { "mode": "protected", "generation": null, "status": "applied" },
            "sharedResources": true, "pool": { "capacity": 1 },
            "budget": { "slots": 1, "limits": node["limits"] },
            "diskGrowth": { "capturedAt": now(), "usedBytes": 0,
                "stamp": { "bootId": node["id"], "bootMs": 1 },
                "freeBytes": 90 * gib, "ownedBytes": {},
                "requests": [{ "attemptId": attempt, "currentMiB": current }],
                "reactiveGrowthAttempts": [attempt],
            },
        });
        let request = Request::builder()
            .method("POST")
            .uri("/internal/nodes/heartbeat")
            .header("host", common::HOST)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = common::send(&f.router, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        read_json(response).await
    };
    let granted = heartbeat(32768).await;
    assert_eq!(
        granted["diskGrowth"]["grants"][0]["allowanceMiB"], 40960,
        "{granted}"
    );

    let mut agent = f.agent.clone();
    agent["access"]["projects"] = json!([]);
    f.service.store.put_agent_fixture(agent).await.unwrap();
    for status in [
        cairn_contracts::RunStatus::Waiting,
        cairn_contracts::RunStatus::Running,
    ] {
        f.service
            .store
            .change_run(
                &run_id,
                cairn_installation::runs::RunChanges::status(status),
            )
            .await
            .unwrap();
        let rejected = heartbeat(40960).await;
        assert_eq!(rejected["diskGrowth"]["grants"], json!([]), "{rejected}");
        assert_eq!(
            f.service.store.run(&run_id).await.unwrap()["resources"]["diskMiB"],
            40960
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum HeldGrowthCase {
    Waiting,
    Succeeded,
    NoPendingJob,
    RecentDiskFailure,
    StaleDiskFailure,
    CancelRequested,
    Cancelled,
    HoldExpired,
    HoldClosing,
    EnvironmentExpiring,
    ProjectAccessRevoked,
    AttemptReleased,
}

/// A turn that ended with `wait_for` on a background job keeps filling its held
/// workspace. That job must get ordinary growth at 80% before the disk fails.
#[tokio::test]
async fn held_background_job_receives_ordinary_native_disk_growth() {
    use HeldGrowthCase::*;
    let gib = 1u64 << 30;
    for case in [
        Waiting,
        Succeeded,
        NoPendingJob,
        RecentDiskFailure,
        StaleDiskFailure,
        CancelRequested,
        Cancelled,
        HoldExpired,
        HoldClosing,
        EnvironmentExpiring,
        ProjectAccessRevoked,
        AttemptReleased,
    ] {
        let f = Fixture::new().await;
        let mut node = f.node.clone();
        node["limits"]["diskMiB"] = (96 * 1024).into();
        f.service
            .store
            .put_node_fixture(node.clone())
            .await
            .unwrap();
        let token = auth::token();
        f.service
            .store
            .set(
                &format!("node-token:{}", auth::digest(&token)),
                node["id"].clone(),
                None,
            )
            .await
            .unwrap();
        let mut run = f.run();
        run["status"] = "running".into();
        run["resources"] = json!({ "cpu": 2, "memoryMiB": 4096, "diskMiB": 32768 });
        add_conversation_run_fixture(&f.service.store, &mut run).await;
        let run_id = text(&run, "chatId").to_owned();
        let attempt = id();
        placement::reserve(&f.service, &run, &attempt)
            .await
            .unwrap();
        let generation = id();
        let mut checkpoint = json!({
            "nodeId": node["id"], "runnerId": attempt,
            "heldEnvironment": {
                "attempt": attempt, "generation": generation,
                "expiresAt": if case == HoldExpired { now() - 1_000 } else { now() + 60_000 },
            },
        });
        if case == HoldClosing {
            checkpoint["closingHeldGeneration"] = generation.into();
        }
        common::set_checkpoint(&f.service.store, &run_id, checkpoint).await;
        f.service
            .store
            .transaction({
                let run_id = run_id.clone();
                let attempt = attempt.clone();
                move |db| {
                    db.change_run(
                        &run_id,
                        cairn_installation::runs::RunChanges {
                            status: Some(match case {
                                Succeeded => cairn_contracts::RunStatus::Succeeded,
                                Cancelled => cairn_contracts::RunStatus::Cancelled,
                                _ => cairn_contracts::RunStatus::Waiting,
                            }),
                            cancel_requested_at: (case == CancelRequested).then_some(Some(now())),
                            ..Default::default()
                        },
                    )?;
                    let failed_at = match case {
                        RecentDiskFailure => Some(now()),
                        StaleDiskFailure => Some(now() - 60_000),
                        _ => None,
                    };
                    if let Some(at) = failed_at {
                        // A foreground disk failure without a job owns the hold briefly.
                        db.0.execute(
                            "INSERT INTO events(chat_id,created_at,type,text,payload)
                             VALUES(?,?,'engine.notice','Disk failure',?)",
                            rusqlite::params![
                                run_id,
                                at,
                                json!({ "diskFailureAttempt": attempt }).to_string()
                            ],
                        )?;
                    } else if case != NoPendingJob {
                        db.0.execute(
                            "INSERT INTO background_jobs VALUES('request',?,?,?,'fixture',NULL)",
                            [run_id.clone(), attempt, id()],
                        )?;
                    }
                    if case == EnvironmentExpiring {
                        db.put(
                            "environment-expirations",
                            &json!({
                                "id": run_id, "runId": run_id, "expiredAt": now(),
                                "cause": "node-change", "continueTurn": true, "cancelled": false,
                            }),
                        )?;
                    }
                    Ok(())
                }
            })
            .await
            .unwrap();
        if case == ProjectAccessRevoked {
            let mut agent = f.agent.clone();
            agent["access"]["projects"] = json!([]);
            f.service.store.put_agent_fixture(agent).await.unwrap();
        }
        if case == AttemptReleased {
            placement::release(&f.service, &attempt).await.unwrap();
        }

        // The controller's ordinary 80% request carries no reactive marker.
        let body = json!({
            "backend": "native", "executionReady": true,
            "dataRoot": "/fixture", "runtimeId": "development", "capabilities": node["capabilities"],
            "nativeMode": { "mode": "protected", "generation": null, "status": "applied" },
            "sharedResources": true, "pool": { "capacity": 1 },
            "budget": { "slots": 1, "limits": node["limits"] },
            "diskGrowth": { "capturedAt": now(), "usedBytes": 0,
                "stamp": { "bootId": node["id"], "bootMs": 1 },
                "freeBytes": 90 * gib, "ownedBytes": {},
                "requests": [{ "attemptId": attempt, "currentMiB": 32768 }],
            },
        });
        let request = Request::builder()
            .method("POST")
            .uri("/internal/nodes/heartbeat")
            .header("host", common::HOST)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = common::send(&f.router, request).await;
        assert_eq!(response.status(), StatusCode::OK, "{case:?}");
        let reply = read_json(response).await;
        let granted = matches!(case, Waiting | Succeeded | RecentDiskFailure);
        if granted {
            assert_eq!(
                reply["diskGrowth"]["grants"][0]["allowanceMiB"], 40960,
                "{case:?}: {reply}"
            );
        } else {
            assert_eq!(
                reply["diskGrowth"]["grants"],
                json!([]),
                "{case:?}: {reply}"
            );
        }
        assert_eq!(
            f.service.store.run(&run_id).await.unwrap()["resources"]["diskMiB"],
            if granted { 40960 } else { 32768 },
            "{case:?}"
        );
    }
}

#[tokio::test]
async fn native_disk_growth_stops_at_the_task_limit_and_preserves_older_allowances() {
    let gib = 1024 * 1024 * 1024u64;
    for (limit_gib, initial_gib, pool_gib) in [
        (150u64, 144u64, 158u64),
        (150, 150, 1024),
        (150, 504, 1024),
        (75, 72, 80),
        (300, 296, 1024),
        (200, 144, 1024),
    ] {
        let f = Fixture::new().await;
        let owner_token = common::relay_fixture::grant(&f.service, &["read", "manage"]).await;
        let read = common::request("GET", "/api/settings/task-storage")
            .header("x-test-relay-token", &owner_token)
            .body(Body::empty())
            .unwrap();
        let response = common::send(&f.router, read).await;
        assert_eq!(response.status(), StatusCode::OK);
        let current = read_json(response).await;
        let save = common::request("PUT", "/api/settings/task-storage")
            .header("x-test-relay-token", &owner_token)
            .body(Body::from(
                json!({
                    "maxDiskGiB": limit_gib, "revision": current["revision"],
                })
                .to_string(),
            ))
            .unwrap();
        assert_eq!(common::send(&f.router, save).await.status(), StatusCode::OK);
        let mut node = f.node.clone();
        node["slots"] = 4.into();
        // Only the final 6 GiB increment fits this pool, rather than a full 8 GiB.
        node["limits"]["diskMiB"] = (pool_gib * 1024).into();
        node["capabilities"]["diskTotalMiB"] = (2048 * 1024).into();
        node["capabilities"]["diskMiB"] = (1800 * 1024).into();
        f.service
            .store
            .put_node_fixture(node.clone())
            .await
            .unwrap();
        let token = auth::token();
        f.service
            .store
            .set(
                &format!("node-token:{}", auth::digest(&token)),
                node["id"].clone(),
                None,
            )
            .await
            .unwrap();

        let mut run = f.run();
        run["status"] = "running".into();
        run["resources"] = json!({
            "cpu": 2, "memoryMiB": 4096, "diskMiB": initial_gib * 1024,
        });
        common::add_run(&f.service.store, &run).await;
        let attempt = id();
        placement::reserve(&f.service, &run, &attempt)
            .await
            .unwrap();
        common::set_checkpoint(
            &f.service.store,
            text(&run, "chatId"),
            json!({
                "nodeId": node["id"], "runnerId": attempt,
            }),
        )
        .await;

        let expected_mib = initial_gib.max((initial_gib + 8).min(limit_gib)) * 1024;
        let mut active_limit_gib = limit_gib;
        // Replaying a lost response must not grant a second increment.
        for (index, current_mib) in [initial_gib * 1024, initial_gib * 1024, expected_mib]
            .into_iter()
            .enumerate()
        {
            if limit_gib == 200 && index == 1 {
                // The first grant was persisted, but its response was lost. The
                // owner lowers the cap before the controller retries at 144 GiB.
                let current = f
                    .service
                    .store
                    .kv("task-storage-limits")
                    .await
                    .unwrap()
                    .unwrap();
                let save = common::request("PUT", "/api/settings/task-storage")
                    .header("x-test-relay-token", &owner_token)
                    .body(Body::from(
                        json!({
                            "maxDiskGiB": 150, "revision": current["revision"],
                        })
                        .to_string(),
                    ))
                    .unwrap();
                assert_eq!(common::send(&f.router, save).await.status(), StatusCode::OK);
                active_limit_gib = 150;
            }
            let body = json!({
                "backend": "native", "executionReady": true,
                "dataRoot": "/fixture", "runtimeId": "development",
                "capabilities": node["capabilities"], "pool": { "capacity": 4 },
                "sharedResources": true, "budget": { "slots": 4, "limits": node["limits"] },
                "nativeMode": { "mode": "protected", "generation": null, "status": "applied" },
                "usage": { "diskMiB": 0, "diskBytes": 0 },
                "diskGrowth": {
                    "capturedAt": now(), "usedBytes": 0,
                    "stamp": { "bootId": node["id"], "bootMs": 1 },
                    "freeBytes": 1800 * gib, "ownedBytes": {},
                    "requests": [{ "attemptId": attempt, "currentMiB": current_mib }],
                },
            });
            let request = Request::builder()
                .method("POST")
                .uri("/internal/nodes/heartbeat")
                .header("host", common::HOST)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = common::send(&f.router, request).await;
            assert_eq!(response.status(), StatusCode::OK);
            let reply = read_json(response).await;
            let grant = &reply["diskGrowth"]["grants"][0];
            assert_eq!(
                reply["diskGrowth"]["maxTaskDiskMiB"],
                active_limit_gib * 1024
            );
            assert_eq!(grant["allowanceMiB"], expected_mib, "{reply}");
            assert_eq!(
                grant["previousAllowanceMiB"],
                if index == 0 {
                    initial_gib * 1024
                } else {
                    expected_mib
                }
            );
            assert_eq!(
                grant["reason"],
                if current_mib < expected_mib {
                    "granted"
                } else {
                    "task-limit"
                }
            );
            assert_eq!(
                f.service.store.run(text(&run, "chatId")).await.unwrap()["resources"]["diskMiB"],
                expected_mib,
            );
            assert_eq!(
                f.service
                    .store
                    .kv(&format!("native-capacity-pressure:{}", text(&node, "id")))
                    .await
                    .unwrap(),
                None,
                "Reaching the task limit must not evict other conversations' caches",
            );
        }
    }
}

#[tokio::test]
async fn native_growth_counts_only_active_allowances() {
    let f = Fixture::new().await;
    let gib = 1024 * 1024 * 1024u64;
    let mut node = f.node.clone();
    node["slots"] = 4.into();
    node["limits"]["diskMiB"] = (80 * 1024).into();
    node["capabilities"]["diskTotalMiB"] = (1024 * 1024).into();
    node["capabilities"]["diskMiB"] = (900 * 1024).into();
    f.service
        .store
        .put_node_fixture(node.clone())
        .await
        .unwrap();
    let token = auth::token();
    f.service
        .store
        .set(
            &format!("node-token:{}", auth::digest(&token)),
            node["id"].clone(),
            None,
        )
        .await
        .unwrap();

    let mut running = f.run();
    running["status"] = "running".into();
    running["isolated"] = true.into();
    common::add_run(&f.service.store, &running).await;
    let attempt = id();
    placement::reserve(&f.service, &running, &attempt)
        .await
        .unwrap();
    common::set_checkpoint(
        &f.service.store,
        text(&running, "chatId"),
        json!({
            "nodeId": node["id"], "runnerId": attempt
        }),
    )
    .await;
    let mut waiting = f.run();
    waiting["isolated"] = true.into();
    common::add_run(&f.service.store, &waiting).await;

    let invalid = auth::token();
    let body = Body::from_stream(futures_util::stream::poll_fn(
        |_| -> std::task::Poll<Option<Result<axum::body::Bytes, std::io::Error>>> {
            panic!("An unauthenticated heartbeat must not read its body");
        },
    ));
    let request = common::request("POST", "/internal/nodes/heartbeat")
        .header("authorization", format!("Bearer {invalid}"))
        .body(body)
        .unwrap();
    assert_eq!(
        common::send(&f.router, request).await.status(),
        StatusCode::UNAUTHORIZED,
    );

    let boot = id();
    let victim = id();
    let reclaim = format!("native-capacity-reclaims:{}", text(&node, "id"));
    let mut allowance_release_epoch = None;
    for (boot_ms, current, expected, scenario) in [
        (1, 32768, 40960, "initial growth"),
        (3, 40960, 40960, "unacknowledged retirement"),
        (4, 32768, 40960, "replay an allowance already issued"),
        (
            5,
            40960,
            40960,
            "retirement receipt without a coherent observation",
        ),
        (
            6,
            40960,
            49152,
            "coherent observation after physical retirement",
        ),
        (7, 49152, 57344, "active-only reservations"),
        (8, 57344, 57344, "unstamped samples cannot grant more space"),
        (9, 57344, 65536, "a stamped sample resumes growth"),
    ] {
        if boot_ms == 3 || boot_ms == 5 {
            let mut state = json!({"id": reclaim, "victim": victim});
            if boot_ms == 5 {
                state["releasedAt"] = now().into();
                state["releaseStamp"] = json!({"bootId": boot, "bootMs": 4});
                let finishing = id();
                f.service
                    .store
                    .put_attempt_fixture(json!({
                        "id":finishing,"runId":id(),"nodeId":node["id"],"diskMaterialized":true,
                        "resources":{"cpu":1,"memoryMiB":128,"diskMiB":8192},
                    }))
                    .await
                    .unwrap();
                placement::release(&f.service, &finishing).await.unwrap();
            }
            f.service
                .store
                .put("native-capacity-reclaims", state)
                .await
                .unwrap();
        }
        let mut body = json!({
            "backend": "native", "executionReady": true,
            "dataRoot": "/fixture", "runtimeId": "development",
            "capabilities": node["capabilities"], "pool": { "capacity": 4 },
            "sharedResources": true, "budget": { "slots": 4, "limits": node["limits"] },
            "nativeMode": { "mode": "protected", "generation": null, "status": "applied" },
            "usage": { "diskMiB": 8192 },
            "diskGrowth": {
                "capturedAt": now(), "usedBytes": 8 * gib,
                "freeBytes": 900 * gib, "ownedBytes": { &attempt: 8 * gib },
                "requests": [{ "attemptId": attempt, "currentMiB": current }]
            }
        });
        if boot_ms != 8 {
            body["diskGrowth"]["stamp"] = json!({"bootId": boot, "bootMs": boot_ms});
            if boot_ms != 5 {
                body["diskGrowth"]["independentStorageGeneration"] = "".into();
            }
            if let Some(epoch) = &allowance_release_epoch {
                body["diskGrowth"]["allowanceReleaseAck"] = json!({
                    "epoch":epoch, "seenAt":{"bootId":boot,"bootMs":5},
                });
            }
        }
        if boot_ms == 7 {
            let mut retained = serde_json::Map::new();
            let mut quotas = serde_json::Map::new();
            let mut footprints = serde_json::Map::new();
            for _ in 0..1024 {
                let run = id();
                let attempt = id();
                retained.insert(run.clone(), json!(10 * 1024 * 1024));
                quotas.insert(
                    run.clone(),
                    json!({
                        "attemptId": attempt, "bytes": 10 * 1024 * 1024, "inodes": 32
                    }),
                );
                footprints.insert(
                    run,
                    json!({
                        "attemptId": attempt, "bytes": 10 * 1024 * 1024
                    }),
                );
            }
            body["diskGrowth"]["retainedBytes"] = retained.into();
            body["diskGrowth"]["retainedQuota"] = quotas.into();
            body["diskGrowth"]["reclaimable"] = footprints.into();
            assert!(body.to_string().len() > 150_000);
        }
        let request = Request::builder()
            .method("POST")
            .uri("/internal/nodes/heartbeat")
            .header("host", common::HOST)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = common::send(&f.router, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let reply = read_json(response).await;
        assert!(reply["projectCatalogGeneration"].is_u64());
        if boot_ms == 5 {
            allowance_release_epoch =
                Some(reply["allowanceReleaseEpoch"].as_str().unwrap().to_owned());
        }
        if boot_ms == 8 {
            assert_eq!(reply["diskGrowth"]["grants"], json!([]));
            let stored = f
                .service
                .store
                .node(text(&node, "id"))
                .await
                .unwrap()
                .unwrap();
            assert!(stored.disk_capacity.is_none());
            assert_eq!(
                f.service
                    .store
                    .attempt(&attempt)
                    .await
                    .unwrap()
                    .unwrap()
                    .resources
                    .disk_mi_b,
                expected
            );
            continue;
        }
        assert_eq!(
            reply["diskGrowth"]["grants"][0]["allowanceMiB"], expected,
            "{scenario}: {reply}"
        );
    }
}

#[tokio::test]
async fn wildcard_node_access_still_requires_trusted_contributors() {
    let f = Fixture::new().await;
    let mut agent = f.agent.clone();
    agent["access"]["nodes"] = Value::Null;
    let agent = f
        .service
        .agent_fixture(agent, f.agent["id"].as_str())
        .await
        .unwrap();
    assert!(agent["access"]["nodes"].is_null());
    let mut run = f.run();
    let trusted = run.clone();
    let node = f.node.clone();
    assert!(
        f.service
            .store
            .read(move |db| policy::allows(db, &trusted, &node))
            .await
            .unwrap()
    );
    run["nativePrincipals"] = json!([TRUSTED, OTHER]);
    let node = f.node.clone();
    assert!(
        !f.service
            .store
            .read(move |db| policy::allows(db, &run, &node))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn native_nodes_admit_six_attempts_only_after_the_configured_budget_is_applied() {
    let f = Fixture::new().await;
    let (status, configured) = f
        .owner_call(
            "PUT",
            &format!("/api/nodes/{}", text(&f.node, "id")),
            json!({
                "name": f.node["name"], "tags": [], "accepting": true,
                "limits": f.node["limits"], "slots": 6,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{configured}");
    let token = auth::token();
    f.service
        .store
        .set(
            &format!("node-token:{}", auth::digest(&token)),
            f.node["id"].clone(),
            None,
        )
        .await
        .unwrap();
    let send = |slots| {
        let body = json!({
            "runtimeId": "development",
            "capabilities": f.node["capabilities"], "dataRoot": "/private/native-node/data",
            "backend": "native", "executionReady": true,
            "nativeMode": f.node["nativeModeObserved"],
            "budget": { "slots": slots, "limits": f.node["limits"] },
            "pool": { "capacity": slots },
            "diskGrowth": {
                "capturedAt": now(), "usedBytes": 0,
                "freeBytes": 100_000 * 1_048_576u64, "ownedBytes": {}, "requests": [],
                "stamp": { "bootId": f.node["id"], "bootMs": slots },
            },
        });
        common::send(
            &f.router,
            Request::builder()
                .method("POST")
                .uri("/internal/nodes/heartbeat")
                .header("host", common::HOST)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
    };
    assert_eq!(send(1).await.status(), StatusCode::OK);
    let run = f.run();
    common::add_run(&f.service.store, &run).await;
    assert!(placement::reserve(&f.service, &run, &id()).await.is_err());
    assert_eq!(send(6).await.status(), StatusCode::OK);
    let mut attempts = Vec::new();
    for index in 0..6 {
        let mut run = f.run();
        run["resources"] = json!({"cpu": 1, "memoryMiB": 512, "diskMiB": 2048});
        common::add_run(&f.service.store, &run).await;
        if index == 5 {
            // Background work leaves the last slot to people.
            assert!(placement::is_no_capacity(
                &placement::reserve(&f.service, &run, &id())
                    .await
                    .unwrap_err()
            ));
            f.answer_person(&run).await;
        }
        let attempt = id();
        placement::reserve(&f.service, &run, &attempt)
            .await
            .unwrap();
        attempts.push(attempt);
    }
    let mut overflow = f.run();
    overflow["resources"] = json!({"cpu": 1, "memoryMiB": 512, "diskMiB": 2048});
    common::add_run(&f.service.store, &overflow).await;
    f.answer_person(&overflow).await;
    assert!(
        placement::reserve(&f.service, &overflow, &id())
            .await
            .is_err()
    );
    placement::release(&f.service, &attempts[0]).await.unwrap();
    placement::reserve(&f.service, &overflow, &id())
        .await
        .unwrap();
}

#[tokio::test]
async fn native_mode_default_protected_failure_is_observable_without_a_saved_request() {
    let f = Fixture::new().await;
    let token = auth::token();
    f.service
        .store
        .set(
            &format!("node-token:{}", auth::digest(&token)),
            f.node["id"].clone(),
            None,
        )
        .await
        .unwrap();
    let capabilities = f.node["capabilities"].clone();
    for state in ["failed", "pending", "applied"] {
        let body = json!({
            "runtimeId": "development", "capabilities": capabilities,
            "dataRoot": "/private/native-node/data", "backend": "native",
            "executionReady": true, "budget": { "slots": 1, "limits": f.node["limits"] },
            "pool": { "capacity": 1 },
            "nativeMode": { "mode": "protected", "generation": null, "status": state },
        });
        let request = Request::builder()
            .method("POST")
            .uri("/internal/nodes/heartbeat")
            .header("host", common::HOST)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = common::send(&f.router, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let node = f.service.node_boundary(text(&f.node, "id")).await.unwrap();
        assert!(
            node["nativeModeRequest"].is_null(),
            "No default migration creates an elevation request"
        );
        assert_eq!(node["nativeModeStatus"], state);
        assert_eq!(node["executionReady"], state == "applied");
        let (status, listed) = f.owner_call("GET", "/api/nodes", Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        let public = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == f.node["id"])
            .unwrap();
        assert_eq!(public["nativeModeStatus"], state);
    }
}

#[tokio::test]
async fn revoking_a_native_person_stops_lease_renewals_and_workspace_access() {
    let f = Fixture::new().await;
    let mut run = f.run();
    run["status"] = "running".into();
    common::add_run(&f.service.store, &run).await;
    let attempt = id();
    common::set_checkpoint(
        &f.service.store,
        run["chatId"].as_str().unwrap(),
        json!({ "runnerId": attempt, "nodeId": f.node["id"] }),
    )
    .await;
    f.service
        .store
        .put_attempt_fixture(json!({
            "id": attempt,
            "runId": run["chatId"],
            "nodeId": f.node["id"],
            "released": false,
            "leaseExpiresAt": now() + 60000,
        }))
        .await
        .unwrap();
    let token = auth::token();
    f.service
        .store
        .set(
            &format!("node-token:{}", auth::digest(&token)),
            f.node["id"].clone(),
            None,
        )
        .await
        .unwrap();
    let heartbeat = json!({
        "runtimeId": "development",
        "capabilities": f.node["capabilities"],
        "dataRoot": "/private/native-node/data",
        "backend": "native",
        "executionReady": true,
        "nativeMode": f.node["nativeModeObserved"],
        "budget": { "slots": 1, "limits": f.node["limits"] },
        "pool": { "capacity": 1 },
    });
    let send = |path: &str, body: Value| {
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .header("host", common::HOST)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        common::send(&f.router, request)
    };
    let plans = f.service.config.data_dir.join("runner-plans");
    std::fs::create_dir_all(&plans).unwrap();
    let plan_file = plans.join(format!("{attempt}.json"));
    std::fs::write(
        &plan_file,
        json!({ "runId": run["chatId"], "backend": "native" }).to_string(),
    )
    .unwrap();
    let workspace = format!("/internal/node-workspace/{attempt}/plan");
    let heartbeat_path = "/internal/nodes/heartbeat";

    // During a Beacon outage, the cached proof can renew existing work up to
    // its deadline. Removing the local grant still blocks renewal and access.
    common::relay_fixture::native_authority_unavailable(&f.service).await;
    f.service
        .store
        .set(
            "native-authority",
            json!({
                "observedAt": now() - 30_000,
                "accounts": { TRUSTED: {"email":"trusted@example.test","accessId":"one"} }
            }),
            None,
        )
        .await
        .unwrap();
    let first = read_json(send(heartbeat_path, heartbeat.clone()).await).await;
    assert_eq!(first["leases"].as_array().unwrap().len(), 1);
    let remaining = first["leases"][0]["remainingMs"].as_u64().unwrap();
    assert!(
        remaining > 0 && remaining <= 30_000,
        "grant must retain the proof deadline: {first}"
    );
    assert_eq!(send(&workspace, json!({})).await.status(), StatusCode::OK);
    std::fs::write(&plan_file, json!({
        "runId": run["chatId"], "backend":"native", "requiresProjectArchives":true, "archiveOnly":true,
    }).to_string()).unwrap();
    let refused = send(&workspace, json!({})).await;
    assert_eq!(refused.status(), StatusCode::INSUFFICIENT_STORAGE);
    assert_eq!(read_json(refused).await["code"], "native_ingress_capacity");
    let credentials = read_json(send(&workspace, json!({"credentialsOnly":true})).await).await;
    assert!(credentials["credentialFiles"].is_array());
    assert!(credentials["plan"].is_null());

    common::set_checkpoint(
        &f.service.store,
        text(&run, "chatId"),
        json!({
            "runnerId": attempt, "nodeId": f.node["id"],
            "heldEnvironment":{"attempt":attempt,"generation":id(),"expiresAt":now()+60_000},
        }),
    )
    .await;
    let reused = send(&workspace, json!({"credentialsOnly": true})).await;
    assert_eq!(reused.status(), StatusCode::OK);
    let descriptor = read_json(reused).await;
    assert!(descriptor["credentialFiles"].is_array());
    assert!(descriptor["projectArchives"].is_null());

    let mut node = f
        .service
        .node_boundary(f.node["id"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(node["executionReady"], true);
    node["nativeAccounts"] = json!([]);
    f.service.store.put_node_fixture(node).await.unwrap();
    let renewed = read_json(send(heartbeat_path, heartbeat).await).await;
    assert!(renewed["leases"].as_array().unwrap().is_empty());
    assert_eq!(
        send(&workspace, json!({})).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&workspace, json!({"credentialsOnly":true}))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn expired_authority_and_removed_members_fail_closed() {
    let f = Fixture::new().await;
    f.service
        .store
        .set(
            "native-authority",
            json!({ "observedAt": now() - 60001, "accounts": { TRUSTED: {} } }),
            None,
        )
        .await
        .unwrap();
    let (run, node) = (f.run(), f.node.clone());
    assert!(
        !f.service
            .store
            .read(move |db| policy::allows(db, &run, &node))
            .await
            .unwrap()
    );
    f.service
        .store
        .set(
            "native-authority",
            json!({ "observedAt": now(), "accounts": {} }),
            None,
        )
        .await
        .unwrap();
    let (run, node) = (f.run(), f.node.clone());
    assert!(
        !f.service
            .store
            .read(move |db| policy::allows(db, &run, &node))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn an_outdated_native_supervisor_is_reported_until_it_is_refreshed() {
    let f = Fixture::new().await;
    let node = text(&f.node, "id").to_owned();
    let token = auth::token();
    f.service
        .store
        .set(
            &format!("node-token:{}", auth::digest(&token)),
            f.node["id"].clone(),
            None,
        )
        .await
        .unwrap();
    let release = |body: Value| {
        common::send(
            &f.router,
            Request::builder()
                .method("POST")
                .uri("/internal/nodes/native-release")
                .header("host", common::HOST)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
    };
    let update_error = || async {
        f.service
            .store
            .node(&node)
            .await
            .unwrap()
            .unwrap()
            .update_error
    };

    let heartbeat = || {
        common::send(
            &f.router,
            Request::builder()
                .method("POST")
                .uri("/internal/nodes/heartbeat")
                .header("host", common::HOST)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "runtimeId": "previous-release" }).to_string(),
                ))
                .unwrap(),
        )
    };
    let recovery = "The native supervisor on this node cannot install this Cairn release. Rerun the installation command shown by the manager. On Linux, then restart cairn-native-node when the node is idle.";

    // A runtime mismatch alone says nothing about the supervisor.
    assert_eq!(heartbeat().await.status(), StatusCode::CONFLICT);
    assert_eq!(update_error().await, None);

    // Deployed pre-v4 hosts send {}, protocol 2, or protocol 3. Reject before reading artifacts.
    for body in [
        json!({}),
        json!({ "nativeHostProtocol": 2 }),
        json!({ "nativeHostProtocol": 3 }),
    ] {
        let response = release(body).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let refusal = read_json(response).await;
        assert_eq!(
            refusal,
            json!({
                "code": "native_supervisor_incompatible",
                "error": recovery,
            })
        );

        let rejected = heartbeat().await;
        assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(read_json(rejected).await, refusal);
        let stored = f.service.store.node(&node).await.unwrap().unwrap();
        assert_eq!(stored.update_error.as_deref(), Some(recovery));
        assert!(!stored.execution_ready);
        assert_eq!(stored.runtime_id, "previous-release");
        assert!(stored.last_seen.is_some_and(|seen| now() - seen < 60_000));

        release(json!({ "nativeHostProtocol": 4 })).await;
        assert_eq!(update_error().await, None);
        assert_eq!(heartbeat().await.status(), StatusCode::CONFLICT);
        assert!(
            !f.service
                .store
                .node(&node)
                .await
                .unwrap()
                .unwrap()
                .execution_ready
        );
    }
}
