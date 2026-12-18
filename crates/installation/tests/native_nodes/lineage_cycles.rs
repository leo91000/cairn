use super::*;
use cairn_installation::nodes::run_placement::PlacementChanges;

struct Actor {
    chat: Value,
    run: Value,
    configuration: Value,
}

async fn fixture(backend: &str) -> Fixture {
    let mut f = Fixture::with_workspace(true).await;
    f.agent["access"]["installation"] = true.into();
    f.agent["access"]["delegation"] = true.into();
    f.agent["access"]["backend"] = backend.into();
    if backend == "firecracker" {
        let vm = f.vm_node().await;
        f.agent["access"]["nodes"] = json!([vm["id"]]);
    }
    f.service
        .store
        .put_agent_fixture(f.agent.clone())
        .await
        .unwrap();
    f
}

async fn running(f: &Fixture, chat: Value) -> Actor {
    let run = f
        .service
        .store
        .change_run(
            text(&chat, "id"),
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
        )
        .await
        .unwrap();
    let run = f.service.store.run(&run.chat_id).await.unwrap();
    let configuration = f
        .service
        .mcps
        .run_configuration(&f.service, &run)
        .await
        .unwrap();
    Actor {
        chat,
        run,
        configuration,
    }
}

async fn root(f: &Fixture) -> Actor {
    let (chat, _) = f.conversation().await;
    running(f, chat).await
}

async fn on_backend(f: &Fixture, actor: Actor, backend: &str) -> Actor {
    let mut snapshot = actor.run["snapshot"].clone();
    snapshot["agent"]["access"]["backend"] = backend.into();
    f.service
        .store
        .change_run(
            text(&actor.run, "chatId"),
            cairn_installation::runs::RunChanges::snapshot(
                serde_json::from_value(snapshot).unwrap(),
            ),
        )
        .await
        .unwrap();
    running(f, actor.chat).await
}

async fn delegated(f: &Fixture, parent: &Actor) -> Actor {
    let task = cairn_installation::delegation::delegate(
        &f.service,
        text(&parent.configuration["env"], "CAIRN_MCP_RUN_TOKEN"),
        &json!({ "task": "Review the requester's implementation" }),
    )
    .await
    .unwrap();
    f.service.chat_tick(&HashSet::new()).await.unwrap();
    let chat = f
        .service
        .conversation_boundary(text(&task, "chatId"))
        .await
        .unwrap();
    running(f, chat).await
}

async fn managed(f: &Fixture, parent: &Actor) -> Actor {
    managed_as(f, parent, text(&f.agent, "id")).await
}

async fn create_as(f: &Fixture, parent: &Actor, agent: &str) -> Value {
    delegated_call(
        f,
        &parent.configuration,
        "create_chat",
        json!({ "agentId": agent }),
    )
    .await
}

async fn managed_as(f: &Fixture, parent: &Actor, agent: &str) -> Actor {
    let created = create_as(f, parent, agent).await;
    assert_ne!(created["result"]["isError"], true, "{created}");
    let chat_id = created["result"]["structuredContent"]["result"]["id"]
        .as_str()
        .unwrap();
    let response = delegated_call(
        f,
        &parent.configuration,
        "send_chat_message",
        json!({
            "chatId": chat_id,
            "message": { "id": id(), "text": "Inspect the implementation" },
        }),
    )
    .await;
    assert_ne!(response["result"]["isError"], true, "{response}");
    f.service.chat_tick(&HashSet::new()).await.unwrap();
    let chat = f.service.conversation_boundary(chat_id).await.unwrap();
    running(f, chat).await
}

async fn send(f: &Fixture, caller: &Actor, destination: &Actor, message: &str) -> Value {
    delegated_call(
        f,
        &caller.configuration,
        "send_chat_message",
        json!({
            "chatId": destination.chat["id"],
            "message": { "id": message, "text": "Direct this conversation", "mode": "queue" },
        }),
    )
    .await
}

async fn allowed(f: &Fixture, actor: &Actor) -> bool {
    let run = f
        .service
        .store
        .run(text(&actor.run, "chatId"))
        .await
        .unwrap();
    let node = f.node.clone();
    f.service
        .store
        .read(move |db| policy::allows(db, &run, &node))
        .await
        .unwrap()
}

