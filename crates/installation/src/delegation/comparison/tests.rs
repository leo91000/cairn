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
        return Box::pin(crate::api::dispatch(s, &crate::http::Input {
            method: "POST".into(),
            path: path.into(),
            query: std::collections::HashMap::new(),
            headers: axum::http::HeaderMap::new(),
            body: args,
            identity: Some(crate::auth::InstallationIdentity::trusted(
                crate::auth::InstallationRole::Owner, "owner",
            )),
        })).await;
    }
    chat_operation(name)
        .unwrap()
        .invoke(s, args, ResumeContext::Human("owner".into()), None)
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
    s.store
        .change_run(
            chat,
            RunChanges {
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
async fn one_receipt_two_tasks_one_slot_and_no_parent_turn() {
    let f = Fixture::new("local").await;
    let args = request(&f).await;
    let (a, b) = tokio::join!(
        call(&f.s, "start_model_comparison", args.clone()),
        call(&f.s, "start_model_comparison", args.clone()),
    );
    let started = a.unwrap();
    assert_eq!(started, b.unwrap());
    let parent = text(&started, "chatId").to_owned();
    let [a, b] = candidates(&started);
    let s = &f.s;
    assert_eq!(s.chat_list().await.unwrap().len(), 3);
    assert_eq!(s.chat_detail(&parent).await.unwrap()["isComparison"], true);
    assert_eq!(s.chat_send(&parent, json!({ "id": id(), "text": "Third trial" })).await.unwrap_err().status,409);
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
    s.store
        .read(move |db| {
            assert!(db.run(&parent)?.is_none());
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
            db.set(&format!("chat-error:{failed}"), &json!("No capacity"), None)?;
            Ok(())
        })
        .await
        .unwrap();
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

#[tokio::test]
async fn only_matching_reports_count_and_selection_freezes_the_result() {
    let f = Fixture::new("local").await;
    let started = launch(&f).await;
    let parent = &started["chatId"];
    let [a, b] = candidates(&started);
    f.s.chat_tick(&HashSet::new()).await.unwrap();
    finish(&f.s, &a, RunStatus::Succeeded, &report().to_string()).await;
    let mut altered = report();
    altered["tests"][0]["command"] = "true".into();
    finish(&f.s, &b, RunStatus::Succeeded, &altered.to_string()).await;
    let view = read(&f.s, parent).await;
    let first = &view["candidates"][0];
    assert_eq!(first["state"], "complete");
    assert_eq!(first["tests"], json!(["skipped"]));
    assert_eq!(first["changedTests"], true);
    assert_eq!(first["observedProvider"], "codex");
    assert!(first["tokens"].is_null());
    assert_eq!(view["candidates"][1]["state"], "invalid");
    assert_eq!(view["candidates"][1]["tests"], json!([]));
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
    assert_eq!(choose(&a).await.unwrap()["selectedId"], a);
    assert!(choose(&b).await.is_err());
    assert_eq!(choose(&a).await.unwrap()["selectedId"], a);
    f.s.store
        .change_run(
            &a,
            RunChanges {
                summary: Some("Next turn".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        read(&f.s, parent).await["candidates"][0]["report"],
        report()["summary"]
    );
    f.s.store
        .read(move |db| {
            assert!(!trial(db, &a)?);
            assert!(trial(db, &b)?);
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
}

#[tokio::test]
async fn tools_share_the_same_result_and_recheck_grants() {
    let f = Fixture::new("local").await;
    let args = request(&f).await;
    let public = |scope: &str, name: &'static str, args| {
        crate::mcp_server::operation(
            &f.s,
            ResumeContext::Public(vec![scope.to_owned()], None),
            name,
            args,
        )
    };
    assert_eq!(
        public("read", "start_model_comparison", args.clone())
            .await
            .unwrap_err()
            .status,
        403
    );
    let started = public("manage", "start_model_comparison", args)
        .await
        .unwrap();
    let get = json!({"chatId":started["chatId"]});
    assert_eq!(
        public("read", "get_model_comparison", get.clone())
            .await
            .unwrap(),
        started
    );
    let caller =
        f.s.store
            .put_agent_fixture(json!({
                "id":id(),
                "access":{"installation":true},
            }))
            .await
            .unwrap();
    let bearer = bearer_for_agent(&f.s, text(&caller, "id"), "Read comparison").await;
    let retrieved =
        crate::installation_mcp::operation(&f.s, &bearer, "get_model_comparison", get.clone())
            .await
            .unwrap();
    assert_eq!(retrieved, read(&f.s, &started["chatId"]).await);
    let mut revoked = caller;
    revoked["access"]["installation"] = false.into();
    f.s.store.put_agent_fixture(revoked).await.unwrap();
    assert!(
        crate::installation_mcp::operation(&f.s, &bearer, "get_model_comparison", get)
            .await
            .is_err()
    );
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
