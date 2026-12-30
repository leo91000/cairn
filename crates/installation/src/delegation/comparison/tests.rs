use super::*;
use crate::{
    agent_fixture::StoreAgentFixture,
    capabilities::{ResumeContext, chat_operation},
    common::bearer_for_agent,
    config::now,
    runs::RunChanges,
};
use cairn_contracts::RunStatus;
use comparison_base::tests::Fixture;
use std::collections::HashSet;

async fn call(s: &Arc<Service>, name: &str, args: Value) -> Result<Value> {
    if matches!(name, "preview_model_comparison" | "start_model_comparison") {
        let path = if name == "preview_model_comparison" {
            "/api/chats/comparison/preview"
        } else {
            "/api/chats/comparison"
        };
        return Box::pin(crate::api::dispatch(
            s,
            &crate::http::Input {
                method: "POST".into(),
                path: path.into(),
                query: std::collections::HashMap::new(),
                headers: axum::http::HeaderMap::new(),
                body: args,
                identity: Some(crate::auth::InstallationIdentity::trusted(
                    crate::auth::InstallationRole::Owner,
                    "owner",
                )),
            },
        ))
        .await;
    }
    Box::pin(chat_operation(name).unwrap().invoke(
        s,
        args,
        ResumeContext::Human("owner".into()),
        None,
    ))
    .await
}

async fn request(f: &Fixture) -> Value {
    let mut args = json!({
        "agentId": f.agent["id"],
        "projectId": f.project.id,
        "candidates": [
            {"provider": "codex", "model": "gpt-5.4"},
            {"provider": "claude", "model": "claude-sonnet-5"},
        ],
    });
    let base = call(&f.s, "preview_model_comparison", args.clone())
        .await
        .unwrap();
    assert_eq!(base["branch"], "main");
    args["revision"] = base["revision"].clone();
    args["requestId"] = id().into();
    args["task"] = "Fix formatting".into();
    args["tests"] = json!(["git diff --check"]);
    args["maxConcurrentTasks"] = 1.into();
    args
}

async fn launch(f: &Fixture) -> Value {
    call(&f.s, "start_model_comparison", request(f).await)
        .await
        .unwrap()
}

fn candidates(view: &Value) -> [String; 2] {
    [0, 1].map(|i| text(&view["candidates"][i], "chatId").to_owned())
}

async fn read(s: &Arc<Service>, parent: &Value) -> Value {
    call(s, "get_model_comparison", json!({"chatId":parent}))
        .await
        .unwrap()
}