async fn messages(f: &Fixture, actor: &Actor) -> Vec<String> {
    let chat_id = text(&actor.chat, "id").to_owned();
    f.service
        .store
        .read(move |db| {
            Ok(db
                .conversation_messages(&chat_id)?
                .into_iter()
                .map(|message| message.content.id)
                .collect())
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn delegated_native_child_cannot_make_its_requester_depend_on_it() {
    let f = fixture("native").await;
    let parent = root(&f).await;
    let child = delegated(&f, &parent).await;
    assert!(parent.run["nativeParentChatId"].is_null());
    assert_eq!(child.run["nativeParentChatId"], parent.run["chatId"]);
    assert_eq!(child.run["nativeParentAccess"], "delegation");
    assert!(allowed(&f, &parent).await);
    assert!(allowed(&f, &child).await);

    let message = id();
    let response = send(&f, &child, &parent, &message).await;
    let saved_parent = f
        .service
        .store
        .run(text(&parent.run, "chatId"))
        .await
        .unwrap();
    assert!(
        saved_parent["nativeParentChatId"].is_null(),
        "A child's directing call must not commit a native parent cycle"
    );
    assert_eq!(response["result"]["isError"], true, "{response}");
    let saved_chat = f
        .service
        .conversation_boundary(text(&parent.chat, "id"))
        .await
        .unwrap();
    assert!(saved_chat["nativeParentChatId"].is_null());
    assert!(!messages(&f, &parent).await.contains(&message));
    assert!(allowed(&f, &parent).await);
    assert!(allowed(&f, &child).await);
}

#[tokio::test]
async fn self_direction_keeps_existing_ancestry_on_either_backend() {
    for backend in ["native", "firecracker"] {
        let f = fixture(backend).await;
        let parent = root(&f).await;
        let child = delegated(&f, &parent).await;
        assert!(parent.run["nativeParentChatId"].is_null());
        assert_eq!(child.run["nativeParentChatId"], parent.run["chatId"]);
        for actor in [&parent, &child] {
            let run_id = text(&actor.run, "chatId");
            let before_run = f.service.store.run(run_id).await.unwrap();
            let before_chat = f
                .service
                .conversation_boundary(text(&actor.chat, "id"))
                .await
                .unwrap();
            let before_messages = messages(&f, actor).await;
            let message = id();
            let response = send(&f, actor, actor, &message).await;
            assert_ne!(response["result"]["isError"], true, "{backend}: {response}");
            let saved_run = f.service.store.run(run_id).await.unwrap();
            let saved_chat = f
                .service
                .conversation_boundary(text(&actor.chat, "id"))
                .await
                .unwrap();
            assert_ne!(saved_run["nativeParentChatId"], run_id);
            for field in [
                "nativePrincipals",
                "nativeAuthorityNodes",
                "nativeParentChatId",
                "nativeParentAccess",
                "nativeProvenanceUnknown",
                "nativePluginGrants",
            ] {
                assert_eq!(saved_run[field], before_run[field], "{backend}: {field}");
                assert_eq!(saved_chat[field], before_chat[field], "{backend}: {field}");
            }
            let saved_messages = messages(&f, actor).await;
            assert_eq!(saved_messages.len(), before_messages.len() + 1);
            assert!(saved_messages.contains(&message));
            assert!(before_messages.iter().all(|id| saved_messages.contains(id)));
        }
    }
}

#[tokio::test]
async fn a_longer_management_chain_cannot_be_closed_into_a_cycle() {
    let f = fixture("native").await;
    let parent = root(&f).await;
    let child = delegated(&f, &parent).await;
    let grandchild = managed(&f, &child).await;
    assert_eq!(grandchild.run["nativeParentChatId"], child.run["chatId"]);
    assert_eq!(grandchild.run["nativeParentAccess"], "installation");
    assert!(allowed(&f, &grandchild).await);
    let before = messages(&f, &parent).await;
    let response = send(&f, &grandchild, &parent, &id()).await;
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert_eq!(messages(&f, &parent).await, before);
    for actor in [&parent, &child, &grandchild] {
        assert!(allowed(&f, actor).await);
    }
}

#[tokio::test]
async fn a_vm_descendant_cannot_poison_its_root_native_provenance() {
    let f = fixture("firecracker").await;
    let parent = root(&f).await;
    let child = managed(&f, &parent).await;
    assert_eq!(child.run["nativeParentChatId"], parent.run["chatId"]);
    let before_parent = f
        .service
        .store
        .run(text(&parent.run, "chatId"))
        .await
        .unwrap();
    let before_chat = f
        .service
        .conversation_boundary(text(&parent.chat, "id"))
        .await
        .unwrap();
    let before_messages = messages(&f, &parent).await;
    let response = send(&f, &child, &parent, &id()).await;
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert!(
        response["result"]
            .to_string()
            .contains("cyclic native authority lineage")
    );
    assert_eq!(
        f.service
            .store
            .run(text(&parent.run, "chatId"))
            .await
            .unwrap(),
        before_parent
    );
    assert_eq!(
        f.service
            .conversation_boundary(text(&parent.chat, "id"))
            .await
            .unwrap(),
        before_chat
    );
    assert_eq!(messages(&f, &parent).await, before_messages);
}

#[tokio::test]
async fn migrating_an_expired_vm_requester_cannot_adopt_its_native_child() {
    let mut f = fixture("auto").await;
    let vm = f.vm_node().await;
    f.agent["access"]["nodes"] = json!([vm["id"], f.node["id"]]);
    f.service
        .store
        .put_agent_fixture(f.agent.clone())
        .await
        .unwrap();
    f.node["nativeAccounts"] = json!([TRUSTED, OTHER]);
    f.service
        .store
        .put_node_fixture(f.node.clone())
        .await
        .unwrap();
    let parent = on_backend(&f, root(&f).await, "firecracker").await;
    let native_agent = f
        .service
        .agent_fixture(
            json!({
                "name": "Native migration reviewer",
                "access": { "backend": "native", "nodes": [f.node["id"]], "installation": true },
            }),
            None,
        )
        .await
        .unwrap();
    let child = managed_as(&f, &parent, text(&native_agent, "id")).await;
    assert_eq!(child.run["nativeParentChatId"], parent.run["chatId"]);
    assert!(allowed(&f, &child).await);

    // Model the normal terminal expiration state without creating/converting a
    // disk. The public migration call below must reject before any conversion.
    let (chat_id, run_id) = (
        text(&parent.chat, "id").to_owned(),
        text(&parent.run, "chatId").to_owned(),
    );
    f.service
        .store
        .transaction(move |db| {
            for mut message in db.messages(&chat_id)? {
                message["status"] = "delivered".into();
                db.put_message(&message)?;
            }
            db.change_run(
                &run_id,
                cairn_installation::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::Succeeded),
                    recovery_pending: Some(false),
                    resume_available: Some(false),
                    placement: Some(Box::new(PlacementChanges {
                        node_id: Some(None),
                        ..Default::default()
                    })),
                    boundary: Some(json!({
                        "environmentExpired": true,
                        "environmentExpiredAt": now(),
                        "isolated": false,
                    })),
                    ..Default::default()
                },
            )?;
            db.save_checkpoint_boundary(&run_id, &json!({ "completed": true }))?;
            db.revoke_mcp_run(&run_id)?;
            let mut chat = db.conversation_boundary(&chat_id)?.unwrap();
            chat["environmentExpired"] = true.into();
            chat["environmentExpiredAt"] = now().into();
            chat["paused"] = true.into();
            db.save_conversation_boundary(&chat)?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(allowed(&f, &child).await);
    let before_run = f
        .service
        .store
        .run(text(&parent.run, "chatId"))
        .await
        .unwrap();
    let before_chat = f
        .service
        .conversation_boundary(text(&parent.chat, "id"))
        .await
        .unwrap();
    let before_checkpoint = f
        .service
        .store
        .checkpoint_boundary(text(&parent.run, "chatId"))
        .await
        .unwrap();
    let before_messages = messages(&f, &parent).await;
    let response = delegated_call(
        &f,
        &child.configuration,
        "migrate_chat_backend",
        json!({
            "chatId": parent.chat["id"],
            "nodeId": f.node["id"],
            "backend": "native",
            "confirm": true,
        }),
    )
    .await;
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert!(
        response["result"]
            .to_string()
            .contains("cyclic native authority lineage")
    );
    assert_eq!(
        f.service
            .store
            .run(text(&parent.run, "chatId"))
            .await
            .unwrap(),
        before_run
    );
    assert_eq!(
        f.service
            .conversation_boundary(text(&parent.chat, "id"))
            .await
            .unwrap(),
        before_chat
    );
    assert_eq!(
        f.service
            .store
            .checkpoint_boundary(text(&parent.run, "chatId"))
            .await
            .unwrap(),
        before_checkpoint
    );
    assert_eq!(messages(&f, &parent).await, before_messages);
    assert!(allowed(&f, &child).await);

    // A verified installation owner can still explicitly adopt this expired
    // environment; that operation never acquires the child's reverse edge.
    let (status, result) = f
        .owner_call(
            "POST",
            &format!(
                "/api/nodes/placement/{}/backend-migration",
                text(&parent.run, "chatId")
            ),
            json!({ "nodeId": f.node["id"], "backend": "native", "confirm": true }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let adopted = f
        .service
        .store
        .run(text(&parent.run, "chatId"))
        .await
        .unwrap();
    assert!(adopted["nativeParentChatId"].is_null());
    assert_eq!(adopted["nativePrincipals"], json!([OTHER]));
    assert_eq!(adopted["snapshot"]["agent"]["access"]["backend"], "native");
    assert!(allowed(&f, &child).await);
}

#[tokio::test]
async fn fresh_environment_cannot_reserve_or_materialize_after_a_back_edge() {
    for destination_backend in ["firecracker", "native"] {
        let mut f = fixture("auto").await;
        let vm = f.vm_node().await;
        f.agent["access"]["nodes"] = json!([f.node["id"], vm["id"]]);
        f.service
            .store
            .put_agent_fixture(f.agent.clone())
            .await
            .unwrap();
        let source_backend = if destination_backend == "native" {
            "firecracker"
        } else {
            "native"
        };
        let source = on_backend(&f, root(&f).await, source_backend).await;
        let director = on_backend(&f, root(&f).await, "firecracker").await;
        let descendant = on_backend(&f, managed(&f, &source).await, "firecracker").await;
        assert_eq!(descendant.run["nativeParentChatId"], source.run["chatId"]);
        let (_origin, destination) = if destination_backend == "native" {
            (&vm, &f.node)
        } else {
            (&f.node, &vm)
        };
        let _point = json!({ "id": id(), "runId": source.run["chatId"], "destination": "s3" });
        let mut snapshot = source.run["snapshot"].clone();
        snapshot["agent"]["access"]["backend"] = destination_backend.into();
        let grant = json!({
            "nativePrincipals": director.run["nativePrincipals"],
            "nativeAuthorityNodes": director.run["nativeAuthorityNodes"],
            "nativeParentChatId": director.run["chatId"],
            "nativeParentAccess": "installation",
            "nativeProvenanceUnknown": false,
            "nativePluginGrants": [],
        });
        let mut candidate = f
            .service
            .store
            .run(text(&source.run, "chatId"))
            .await
            .unwrap();
        candidate["snapshot"] = snapshot;
        for (field, value) in grant.as_object().unwrap() {
            candidate[field] = value.clone();
        }
        candidate["nodeId"] = destination["id"].clone();
        candidate["targetNodeId"] = destination["id"].clone();
        candidate["pinnedNodeId"] = Value::Null;
        candidate["preferredNodeId"] = Value::Null;
        candidate["requiredRuntime"] = destination["runtimeId"].clone();

        let saved = candidate.clone();
        f.service
            .store
            .transaction(move |db| {
                db.change_run(
                    text(&saved, "chatId"),
                    cairn_installation::runs::RunChanges {
                        snapshot: Some(serde_json::from_value(saved["snapshot"].clone())?),
                        placement: Some(Box::new(PlacementChanges {
                            node_id: Some(saved["nodeId"].as_str().map(str::to_owned)),
                            ..Default::default()
                        })),
                        ..Default::default()
                    },
                )?;
                let mut lineage = json!({});
                for key in [
                    "nativePrincipals",
                    "nativeAuthorityNodes",
                    "nativeParentChatId",
                    "nativeParentAccess",
                    "nativeProvenanceUnknown",
                    "nativePluginGrants",
                ] {
                    lineage[key] = saved[key].clone();
                }
                db.update_run_boundary(text(&saved, "chatId"), &lineage)
            })
            .await
            .unwrap();
        // Exercise admission, materialization and disk reads for a fresh environment.
        // No controller or disk is started by these metadata calls.
        let held = id();
        placement::reserve(&f.service, &candidate, &held)
            .await
            .unwrap();
        // Model a legacy/corrupted ancestry change after admission. Current
        // directing operations correctly refuse to commit this back edge.
        f.service
            .store
            .update_run_boundary_fixture(
                text(&director.run, "chatId"),
                json!({ "nativeParentChatId": descendant.run["chatId"], "nativeParentAccess": "installation" }),
            )
            .await
            .unwrap();

        let changed = f
            .service
            .store
            .run(text(&director.run, "chatId"))
            .await
            .unwrap();
        assert_eq!(changed["nativeParentChatId"], descendant.run["chatId"]);
        let attempts_before = f.service.store.attempts().await.unwrap();
        let volumes_before = f.service.store.list("node-volumes").await.unwrap();
        let rejected = id();
        let reserve_error = placement::reserve(&f.service, &candidate, &rejected)
            .await
            .unwrap_err();
        assert!(
            reserve_error
                .message
                .contains("cyclic native authority lineage")
        );
        let materialize_error = placement::materialize(&f.service, &held).await.unwrap_err();
        assert!(
            materialize_error
                .message
                .contains("cyclic native authority lineage")
        );
        assert_eq!(f.service.store.attempts().await.unwrap(), attempts_before);
        assert_eq!(
            f.service.store.list("node-volumes").await.unwrap(),
            volumes_before
        );
        let held_state = f.service.store.attempt(&held).await.unwrap().unwrap();
        assert!(!held_state.disk_materialized);
        assert!(f.service.store.attempt(&rejected).await.unwrap().is_none());
        placement::release(&f.service, &held).await.unwrap();
    }
}

#[tokio::test]
async fn concurrent_opposing_directions_commit_only_one_acyclic_effect() {
    let f = fixture("native").await;
    let a = root(&f).await;
    let b = root(&f).await;
    let a_message = id();
    let b_message = id();
    let (a_response, b_response) =
        tokio::join!(send(&f, &a, &b, &a_message), send(&f, &b, &a, &b_message),);
    let a_ok = a_response["result"]["isError"] != true;
    let b_ok = b_response["result"]["isError"] != true;
    assert_ne!(a_ok, b_ok, "Exactly one opposing direction must commit");
    assert_eq!(messages(&f, &b).await.contains(&a_message), a_ok);
    assert_eq!(messages(&f, &a).await.contains(&b_message), b_ok);
    let saved_a = f.service.store.run(text(&a.run, "chatId")).await.unwrap();
    let saved_b = f.service.store.run(text(&b.run, "chatId")).await.unwrap();
    assert_eq!(saved_a["nativeParentChatId"].is_null(), a_ok);
    assert_eq!(saved_b["nativeParentChatId"].is_null(), b_ok);
    assert!(allowed(&f, &a).await);
    assert!(allowed(&f, &b).await);
}

#[tokio::test]
async fn directing_authority_keeps_the_sixteen_scope_depth_bound_on_both_backends() {
    for (backend, task_edges) in [
        ("native", 0),
        ("firecracker", 0),
        ("native", 19),
        ("firecracker", 19),
    ] {
        let f = fixture(backend).await;
        let accepted = root(&f).await;
        let refused = root(&f).await;
        let mut previous = Value::Null;
        let mut last = Value::Null;
        // Interleave tasks between installation edges. One historical edge
        // has no explicit access marker and must still count as installation.
        for index in 0..15 + task_edges {
            let mut run = f.run();
            run["status"] = "running".into();
            run["nativeParentChatId"] = previous;
            if (7..7 + task_edges).contains(&index) {
                run["nativeParentAccess"] = "delegation".into();
            } else if task_edges == 0 || index != 2 {
                run["nativeParentAccess"] = "installation".into();
            }
            add_conversation_run_fixture(&f.service.store, &mut run).await;
            previous = run["chatId"].clone();
            last = run;
        }
        let configuration = f
            .service
            .mcps
            .run_configuration(&f.service, &last)
            .await
            .unwrap();
        let caller = Actor {
            chat: Value::Null,
            run: last,
            configuration,
        };
        let created = create_as(&f, &caller, text(&f.agent, "id")).await;
        assert_ne!(created["result"]["isError"], true, "{backend}: {created}");

        let response = send(&f, &caller, &accepted, &id()).await;
        assert_ne!(response["result"]["isError"], true, "{backend}: {response}");
        let saved = f
            .service
            .store
            .run(text(&accepted.run, "chatId"))
            .await
            .unwrap();
        assert_eq!(saved["nativeParentChatId"], caller.run["chatId"]);
        if backend == "native" {
            assert!(allowed(&f, &accepted).await);
        }

        let mut extra = f.run();
        extra["status"] = "running".into();
        extra["nativeParentChatId"] = caller.run["chatId"].clone();
        extra["nativeParentAccess"] = "installation".into();
        add_conversation_run_fixture(&f.service.store, &mut extra).await;
        let configuration = f
            .service
            .mcps
            .run_configuration(&f.service, &extra)
            .await
            .unwrap();
        let over_limit = Actor {
            chat: f
                .service
                .conversation_boundary(text(&extra, "chatId"))
                .await
                .unwrap(),
            run: extra,
            configuration,
        };
        let before = f
            .service
            .store
            .run(text(&refused.run, "chatId"))
            .await
            .unwrap();
        let before_messages = messages(&f, &refused).await;
        let created = create_as(&f, &over_limit, text(&f.agent, "id")).await;
        assert_eq!(created["result"]["isError"], true, "{backend}: {created}");

        let response = send(&f, &over_limit, &refused, &id()).await;
        assert_eq!(response["result"]["isError"], true, "{backend}: {response}");
        assert_eq!(
            f.service
                .store
                .run(text(&refused.run, "chatId"))
                .await
                .unwrap(),
            before
        );
        assert_eq!(messages(&f, &refused).await, before_messages);

        let (status, empty) = f
            .call(
                &f.trusted,
                "POST",
                "/api/chats",
                json!({ "agentId": f.agent["id"] }),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        let response = delegated_call(
            &f,
            &over_limit.configuration,
            "send_chat_message",
            json!({
                "chatId": empty["id"],
                "message": { "id": id(), "text": "First turn" },
            }),
        )
        .await;
        assert_eq!(response["result"]["isError"], true, "{backend}: {response}");
        let chat_id = text(&empty, "id").to_owned();
        assert!(
            f.service
                .store
                .read(move |db| Ok(db.conversation_messages(&chat_id)?.is_empty()))
                .await
                .unwrap()
        );

        // Task delegation remains available at the installation boundary.
        // Directing even that same child through management still costs a scope.
        let task = delegated(&f, &over_limit).await;
        let response = send(&f, &over_limit, &task, &id()).await;
        assert_eq!(response["result"]["isError"], true, "{backend}: {response}");

        if backend == "firecracker" {
            check_mixed_vm_depth(&f, &refused, &over_limit).await;
        }
    }
}

async fn check_mixed_vm_depth(f: &Fixture, shallow: &Actor, deep: &Actor) {
    // The target keeps its shallow parent. The caller must pass its own check.
    let task = delegated(f, shallow).await;
    let before = messages(f, &task).await;
    let response = send(f, deep, &task, &id()).await;
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert_eq!(messages(f, &task).await, before);
    let saved = f
        .service
        .store
        .run(text(&task.run, "chatId"))
        .await
        .unwrap();
    assert_eq!(saved["nativeParentChatId"], shallow.run["chatId"]);
    assert_eq!(saved["nativeProvenanceUnknown"], false);

    // In-budget mixed direction is allowed, but losing native authority
    // must not erase the existing chain for subsequent VM management.
    let response = send(f, shallow, deep, &id()).await;
    assert_ne!(response["result"]["isError"], true, "{response}");
    let saved = f
        .service
        .store
        .run(text(&deep.run, "chatId"))
        .await
        .unwrap();
    assert_eq!(saved["nativeProvenanceUnknown"], true);
    let created = create_as(f, deep, text(&f.agent, "id")).await;
    assert_eq!(created["result"]["isError"], true, "{created}");
}

#[tokio::test]
async fn a_rejected_message_rolls_back_an_otherwise_valid_prospective_parent() {
    let f = fixture("native").await;
    let caller = root(&f).await;
    let destination = root(&f).await;
    let before = messages(&f, &destination).await;
    let response = send(&f, &caller, &destination, &before[0]).await;
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert_eq!(messages(&f, &destination).await, before);
    let saved = f
        .service
        .store
        .run(text(&destination.run, "chatId"))
        .await
        .unwrap();
    let chat = f
        .service
        .conversation_boundary(text(&destination.chat, "id"))
        .await
        .unwrap();
    assert!(saved["nativeParentChatId"].is_null());
    assert!(chat["nativeParentChatId"].is_null());
    assert!(allowed(&f, &caller).await);
    assert!(allowed(&f, &destination).await);
}

#[tokio::test]
async fn a_child_cannot_create_a_cycle_when_resuming_its_conversation_origin() {
    let f = fixture("native").await;
    let conversation = saved_native_conversation(&f).await;
    let current = f
        .service
        .store
        .change_run(
            text(&conversation, "chatId"),
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
        )
        .await
        .unwrap();
    let run = f.service.store.run(&current.chat_id).await.unwrap();
    let configuration = f
        .service
        .mcps
        .run_configuration(&f.service, &run)
        .await
        .unwrap();
    let origin = Actor {
        chat: f
            .service
            .conversation_boundary(text(&run, "chatId"))
            .await
            .unwrap(),
        run,
        configuration,
    };
    let child = managed(&f, &origin).await;
    f.service
        .store
        .change_run(
            text(&conversation, "chatId"),
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Failed),
        )
        .await
        .unwrap();
    let before = f
        .service
        .store
        .run(text(&conversation, "chatId"))
        .await
        .unwrap();
    assert!(allowed(&f, &child).await);
    let response = delegated_call(
        &f,
        &child.configuration,
        "resume_chat",
        json!({ "chatId": conversation["chatId"] }),
    )
    .await;
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert!(
        response["result"]
            .to_string()
            .contains("cyclic native authority lineage"),
        "The native grant check must reject this resume before its effect: {response}"
    );
    assert_eq!(
        f.service
            .store
            .run(text(&conversation, "chatId"))
            .await
            .unwrap(),
        before
    );
    assert!(allowed(&f, &child).await);
}

#[tokio::test]
async fn equivalent_parent_directions_and_task_reports_preserve_revocation() {
    let f = fixture("native").await;
    let parent = root(&f).await;
    let child = delegated(&f, &parent).await;
    for _ in 0..2 {
        let response = send(&f, &parent, &child, &id()).await;
        assert_ne!(response["result"]["isError"], true, "{response}");
    }
    let saved = f
        .service
        .store
        .run(text(&child.run, "chatId"))
        .await
        .unwrap();
    assert_eq!(saved["nativeParentChatId"], parent.run["chatId"]);
    assert_eq!(saved["nativeParentAccess"], "delegation");
    assert!(allowed(&f, &child).await);
    f.service
        .store
        .change_run(
            text(&child.run, "chatId"),
            cairn_installation::runs::RunChanges {
                summary: Some("Independent review report".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let report = cairn_installation::delegation::status(
        &f.service,
        text(&parent.configuration["env"], "CAIRN_MCP_RUN_TOKEN"),
        &json!({ "chatId": child.chat["id"] }),
    )
    .await
    .unwrap();
    assert_eq!(report["tasks"][0]["report"], "Independent review report");
    let saved_parent = f
        .service
        .store
        .run(text(&parent.run, "chatId"))
        .await
        .unwrap();
    assert!(saved_parent["nativeParentChatId"].is_null());

    let mut revoked = f.agent.clone();
    revoked["access"]["delegation"] = false.into();
    f.service.store.put_agent_fixture(revoked).await.unwrap();
    assert!(!allowed(&f, &child).await);
    f.service
        .store
        .put_agent_fixture(f.agent.clone())
        .await
        .unwrap();
    assert!(allowed(&f, &child).await);
    f.service
        .store
        .change_run(
            text(&parent.run, "chatId"),
            cairn_installation::runs::RunChanges::cancel_requested_at(Some(now())),
        )
        .await
        .unwrap();
    assert!(!allowed(&f, &child).await);
}