async fn finish(s: &Service, chat: &str, status: RunStatus, reply: &str) {
    let run = s.store.run(chat).await.unwrap();
    s.store
        .change_run(chat, RunChanges::status(RunStatus::Running))
        .await
        .unwrap();
    s.chat_acknowledge(chat, text(&run["chatExecution"], "messageId"))
        .await
        .unwrap();
    {
        let chat = chat.to_owned();
        let message = text(&run["chatExecution"], "messageId").to_owned();
        s.store
            .transaction(move |db| delivered(db, &chat, &message))
            .await
            .unwrap();
    }
    s.store
        .save_checkpoint_boundary(chat, json!({ "workspaceInitialized": true }))
        .await
        .unwrap();
    s.store
        .change_run(
            chat,
            RunChanges {
                session_id: Some(Some(format!("session-{chat}"))),
                summary: Some(reply.to_owned()),
                started_at: Some(Some(now() - 450)),
                recovery_pending: Some(false),
                ..RunChanges::finished(status, now())
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn comparison_rejects_acp_profiles_and_candidates_before_launch() {
    let f = Fixture::new("local").await;
    let input = request(&f).await;
    let mut incompatible = input.clone();
    incompatible["candidates"][1]["provider"] = "acp".into();
    let failure = call(&f.s, "start_model_comparison", incompatible)
        .await
        .unwrap_err();
    assert_eq!(failure.status, 400);

    let mut profile = f.agent.clone();
    profile["provider"] = "acp".into();
    let engine_choices =
        serde_json::from_value::<Vec<ComparisonCandidate>>(input["candidates"].clone()).unwrap();
    f.s.store
        .read(move |db| {
            assert_eq!(
                validate(db, &profile, &engine_choices).unwrap_err().status,
                400
            );
            Ok(())
        })
        .await
        .unwrap();
    assert!(f.s.chat_list().await.unwrap().is_empty());
}

#[tokio::test]
async fn comparison_rejects_sensitive_tasks_and_checks_before_creating_conversations() {
    let f = Fixture::new("local").await;
    let input = request(&f).await;
    let mut task = input.clone();
    task["task"] = "Fix MY_SECRET=synthetic-password".into();
    let mut tests = input.clone();
    tests["tests"] = json!(["true", "MY_SECRET=synthetic-password cargo test"]);
    for args in [task, tests] {
        let error = call(&f.s, "start_model_comparison", args)
            .await
            .unwrap_err();
        assert_eq!(error.code.as_deref(), Some("sensitive_text"));
        assert!(!error.message.contains("synthetic"));
    }
    assert!(f.s.chat_list().await.unwrap().is_empty());
    call(&f.s, "start_model_comparison", input).await.unwrap();
    assert_eq!(f.s.chat_list().await.unwrap().len(), 3);
}

#[tokio::test]
async fn one_receipt_two_tasks_one_slot_and_no_parent_turn() {
    let f = Fixture::new("local").await;
    let args = request(&f).await;
    let (a, b) = tokio::join!(
        Box::pin(call(&f.s, "start_model_comparison", args.clone())),
        Box::pin(call(&f.s, "start_model_comparison", args.clone())),
    );
    let started = a.unwrap();
    assert_eq!(started, b.unwrap());
    let mut equivalent = args.clone();
    equivalent["requestId"] = text(&args, "requestId").to_ascii_uppercase().into();
    assert_eq!(
        started,
        call(&f.s, "start_model_comparison", equivalent)
            .await
            .unwrap()
    );
    let parent = text(&started, "chatId").to_owned();
    let [a, b] = candidates(&started);
    let s = &f.s;
    assert_eq!(s.chat_list().await.unwrap().len(), 3);
    assert_eq!(s.chat_detail(&parent).await.unwrap()["isComparison"], true);
    assert_eq!(
        s.chat_send(&parent, json!({ "id": id(), "text": "Third trial" }))
            .await
            .unwrap_err()
            .status,
        409
    );
    let mut changed = args;
    changed["tests"] = json!(["true"]);
    assert_eq!(
        call(s, "start_model_comparison", changed)
            .await
            .unwrap_err()
            .status,
        409
    );

    s.chat_tick(&HashSet::new()).await.unwrap();
    for child in [&a, &b] {
        crate::chat_titles::enqueue(s, child).await.unwrap();
    }
    let queued = read(s, &json!(parent)).await;
    assert!(queued["candidates"][0]["observedProvider"].is_null());
    s.store
        .read(move |db| {
            assert!(db.run(&parent)?.is_none());
            for child in [&a, &b] {
                assert!(db.kv(&crate::chat_titles::keys(child)[0])?.is_none());
            }
            assert_eq!(db.delegated_conversations(&parent)?.len(), 2);
            let first = db.conversation_messages(&a)?;
            let second = db.conversation_messages(&b)?;
            assert_eq!(first[0].text, second[0].text);
            assert!(first[0].text.contains("git diff --check"));
            assert!(!tree::can_launch(db, &b, &HashSet::from([a.clone()]))?);
            assert!(tree::can_launch(db, &b, &HashSet::new())?);
            assert_eq!(db.kv(&tree::key(&parent))?.unwrap()["limit"], 1);
            assert_eq!(db.run(&a)?.unwrap()["snapshot"]["delegation"], "comparison");
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn partial_preparation_failure_retries_one_child_stop_fences_the_tree() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, b] = candidates(&started);
    let parent = &started["chatId"];
    let failed = a.clone();
    f.s.store
        .transaction(move |db| {
            chats::pause_in(db, &failed, true)?;
            let (parent, record, index) = candidate(
                db,
                &db.conversation(&failed)?
                    .unwrap()
                    .requested_by
                    .unwrap()
                    .chat_id,
                &failed,
            )?;
            assert_eq!(result(db, &parent, &record, index)?.state, "paused");
            db.set(&format!("chat-error:{failed}"), &json!("No capacity"), None)?;
            Ok(())
        })
        .await
        .unwrap();
    let held = f.s.chat_detail(&a).await.unwrap();
    assert!(held["comparisonTaskId"].is_string());
    assert_eq!(held["comparisonTaskId"], held["messages"][0]["id"]);
    let partial = read(&f.s, parent).await;
    assert_eq!(partial["candidates"][0]["state"], "failed");
    assert_eq!(partial["candidates"][0]["canRetry"], true);
    let update = |action: &str, id: Option<&str>| {
        call(
            &f.s,
            "update_model_comparison",
            json!({
                "chatId": parent,
                "action": action,
                "requestId": (action == "retry").then(crate::config::id),
                "candidateId": id,
            }),
        )
    };
    assert!(update("retry", Some(&b)).await.is_err());
    let retried = update("retry", Some(&a)).await.unwrap();
    assert_eq!(retried, started);
    let stopped = update("stop", Some(&a)).await.unwrap();
    assert_eq!(stopped["candidates"][0]["state"], "stopped");
    assert_eq!(stopped["candidates"][1]["state"], "queued");
    let stopped = update("stop", None).await.unwrap();
    assert_eq!(stopped["stopped"], true);
    assert_eq!(stopped["candidates"][1]["state"], "stopped");
    assert!(update("retry", Some(&a)).await.is_err());
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    assert!(f.s.store.run(&a).await.is_err());
    assert!(f.s.store.run(&b).await.is_err());
    // Directly resuming a child must expose its stop control again.
    f.s.store
        .transaction(move |db| chats::pause_in(db, &b, false))
        .await
        .unwrap();
    let resumed = read(&f.s, parent).await;
    assert_eq!(resumed["stopped"], false);
    assert_eq!(resumed["candidates"][1]["state"], "queued");
}

#[tokio::test]
async fn preparation_failure_after_a_cancelled_turn_can_retry_the_fresh_input() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, b] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    finish(&f.s, &a, RunStatus::Cancelled, "").await;
    let chat = a.clone();
    let message = id();
    let fresh = message.clone();
    f.s.store
        .transaction(move |db| {
            chats::pause_in(db, &b, true)?;
            db.change_run(&chat, RunChanges::finished(RunStatus::Cancelled, now() - 1))?;
            let input = chats::parse_message(json!({"id": fresh, "text": "Updated task"}))?;
            chats::send(db, &chat, input, None, &Origin::Human("owner".into()))?;
            chats::pause_in(db, &chat, false)?;
            // The scheduler settles the cancelled turn before it prepares new input.
            chats::settle_turn(db, &chat, &db.run(&chat)?.unwrap())?;
            db.set(
                &format!("chat-error:{chat}"),
                &json!({"message":"No capacity", "at":now()}),
                None,
            )?;
            chats::pause_in(db, &chat, true)?;
            Ok(())
        })
        .await
        .unwrap();
    let view = read(&f.s, &started["chatId"]).await;
    assert_eq!(view["candidates"][0]["error"], "No capacity");
    assert_eq!(view["candidates"][0]["state"], "failed");
    assert_eq!(view["candidates"][0]["canRetry"], true);
    let retried = call(
        &f.s,
        "update_model_comparison",
        json!({
            "chatId": started["chatId"],
            "candidateId": a,
            "action": "retry",
            "requestId": id(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(retried["candidates"][0]["state"], "queued");
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    let run = f.s.store.run(&a).await.unwrap();
    assert_eq!(run["chatExecution"]["messageId"], message);
}

#[tokio::test]
async fn resuming_only_the_stopped_turn_exposes_new_questions_and_failures() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let parent = &started["chatId"];
    let [a, b] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    for (chat, status) in [(&a, RunStatus::Succeeded), (&b, RunStatus::Failed)] {
        finish(&f.s, chat, RunStatus::Failed, "").await;
        call(
            &f.s,
            "update_model_comparison",
            json!({"chatId":parent, "candidateId":chat, "action":"stop"}),
        )
        .await
        .unwrap();
        call(&f.s, "resume_chat", json!({"chatId":chat}))
            .await
            .unwrap();
        f.s.store
            .change_run(chat, RunChanges::finished(status, now()))
            .await
            .unwrap();
    }

    f.s.store
        .transaction(move |db| {
            db.save_question(&serde_json::from_value(json!({
                "id": id(),
                "chatId": a,
                "runId": a,
                "status": "pending",
                "blocking": true,
                "fields": [{"id":"field","title":"Question"}],
            }))?)?;
            Ok(())
        })
        .await
        .unwrap();
    let view = read(&f.s, parent).await;
    assert_eq!(view["candidates"][0]["queuePaused"], true);
    assert_eq!(view["candidates"][0]["state"], "question");
    assert_eq!(view["candidates"][1]["queuePaused"], true);
    assert_eq!(view["candidates"][1]["state"], "failed");
    assert_eq!(view["candidates"][1]["canRetry"], true);
}

#[tokio::test]
async fn answering_after_stop_admits_a_fresh_turn_without_releasing_the_queue() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let parent = &started["chatId"];
    let [a, b] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    let question = |key: &str| {
        json!({
            "id": key,
            "blocking": true,
            "fields": [{"id":"field","title":"Question"}],
        })
    };
    for (chat, status) in [(&a, RunStatus::Succeeded), (&b, RunStatus::Failed)] {
        finish(&f.s, chat, RunStatus::Succeeded, "").await;
        let question_id = crate::auth::hex_digest(chat);
        f.s.question_receive(chat, question(&question_id))
            .await
            .unwrap();
        call(
            &f.s,
            "update_model_comparison",
            json!({"chatId":parent, "candidateId":chat, "action":"stop"}),
        )
        .await
        .unwrap();
        let answer = id();
        f.s.question_answer(
            chat,
            &question_id,
            json!({
                "id": answer,
                "answers": {"field":{"selected": [], "comment": "Continue"}},
            }),
        )
        .await
        .unwrap();
        f.s.chat_tick(&HashSet::new()).await.unwrap();
        let run = f.s.store.run(chat).await.unwrap();
        assert_eq!(run["chatExecution"]["messageId"], answer);
        finish(&f.s, chat, status, "").await;
    }
    f.s.question_receive(&a, question(&crate::auth::hex_digest(&id())))
        .await
        .unwrap();

    let view = read(&f.s, parent).await;
    assert_eq!(view["candidates"][0]["queuePaused"], true);
    assert_eq!(view["candidates"][0]["state"], "question");
    assert_eq!(view["candidates"][1]["queuePaused"], true);
    assert_eq!(view["candidates"][1]["state"], "failed");
    assert_eq!(view["candidates"][1]["canRetry"], true);
}

fn report() -> Value {
    json!({
        "summary": "Formatted the source",
        "tests": [{ "command": "git diff --check", "status": "skipped" }],
        "files": ["src/main.rs"],
        "changedTests": true,
        "added": 1,
        "removed": 2,
    })
}

#[test]
fn report_paths_use_the_same_relative_git_syntax_on_every_node() {
    let plan = ["git diff --check".to_owned()];
    let mut data = report();
    for path in [
        r"C:\checkout\src\main.rs",
        "c:/checkout/src/main.rs",
        "./C:/file",
        "D:file",
        r"\\server\share\file",
        r"..\outside.rs",
        r"src\main.rs",
        "src/../file",
        "/absolute",
    ] {
        data["files"] = json!([path]);
        assert!(parse_report(&data.to_string(), &plan).is_none(), "{path}");
    }

    data["files"] = json!(["./src/main.rs", "src/main.rs", "src//./main.rs"]);
    let parsed = parse_report(&data.to_string(), &plan).unwrap();
    assert_eq!(parsed.files, ["src/main.rs"]);
}

#[test]
fn positional_reports_and_test_entries_are_invalid() {
    let plan = ["git diff --check".to_owned()];
    let positional = json!(["Done", report()["tests"], false, [], 0, 0]);
    assert!(parse_report(&positional.to_string(), &plan).is_none());

    let mut nested = report();
    nested["tests"] = json!([["git diff --check", "passed"]]);
    assert!(parse_report(&nested.to_string(), &plan).is_none());
}

#[tokio::test]
async fn only_matching_reports_count_and_selection_freezes_the_result() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let parent = &started["chatId"];
    let [a, b] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    let mut duplicate = report();
    duplicate["files"] = json!(["./shared", "left", "shared", "left", "././left"]);
    finish(&f.s, &a, RunStatus::Succeeded, &duplicate.to_string()).await;
    f.s.store
        .change_run(
            &a,
            RunChanges {
                boundary: Some(json!({
                    "usage": {"threadTokens":12345},
                    "contextUsage":{"contextTokens":1200,"estimated":false},
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut altered = report();
    altered["tests"][0]["command"] = "true".into();
    finish(&f.s, &b, RunStatus::Succeeded, &altered.to_string()).await;
    let view = read(&f.s, parent).await;
    let first = &view["candidates"][0];
    assert_eq!(first["state"], "complete");
    assert_eq!(first["files"], json!(["shared", "left"]));
    assert_eq!(first["tests"], json!(["skipped"]));
    assert_eq!(first["changedTests"], true);
    assert_eq!(first["observedProvider"], "codex");
    assert_eq!(first["tokens"], 12345);
    assert!(view["candidates"][1]["tokens"].is_null());
    assert_eq!(view["candidates"][1]["state"], "invalid");
    assert_eq!(view["candidates"][1]["tests"], json!([]));
    assert_eq!(view["candidates"][1]["canChoose"], true);
    f.s.store.delete_checkpoint(&b).await.unwrap();
    assert_eq!(
        read(&f.s, parent).await["candidates"][1]["canChoose"],
        false
    );

    let choose = |candidate: &str| {
        call(
            &f.s,
            "update_model_comparison",
            json!({
                "chatId": parent,
                "action": "choose",
                "candidateId": candidate,
            }),
        )
    };
    let before = f.s.chat_detail(&a).await.unwrap();
    assert_eq!(before["isComparisonTrial"], true);
    assert_eq!(choose(&a).await.unwrap()["selectedId"], a);
    let after = f.s.chat_detail(&a).await.unwrap();
    assert!(after["isComparisonTrial"].is_null());
    assert_ne!(before["revision"], after["revision"]);
    assert_eq!(
        f.s.chat_detail(&b).await.unwrap()["isComparisonTrial"],
        true
    );
    assert!(choose(&b).await.is_err());
    assert_eq!(choose(&a).await.unwrap()["selectedId"], a);
    f.s.chat_send(&a, json!({"id": id(), "text":"Continue with this change"}))
        .await
        .unwrap();
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    let next = f.s.store.run(&a).await.unwrap();
    assert_eq!(next["status"], "queued");
    assert_eq!(next["sessionId"], format!("session-{a}"));
    assert_eq!(next["snapshot"]["delegation"], "selected");
    let mut context = next.clone();
    context["isolated"] = true.into();
    let instructions = crate::run_output::prompt(&context, true);
    assert!(instructions.contains("Continue directly with the user"));
    assert!(instructions.contains(crate::delegation::INSTRUCTIONS));
    assert!(!instructions.contains(crate::delegation::DELEGATED_INSTRUCTIONS));
    assert!(!instructions.contains(crate::outcome::DELEGATED_OUTCOME));
    assert_eq!(next["snapshot"]["agent"]["access"]["delegation"], true);
    assert_eq!(
        read(&f.s, parent).await["candidates"][0]["report"],
        report()["summary"]
    );
    f.s.store
        .read(move |db| {
            assert!(!trial(db, &a)?);
            assert!(trial(db, &b)?);
            assert!(db.kv(&result_key(&a))?.is_some());
            let parent = db.conversation(&a)?.unwrap().requested_by.unwrap().chat_id;
            assert!(db.kv(&key(&parent))?.unwrap()["chosen"].is_string());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn missing_report_failed_execution_pending_question_and_deleted_candidate() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let parent = &started["chatId"];
    let [a, b] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    finish(&f.s, &a, RunStatus::Succeeded, "").await;
    finish(&f.s, &b, RunStatus::Failed, "").await;
    let result = read(&f.s, parent).await;
    assert_eq!(result["candidates"][0]["state"], "missing");
    assert_eq!(result["candidates"][1]["state"], "failed");
    f.s.store
        .transaction(move |db| {
            db.save_question(&serde_json::from_value(json!({
                "id": id(),
                "chatId": a,
                "runId": a,
                "status": "pending",
                "blocking": true,
                "fields": [{"id":"field","title":"Question"}],
            }))?)?;
            crate::conversation_lifecycle::delete(db, &b, true)?;
            Ok(())
        })
        .await
        .unwrap();
    let result = read(&f.s, parent).await;
    assert_eq!(result["candidates"][0]["state"], "question");
    assert_eq!(result["candidates"][1]["state"], "deleted");
    assert!(result["candidates"][1]["report"].is_null());
    let stopped = call(
        &f.s,
        "update_model_comparison",
        json!({ "chatId": parent, "action": "stop" }),
    )
    .await
    .unwrap();
    assert_eq!(stopped["stopped"], true);
    assert_eq!(stopped["candidates"][0]["state"], "stopped");
}

const DIGEST: &str = "comparison-fixture";

async fn public_grant(s: &Service, revoke_after_capture: Option<&'static str>) {
    use axum::{Json, Router, routing::post};
    use std::os::unix::fs::PermissionsExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let packs = crate::delegation::snapshot::directory(&s.config);
    let app = Router::new().route(
        "/api/relay/00000000-0000-4000-8000-000000000055/plugin-mcp-authorization",
        post(move |Json(input): Json<Value>| {
            let packs = packs.clone();
            async move {
                let captured =
                    std::fs::read_dir(packs).is_ok_and(|mut files| files.next().is_some());
                let revoked =
                    captured && revoke_after_capture.is_some_and(|scope| input["scope"] == scope);
                Json(input["credentialDigest"] == DIGEST && !revoked)
            }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let directory = s.config.data_dir.join("installation-relay");
    std::fs::create_dir_all(&directory).unwrap();
    let identity = directory.join("identity.json");
    std::fs::write(
        &identity,
        json!({
            "origin": format!("http://{address}"),
            "installationId": "00000000-0000-4000-8000-000000000055",
            "token": "fixture-only",
        })
        .to_string(),
    )
    .unwrap();
    std::fs::set_permissions(identity, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[tokio::test]
async fn losing_any_public_scope_during_capture_prevents_publication() {
    for revoked in ["manage", "run", "read"] {
        let f = Fixture::new("local").await;
        let args = request(&f).await;
        public_grant(&f.s, Some(revoked)).await;
        let error = Box::pin(crate::mcp_server::operation(
            &f.s,
            ResumeContext::Public(
                vec!["manage".into(), "run".into(), "read".into()],
                Some(DIGEST.into()),
            ),
            "start_model_comparison",
            args,
        ))
        .await
        .unwrap_err();
        assert_eq!(error.status, 403);
        assert!(error.message.contains("revoked"));
        assert!(f.s.chat_list().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn both_mcp_chat_views_reflect_trial_eligibility_after_selection() {
    let f = Fixture::new("local").await;
    let pair = launch(&f).await;
    let [first, second] = candidates(&pair);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    finish(&f.s, &first, RunStatus::Succeeded, &report().to_string()).await;
    public_grant(&f.s, None).await;
    let agent =
        f.s.store
            .put_agent_fixture(json!({
                "id": id(),
                "access": { "installation": true },
            }))
            .await
            .unwrap();
    let bearer = bearer_for_agent(&f.s, text(&agent, "id"), "Inspect trials").await;

    for chosen in [false, true] {
        if chosen {
            call(
                &f.s,
                "update_model_comparison",
                json!({
                    "chatId": pair["chatId"],
                    "candidateId": first,
                    "action": "choose",
                }),
            )
            .await
            .unwrap();
        }
        for public in [true, false] {
            let read_chat = async |name: &'static str, args: Value| {
                if public {
                    Box::pin(crate::mcp_server::operation(
                        &f.s,
                        ResumeContext::Public(vec!["read".into()], Some(DIGEST.into())),
                        name,
                        args,
                    ))
                    .await
                    .unwrap()
                } else {
                    Box::pin(crate::installation_mcp::operation(
                        &f.s, &bearer, name, args,
                    ))
                    .await
                    .unwrap()
                }
            };
            let page = read_chat("list_chats", json!({})).await;
            for child in [&first, &second] {
                let item = page["chats"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|chat| text(chat, "id") == child)
                    .unwrap();
                let detail = read_chat("get_chat", json!({"chatId": child})).await;
                let expected = if chosen && child == &first {
                    Value::Null
                } else {
                    true.into()
                };
                assert_eq!(item["isComparisonTrial"], expected);
                assert_eq!(detail["chat"]["isComparisonTrial"], expected);
                let task = &detail["chat"]["comparisonTaskId"];
                if chosen && child == &first {
                    assert!(task.is_null());
                } else {
                    assert!(task.is_string());
                    assert_eq!(
                        task,
                        &f.s.chat_detail(child).await.unwrap()["messages"][0]["id"]
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn tools_share_the_same_result_and_recheck_grants() {
    let f = Fixture::new("local").await;
    let mut args = request(&f).await;
    public_grant(&f.s, None).await;
    let public = |scope: &str, name: &'static str, args| {
        Box::pin(crate::mcp_server::operation(
            &f.s,
            ResumeContext::Public(
                scope.split_whitespace().map(str::to_owned).collect(),
                Some(DIGEST.into()),
            ),
            name,
            args,
        ))
    };
    assert_eq!(
        public("read", "start_model_comparison", args.clone())
            .await
            .unwrap_err()
            .status,
        403
    );
    for scope in ["manage read", "run read", "manage run"] {
        assert_eq!(
            public(scope, "start_model_comparison", args.clone())
                .await
                .unwrap_err()
                .status,
            403
        );
    }
    args["candidates"][0]["model"] = " gpt-5.4 ".into();
    let started = public("manage run read", "start_model_comparison", args.clone())
        .await
        .unwrap();
    assert_eq!(started["candidates"][0]["requested"]["model"], "gpt-5.4");
    args["candidates"][0]["model"] = "gpt-5.4".into();
    assert_eq!(
        public("manage run read", "start_model_comparison", args.clone())
            .await
            .unwrap(),
        started
    );
    for scope in ["manage read", "run read", "manage run"] {
        assert_eq!(
            public(
                scope,
                "update_model_comparison",
                json!({"chatId":started["chatId"], "action":"stop"})
            )
            .await
            .unwrap_err()
            .status,
            403
        );
    }
    let get = json!({"chatId":started["chatId"]});
    assert_eq!(
        public("read", "get_model_comparison", get.clone())
            .await
            .unwrap(),
        started
    );
    let [first, _] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    finish(&f.s, &first, RunStatus::Succeeded, &report().to_string()).await;
    for (name, input) in [
        ("start_model_comparison", args.clone()),
        (
            "update_model_comparison",
            json!({"chatId":started["chatId"], "action":"stop"}),
        ),
    ] {
        assert_eq!(
            public("manage run", name, input).await.unwrap_err().status,
            403
        );
    }
    let unchanged = read(&f.s, &started["chatId"]).await;
    assert_eq!(unchanged["stopped"], false);
    assert_eq!(unchanged["candidates"][0]["report"], report()["summary"]);
    let caller =
        f.s.store
            .put_agent_fixture(json!({
                "id":id(),
                "access":{"installation":true},
            }))
            .await
            .unwrap();
    let bearer = bearer_for_agent(&f.s, text(&caller, "id"), "Read comparison").await;
    let retrieved = Box::pin(crate::installation_mcp::operation(
        &f.s,
        &bearer,
        "get_model_comparison",
        get.clone(),
    ))
    .await
    .unwrap();
    assert_eq!(retrieved, read(&f.s, &started["chatId"]).await);
    let preview = json!({
        "agentId": args["agentId"],
        "projectId": args["projectId"],
        "candidates": args["candidates"],
    });
    let installed = |name: &'static str, input| {
        Box::pin(crate::installation_mcp::operation(
            &f.s, &bearer, name, input,
        ))
    };
    let base = installed("preview_model_comparison", preview)
        .await
        .unwrap();
    assert_eq!(base["revision"], args["revision"]);
    args["requestId"] = id().into();
    args["maxConcurrentTasks"] = 2.into();
    let pair = installed("start_model_comparison", args).await.unwrap();
    let [left, right] = candidates(&pair);
    f.s.store
        .read(move |db| {
            assert!(tree::can_launch(db, &right, &HashSet::from([left]))?);
            Ok(())
        })
        .await
        .unwrap();
    let stop = json!({"chatId":pair["chatId"],"action":"stop"});
    let stopped = installed("update_model_comparison", stop.clone())
        .await
        .unwrap();
    assert_eq!(stopped["stopped"], true);
    let mut revoked = caller;
    revoked["access"]["installation"] = false.into();
    f.s.store.put_agent_fixture(revoked).await.unwrap();
    assert!(
        Box::pin(crate::installation_mcp::operation(
            &f.s,
            &bearer,
            "get_model_comparison",
            get
        ))
        .await
        .is_err()
    );
    assert!(installed("update_model_comparison", stop).await.is_err());
    let mut revoked = f.agent.clone();
    revoked["access"]["delegation"] = false.into();
    f.s.store.put_agent_fixture(revoked).await.unwrap();
    assert_eq!(
        call(
            &f.s,
            "update_model_comparison",
            json!({
                "chatId": started["chatId"],
                "candidateId": started["candidates"][0]["chatId"],
                "action": "choose",
            })
        )
        .await
        .unwrap_err()
        .status,
        403
    );
}

#[tokio::test]
async fn deleting_an_idle_comparison_requires_confirmation_for_an_open_question() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let parent = text(&started, "chatId").to_owned();
    let [a, b] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    for chat in [&a, &b] {
        finish(&f.s, chat, RunStatus::Succeeded, "").await;
    }
    let trial = a.clone();
    f.s.store
        .transaction(move |db| {
            db.save_question(&serde_json::from_value(json!({
                "id": id(),
                "chatId": trial,
                "runId": trial,
                "status": "pending",
                "blocking": true,
                "fields": [{ "id": "field", "title": "Question" }],
            }))?)
        })
        .await
        .unwrap();

    let deleting = parent.clone();
    let failure =
        f.s.store
            .transaction(move |db| crate::conversation_lifecycle::delete(db, &deleting, false))
            .await
            .unwrap_err();
    assert_eq!(failure.status, 409);
    f.s.store
        .transaction(move |db| {
            assert_eq!(db.pending_question_summary(&a)?.0, 1);
            crate::conversation_lifecycle::delete(db, &parent, true)?;
            assert_eq!(db.pending_question_summary(&a)?.0, 0);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn deleting_parent_releases_trials_without_replaying_generated_input() {
    let f = Fixture::new("local").await;
    let mut args = request(&f).await;
    let started = call(&f.s, "start_model_comparison", args.clone())
        .await
        .unwrap();
    let original = started["chatId"].clone();
    let children = candidates(&started);
    f.s.store
        .transaction(move |db| {
            crate::conversation_lifecycle::delete(db, text(&started, "chatId"), true)?;
            for child in children {
                assert!(!trial(db, &child)?);
                assert!(!db.has_pending_messages(&child)?);
                assert!(db.conversation(&child)?.unwrap().requested_by.is_none());
            }
            Ok(())
        })
        .await
        .unwrap();
    let gone = call(&f.s, "start_model_comparison", args.clone())
        .await
        .unwrap_err();
    assert_eq!(gone.status, 410);
    args["requestId"] = id().into();
    let replacement = call(&f.s, "start_model_comparison", args).await.unwrap();
    assert_ne!(replacement["chatId"], original);
}

#[tokio::test]
async fn trial_input_is_fixed_and_held_for_retry_before_process_launch() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, b] = candidates(&started);
    let chat = a.clone();
    f.s.store
        .transaction(move |db| {
            let first = &db.conversation_messages(&chat)?[0];
            let edit = chats::edit_as(
                db,
                &chat,
                &first.id,
                Some(json!({"text":"Override the test plan"})),
                &Origin::Human("owner".into()),
            );
            assert_eq!(edit.unwrap_err().status, 409);
            Ok(())
        })
        .await
        .unwrap();

    f.s.chat_tick(&HashSet::new()).await.unwrap();
    let before = f.s.store.run(&a).await.unwrap();
    f.s.store
        .change_run(&a, RunChanges::finished(RunStatus::Failed, now()))
        .await
        .unwrap();
    let failed = a.clone();
    f.s.store
        .transaction(move |db| {
            chats::settle_turn(db, &failed, &db.run(&failed)?.unwrap())?;
            assert!(!chats::turn_returned(db, &failed)?);
            assert!(db.has_pending_messages(&failed)?);
            chats::pause_in(db, &b, true)?;
            Ok(())
        })
        .await
        .unwrap();
    let parent = &started["chatId"];
    let result = read(&f.s, parent).await;
    assert_eq!(result["candidates"][0]["canRetry"], true);
    assert_eq!(result["candidates"][1]["state"], "queued");
    assert_eq!(result["candidates"][1]["queuePaused"], true);
    assert!(result["candidates"][0]["observedProvider"].is_null());
    call(
        &f.s,
        "update_model_comparison",
        json!({
            "action":"retry", "candidateId":a,"chatId":parent, "requestId":id(),
        }),
    )
    .await
    .unwrap();
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    let retried = f.s.store.run(&a).await.unwrap();
    assert_eq!(retried["status"], "queued");
    assert_eq!(
        retried["chatExecution"]["messageId"],
        before["chatExecution"]["messageId"]
    );
}

#[tokio::test]
async fn withdrawing_a_failed_trial_prevents_replaying_the_frozen_prompt() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, b] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    f.s.store
        .change_run(&a, RunChanges::finished(RunStatus::Failed, now()))
        .await
        .unwrap();
    let chat = a.clone();
    f.s.store
        .transaction(move |db| {
            let run = db.run(&chat)?.unwrap();
            chats::settle_turn(db, &chat, &run)?;
            chats::pause_in(db, &b, true)?;
            let original = initial_message(db, &chat)?.unwrap();
            chats::edit_as(db, &chat, &original, None, &Origin::Human("owner".into()))?;
            assert!(chats::skips_replay(db, &chat, &run)?);
            assert_eq!(
                crate::worker::control::requeue(db, &chat, None, None, None, None)
                    .unwrap_err()
                    .status,
                409
            );
            Ok(())
        })
        .await
        .unwrap();
    let parent = &started["chatId"];
    assert_eq!(read(&f.s, parent).await["candidates"][0]["canRetry"], false);
    let error = call(
        &f.s,
        "update_model_comparison",
        json!({
            "action": "retry",
            "candidateId": a,
            "chatId": parent,
            "requestId": id(),
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(error.status, 409);
    let after = f.s.chat_detail(&a).await.unwrap();
    assert!(after["comparisonTaskId"].is_null());
    assert_eq!(after["isComparisonTrial"], true);
    let next = id();
    f.s.chat_send(&a, json!({ "id": next, "text": "Replacement" }))
        .await
        .unwrap();
    let chat = a.clone();
    f.s.store
        .transaction(move |db| chats::pause_in(db, &chat, false))
        .await
        .unwrap();
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    let run = f.s.store.run(&a).await.unwrap();
    assert_eq!(run["chatExecution"]["messageId"], next);
    assert_eq!(run["chatExecution"]["text"], "Replacement");
}

#[tokio::test]
async fn choosing_requires_a_current_node_grant_and_an_existing_project() {
    let f = Fixture::new("local").await;
    let mut profile = f.agent.clone();
    profile["access"]["projects"] = Value::Null;
    profile["revision"] = id().into();
    f.s.store.put_agent_fixture(profile.clone()).await.unwrap();
    let started = launch(&f).await;
    let parent = &started["chatId"];
    let [a, b] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    for chat in [&a, &b] {
        finish(&f.s, chat, RunStatus::Succeeded, &report().to_string()).await;
    }
    let choose = || {
        call(
            &f.s,
            "update_model_comparison",
            json!({"chatId":parent, "candidateId":a, "action":"choose"}),
        )
    };
    let mut unavailable = read(&f.s, parent).await;
    for i in 0..2 {
        assert_eq!(unavailable["candidates"][i]["canChoose"], true);
        unavailable["candidates"][i]["canChoose"] = false.into();
    }
    let mut restricted = profile.clone();
    restricted["access"]["nodes"] = json!([]);
    restricted["revision"] = id().into();
    f.s.store.put_agent_fixture(restricted).await.unwrap();
    assert_eq!(choose().await.unwrap_err().status, 403);
    assert_eq!(read(&f.s, parent).await, unavailable);

    profile["revision"] = id().into();
    f.s.store.put_agent_fixture(profile).await.unwrap();
    f.s.delete_project(f.project.id, |_| Ok(())).await.unwrap();
    assert_eq!(choose().await.unwrap_err().status, 404);
    assert_eq!(read(&f.s, parent).await, unavailable);
}

#[tokio::test]
async fn a_revoked_checkpoint_node_only_blocks_the_trial_placed_there() {
    use crate::node_fixture::StoreNodeFixture;

    for status in [RunStatus::Succeeded, RunStatus::Failed] {
        let f = Fixture::new("local").await;
        let first = id();
        let other = id();
        let mut profile = f.agent.clone();
        profile["access"]["nodes"] = json!([first, other]);
        profile["revision"] = id().into();
        f.s.store.put_agent_fixture(profile).await.unwrap();

        let started = launch(&f).await;
        let [a, b] = candidates(&started);
        let parent = &started["chatId"];
        f.s.chat_tick(&HashSet::new()).await.unwrap();
        for (chat, outcome, node) in [
            (&a, status, first),
            (&b, RunStatus::Succeeded, other.clone()),
        ] {
            finish(&f.s, chat, outcome, &report().to_string()).await;
            f.s.store
                .put_node_fixture(json!({"id": node}))
                .await
                .unwrap();
            f.s.store
                .save_checkpoint_boundary(
                    chat,
                    json!({ "workspaceInitialized": true, "nodeId": node }),
                )
                .await
                .unwrap();
        }
        let (action, capability) = if status == RunStatus::Succeeded {
            ("choose", "canChoose")
        } else {
            ("retry", "canRetry")
        };
        let before = read(&f.s, parent).await;
        assert_eq!(before["candidates"][0][capability], true);
        let mut restricted = f.agent.clone();
        restricted["access"]["nodes"] = json!([other]);
        restricted["revision"] = id().into();
        f.s.store.put_agent_fixture(restricted).await.unwrap();

        let view = read(&f.s, parent).await;
        assert_eq!(view["candidates"][0][capability], false);
        assert_eq!(view["candidates"][1]["canChoose"], true);
        let rejected = call(
            &f.s,
            "update_model_comparison",
            json!({
                "chatId": parent,
                "candidateId": a,
                "action": action,
                "requestId": (action == "retry").then(crate::config::id),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(rejected.status, 403);
        assert_eq!(read(&f.s, parent).await, view);
        let chosen = call(
            &f.s,
            "update_model_comparison",
            json!({ "chatId": parent, "candidateId": b, "action": "choose" }),
        )
        .await
        .unwrap();
        assert_eq!(chosen["selectedId"], b);
    }
}

#[tokio::test]
async fn choosing_or_retrying_after_a_workspace_grant_reduction_keeps_both_candidates() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, b] = candidates(&started);
    let parent = &started["chatId"];
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    finish(&f.s, &a, RunStatus::Succeeded, &report().to_string()).await;
    finish(&f.s, &b, RunStatus::Failed, "").await;
    let run = f.s.store.run(&b).await.unwrap();
    let trial = f.s.store.kv(&trial_key(&b)).await.unwrap();
    let mut expected = read(&f.s, parent).await;
    assert_eq!(expected["candidates"][0]["canChoose"], true);
    assert_eq!(expected["candidates"][1]["canRetry"], true);
    expected["candidates"][0]["canChoose"] = false.into();
    expected["candidates"][1]["canRetry"] = false.into();
    let mut restricted = f.agent.clone();
    restricted["access"]["sandbox"] = "read-only".into();
    restricted["revision"] = id().into();
    f.s.store.put_agent_fixture(restricted).await.unwrap();
    let error = call(
        &f.s,
        "update_model_comparison",
        json!({
            "action": "choose",
            "chatId": parent,
            "candidateId": a,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(error.status, 409);
    let retry = call(
        &f.s,
        "update_model_comparison",
        json!({
            "action": "retry",
            "chatId": parent,
            "candidateId": b,
            "requestId": id(),
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(retry.status, 409);
    assert_eq!(f.s.store.run(&b).await.unwrap(), run);
    assert_eq!(f.s.store.kv(&trial_key(&b)).await.unwrap(), trial);
    assert_eq!(read(&f.s, parent).await, expected);
}

#[tokio::test]
async fn preview_requires_distinct_efforts_or_speeds_and_rejects_speed_on_other_engines() {
    let f = Fixture::new("local").await;
    for second in [
        json!({"provider":"codex","model":"gpt-5.4","speed":"standard"}),
        json!({"provider":"codex","model":"gpt-5.4","reasoning":"medium"}),
        json!({"provider":"claude","model":"claude-sonnet-5","speed":"priority"}),
    ] {
        let input = json!({
            "agentId": f.agent["id"],
            "projectId": f.project.id,
            "candidates": [
                {"provider":"codex","model":"gpt-5.4"},
                second,
            ],
        });
        assert_eq!(
            call(&f.s, "preview_model_comparison", input)
                .await
                .unwrap_err()
                .status,
            400
        );
    }

    let explicit = json!({
        "agentId": f.agent["id"],
        "projectId": f.project.id,
        "candidates": [
            {"provider":"codex","model":"gpt-5.4","reasoning":"medium"},
            {"provider":"codex","model":"gpt-5.4","reasoning":"high"},
        ],
    });
    call(&f.s, "preview_model_comparison", explicit)
        .await
        .unwrap();
}

#[tokio::test]
async fn claude_direct_aliases_cannot_duplicate_a_trial_but_hybrid_modes_and_efforts_can_differ() {
    let f = Fixture::new("local").await;
    let resolved = "claude-opus-5-5[1m]";
    let models = ["default", "opus[1m]", "opusplan[1m]"].map(|model| {
        json!({
            "model": model,
            "resolvedModel": resolved,
            "supportedReasoningEfforts": [
                {"reasoningEffort": "medium"},
                {"reasoningEffort": "high"},
            ],
        })
    });
    f.s.store
        .set(
            crate::claude::CATALOG,
            json!({ "checkedAt": now(), "models": models }),
            None,
        )
        .await
        .unwrap();

    let mut args = request(&f).await;
    let candidate = |model: &str, effort: &str| json!({ "provider": "claude", "model": model, "reasoning": effort });
    for (a, b, effort) in [
        ("default", "opus[1m]", ""),
        ("default", resolved, "high"),
        ("opus[1m]", resolved, "medium"),
    ] {
        args["candidates"] = json!([candidate(a, effort), candidate(b, effort)]);
        let preview = json!({
            "agentId": args["agentId"],
            "projectId": args["projectId"],
            "candidates": args["candidates"],
        });
        for (operation, input) in [
            ("preview_model_comparison", preview),
            ("start_model_comparison", args.clone()),
        ] {
            let error = call(&f.s, operation, input).await.unwrap_err();
            assert_eq!(error.status, 400);
            assert!(
                error.message.contains("different configurations"),
                "{error:?}"
            );
        }
    }
    assert!(f.s.chat_list().await.unwrap().is_empty());

    for (model, effort) in [("opusplan[1m]", "high"), ("opus[1m]", "medium")] {
        args["requestId"] = id().into();
        args["candidates"] = json!([candidate("default", "high"), candidate(model, effort)]);
        let view = call(&f.s, "start_model_comparison", args.clone())
            .await
            .unwrap();
        assert_eq!(view["candidates"][1]["requested"]["model"], model);
    }
}

#[tokio::test]
async fn comparison_rejects_unavailable_effort_and_speed_before_publication() {
    let f = Fixture::new("local").await;
    let mut args = request(&f).await;
    args["candidates"][0]["reasoning"] = "high".into();
    for (field, value) in [
        ("reasoning", "invented"),
        ("speed", "invented"),
        ("speed", "priority"),
    ] {
        if value == "priority" {
            // A legacy cache entry lacks capability data for speed.
            f.s.store
                .set(
                    "codex-models:",
                    json!({
                        "checkedAt": now(),
                        "models": [{"model": "gpt-5.4"}],
                    }),
                    None,
                )
                .await
                .unwrap();
            args["candidates"][0]["reasoning"] = "".into();
        }
        args["candidates"][1] = json!({"provider":"codex","model":"gpt-5.4"});
        args["candidates"][1][field] = value.into();
        let preview = json!({
            "agentId": args["agentId"],
            "projectId": args["projectId"],
            "candidates": args["candidates"],
        });
        for (operation, input) in [
            ("preview_model_comparison", preview),
            ("start_model_comparison", args.clone()),
        ] {
            let error = call(&f.s, operation, input).await.unwrap_err();
            assert_eq!(error.status, 400);
            assert!(error.message.contains("offered for this model"));
            assert!(f.s.chat_list().await.unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn trial_controls_do_not_survive_selection_as_automatic_input() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, b] = candidates(&started);
    let at = now() + 172_800_000;
    f.s.store
        .transaction(move |db| {
            for child in [a, b] {
                let request = serde_json::from_value(json!({
                    "chatId": child,
                    "id": id(),
                    "action": "schedule",
                    "at": at,
                    "text": "Send a follow-up",
                }))?;
                assert_eq!(
                    chats::followups::update(db, request, &Origin::Human("owner".into()))
                        .unwrap_err()
                        .status,
                    409
                );
                assert!(!chats::followups::has_scheduled(db, &child)?);
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn paused_trials_keep_stop_available_during_a_pending_provider_switch() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, b] = candidates(&started);
    let parent = &started["chatId"];
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    finish(&f.s, &a, RunStatus::Failed, "").await;
    finish(&f.s, &b, RunStatus::Succeeded, "").await;

    let child = a.clone();
    let root = text(&started, "chatId").to_owned();
    f.s.store
        .transaction(move |db| {
            chats::pause_in(db, &child, true)?;
            assert!(view(db, &root)?.candidates[0].can_retry);

            let run = db.run(&child)?.unwrap();
            db.save_engine_switch(&chats::engine_switch::EngineSwitch {
                chat_id: child.clone(),
                request_id: id(),
                turn_id: text(&run["chatExecution"], "messageId").into(),
                provider: "claude".into(),
                model: "claude-sonnet-5".into(),
                pending: true,
                error: None,
                retry_at: None,
                receipt_expires_at: now() + 60_000,
                current_expires_at: None,
            })?;
            db.change_run(&child, RunChanges::cancel_requested_at(Some(now())))?;
            assert_eq!(authorize_retry(db, &root, &child).unwrap_err().status, 409);
            Ok(())
        })
        .await
        .unwrap();

    let pair = read(&f.s, parent).await;
    assert_eq!(pair["candidates"][0]["state"], "queued");
    assert_eq!(pair["candidates"][0]["queuePaused"], true);
    assert_ne!(pair["candidates"][0]["canRetry"], true);
    assert_ne!(pair["candidates"][0]["canChoose"], true);
    let stopped = call(
        &f.s,
        "update_model_comparison",
        json!({ "action": "stop", "chatId": parent }),
    )
    .await
    .unwrap();
    assert_eq!(stopped["stopped"], true);
    f.s.store
        .read(move |db| {
            assert!(!chats::coding_agent::pending_for_run(db, &a)?);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_switch_is_an_intervention_but_not_proof_of_delivery() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, b] = candidates(&started);
    let parent = &started["chatId"];
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    finish(&f.s, &a, RunStatus::Failed, "").await;
    finish(&f.s, &b, RunStatus::Cancelled, "").await;
    let switched = a.clone();
    f.s.store
        .transaction(move |db| {
            record_selection(db, &switched)?;
            let mut run = db.run(&switched)?.unwrap();
            run["snapshot"]["agent"]["model"] = "gpt-5.5".into();
            db.change_run(
                &switched,
                RunChanges::snapshot(serde_json::from_value(run["snapshot"].clone())?),
            )?;
            db.change_run(
                &b,
                RunChanges {
                    error: Some(Some("Run stopped.".into())),
                    ..Default::default()
                },
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let replacement = f.s.store.run(&a).await.unwrap();
    stage_model(&f.s, &replacement, &json!({"model":"gpt-5.5"}))
        .await
        .unwrap();
    let message = text(&replacement["chatExecution"], "messageId");
    // A resumed thread confirms the original input, but the new start fails.
    f.s.chat_acknowledge(&a, message).await.unwrap();
    let result = read(&f.s, parent).await;
    assert_eq!(result["candidates"][0]["intervened"], true);
    assert_ne!(result["candidates"][0]["humanInput"], true);
    assert_eq!(result["candidates"][0]["observedModel"], "gpt-5.4");
    assert_eq!(result["candidates"][1]["state"], "stopped");
}

#[tokio::test]
async fn replaying_a_receipt_never_proves_a_different_model_accepted_the_same_input() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, _] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    finish(&f.s, &a, RunStatus::Failed, "Worker failed").await;
    for provider in ["claude", "opencode", "antigravity"] {
        let mut run = f.s.store.run(&a).await.unwrap();
        run["snapshot"]["agent"]["provider"] = provider.into();
        run["snapshot"]["agent"]["model"] = "replacement".into();
        f.s.store
            .change_run(
                &a,
                RunChanges::snapshot(serde_json::from_value(run["snapshot"].clone()).unwrap()),
            )
            .await
            .unwrap();
        stage_model(
            &f.s,
            &run,
            &json!({
                "model": "replacement",
                "antigravityModel": "replacement",
            }),
        )
        .await
        .unwrap();
        f.s.chat_acknowledge(&a, text(&run["chatExecution"], "messageId"))
            .await
            .unwrap();
        let result = read(&f.s, &started["chatId"]).await;
        assert_eq!(result["candidates"][0]["observedModel"], "gpt-5.4");
        assert!(result["candidates"][0]["report"].is_null());
    }
}

#[tokio::test]
async fn withdrawing_a_trial_does_not_transfer_its_identity_to_a_replacement() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, _] = candidates(&started);
    let chat = a.clone();
    let original =
        f.s.store
            .transaction(move |db| {
                let message = initial_message(db, &chat)?.unwrap();
                chats::pause_in(db, &chat, true)?;
                chats::edit_as(db, &chat, &message, None, &Origin::Human("owner".into()))?;
                assert!(initial_message(db, &chat)?.is_none());
                Ok(message)
            })
            .await
            .unwrap();
    f.s.chat_send(&a, json!({"id":original, "text":"Replacement"}))
        .await
        .unwrap();
    let result = read(&f.s, &started["chatId"]).await;
    assert_eq!(result["candidates"][0]["intervened"], true);
}

#[tokio::test]
async fn acknowledged_model_uses_the_actual_route_for_automatic_and_pinned_selections() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, b] = candidates(&started);
    let parent = &started["chatId"];
    f.s.chat_tick(&HashSet::new()).await.unwrap();

    let model = "example/model";
    for (chat, selection) in [(&a, "auto/model"), (&b, model)] {
        let mut run = f.s.store.run(chat).await.unwrap();
        run["snapshot"]["agent"]["provider"] = "opencode".into();
        run["snapshot"]["agent"]["model"] = selection.into();
        f.s.store
            .change_run(
                chat,
                RunChanges::snapshot(serde_json::from_value(run["snapshot"].clone()).unwrap()),
            )
            .await
            .unwrap();
        stage_model(&f.s, &run, &json!({ "model": model }))
            .await
            .unwrap();
    }
    let pending = read(&f.s, parent).await;
    assert!(pending["candidates"][0]["observedModel"].is_null());
    for chat in [&a, &b] {
        finish(&f.s, chat, RunStatus::Succeeded, "").await;
    }
    let acknowledged = read(&f.s, parent).await;
    assert_eq!(
        acknowledged["candidates"][0]["observedSelection"],
        "auto/model"
    );
    assert_eq!(acknowledged["candidates"][1]["observedSelection"], model);
    for index in 0..2 {
        assert_eq!(
            acknowledged["candidates"][index]["observedProvider"],
            "opencode"
        );
        assert_eq!(acknowledged["candidates"][index]["observedModel"], model);
    }
}

#[tokio::test]
async fn returning_to_codex_without_new_usage_does_not_count_an_earlier_thread() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, _] = candidates(&started);
    let parent = &started["chatId"];
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    finish(&f.s, &a, RunStatus::Succeeded, "").await;
    f.s.store
        .change_run(
            &a,
            RunChanges {
                boundary: Some(json!({ "usage": { "threadTokens": 123 } })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(read(&f.s, parent).await["candidates"][0]["tokens"], 123);

    for (provider, model) in [("claude", "claude-sonnet-5"), ("codex", "gpt-5.4")] {
        f.s.chat_send(
            &a,
            json!({
                "id": id(),
                "text": "Check the change",
                "provider": provider,
                "model": model,
            }),
        )
        .await
        .unwrap();
        f.s.chat_tick(&HashSet::new()).await.unwrap();
        assert_eq!(f.s.store.run(&a).await.unwrap()["status"], "queued");
        finish(&f.s, &a, RunStatus::Succeeded, "").await;
        let view = read(&f.s, parent).await;
        assert_eq!(view["candidates"][0]["observedProvider"], provider);
        assert!(view["candidates"][0]["tokens"].is_null());
    }
}

#[tokio::test]
async fn antigravity_observations_distinguish_resolved_effort_variants() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, b] = candidates(&started);
    let parent = &started["chatId"];
    f.s.chat_tick(&HashSet::new()).await.unwrap();

    let model = "gemini-4-neon";
    for (chat, level) in [(&a, "high"), (&b, "xhigh")] {
        let mut run = f.s.store.run(chat).await.unwrap();
        run["snapshot"]["agent"]["provider"] = "antigravity".into();
        run["snapshot"]["agent"]["model"] = model.into();
        f.s.store
            .change_run(
                chat,
                RunChanges::snapshot(serde_json::from_value(run["snapshot"].clone()).unwrap()),
            )
            .await
            .unwrap();
        let plan = json!({
            "model": model,
            "antigravityModel": format!("{model}-{level}"),
        });
        stage_model(&f.s, &run, &plan).await.unwrap();
        finish(&f.s, chat, RunStatus::Succeeded, "").await;
    }
    let acknowledged = read(&f.s, parent).await;
    assert_eq!(acknowledged["candidates"][0]["observedSelection"], model);
    assert_eq!(
        acknowledged["candidates"][0]["observedModel"],
        "gemini-4-neon-high"
    );
    assert_eq!(
        acknowledged["candidates"][1]["observedModel"],
        "gemini-4-neon-xhigh"
    );
}

#[tokio::test]
async fn a_direct_child_stop_fences_an_already_admitted_retry() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, _] = candidates(&started);
    let root = text(&started, "chatId").to_owned();
    f.s.store
        .transaction(move |db| {
            chats::pause_in(db, &a, true)?;
            db.set(&format!("chat-error:{a}"), &json!("No capacity"), None)?;
            assert!(view(db, &root)?.candidates[0].can_retry);
            authorize_retry(db, &root, &a)?;
            crate::worker::control::stop_chat_in(db, &a, &HashSet::new())?;
            assert_eq!(authorize_retry(db, &root, &a).unwrap_err().status, 409);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_default_speed_change_cannot_collapse_two_queued_configurations() {
    let f = Fixture::new("local").await;
    let mut args = request(&f).await;
    args["candidates"][1] = json!({
        "provider": "codex",
        "model": "gpt-5.4",
        "speed": "priority",
    });
    let started = call(&f.s, "start_model_comparison", args).await.unwrap();
    let [a, b] = candidates(&started);

    let mut profile = f.agent.clone();
    profile["speed"] = "priority".into();
    profile["revision"] = id().into();
    f.s.store.put_agent_fixture(profile).await.unwrap();
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    for (chat, speed) in [(a, "standard"), (b, "priority")] {
        let run = f.s.store.run(&chat).await.unwrap();
        assert_eq!(run["snapshot"]["agent"]["speed"], speed);
    }
}

#[tokio::test]
async fn the_next_turn_restores_the_selected_edit_in_the_same_private_checkout() {
    use crate::{
        execution, plugins::run_credentials::RunCredentials, worker::checkpoint::RunCheckpoint,
    };
    use std::{fs, path::Path};

    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, _] = candidates(&started);
    let s = &f.s;
    s.chat_tick(&HashSet::new()).await.unwrap();
    let run = s.store.run(&a).await.unwrap();
    let seed = crate::delegation::snapshot::preparation_run(&s.store, &run)
        .await
        .unwrap();
    let generation = id();
    let prepared = Box::pin(execution::prepare(
        &seed,
        &s.config,
        &RunCredentials::default(),
        None,
        Some(&generation),
    ))
    .await
    .unwrap();
    let path = Path::new(text(&prepared["workspaces"][0], "path"));
    fs::write(path.join("file"), "candidate edit").unwrap();
    finish(s, &a, RunStatus::Succeeded, &report().to_string()).await;
    s.store
        .save_checkpoint_boundary(
            &a,
            json!({
                "prepared": prepared,
                "generation": generation,
                "workspaceInitialized": true,
            }),
        )
        .await
        .unwrap();

    call(
        s,
        "update_model_comparison",
        json!({
            "chatId": started["chatId"],
            "action": "choose",
            "candidateId": a,
        }),
    )
    .await
    .unwrap();
    s.chat_send(&a, json!({ "id": id(), "text": "Finish the edit" }))
        .await
        .unwrap();
    s.chat_tick(&HashSet::new()).await.unwrap();
    let next = s.store.run(&a).await.unwrap();
    assert_eq!(next["status"], "queued");
    let checkpoint = RunCheckpoint::load(&s.store, &a).await.unwrap().unwrap();
    let restored = Box::pin(execution::restore(
        &next,
        checkpoint.prepared().unwrap().clone(),
        &s.config,
        &RunCredentials::default(),
    ))
    .await
    .unwrap();
    let restored = Path::new(text(&restored["workspaces"][0], "path"));
    assert_eq!(restored, path);
    assert_eq!(
        fs::read_to_string(restored.join("file")).unwrap(),
        "candidate edit"
    );
}

#[tokio::test]
async fn retry_rejects_a_hidden_saved_auto_parent_without_consuming_the_receipt() {
    let mut f = Fixture::new("local").await;
    Arc::make_mut(&mut f.s).config.opencode_bin =
        crate::common::fixture("opencode-hidden-default.mjs");
    f.s.accounts
        .connect_api_key(
            &f.s,
            Provider::Opencode,
            "OpenCode Zen",
            "opencode",
            "synthetic-trial-key",
            None,
        )
        .await
        .unwrap();

    let started = launch(&f).await;
    let [auto, pinned] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    // Model two saved sessions whose provider route has since been deprecated.
    for (chat, model) in [
        (&auto, "auto/retired-model"),
        (&pinned, "opencode/retired-model"),
    ] {
        let mut run = f.s.store.run(chat).await.unwrap();
        run["snapshot"]["agent"]["provider"] = "opencode".into();
        run["snapshot"]["agent"]["model"] = model.into();
        f.s.store
            .change_run(
                chat,
                RunChanges::snapshot(serde_json::from_value(run["snapshot"].clone()).unwrap()),
            )
            .await
            .unwrap();
        finish(&f.s, chat, RunStatus::Failed, "").await;
        f.s.store
            .save_checkpoint_boundary(
                chat,
                json!({
                    "launched": true,
                    "launchedTurn": run["chatExecution"]["messageId"],
                    "prepared": { "cwd": "/saved" },
                }),
            )
            .await
            .unwrap();
        f.s.store
            .change_run(
                chat,
                RunChanges {
                    resume_available: Some(true),
                    session_id: Some(Some("ses_saved".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }

    let retry = |chat: &str| {
        json!({
            "action": "retry",
            "chatId": started["chatId"],
            "candidateId": chat,
            "requestId": id(),
        })
    };
    let args = retry(&auto);
    let before = f.s.store.run(&auto).await.unwrap();
    let trial = f.s.store.kv(&trial_key(&auto)).await.unwrap().unwrap();
    let error = call(&f.s, "update_model_comparison", args.clone())
        .await
        .unwrap_err();
    assert_eq!(error.status, 400);
    assert_eq!(f.s.store.run(&auto).await.unwrap(), before);
    assert_eq!(
        f.s.store.kv(&trial_key(&auto)).await.unwrap().unwrap(),
        trial
    );

    call(&f.s, "update_model_comparison", retry(&pinned))
        .await
        .unwrap();
    assert_eq!(
        f.s.store.run(&pinned).await.unwrap()["status"],
        RunStatus::Queued
    );

    // With no catalog evidence, the same request can proceed to account admission.
    let service = Arc::make_mut(&mut f.s);
    service.opencode = Arc::default();
    service.config.opencode_bin = "/nonexistent-opencode".into();
    assert!(f.s.opencode.models(&f.s).await.is_err());
    call(&f.s, "update_model_comparison", args).await.unwrap();
    assert_eq!(
        f.s.store.run(&auto).await.unwrap()["status"],
        RunStatus::Queued
    );
}

#[tokio::test]
async fn retry_replay_cannot_restart_a_candidate_that_immediately_failed_again() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, _] = candidates(&started);
    let mut retry = json!({
        "action": "retry",
        "chatId": started["chatId"],
        "candidateId": a,
        "requestId": id(),
    });
    let update = |args| call(&f.s, "update_model_comparison", args);
    for failure in ["First failure", "Second failure"] {
        let child = a.clone();
        f.s.store
            .transaction(move |db| {
                chats::pause_in(db, &child, true)?;
                db.set(&format!("chat-error:{child}"), &json!(failure), None)
            })
            .await
            .unwrap();
        let response = update(retry.clone()).await.unwrap();
        if failure == "First failure" {
            assert_eq!(response["candidates"][0]["state"], "queued");
            retry["requestId"] = text(&retry, "requestId").to_ascii_uppercase().into();
        } else {
            assert_eq!(response["candidates"][0]["state"], "failed");
            assert_eq!(response["candidates"][0]["canRetry"], true);
        }
    }
    retry["requestId"] = id().into();
    assert_eq!(
        update(retry).await.unwrap()["candidates"][0]["state"],
        "queued"
    );
}

#[test]
fn antigravity_defaults_and_unsupported_levels_cannot_duplicate_a_trial() {
    let catalog = json!({
        "models": [{
            "model": "gemini-4-neon",
            "defaultReasoningEffort": "high",
            "supportedReasoningEfforts": [{"reasoningEffort": "high"}, {"reasoningEffort": "low"}],
        }, {
            "model": "gemini-3.5-flash",
            "defaultReasoningEffort": "",
            "supportedReasoningEfforts": [],
        }],
    });
    let mut default = json!({"provider": "antigravity", "model": "gemini-4-neon"});
    let mut explicit = default.clone();
    explicit["reasoning"] = "high".into();
    pin_catalog_effort(&mut default, &catalog).unwrap();
    pin_catalog_effort(&mut explicit, &catalog).unwrap();
    assert!(check_pair(&[default.clone(), explicit.clone()], None).is_err());

    explicit["reasoning"] = "low".into();
    pin_catalog_effort(&mut explicit, &catalog).unwrap();
    check_pair(&[default, explicit.clone()], None).unwrap();
    explicit["model"] = "gemini-3.5-flash".into();
    assert!(pin_catalog_effort(&mut explicit, &catalog).is_err());
}

#[test]
fn opencode_efforts_must_be_available_on_the_chosen_route() {
    let catalog = json!({
        "models": [{
            "model": "auto/example",
            "supportedReasoningEfforts": [],
            "routes": [
                {"model": "first/example", "supportedReasoningEfforts": []},
                {"model": "second/example", "supportedReasoningEfforts": [{"reasoningEffort":"high"}]},
            ],
        }],
    });
    let mut engine = json!({"provider":"opencode", "model":"auto/example", "reasoning":"high"});
    assert!(pin_catalog_effort(&mut engine, &catalog).is_err());
    engine["model"] = "first/example".into();
    assert!(pin_catalog_effort(&mut engine, &catalog).is_err());
    engine["model"] = "second/example".into();
    pin_catalog_effort(&mut engine, &catalog).unwrap();
}

#[tokio::test]
async fn additional_messages_distinguish_automated_input_from_a_person() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, b] = candidates(&started);
    f.s.store
        .transaction(move |db| {
            for (chat, origin) in [(a, Origin::Run(id())), (b, Origin::Human("owner".into()))] {
                let input = chats::parse_message(json!({"id": id(), "text": "Updated task"}))?;
                chats::send(db, &chat, input, None, &origin)?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let result = read(&f.s, &started["chatId"]).await;
    assert_eq!(result["candidates"][0]["intervened"], true);
    assert!(result["candidates"][0]["humanInput"].is_null());
    assert_eq!(result["candidates"][1]["humanInput"], true);
}

#[tokio::test]
async fn historical_steering_and_duplicate_acknowledgements_preserve_observations() {
    let f = Fixture::new("local").await;
    let mut args = request(&f).await;
    args["candidates"][0]["speed"] = "priority".into();
    let started = call(&f.s, "start_model_comparison", args).await.unwrap();
    let [a, _] = candidates(&started);
    let parent = &started["chatId"];
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    let run = f.s.store.run(&a).await.unwrap();
    let original = text(&run["chatExecution"], "messageId").to_owned();
    stage_model(&f.s, &run, &json!({"model":"gpt-5.4"}))
        .await
        .unwrap();
    finish(&f.s, &a, RunStatus::Succeeded, "").await;

    let chat = a.clone();
    let message = original.clone();
    f.s.store
        .transaction(move |db| {
            record_speed(
                db,
                &chat,
                &json!({"messageId":message}),
                &json!({"outcome":"standard"}),
            )?;
            delivered(db, &chat, &id())?;
            delivered(db, &chat, &message)
        })
        .await
        .unwrap();
    assert_eq!(
        read(&f.s, parent).await["candidates"][0]["observedSpeed"],
        "standard"
    );

    f.s.chat_send(
        &a,
        json!({
            "id": id(),
            "text": "New turn",
            "provider": "codex",
            "model": "gpt-5.5",
        }),
    )
    .await
    .unwrap();
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    let next = f.s.store.run(&a).await.unwrap();
    assert_ne!(next["chatExecution"]["messageId"], original);
    stage_model(&f.s, &next, &json!({"model":"gpt-5.5"}))
        .await
        .unwrap();
    f.s.chat_acknowledge(&a, &original).await.unwrap();
    let before = read(&f.s, parent).await;
    assert_eq!(before["candidates"][0]["observedModel"], "gpt-5.4");
    assert_eq!(before["candidates"][0]["observedSpeed"], "standard");
    finish(&f.s, &a, RunStatus::Succeeded, "").await;
    assert_eq!(
        read(&f.s, parent).await["candidates"][0]["observedModel"],
        "gpt-5.5"
    );
}

#[tokio::test]
async fn restarted_manager_admits_the_same_pair_sequentially_in_one_slot() {
    let f = Fixture::new("local").await;
    let input = request(&f).await;
    let pair = call(&f.s, "start_model_comparison", input.clone())
        .await
        .unwrap();
    let [a, b] = candidates(&pair);
    f.s.shutdown.cancel();
    let manager = Box::pin(Service::new(f.s.config.clone())).await.unwrap();
    let replayed = call(&manager, "start_model_comparison", input)
        .await
        .unwrap();
    assert_eq!(pair, replayed);
    manager.chat_tick(&HashSet::new()).await.unwrap();

    let (left, right) = (a.clone(), b.clone());
    manager
        .store
        .read(move |db| {
            assert!(tree::can_launch(db, &left, &HashSet::new())?);
            assert!(!tree::can_launch(db, &right, &HashSet::from([left]))?);
            Ok(())
        })
        .await
        .unwrap();
    let reply = report().to_string();
    finish(&manager, &a, RunStatus::Succeeded, &reply).await;
    let right = b.clone();
    manager
        .store
        .read(move |db| {
            assert!(tree::can_launch(db, &right, &HashSet::new())?);
            Ok(())
        })
        .await
        .unwrap();
    finish(&manager, &b, RunStatus::Succeeded, &reply).await;
    let completed = read(&manager, &pair["chatId"]).await;
    for index in 0..2 {
        assert_eq!(completed["candidates"][index]["state"], "complete");
    }
    manager.shutdown.cancel();
}

#[tokio::test]
async fn both_mcp_workers_can_resume_git_preparation_without_a_background_launch() {
    use crate::mcp_server::code_mode::{self, Authorization as Caller};
    use std::time::Duration;

    let f = Fixture::new("local").await;
    public_grant(&f.s, None).await;
    f.s.code_mode.use_worker(crate::common::plugin_worker());
    let agent =
        f.s.store
            .put_agent_fixture(json!({
                "id": id(),
                "access": { "installation": true },
            }))
            .await
            .unwrap();
    let bearer = bearer_for_agent(&f.s, text(&agent, "id"), "Compare models").await;
    for auth in [
        Caller::Public(
            vec!["manage".into(), "run".into(), "read".into()],
            Some(DIGEST.into()),
        ),
        Caller::Installation(bearer),
    ] {
        let args = request(&f).await;
        let before = f.s.chat_list().await.unwrap().len();
        let execute = || {
            Box::pin(code_mode::call(
                &f.s,
                auth.clone(),
                "execute",
                json!({
                    "code": "return await cairn.start_model_comparison(input);",
                    "input": args,
                }),
            ))
        };
        // Force the transport's polling window to expire during the local clone.
        let pending = comparison_base::preparations::TEST_WAIT
            .scope(Duration::ZERO, execute())
            .await
            .unwrap();
        assert_eq!(pending["isError"], true, "{pending}");
        assert!(
            pending["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Preparing the Git comparison")
        );
        assert_eq!(f.s.chat_list().await.unwrap().len(), before);
        let done = execute().await.unwrap();
        assert_ne!(done["isError"], true, "{done}");
        assert_eq!(f.s.chat_list().await.unwrap().len(), before + 3);
        assert_eq!(execute().await.unwrap(), done);
        assert_eq!(f.s.chat_list().await.unwrap().len(), before + 3);
    }
}

#[tokio::test]
async fn authenticated_http_routes_resume_slow_preparations_and_reopen_the_pair() {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use std::time::Duration;
    use tower::ServiceExt;

    let f = Fixture::new("local").await;
    let router = crate::http::router(f.s.clone()).await.unwrap();
    let send = |method: &str, path: &str, body: &Value| {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost")
            .header("content-type", "application/json")
            .extension(crate::auth::InstallationIdentity::trusted(
                crate::auth::InstallationRole::Owner,
                "owner",
            ))
            .body(if method == "GET" {
                Body::empty()
            } else {
                Body::from(body.to_string())
            })
            .unwrap();
        let app = router.clone();
        Box::pin(async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status().as_u16();
            let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap())
        })
    };
    let mut launch = request(&f).await;
    let preview = json!({
        "agentId": launch["agentId"],
        "projectId": launch["projectId"],
        "candidates": launch["candidates"],
    });
    let wait = &comparison_base::preparations::TEST_WAIT;
    let preview_path = "/api/chats/comparison/preview";
    let (status, pending) = wait
        .scope(Duration::ZERO, send("POST", preview_path, &preview))
        .await;
    assert_eq!(status, 503, "{pending}");
    let (status, base) = send("POST", preview_path, &preview).await;
    assert_eq!(status, 200, "{base}");
    assert_eq!(base["revision"], launch["revision"]);
    launch["task"] = "𐐀".repeat(40_000).into();

    let path = "/api/chats/comparison";
    let (status, pending) = wait
        .scope(Duration::ZERO, send("POST", path, &launch))
        .await;
    assert_eq!(status, 503, "{pending}");
    assert!(f.s.chat_list().await.unwrap().is_empty());
    let (status, started) = send("POST", path, &launch).await;
    assert_eq!(status, 200, "{started}");
    assert_eq!(send("POST", path, &launch).await.1, started);
    let read = format!("/api/chats/{}/comparison", text(&started, "chatId"));
    assert_eq!(send("GET", &read, &Value::Null).await.1, started);
    let (status, stopped) = send("POST", &read, &json!({"action":"stop"})).await;
    assert_eq!(status, 200, "{stopped}");
    assert_eq!(stopped["stopped"], true);
    assert_eq!(f.s.chat_list().await.unwrap().len(), 3);
}

#[tokio::test]
async fn held_input_cannot_retry_a_launched_trial_without_a_saved_session() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, _] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    let chat = a.clone();
    f.s.store
        .transaction(move |db| {
            let run = db.run(&chat)?.unwrap();
            db.save_checkpoint_boundary(
                &chat,
                &json!({
                    "launched": true,
                    "launchedTurn": run["chatExecution"]["messageId"],
                    "prepared": { "cwd": "/saved" },
                }),
            )?;
            db.change_run(
                &chat,
                RunChanges {
                    resume_available: Some(false),
                    session_id: Some(None),
                    ..RunChanges::finished(RunStatus::Failed, now())
                },
            )?;
            let failed = db.run(&chat)?.unwrap();
            chats::settle_turn(db, &chat, &failed)?;
            assert!(db.has_pending_messages(&chat)?);
            assert!(!chats::skips_replay(db, &chat, &failed)?);
            Ok(())
        })
        .await
        .unwrap();
    let parent = &started["chatId"];
    let result = read(&f.s, parent).await;
    assert_eq!(result["candidates"][0]["state"], "failed");
    assert_eq!(result["candidates"][0]["canRetry"], false);
    let error = call(
        &f.s,
        "update_model_comparison",
        json!({
            "action": "retry",
            "candidateId": a,
            "chatId": parent,
            "requestId": id(),
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(error.status, 409);
}

#[tokio::test]
async fn a_blocker_preserves_partial_evidence_and_never_invents_results() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let [a, _] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    let run = f.s.store.run(&a).await.unwrap();
    finish(&f.s, &a, RunStatus::Succeeded, "").await;
    for reply in ["", "invalid report", &report().to_string()] {
        f.s.store
            .change_run(
                &a,
                RunChanges {
                    summary: Some(reply.to_owned()),
                    boundary: Some(json!({
                        "outcome": {
                            "messageId": run["chatExecution"]["messageId"],
                            "status": "blocked",
                            "reason": "Missing dependency",
                            "evidence": [],
                        },
                    })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let view = read(&f.s, &started["chatId"]).await;
        let result = &view["candidates"][0];
        assert_eq!(result["state"], "blocked");
        assert_eq!(result["error"], "Missing dependency");
        if reply.starts_with('{') {
            assert_eq!(result["report"], report()["summary"]);
            assert_eq!(result["tests"], json!(["skipped"]));
            assert_eq!(result["files"], report()["files"]);
            assert_eq!(result["changedTests"], true);
            assert_eq!(result["added"], 1);
            let child = a.clone();
            f.s.store
                .transaction(move |db| {
                    db.save_question(&serde_json::from_value(json!({
                        "id": id(),
                        "chatId": child,
                        "runId": child,
                        "status": "pending",
                        "blocking": true,
                        "fields": [{"id":"field","title":"Question"}],
                    }))?)?;
                    Ok(())
                })
                .await
                .unwrap();
            let pending = read(&f.s, &started["chatId"]).await;
            let mut expected = result.clone();
            expected["state"] = "question".into();
            expected["canChoose"] = false.into();
            assert_eq!(pending["candidates"][0], expected);
        } else {
            assert_eq!(
                result["report"].as_str(),
                (!reply.is_empty()).then_some(reply)
            );
            assert_eq!(result["tests"], json!([]));
            assert!(result["changedTests"].is_null());
        }
    }
}

#[tokio::test]
async fn an_opencode_trial_cannot_silently_drop_its_requested_effort() {
    let f = Fixture::new("local").await;
    let run = json!({
        "snapshot": {"agent": {
            "provider": "opencode",
            "model": "auto/model",
            "reasoning": "high",
        }},
    });
    let route = json!({"model":"other/model", "reasoning":""});
    let error = stage_model(&f.s, &run, &route).await.unwrap_err();
    assert_eq!(error.status, 409);
}
