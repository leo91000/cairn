use super::*;

#[tokio::test]
async fn nested_failed_wait_does_not_hide_a_subsequent_committed_notification() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    let original = store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({ "id": "chat" }))?;
            let mut chat = conversation(db, "chat")?;
            chat.wakeup = Some(serde_json::from_value(json!({
                "id": "wait", "messageId": "request", "reason": "Waiting",
                "seconds": 60, "createdAt": 1, "wakeAt": 60_001,
            }))?);
            let saved = db.save_conversation(&chat)?;
            Ok(saved)
        })
        .await
        .unwrap();
    let before = store.revision();
    let mut invalid = original.clone();
    invalid.wakeup.as_mut().unwrap().seconds = 0;
    store
        .transaction(move |db| {
            assert!(db.save_conversation(&invalid).is_err());
            db.set("committed", &json!(true), None)?;
            Ok(())
        })
        .await
        .unwrap();

    assert_eq!(store.revision(), before + 1);
    assert_eq!(store.kv("committed").await.unwrap(), Some(json!(true)));
    let persisted = store.read(|db| conversation(db, "chat")).await.unwrap();
    assert_eq!(json!(persisted.wakeup), json!(original.wakeup));
}

fn fixture_chat(value: &Value) -> Conversation {
    let mut value = value.clone();
    value
        .as_object_mut()
        .unwrap()
        .entry("id")
        .or_insert_with(|| "chat".into());
    serde_json::from_value(value).unwrap()
}

fn validate_steer(db: &Db<'_>, chat: &Value, message: &Value) -> Result<()> {
    super::validate_steer(
        db,
        &fixture_chat(chat),
        &serde_json::from_value(message.clone())?,
    )
}

fn validate_speed(db: &Db<'_>, chat: &Value, message: &Value) -> Result<()> {
    super::validate_speed(
        db,
        &fixture_chat(chat),
        &serde_json::from_value(message.clone())?,
    )
}

fn require_plan_support(db: &Db<'_>, chat: &Value, message: &Value) -> Result<()> {
    super::require_plan_support(
        db,
        &fixture_chat(chat),
        &serde_json::from_value(message.clone())?,
    )
}

fn preparation_failed(db: &Db<'_>, chat: &Value, error: Error) -> Result<()> {
    super::preparation_failed(db, &fixture_chat(chat), error)
}

fn withdraw(db: &Db<'_>, chat: &str, message: &Value) -> Result<Value> {
    super::withdraw(db, chat, &serde_json::from_value(message.clone())?)
}

fn continue_run(
    db: &Db<'_>,
    chat: &Value,
    run: &Value,
    snapshot: &Value,
    execution: ChatExecution,
) -> Result<()> {
    super::continue_run(db, &fixture_chat(chat), run, snapshot, execution, None)
}

#[tokio::test]
async fn stale_chat_preparation_preserves_the_new_backend_and_the_queued_message() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store.transaction(|db| {
        db.add_run_fixture(&json!({
            "id": "run", "taskId": "chat", "createdAt": 0, "status": "succeeded",
            "environmentExpired": true, "environmentAdmissionRevision": "old",
            "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID, "provider": "codex", "access": { "backend": "firecracker" } } },
        }))?;
        db.save_conversation_boundary(&json!({ "id": "chat", "runId": "run", "agentId": crate::config::MAIN_AGENT_ID, "environmentExpired": true }))?;
        let stale = db.run("run")?.unwrap();
        let message = db.put_message(&json!({ "id": "next", "chatId": "chat", "text": "Keep queued", "status": "queued", "createdAt": 1 }))?;
        let mut chosen = stale["snapshot"].clone();
        chosen["agent"]["access"]["backend"] = "native".into();
        db.change_run("run", crate::runs::RunChanges {
            snapshot: Some(serde_json::from_value(chosen)?),
            boundary: Some(json!({ "environmentAdmissionRevision": "new" })),
            ..Default::default()
        })?;
        let before = db.run("run")?.unwrap();
        launch_turn(db, "chat", Some(stale.clone()), message, stale)?;
        assert_eq!(db.run("run")?.unwrap(), before);
        assert_eq!(db.messages("chat")?[0]["status"], "queued");
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn stale_chat_preparation_preserves_pending_environment_retirement() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store.transaction(|db| {
        crate::chat_plan_settings::save(db, cairn_contracts::ChatPlanSettings {
            enabled: true,
            ..Default::default()
        })?;
        db.save_conversation_boundary(&json!({
            "id": "chat", "agentId": crate::config::MAIN_AGENT_ID,
            "nativeProvenanceUnknown": false,
        }))?;
        db.add_run_fixture(&json!({
            "chatId": "chat", "status": "succeeded",
            "chatExecution": { "messageId": "previous", "text": "Done", "attachments": [], "recovery": false },
            "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID, "provider": "codex" } },
        }))?;
        let stale = db.run("chat")?.unwrap();
        db.save_agent(&serde_json::from_value(stale["snapshot"]["agent"].clone())?)?;
        let mut chat = conversation(db, "chat")?;
        chat.wakeup = Some(serde_json::from_value(json!({
            "id": "wait", "messageId": "previous", "reason": "Waiting for background work",
            "seconds": 60, "createdAt": 1, "wakeAt": 60_001,
        }))?);
        let preserved_wait = chat.wakeup.clone();
        db.save_conversation(&chat)?;
        let mut saved = RunCheckpoint::fresh(None);
        saved.runner_id = Some(Some("attempt".into()));
        saved.held_environment = Some(crate::worker::checkpoint::HeldEnvironment {
            attempt: "attempt".into(),
            generation: "generation".into(),
            expires_at: now() - 1,
        });
        saved.store_in(db, "chat")?;
        let message = send(db, "chat", parse_message(json!({
            "id": crate::config::id(), "text": "Follow-up",
        }))?, None, &crate::native::policy::Origin::default())?;
        assert!(conversation(db, "chat")?.wakeup.is_some());
        let before_admission = db.run("chat")?.unwrap();
        assert!(steering_run(db, &before_admission)?.is_none());
        launch_turn(db, "chat", Some(before_admission.clone()), message.clone(), stale.clone())?;
        assert_eq!(db.run("chat")?.unwrap(), before_admission);
        assert_eq!(db.messages("chat")?[0]["status"], "queued");
        assert!(RunCheckpoint::load_in(db, "chat")?.unwrap().held_environment.is_some());

        saved.retired_environment_deadline = saved.held_environment.take().map(|held| held.expires_at);
        saved.settled = Some(Some(crate::worker::checkpoint::Settled::from_state(
            &db.run_state("chat")?.unwrap(),
        )));
        saved.store_in(db, "chat")?;
        db.change_run("chat", crate::runs::RunChanges {
            status: Some(RunStatus::Queued),
            recovery_pending: Some(true),
            ..Default::default()
        })?;
        let mut retiring = db.run("chat")?.unwrap();
        assert!(steering_run(db, &before_admission)?.is_none());
        let arrived = message["createdAt"].as_i64().unwrap();
        let plan = send(db, "chat", parse_message(json!({
            "id": crate::config::id(), "text": "Plan the next change", "mode": "steer", "plan": true,
        }))?, None, &crate::native::policy::Origin::default())?;
        assert_eq!(plan["status"], "queued");
        assert!(conversation(db, "chat")?.wakeup.is_none());
        // The run view now reflects the wait the follow-up cleared on its conversation.
        retiring["wakeup"] = Value::Null;
        launch_turn(db, "chat", Some(stale.clone()), message, stale)?;
        assert_eq!(db.run("chat")?.unwrap(), retiring);
        assert_eq!(db.messages("chat")?[0]["status"], "queued");
        let mut saved = RunCheckpoint::load_in(db, "chat")?.unwrap();
        assert_eq!(saved.settled().unwrap().status, RunStatus::Succeeded);

        let mut outcome = crate::worker::checkpoint::Settled::failure(
            RunStatus::Failed,
            "The filesystem could not be flushed.",
        );
        outcome.finished_at = Some(arrived + 1);
        saved.settled = Some(Some(outcome.clone()));
        saved.retired_environment_deadline = Some(arrived);
        saved.store_in(db, "chat")?;
        let plan = send(db, "chat", parse_message(json!({
            "id": crate::config::id(), "text": "Plan after the interruption", "mode": "steer", "plan": true,
        }))?, None, &crate::native::policy::Origin::default())?;
        assert_eq!(plan["status"], "queued");
        let selected = send(db, "chat", parse_message(json!({
            "id": crate::config::id(), "text": "Choose a model for my turn", "mode": "steer", "model": "chosen-model",
        }))?, None, &crate::native::policy::Origin::default())?;
        let late = parse_message(json!({
            "id": crate::config::id(), "text": "Follow the selected model's turn", "mode": "steer",
        }))?;
        let queued = send(db, "chat", late.clone(), None, &crate::native::policy::Origin::default())?;
        assert_eq!(send(db, "chat", late, None, &crate::native::policy::Origin::default())?, queued);
        db.change_run("chat", outcome.run_changes())?;
        settle_turn(db, "chat", &db.run("chat")?.unwrap())?;
        assert!(db.messages("chat")?.iter().all(|message| message["status"] == "queued"));
        assert!(!conversation(db, "chat")?.paused);
        let first = next_queued(db, "chat")?.unwrap();
        let mut next = db.run("chat")?.unwrap();
        next["status"] = "running".into();
        next["chatExecution"]["messageId"] = first["id"].clone();
        next["snapshot"]["agent"]["model"] = "first-model".into();
        let mut stopping = db.run("chat")?.unwrap();
        stopping["cancelRequestedAt"] = (arrived + 2).into();
        assert!(turn_end(db, &stopping)? < arrived);
        saved.retired_environment_deadline = None;
        saved.store_in(db, "chat")?;
        assert!(steering_candidates(db, "chat", false, &next)?.is_empty());
        assert!(!continuation::has_unhandled_input(db, &conversation(db, "chat")?, &next)?);
        let mut chosen = db.conversation_message("chat", text(&selected, "id"))?.unwrap();
        assert_eq!(chosen.status, MessageStatus::Queued);
        assert_eq!(chosen.model, "chosen-model");
        chosen.model = "first-model".into();
        assert!(!changes_running_agent(&chosen, &next)?);
        assert!(!steering_fits_turn(db, &chosen, &next)?);
        db.save_message(&chosen)?;
        assert!(!continuation::has_unhandled_input(db, &conversation(db, "chat")?, &next)?);
        for closing in [false, true] {
            let mut chat = conversation(db, "chat")?;
            chat.wakeup = preserved_wait.clone();
            db.save_conversation(&chat)?;
            db.change_run("chat", crate::runs::RunChanges {
                status: Some(RunStatus::Succeeded), recovery_pending: Some(false), error: Some(None),
                ..Default::default()
            })?;
            saved.retired_environment_deadline = Some(arrived);
            saved.settled = Some(Some(crate::worker::checkpoint::Settled::from_state(&db.run_state("chat")?.unwrap())));
            if closing {
                saved.closing_held_generation = Some("generation".into());
                saved.held_environment = Some(crate::worker::checkpoint::HeldEnvironment {
                    attempt: "attempt".into(), generation: "generation".into(), expires_at: arrived,
                });
            }
            saved.store_in(db, "chat")?;
            let input = send(db, "chat", parse_message(json!({
                "id": crate::config::id(), "text": "Continue sooner", "mode": "steer",
            }))?, None, &crate::native::policy::Origin::default())?;
            assert!(conversation(db, "chat")?.wakeup.is_none());
            assert_eq!(db.kv(&retained_followup_key(text(&input, "id")))?.is_some(), closing);
        }
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn purging_question_markers_during_a_public_read_never_exposes_its_answer() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({ "id": "chat" }))?;
            let question: Question = serde_json::from_value(json!({
                "id": "private-question",
                "chatId": "chat",
                "runId": "run",
                "blocking": false,
                "status": "answering",
                "fields": [{ "id": "field", "title": "Private fixture", "secret": true }],
            }))?;
            save_question(db, &question)?;
            db.put_message(&json!({
                "id": "reply",
                "chatId": "chat",
                "text": "private-fixture-answer",
                "questionId": question.id,
                "answers": { "field": { "selected": [], "comment": "private-fixture-answer" } },
            }))?;
            Ok(())
        })
        .await
        .unwrap();
    let path = root.path().join("manager.db");
    let connection = rusqlite::Connection::open(&path).unwrap();
    // The view lets a second WAL connection purge the marker at the exact
    // point the reader captures the message, without production test hooks.
    connection
        .execute_batch(
            "ALTER TABLE chat_messages RENAME TO retained_messages;
CREATE VIEW chat_messages AS SELECT rowid AS rowid,id,chat_id,revision,purge_marker(text) AS text,
provider,model,reasoning,speed,mode,status,created_at,question_id,plan FROM retained_messages;",
        )
        .unwrap();
    connection
        .create_scalar_function(
            "purge_marker",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8,
            move |context| {
                let text: String = context.get(0)?;
                rusqlite::Connection::open(&path)?.execute(
                    "DELETE FROM chat_questions WHERE chat_id='chat' AND id='private-question'",
                    [],
                )?;
                Ok(text)
            },
        )
        .unwrap();
    let result = public_detail(&Db(&connection), "chat").unwrap();
    assert_eq!(result["messages"][0]["text"], "Private answer");
    assert!(!result.to_string().contains("private-fixture-answer"));
    assert!(connection.is_autocommit());
    assert!(
        Db(&connection)
            .question("chat", "private-question")
            .unwrap()
            .is_none()
    );
}

#[test]
fn automatic_profiles_keep_the_conversations_environment_on_follow_up_turns() {
    for backend in ["firecracker", "native"] {
        for message in [json!({}), json!({ "provider": "claude" })] {
            let previous = json!({ "snapshot": { "agent": { "provider": "codex", "access": { "backend": backend } } } });
            let mut next = json!({ "snapshot": { "agent": { "provider": "codex", "access": { "backend": "auto" } } } });
            select_agent(&mut next, Some(&previous), &message).unwrap();
            assert_eq!(next["snapshot"]["agent"]["access"]["backend"], backend);
        }
    }
}

#[tokio::test]
async fn a_merge_during_preparation_keeps_queued_work_unpaused() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let stale = json!({ "id": "chat", "agentId": "source", "paused": false });
            let transferred = json!({ "id": "chat", "agentId": "target", "paused": false });
            let transferred = db.save_conversation_boundary(&transferred)?;
            let queued =
                json!({ "id": "message", "chatId": "chat", "createdAt": 1, "status": "queued" });
            let queued = db.put_message(&queued)?;
            // The stale agent lookup failed before launch_turn's identity guard.
            preparation_failed(db, &stale, Error::not_found("Record not found"))?;
            assert_eq!(db.conversation_boundary("chat")?.unwrap(), transferred);
            assert!(db.kv("chat-error:chat")?.is_none());
            assert_eq!(db.messages("chat")?, vec![queued]);
            assert!(db.keys("turn-notice:")?.is_empty());
            db.0.execute(
                "INSERT INTO conversation_entry_writers VALUES('message','chat',?,'person','writer',NULL)",
                ["0".repeat(64)],
            )?;
            // A real error on the current profile still pauses and reports normally.
            preparation_failed(db, &transferred, Error::bad("Current preparation failed"))?;
            assert_eq!(db.conversation_boundary("chat")?.unwrap()["paused"], true);
            assert_eq!(
                db.kv("chat-error:chat")?.unwrap()["message"],
                "Current preparation failed"
            );
            // The person who asked learns that their turn never started.
            assert_eq!(db.kv("turn-notice:chat")?.unwrap()["accountId"], "writer");
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn chats_and_run_summaries_show_the_coding_agent_of_the_latest_turn() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            for (id, agent) in [
                ("switched", json!({ "provider": "claude" })),
                ("codex", json!({ "provider": "codex" })),
            ] {
                db.save_conversation_boundary(&json!({ "id": id, "agentId": "agent" }))?;
                let run = json!({
                    "chatId": id,
                    "createdAt": 0,
                    "status": "succeeded",
                    "snapshot": { "agent": agent },
                });
                db.add_run_fixture(&run)?;
            }
            db.save_conversation_boundary(&json!({ "id": "new", "agentId": "agent" }))?;

            let chats = list(db)?;
            let provider =
                |id: &str| chats.iter().find(|chat| chat["id"] == id).unwrap()["provider"].clone();
            assert_eq!(provider("switched"), "claude");
            assert_eq!(provider("codex"), "codex");
            assert!(provider("new").is_null());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_failed_turn_returns_what_it_never_delivered() {
    use crate::conversation_writers::{EntryWriter, record_message};

    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            // Stopped before its execution saved a checkpoint.
            db.save_conversation_boundary(&json!({
                "id": "chat",
                "agentId": crate::config::MAIN_AGENT_ID,
                "nativeProvenanceUnknown": false,
            }))?;
            let run = db.add_run_fixture(
                &json!({
                    "chatId": "chat",
                    "createdAt": 0,
                    "status": "cancelled",
                    "cancelRequestedAt": 500,
                    "finishedAt": 900,
                    "chatExecution": { "messageId": "turn", "text": "Turn", "attachments": [], "recovery": false },
                    "snapshot": { "agent": { "provider": "codex" } },
                }),
            )?;
            let profile = serde_json::from_value(run["snapshot"]["agent"].clone())?;
            db.save_agent(&profile)?;
            let message = |id: &str, status: &str, created_at: i64| {
                json!({
                    "id": id,
                    "chatId": "chat",
                    "text": id,
                    "status": status,
                    "createdAt": created_at,
                })
            };
            db.put_message(&message("delivered", "delivered", 10))?;
            // The turn's own message, never acknowledged, was written before others.
            db.put_message(&message("turn", "sending", 600))?;
            db.put_message(&message("follow-up", "queued", 400))?;
            db.put_message(&message("from-rule", "queued", 420))?;
            let mut answer = message("answer", "queued", 450);
            answer["questionId"] = "question".into();
            db.put_message(&answer)?;
            // Written after Stop was pressed: it starts the next turn.
            db.put_message(&message("after", "queued", 700))?;
            for id in ["turn", "follow-up"] {
                record_message(db, "chat", id, &EntryWriter::Person("alice".into()))?;
            }
            record_message(db, "chat", "from-rule", &EntryWriter::Rule("rule".into()))?;

            settle_turn(db, "chat", &run)?;
            // A turn is settled once: a person's later resumption is left alone.
            assert!(settled(db, &run)?);
            pause_in(db, "chat", false)?;
            settle_turn(db, "chat", &run)?;
            assert!(!conversation(db, "chat")?.paused);
            pause_in(db, "chat", true)?;
            let status = |id: &str| -> Result<MessageStatus> {
                Ok(find_message(db, "chat", id)?.unwrap().status)
            };
            assert_eq!(status("delivered")?, MessageStatus::Delivered);
            assert_eq!(status("turn")?, MessageStatus::Cancelled);
            assert_eq!(status("follow-up")?, MessageStatus::Cancelled);
            // A rule has no composer: its message stays queued behind a pause, as before.
            assert_eq!(status("from-rule")?, MessageStatus::Queued);
            assert!(conversation(db, "chat")?.paused);
            // Answers are not returned, and a message written since starts the next turn.
            assert_eq!(status("answer")?, MessageStatus::Queued);
            assert_eq!(status("after")?, MessageStatus::Queued);
            assert!(unsent(db, "chat", &run)?.returning.is_empty());

            // Only the person who wrote a message gets it back.
            let returned_to = |id: &str| -> Result<Value> {
                Ok(db
                    .messages("chat")?
                    .into_iter()
                    .find(|message| message["id"] == id)
                    .unwrap()["returnedTo"]
                    .clone())
            };
            assert_eq!(returned_to("turn")?, "alice");
            assert_eq!(returned_to("follow-up")?, "alice");
            assert!(returned_to("from-rule")?.is_null());
            assert!(returned_to("after")?.is_null());
            // The turn whose message went back cannot be replayed.
            assert!(turn_returned(db, "chat")?);
            let refused = crate::worker::control::requeue(db, "chat", None, None, None, None)
                .unwrap_err();
            assert!(refused.message.contains("went back"), "{}", refused.message);

            // Retrying a send whose message came back queues nothing: it is refused.
            let retried = send(
                db,
                "chat",
                json!({ "id": "follow-up", "text": "follow-up" }),
                None,
                &crate::native::policy::Origin::Human("alice".into()),
            )
            .unwrap_err();
            assert!(retried.message.contains("returned unsent"), "{}", retried.message);

            // The composer that restores a returned message withdraws it and its mark.
            edit_as(db, "chat", "turn", None, &crate::native::policy::Origin::Human("alice".into()))?;
            assert!(find_message(db, "chat", "turn")?.is_none());
            assert!(db.kv(&returned_key("turn"))?.is_none());

            // A message cancelled for another reason, such as deletion, goes to nobody.
            db.put_message(&message("deleted", "cancelled", 300))?;
            record_message(db, "chat", "deleted", &EntryWriter::Person("alice".into()))?;
            assert!(returned_to("deleted")?.is_null());

            // The next message starts a turn although the stopped one never launched, with
            // a new retry budget.
            db.change_run(
                "chat",
                crate::runs::RunChanges {
                    retry: Some(Some(serde_json::from_value(json!({
                        "attempt": 5, "limit": 5, "nextAttemptAt": null,
                        "cause": { "kind": "timeout", "message": "Old" },
                        "startedAt": 1, "deadlineAt": 2,
                    }))?)),
                    ..Default::default()
                },
            )?;
            pause_in(db, "chat", false)?;
            let after = db.messages("chat")?.into_iter().find(|message| message["id"] == "after").unwrap();
            launch_turn(db, "chat", Some(run.clone()), after, db.run("chat")?.unwrap())?;
            let launched = db.run("chat")?.unwrap();
            assert_eq!(launched["status"], "queued");
            assert_eq!(launched["chatExecution"]["messageId"], "after");
            assert!(launched["retry"].is_null());
            assert_eq!(status("after")?, MessageStatus::Sending);
            assert!(!turn_returned(db, "chat")?);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_failed_compaction_returns_nothing_and_holds_rule_messages() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let run = db.add_run_fixture(
                &json!({
                    "id": "run",
                    "taskId": "chat",
                    "createdAt": 0,
                    "status": "failed",
                    "finishedAt": 900,
                    "chatExecution": { "messageId": "first", "text": "", "attachments": [], "recovery": false, "operation": COMPACT },
                    "snapshot": { "agent": { "provider": "codex" } },
                }),
            )?;
            db.save_conversation_boundary(&json!({
                "id": "chat",
                "runId": "run",
                "agentId": "agent",
            }))?;
            db.put_message(&json!({
                "id": "person",
                "chatId": "chat",
                "text": "Next",
                "status": "queued",
                "createdAt": 100,
            }))?;
            crate::conversation_writers::record_message(
                db,
                "chat",
                "person",
                &crate::conversation_writers::EntryWriter::Person("alice".into()),
            )?;
            db.put_message(&json!({
                "id": "rule",
                "chatId": "chat",
                "text": "From a rule",
                "status": "queued",
                "createdAt": 200,
            }))?;
            // Nothing is returned: a person's message follows the compaction, while a
            // rule's waits behind a pause for a person, as after any failure.
            let unsent = unsent(db, "chat", &run)?;
            assert!(unsent.returning.is_empty());
            assert_eq!(unsent.held.iter().map(|message| message.id.as_str()).collect::<Vec<_>>(), ["rule"]);
            settle_turn(db, "chat", &run)?;
            assert!(conversation(db, "chat")?.paused);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn dismissing_or_repeating_a_delivery_decision_does_not_direct_execution() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let authority = json!({
                "nativePrincipals": ["alice"],
                "nativeAuthorityNodes": ["node"],
                "nativeProvenanceUnknown": false,
            });
            let mut chat = authority.clone();
            chat["id"] = "chat".into();
            chat["agentId"] = "agent".into();
            db.save_conversation_boundary(&chat)?;
            let mut run = authority.clone();
            run["chatId"] = "chat".into();
            run["status"] = "failed".into();
            run["snapshot"] = json!({ "agent": { "provider": "claude" } });
            db.add_run_fixture(&run)?;

            db.put_message(&json!({
                "chatId": "chat", "id": "message", "text": "Hi",
                "status": "cancelled", "createdAt": 100,
            }))?;
            for member in ["bob", "carol"] {
                let origin = crate::native::policy::Origin::Human(member.into());
                resolve_delivery(db, "chat", "message", false, &origin)?;
                for boundary in [
                    db.run("chat")?.unwrap(),
                    db.conversation_boundary("chat")?.unwrap(),
                ] {
                    for key in [
                        "nativePrincipals",
                        "nativeAuthorityNodes",
                        "nativeProvenanceUnknown",
                    ] {
                        assert_eq!(boundary[key], authority[key]);
                    }
                }
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn uncertain_launches_and_answers_are_held_not_returned() {
    use crate::conversation_writers::{EntryWriter, record_message};

    for (launched, answer) in [(true, false), (false, true)] {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(move |db| {
                let run = db.add_run_fixture(
                    &json!({
                        "id": "run",
                        "taskId": "chat",
                        "createdAt": 0,
                        "startedAt": 1,
                        "status": "failed",
                        "finishedAt": 900,
                        "chatExecution": { "messageId": "turn", "text": "Turn", "attachments": [], "recovery": false },
                        "snapshot": { "agent": { "provider": "codex" } },
                    }),
                )?;
                db.save_checkpoint_boundary("run", &json!({ "launched": launched }))?;
                db.save_conversation_boundary(&json!({
                    "id": "chat",
                    "runId": "run",
                    "agentId": "agent",
                }))?;
                let mut turn = json!({
                    "id": "turn",
                    "chatId": "chat",
                    "text": "turn",
                    "status": "sending",
                    "createdAt": 600,
                });
                if answer {
                    turn["questionId"] = "question".into();
                }
                db.put_message(&turn)?;
                record_message(db, "chat", "turn", &EntryWriter::Person("alice".into()))?;
                let steering = json!({
                    "id": "steering",
                    "chatId": "chat",
                    "text": "steer",
                    "mode": "steer",
                    "status": "sending",
                    "createdAt": 650,
                });
                db.put_message(&steering)?;
                record_message(db, "chat", "steering", &EntryWriter::Person("alice".into()))?;

                // The agent may have the message, or an answer cannot go back to a
                // composer: either waits, queued again, behind a pause as before.
                settle_turn(db, "chat", &run)?;
                let turn = find_message(db, "chat", "turn")?.unwrap();
                assert_eq!(turn.status, MessageStatus::Queued, "launched {launched}");
                // Steering sent to a launched turn may have been read; never launched, it
                // goes back with the turn.
                let steering = find_message(db, "chat", "steering")?.unwrap();
                let expected = if launched { MessageStatus::Queued } else { MessageStatus::Cancelled };
                assert_eq!(steering.status, expected, "launched {launched}");
                // A message written since does not skip the replay of the held turn, which
                // tells the agent to check what it already did.
                db.put_message(&json!({
                    "id": "since",
                    "chatId": "chat",
                    "text": "since",
                    "status": "queued",
                    "createdAt": 1000,
                }))?;
                assert!(!skips_replay(db, "chat", &run)?);
                assert!(conversation(db, "chat")?.paused);
                assert!(!turn_returned(db, "run")?);
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn launches_without_a_message_are_not_this_turns() {
    use crate::conversation_writers::{EntryWriter, record_message};

    // A mission continued in chat: its launch delivered none of the chat's messages.
    // A turn without a message that launched may have read the steering it claimed.
    for (message_id, returned) in [(Some("turn"), true), (None, false)] {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(move |db| {
                let mut execution = json!({ "text": "", "attachments": [], "recovery": false });
                if let Some(id) = message_id {
                    execution["messageId"] = id.into();
                }
                let run = db.add_run_fixture(&json!({
                    "id": "run",
                    "taskId": "chat",
                    "createdAt": 0,
                    "startedAt": 1,
                    "status": "cancelled",
                    "cancelRequestedAt": 500,
                    "finishedAt": 900,
                    "chatExecution": execution,
                    "snapshot": { "agent": { "provider": "codex" } },
                }))?;
                db.save_checkpoint_boundary(
                    "run",
                    &json!({
                        "launched": true,
                        "launchedTurn": "",
                    }),
                )?;
                db.save_conversation_boundary(&json!({
                    "id": "chat",
                    "runId": "run",
                    "agentId": "agent",
                }))?;
                if message_id.is_some() {
                    db.put_message(&json!({
                        "id": "turn",
                        "chatId": "chat",
                        "text": "turn",
                        "status": "sending",
                        "createdAt": 100,
                    }))?;
                    record_message(db, "chat", "turn", &EntryWriter::Person("alice".into()))?;
                }
                db.put_message(&json!({
                    "id": "steering",
                    "chatId": "chat",
                    "text": "steer",
                    "mode": "steer",
                    "status": "sending",
                    "createdAt": 200,
                }))?;
                record_message(db, "chat", "steering", &EntryWriter::Person("alice".into()))?;
                settle_turn(db, "chat", &run)?;
                let expected = if returned {
                    MessageStatus::Cancelled
                } else {
                    MessageStatus::Queued
                };
                assert_eq!(
                    find_message(db, "chat", "steering")?.unwrap().status,
                    expected,
                    "{message_id:?}"
                );
                if returned {
                    assert_eq!(
                        find_message(db, "chat", "turn")?.unwrap().status,
                        MessageStatus::Cancelled
                    );
                    assert!(turn_returned(db, "run")?);
                }
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn an_answer_claimed_after_stop_replays_the_stopped_turn() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let run = db.add_run_fixture(
                &json!({
                    "id": "run",
                    "taskId": "chat",
                    "createdAt": 0,
                    "startedAt": 1,
                    "status": "cancelled",
                    "cancelRequestedAt": 500,
                    "finishedAt": 900,
                    "chatExecution": { "messageId": "turn", "text": "Turn", "attachments": [], "recovery": false },
                    "snapshot": { "agent": { "provider": "codex" } },
                }),
            )?;
            db.save_checkpoint_boundary("run", &json!({
                "launched": true,
                "launchedTurn": "turn",
            }))?;
            db.save_conversation_boundary(&json!({
                "id": "chat",
                "runId": "run",
                "agentId": "agent",
            }))?;
            db.put_message(&json!({
                "id": "turn",
                "chatId": "chat",
                "text": "turn",
                "status": "delivered",
                "createdAt": 100,
            }))?;
            // Answered while the turn was being stopped: the stopping agent claimed it.
            db.put_message(&json!({
                "id": "answer",
                "chatId": "chat",
                "text": "answer",
                "questionId": "question",
                "mode": "steer",
                "status": "sending",
                "createdAt": 600,
            }))?;
            db.put_message(&json!({
                "id": "since",
                "chatId": "chat",
                "text": "since",
                "status": "queued",
                "createdAt": 1000,
            }))?;
            settle_turn(db, "chat", &run)?;
            // The agent may have read the answer: it is held, and resuming replays the
            // turn first, as a recovery, before the message written since.
            assert_eq!(find_message(db, "chat", "answer")?.unwrap().status, MessageStatus::Sending);
            assert!(conversation(db, "chat")?.paused);
            assert!(turn_held(db, "chat", &run)?);
            assert!(!skips_replay(db, "chat", &run)?);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn antigravity_follow_up_refusal_keeps_the_queue_available_without_replay() {
    use crate::conversation_writers::{EntryWriter, record_message};

    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let run = db.add_run_fixture(
                &json!({
                    "id": "run", "taskId": "chat", "status": "failed",
                    "startedAt": 1, "finishedAt": 900,
                    "chatExecution": {"messageId":"initial","text":"Initial","attachments":[]},
                    "snapshot": {"agent":{"provider":"antigravity"}},
                }),
            )?;
            db.save_checkpoint_boundary("run", &json!({
                "launched": true,
                "launchedTurn": "initial",
                "antigravityFreshInputFor": "initial",
            }))?;
            db.save_conversation_boundary(&json!({"id":"chat","runId":"run","agentId":"agent"}))?;
            db.put_message(&json!({
                "id": "initial", "chatId": "chat", "text": "Initial", "status": "sending", "createdAt": 50,
            }))?;
            db.put_message(&json!({
                "id": "steer", "chatId": "chat", "text": "Steer", "mode": "steer", "status": "sending", "createdAt": 100,
            }))?;
            record_message(db, "chat", "steer", &EntryWriter::Person("alice".into()))?;
            db.put_message(&json!({
                "id": "rule", "chatId": "chat", "text": "Queued rule", "status": "queued", "createdAt": 150,
            }))?;
            db.put_message(&json!({
                "id": "claimed", "chatId": "chat", "text": "Claimed rule steer",
                "mode": "steer", "status": "sending", "createdAt": 200,
            }))?;
            db.save_question(&serde_json::from_value(json!({
                "id": "question", "chatId": "chat", "runId": "run",
                "status": "answering", "blocking": true, "messageId": "answer",
                "fields": [{"id": "field", "title": "Test question"}],
            }))?)?;
            db.put_message(&json!({
                "id": "answer", "chatId": "chat", "questionId": "question",
                "text": "Claimed answer", "mode": "steer", "status": "sending", "createdAt": 250,
            }))?;

            settle_turn(db, "chat", &run)?;
            assert_eq!(find_message(db, "chat", "initial")?.unwrap().status, MessageStatus::Cancelled);
            assert_eq!(find_message(db, "chat", "steer")?.unwrap().status, MessageStatus::Cancelled);
            assert_eq!(find_message(db, "chat", "claimed")?.unwrap().status, MessageStatus::Cancelled);
            assert_eq!(find_message(db, "chat", "answer")?.unwrap().status, MessageStatus::Cancelled);
            let question = find_question(db, "chat", "question")?.unwrap();
            assert_eq!(question.status, QuestionStatus::Cancelled);
            assert!(!question.blocking);
            assert!(db.kv(&returned_key("steer"))?.is_some());
            assert!(conversation(db, "chat")?.paused);
            assert!(skips_replay(db, "chat", &run)?);
            pause_in(db, "chat", false)?;
            assert!(!conversation(db, "chat")?.paused);
            assert_eq!(find_message(db, "chat", "rule")?.unwrap().status, MessageStatus::Queued);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn an_unknown_paid_retry_cannot_switch_engines_while_waiting_for_an_account() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let run = db.add_run_fixture(&json!({
                "id": "run", "taskId": "chat", "status": "queued",
                "accountWaitReason": "Waiting for a Antigravity account with available usage.",
                "chatExecution": {"messageId":"input","text":"Continue","attachments":[]},
                "snapshot": {"agent":{"provider":"antigravity"}},
            }))?;
            assert!(super::coding_agent::provider_blocked(db, &run)?);
            db.save_checkpoint_boundary(
                "run",
                &json!({
                    "launched": true,
                    "launchedTurn": "input",
                    "antigravityPaidTurn": "input",
                }),
            )?;
            assert!(!super::coding_agent::provider_blocked(db, &run)?);
            let chat = json!({"id":"chat","runId":"run","agentId":"agent"});
            let mut switching = run.clone();
            switching["snapshot"]["agent"]["provider"] = "codex".into();
            let execution = serde_json::from_value(run["chatExecution"].clone())?;
            let error = continue_run(db, &chat, &run, &switching, execution).unwrap_err();
            assert_eq!(error.message, crate::antigravity::FRESH_INPUT_MESSAGE);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn native_history_cannot_switch_agents_while_waiting_for_an_account() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let run = db.add_run_fixture(&json!({
                "id": "run", "taskId": "chat", "status": "queued",
                "accountWaitReason": "Waiting for a Codex account with available usage.",
                "chatExecution": { "messageId": "input", "text": "Continue", "attachments": [] },
                "snapshot": { "agent": { "provider": "codex" } },
                "sessionId": "saved-session",
            }))?;
            assert!(super::coding_agent::provider_blocked(db, &run)?);
            db.save_checkpoint_boundary(
                "run",
                &json!({
                    "launched": true,
                    "launchedTurn": "input",
                    "nativeHistory": {
                        "messageId": "input",
                        "provider": "codex",
                        "sessionId": "saved-session",
                        "requireSaved": false,
                    },
                }),
            )?;
            assert!(!super::coding_agent::provider_blocked(db, &run)?);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_dispatched_wait_cannot_replay_when_switching_coding_agents() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let run = db.add_run_fixture(&json!({
                "id": "run", "taskId": "chat", "status": "failed",
                "sessionId": "saved-session", "waitInputId": "wake",
                "error": "You've hit your individual spend limit",
                "chatExecution": { "messageId": "wake", "text": "Continue from the receipt", "attachments": [] },
                "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID, "provider": "claude" } },
            }))?;
            db.save_agent(&serde_json::from_value(run["snapshot"]["agent"].clone())?)?;
            db.save_conversation_boundary(&json!({
                "id": "chat", "runId": "run", "agentId": crate::config::MAIN_AGENT_ID,
                "nativeProvenanceUnknown": false,
            }))?;
            db.save_checkpoint_boundary(
                "run",
                &json!({ "launched": true, "launchedTurn": "wake", "prepared": { "cwd": "/saved" } }),
            )?;
            let chat = db.conversation_boundary("chat")?.unwrap();
            let mut replacement = run.clone();
            replacement["snapshot"]["agent"]["provider"] = "codex".into();
            let eligible = super::coding_agent::provider_blocked(db, &run)?;
            let accepted = continue_run(
                db,
                &chat,
                &run,
                &replacement,
                serde_json::from_value(run["chatExecution"].clone())?,
            )
            .is_ok();
            assert_eq!((eligible, accepted), (false, false));
            assert_eq!(db.run("run")?.unwrap(), run);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn planned_native_pause_does_not_bind_a_provider_handoff_to_the_old_session() {
    for provider in ["claude", "antigravity"] {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store.transaction(move |db| {
            let run = db.add_run_fixture(&json!({
                "id": "run", "taskId": "chat", "status": "queued",
                "accountWaitReason": format!("Waiting for a {provider} account with available usage."),
                "sessionId": "saved-session",
                "chatExecution": { "messageId": "input", "text": "Continue", "attachments": [] },
                "snapshot": { "agent": {
                    "id": crate::config::MAIN_AGENT_ID, "provider": provider,
                    "access": { "backend": "native" },
                } },
            }))?;
            db.save_agent(&serde_json::from_value(run["snapshot"]["agent"].clone())?)?;
            db.save_conversation_boundary(&json!({
                "id": "chat", "runId": "run", "agentId": crate::config::MAIN_AGENT_ID,
                "nativeProvenanceUnknown": false,
            }))?;
            db.save_checkpoint_boundary("run", &json!({
                "launched": true, "launchedTurn": "input",
                "prepared": { "cwd": "/saved", "backend": "native", "isolated": true },
                "pausedNativeInput": { "messageId": "input", "awaitingDispatch": true },
                "antigravityManualResume": (provider == "antigravity").then(|| json!({ "messageId": "input" })),
            }))?;
            let chat = db.conversation_boundary("chat")?.unwrap();
            let mut replacement = run.clone();
            replacement["snapshot"]["agent"]["provider"] = "codex".into();
            assert!(super::coding_agent::provider_blocked(db, &run)?);
            continue_run(db, &chat, &run, &replacement, serde_json::from_value(run["chatExecution"].clone())?)?;

            let switched = db.run("run")?.unwrap();
            assert_eq!(switched["snapshot"]["agent"]["provider"], "codex");
            assert!(switched["sessionId"].is_null());
            assert_eq!(switched["chatExecution"]["messageId"], "input");
            let saved = RunCheckpoint::load_in(db, "run")?.unwrap();
            assert_eq!(saved.launched_turn.as_deref(), Some("input"));
            assert!(saved.paused_native_input.is_none());
            assert!(saved.antigravity_manual_resume.is_none());
            Ok(())
        }).await.unwrap();
    }
}

#[tokio::test]
async fn a_turn_records_its_start_and_a_relaunch_keeps_what_its_block_protected() {
    // (relaunch of the same turn, start recorded before: absent for a first turn)
    for (recovery, started) in [(false, Some(10)), (true, Some(10)), (true, None)] {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store.transaction(move |db| {
            let run = db.add_run_fixture(&json!({
                "id": "run", "taskId": "chat", "status": "succeeded",
                "turnStartedAt": started,
                "outcome": { "status": "blocked", "reason": "CI failed", "evidence": [], "messageId": "input" },
                "chatExecution": { "messageId": "input", "text": "Continue", "attachments": [], "recovery": recovery },
                "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID, "provider": "codex" } },
            }))?;
            db.save_agent(&serde_json::from_value(run["snapshot"]["agent"].clone())?)?;
            db.save_conversation_boundary(&json!({
                "id": "chat", "runId": "run", "agentId": crate::config::MAIN_AGENT_ID,
                "nativeProvenanceUnknown": false,
            }))?;
            db.save_checkpoint_boundary("run", &json!({ "launched": true, "launchedTurn": "input" }))?;
            let chat = db.conversation_boundary("chat")?.unwrap();
            continue_run(db, &chat, &run, &run, serde_json::from_value(run["chatExecution"].clone())?)?;

            let next = db.run("run")?.unwrap();
            assert!(next["outcome"].is_null());
            if recovery {
                // A first turn has no start to keep, so its relaunch retires nothing.
                assert_eq!(next["turnStartedAt"], json!(started));
                assert_eq!(next["earlierQuestionsKept"], true);
            } else {
                assert!(next["turnStartedAt"].as_i64().unwrap() > 10);
                assert_eq!(next["earlierQuestionsKept"], false);
            }
            Ok(())
        }).await.unwrap();
    }
}

#[tokio::test]
async fn switching_before_wait_dispatch_keeps_the_receipt_binding() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let run = db.add_run_fixture(&json!({
                "id": "run", "taskId": "chat", "status": "queued",
                "accountWaitReason": "Waiting for a Claude Code account with available usage.",
                "sessionId": "saved-session", "waitInputId": "wake",
                "chatExecution": { "messageId": "wake", "text": "Continue from the receipt", "attachments": [] },
                "snapshot": { "agent": {
                    "id": crate::config::MAIN_AGENT_ID, "provider": "claude",
                    "access": { "installation": true },
                } },
            }))?;
            db.save_agent(&serde_json::from_value(run["snapshot"]["agent"].clone())?)?;
            db.save_conversation_boundary(&json!({
                "id": "chat", "runId": "run", "agentId": crate::config::MAIN_AGENT_ID,
                "nativeProvenanceUnknown": false,
            }))?;
            db.save_checkpoint_boundary(
                "run",
                &json!({ "launched": true, "launchedTurn": "previous-turn", "prepared": { "cwd": "/saved" } }),
            )?;
            let job = id();
            let outcome = json!({
                "state": "finished", "receiptObservedAt": 2,
                "receipt": {
                    "exitCode": 0, "elapsedMs": 500, "stopped": false, "timedOut": false,
                    "logTail": "fixture completed receipt", "logTruncated": false,
                },
            });
            db.0.execute(
                "INSERT INTO background_jobs VALUES('request','run','attempt',?,'fixture',?)",
                rusqlite::params![job, outcome.to_string()],
            )?;
            let observation = wait_for::authorized_job_outcome(db, &run, &job)?.unwrap();
            db.event("run", &EventKind::ChatWakeup, "", Some(&json!({
                "id": "wake", "messageId": "previous-turn", "reason": "Wait", "seconds": 1,
                "createdAt": 1, "wakeAt": 1001, "observation": observation,
                "condition": { "type": "job_finished", "jobId": job },
            })))?;
            let chat = db.conversation_boundary("chat")?.unwrap();
            let mut replacement = run.clone();
            replacement["snapshot"]["agent"]["provider"] = "codex".into();
            assert!(super::coding_agent::provider_blocked(db, &run)?);
            continue_run(
                db,
                &chat,
                &run,
                &replacement,
                serde_json::from_value(run["chatExecution"].clone())?,
            )?;
            let mut switched = db.run("run")?.unwrap();
            assert_eq!(switched["snapshot"]["agent"]["provider"], "codex");
            assert_eq!(switched["waitInputId"], "wake");
            assert!(!text(&switched["chatExecution"], "text").contains("fixture completed receipt"));
            assert!(continuation::append_wait_input(db, &mut switched)?.is_some());
            assert!(text(&switched["chatExecution"], "text").contains("fixture completed receipt"));

            // The replacement unit refused admission before receiving the
            // scheduled wake. Its input lives in the event, not the queue.
            let mut saved = RunCheckpoint::load_in(db, "run")?.unwrap();
            saved.prepared = Some(Some(json!({ "backend": "native", "isolated": true })));
            saved.turn_pending = None;
            saved.start_rejected = Some(true);
            assert!(!saved.launched());
            assert!(!saved.wait_launch_claimed(&switched));
            saved.store_in(db, "run")?;
            db.change_run("run", crate::runs::RunChanges {
                status: Some(RunStatus::Failed),
                recovery_pending: Some(false),
                finished_at: Some(Some(now())),
                ..Default::default()
            })?;
            let failed = db.run("run")?.unwrap();
            assert!(!skips_replay(db, "chat", &failed)?);
            let mut resumed = crate::worker::control::requeue(db, "run", Some("wake"), None, None, None)?;
            assert_eq!(resumed["status"], "queued");
            assert_eq!(resumed["waitInputId"], "wake");
            assert!(continuation::append_wait_input(db, &mut resumed)?.is_some());
            assert!(text(&resumed["chatExecution"], "text").contains("fixture completed receipt"));
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_paused_takeover_still_fences_steering_when_its_wakeup_is_replaced() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({
                "id": "chat", "paused": true,
                "wakeup": { "id": "wait", "messageId": "turn", "reason": "Wait", "seconds": 1,
                    "createdAt": now() - 1_000, "wakeAt": now() },
            }))?;
            let run = db.add_run_fixture(&json!({
                "chatId": "chat", "status": "running", "cancelRequestedAt": now(),
                "chatExecution": { "messageId": "turn", "text": "Wake", "attachments": [] },
            }))?;
            // Ordinary paused turns still use the existing questionnaire delivery path.
            assert!(steering_run(db, &run)?.is_some());

            let chat = conversation(db, "chat")?;
            continuation::request_takeover(db, &chat, &run, now())?;
            assert!(steering_run(db, &run)?.is_none());
            continuation::supersede_wakeup(db, "chat")?;
            assert!(steering_run(db, &run)?.is_none());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn preferred_steering_requires_an_open_provider_for_the_current_attempt() {
    use crate::worker::progress::Progress;

    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let message = serde_json::from_value(json!({
                "id": "guide",
                "text": "Change the merge rule",
                "mode": "steer",
            }))?;
            for provider in Provider::ALL {
                let id = provider.as_str();
                db.add_run_fixture(&json!({
                    "chatId": id,
                    "status": "running",
                    "chatExecution": { "messageId": "current" },
                    "snapshot": { "agent": { "provider": provider } },
                }))?;
                let chat = conversation(db, id)?;
                let ready = || can_steer_now(db, &chat, &message);
                let mut saved = RunCheckpoint::fresh(None);
                saved.launched = Some(true);
                saved.launched_turn = Some("current".into());
                saved.runner_id = Some(Some("attempt".into()));
                saved.turn_pending = Some(true);
                saved.store_in(db, id)?;
                assert!(!ready()?);

                saved.turn_pending = None;
                saved.store_in(db, id)?;
                let mut progress = Progress::launched(
                    "execution".into(),
                    Some("attempt".into()),
                    None,
                    Some("current".into()),
                    now(),
                );
                progress.store_in(db, id)?;
                assert!(!ready()?);

                let replay = json!({
                    "type": "item.completed",
                    "item": { "id": "reply", "type": "agent_message", "text": "Saved reply" },
                });
                assert!(progress.observe(&replay, now()));
                progress.store_in(db, id)?;
                assert!(!ready()?);

                if provider == Provider::Claude {
                    db.update_run_boundary(id, &json!({ "sideQuestions": false }))?;
                } else {
                    db.event(id, &EventKind::TurnStarted, "", None)?;
                    progress.observe(&json!({ "type": "turn.started" }), now());
                    progress.store_in(db, id)?;
                }
                assert!(ready()?, "{provider:?}");
                saved.runner_id = Some(Some("replacement".into()));
                saved.store_in(db, id)?;
                assert!(!ready()?);
                saved.runner_id = Some(Some("attempt".into()));
                saved.store_in(db, id)?;
                db.update_run_boundary(id, &json!({ "sideQuestionsClosed": true }))?;
                assert!(!ready()?);
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn steering_waits_until_a_retained_native_provider_is_admitted() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let run = db.add_run_fixture(
                &json!({
                    "id": "run", "taskId": "chat", "status": "running",
                    "chatExecution": { "messageId": "wake", "text": "Wake", "attachments": [] },
                }),
            )?;
            let mut checkpoint = json!({
                "turnPending": true,
                "prepared": { "backend": "native" },
                "heldEnvironment": { "attempt": "runner", "generation": "generation", "expiresAt": now() + 60_000 },
            });
            db.save_checkpoint_boundary("run", &checkpoint)?;
            assert!(steering_run(db, &run)?.is_none());
            checkpoint["turnPending"] = false.into();
            db.save_checkpoint_boundary("run", &checkpoint)?;
            assert!(steering_run(db, &run)?.is_some());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_new_message_supersedes_an_uncertain_native_wakeup() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let run = db.add_run_fixture(
                &json!({
                    "id": "run", "taskId": "chat", "status": "failed",
                    "sessionId": "same-session", "startedAt": 1, "finishedAt": 900,
                    "chatExecution": { "messageId": "wake", "text": "Wake", "attachments": [] },
                    "snapshot": { "agent": { "provider": "claude" } },
                }),
            )?;
            db.save_checkpoint_boundary(
                "run",
                &json!({
                    "launched": true,
                    "launchedTurn": "wake",
                    "runnerId": "retained-environment",
                    "prepared": { "backend": "native", "isolated": true },
                    "heldEnvironment": {
                        "attempt": "retained-environment", "generation": "generation",
                        "expiresAt": now() + 60_000,
                    },
                    "nativeResume": { "state": "dispatched", "deadline": 1000 },
                }),
            )?;
            let chat = json!({ "id": "chat", "runId": "run", "agentId": "agent", "paused": true });
            db.save_conversation_boundary(&chat)?;

            db.put_message(&json!({
                "id": "wake", "chatId": "chat", "text": "Wake", "status": "sending", "createdAt": 20,
            }))?;
            db.put_message(&json!({
                "id": "fresh", "chatId": "chat", "text": "New request", "status": "queued", "createdAt": 950,
            }))?;
            assert!(skips_replay(db, "chat", &run)?);
            settle_turn(db, "chat", &run)?;
            assert_eq!(find_message(db, "chat", "wake")?.unwrap().status, MessageStatus::Cancelled);
            assert!(!turn_returned(db, "run")?);
            assert!(db.kv(&returned_key("wake"))?.is_none());
            pause_in(db, "chat", false)?;
            let next = next_queued(db, "chat")?.unwrap();
            assert_eq!(next["id"], "fresh");

            let mut execution: ChatExecution =
                serde_json::from_value(run["chatExecution"].clone())?;
            assert!(continue_run(db, &chat, &run, &run, execution.clone()).is_err());
            execution.message_id = "fresh".into();
            continue_run(db, &chat, &run, &run, execution)?;

            let checkpoint = RunCheckpoint::load_in(db, "run")?.unwrap();
            assert!(checkpoint.native_resume.is_none());
            assert_eq!(checkpoint.runner_id(), Some("retained-environment"));
            let current = db.run("run")?.unwrap();
            assert_eq!(current["chatExecution"]["messageId"], "fresh");
            assert_eq!(current["sessionId"], "same-session");
            assert_eq!(current["recoveryPending"], true);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn steering_waits_for_the_recovered_native_turn_to_acknowledge_input() {
    check_recovered_native_steering(true).await;
    check_recovered_native_steering(false).await;
}

async fn check_recovered_native_steering(retained: bool) {
    use crate::conversation_writers::{EntryWriter, record_message};
    use crate::worker::checkpoint::NativeResume;

    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(move |db| {
            let run = db.add_run_fixture(&json!({
                "id": "run", "taskId": "chat", "status": "running",
                "sessionId": "saved-session", "startedAt": 1,
                "chatExecution": {"messageId": "wake", "text": "Wake", "attachments": []},
                "snapshot": {"agent": {"provider": "claude"}},
            }))?;
            db.save_conversation_boundary(&json!({"id": "chat", "runId": "run"}))?;
            db.put_message(&json!({
                "id": "fresh", "chatId": "chat", "text": "New request", "status": "queued",
                "mode": "steer", "createdAt": 20,
            }))?;
            record_message(db, "chat", "fresh", &EntryWriter::Person("alice".into()))?;

            let deadline = now() + 60_000;
            let mut state = json!({
                "runnerId": "replacement", "launched": true, "launchedTurn": "wake",
                "prepared": { "backend": "native", "isolated": true },
            });
            if retained {
                state["nativeResume"] = json!(NativeResume::Preparing { deadline });
            } else {
                state["pausedNativeInput"] =
                    json!({ "messageId": "prior", "awaitingDispatch": true });
                RunCheckpoint::from_value(state.clone())?.store_in(db, "run")?;
                assert!(steering_run(db, &run)?.is_some());

                state["pausedNativeInput"]["messageId"] = "wake".into();
            }
            let preparing = RunCheckpoint::from_value(state)?;
            preparing.store_in(db, "run")?;
            assert!(steering_run(db, &run)?.is_none());

            let mut saved = preparing.clone();
            saved.record_native_dispatch(
                Some("wake".into()),
                "controller-turn".into(),
                retained.then_some(deadline),
            );
            saved.store_in(db, "run")?;
            assert!(steering_run(db, &run)?.is_none());

            saved.native_steering_ready = Some(true);
            saved.store_in(db, "run")?;
            assert!(steering_run(db, &run)?.is_some());
            saved.native_steering_ready = None;
            saved.store_in(db, "run")?;
            db.change_run(
                "run",
                crate::runs::RunChanges::finished(RunStatus::Failed, 25),
            )?;
            let failed = db.run("run")?.unwrap();
            if !retained {
                preparing.store_in(db, "run")?;
                assert_eq!(
                    super::turns::unsent(db, "chat", &failed)?
                        .held
                        .first()
                        .map(|message| message.id.as_str()),
                    Some("fresh")
                );
            }
            for state in [
                NativeResume::Preparing { deadline },
                NativeResume::WaitingForStorage { deadline },
            ] {
                let mut unsent = saved.clone();
                unsent.native_recovery_turn = None;
                unsent.native_resume_quota_required = Some(true);
                unsent.native_resume = Some(state);
                unsent.store_in(db, "run")?;
                assert_eq!(
                    super::turns::unsent(db, "chat", &failed)?
                        .held
                        .first()
                        .map(|msg| msg.id.as_str()),
                    Some("fresh")
                );
            }
            saved.store_in(db, "run")?;
            settle_turn(db, "chat", &db.run("run")?.unwrap())?;
            assert_eq!(
                find_message(db, "chat", "fresh")?.unwrap().status,
                MessageStatus::Queued
            );
            assert!(db.kv(&returned_key("fresh"))?.is_none());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn stopped_native_wake_keeps_the_steering_omitted_from_its_inbox() {
    use crate::conversation_writers::{EntryWriter, record_message};
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    let run = store
        .transaction(|db| {
            let run = db.add_run_fixture(&json!({
                "id": "run", "taskId": "chat", "status": "running",
                "sessionId": "saved-session", "startedAt": 1,
                "chatExecution": {"messageId": "wake", "text": "Wake", "attachments": []},
                "snapshot": {"agent": {"provider": "claude"}},
            }))?;
            db.save_conversation_boundary(&json!({"id": "chat", "runId": "run"}))?;
            for (id, created) in [("included", 2), ("omitted", 3)] {
                db.put_message(&json!({
                    "id": id, "chatId": "chat", "text": "Steer", "status": "queued",
                    "mode": "steer", "createdAt": created,
                }))?;
                record_message(db, "chat", id, &EntryWriter::Person("alice".into()))?;
            }
            RunCheckpoint::from_value(json!({
                "runnerId": "replacement", "launched": true, "launchedTurn": "wake",
                "prepared": {"backend": "native", "isolated": true},
                "nativeRecoveryTurn": "provider-turn", "nativeSteeringReady": true,
                "nativeResumeQuotaRequired": true,
                "nativeResume": {"state": "dispatched", "deadline": now() + 60_000},
            }))?
            .store_in(db, "run")?;
            Ok(run)
        })
        .await
        .unwrap();
    let claim_run = run.clone();
    let candidates = store
        .read(move |db| steering_candidates(db, "chat", false, &claim_run))
        .await
        .unwrap();
    assert_eq!(candidates.len(), 2);
    let directory = root.path().join("inbox");
    tokio::fs::create_dir_all(directory.join("messages.json"))
        .await
        .unwrap();
    let publish = |selected: Vec<Value>| {
        super::side_questions::publish_inbox(
            &store,
            "run",
            "",
            &directory,
            selected.clone(),
            Some(super::side_questions::SteeringClaim {
                run: run.clone(),
                chat_id: "chat".into(),
                candidates: selected,
            }),
        )
    };
    let observer = crate::chat_inbox::Observer::register(&directory).unwrap();
    assert!(
        publish(candidates[..1].to_vec()).await.is_err(),
        "rename over a directory must fail"
    );
    let status = store
        .read(|db| Ok(find_message(db, "chat", "included")?.unwrap().status))
        .await
        .unwrap();
    assert_eq!(status, MessageStatus::Queued);
    tokio::fs::remove_dir(directory.join("messages.json"))
        .await
        .unwrap();
    let claim_run = run.clone();
    let candidates = store
        .read(move |db| steering_candidates(db, "chat", false, &claim_run))
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(10),
            observer.changed("missing")
        )
        .await
        .is_err()
    );
    publish(candidates[..1].to_vec()).await.unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        observer.changed("missing"),
    )
    .await
    .unwrap();
    store
        .transaction(|db| {
            assert_eq!(
                find_message(db, "chat", "included")?.unwrap().status,
                MessageStatus::Sending
            );
            assert_eq!(
                find_message(db, "chat", "omitted")?.unwrap().status,
                MessageStatus::Queued
            );
            db.change_run(
                "run",
                crate::runs::RunChanges::finished(RunStatus::Cancelled, 25),
            )?;
            settle_turn(db, "chat", &db.run("run")?.unwrap())?;
            assert_eq!(
                find_message(db, "chat", "omitted")?.unwrap().status,
                MessageStatus::Queued
            );
            assert!(db.kv(&returned_key("omitted"))?.is_none());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn successful_native_wake_keeps_ambiguous_steering_out_of_the_next_turn() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({
                "id": "chat",
                "wakeup": {
                    "id": "timer", "messageId": "wake", "reason": "Wait", "seconds": 1,
                    "createdAt": 3, "wakeAt": 4,
                },
            }))?;
            let run = db.add_run_fixture(&json!({
                "chatId": "chat", "status": "succeeded",
                "sessionId": "saved-session",
                "chatExecution": {"messageId": "wake", "text": "Wake", "attachments": []},
                "snapshot": {"agent": {"provider": "claude"}},
            }))?;
            db.put_message(&json!({
                "id": "steering", "chatId": "chat", "text": "Report status",
                "status": "sending", "mode": "steer", "createdAt": 2,
            }))?;
            db.put_message(&json!({
                "id": "followup", "chatId": "chat", "text": "Next task",
                "status": "queued", "mode": "queue", "createdAt": 3,
            }))?;
            RunCheckpoint::from_value(json!({
                "runnerId": "attempt", "launched": true, "launchedTurn": "wake", "completed": true,
                "prepared": {"backend": "native", "isolated": true},
                "nativeRecoveryTurn": "provider-turn", "nativeSteeringReady": true,
                "nativeResumeQuotaRequired": true,
                "nativeResume": {"state": "dispatched", "deadline": now() + 60_000},
            }))?
            .store_in(db, "chat")?;
            assert!(
                next_queued(db, "chat")?.is_none(),
                "The timer retains priority over a follow-up"
            );
            assert_eq!(
                find_message(db, "chat", "steering")?.unwrap().status,
                MessageStatus::Cancelled
            );
            assert_eq!(
                find_message(db, "chat", "followup")?.unwrap().status,
                MessageStatus::Queued
            );
            assert!(super::continuation::ready(
                db,
                &conversation(db, "chat")?,
                Some(&run),
                now()
            )?);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn queuing_a_retained_native_session_records_its_cutoff_before_worker_adoption() {
    use crate::worker::checkpoint::{HeldEnvironment, NativeResume, RetiredNativeWake};

    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            for (handoff, wakeup, retired, fresh_budget) in [
                (false, None, false, false),
                (false, Some("wakeup"), false, false),
                (true, Some("wakeup"), false, false),
                (false, Some("wakeup"), true, false),
                (false, Some("wakeup"), true, true),
                (false, Some("other-wakeup"), true, false),
                (false, Some("goal:next"), true, true),
            ] {
                let id = crate::config::id();
                let chat = json!({"id": id, "agentId": "agent"});
                db.save_conversation_boundary(&chat)?;
                let run = db.add_run_fixture(
                    &json!({
                        "chatId": id, "status": "succeeded",
                        "sessionId": "saved-session",
                        "snapshot": {"agent": {"provider": "codex"}},
                    }),
                )?;
                let deadline = now() + 60_000;
                let mut saved = RunCheckpoint::fresh(None);
                saved.runner_id = Some(Some("attempt".into()));
                saved.prepared = Some(Some(json!({"backend": "native", "isolated": true})));
                if retired {
                    let goal = wakeup.filter(|id| crate::chats::goals::owns(id));
                    saved.retired_native_wake = Some(RetiredNativeWake {
                        id: goal.unwrap_or("wakeup").into(),
                        deadline: (!fresh_budget).then_some(deadline),
                    });
                } else {
                    saved.held_environment = Some(HeldEnvironment {
                        attempt: "attempt".into(),
                        generation: "generation".into(),
                        expires_at: deadline,
                    });
                }
                saved.store_in(db, &id)?;
                let execution = serde_json::from_value(json!({
                    "messageId": "new-input", "text": "Continue", "attachments": [],
                }))?;
                // Another coding agent takes the conversation over with a fresh session.
                let mut snapshot = run.clone();
                if handoff {
                    snapshot["snapshot"]["agent"]["provider"] = "claude".into();
                }
                super::continue_run(db, &fixture_chat(&chat), &run, &snapshot, execution, wakeup)?;

                let queued = db.run(&id)?.unwrap();
                assert_eq!(queued["status"], RunStatus::Queued);
                assert_eq!(queued["sessionId"].is_null(), handoff);
                let saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                assert_eq!(saved.turn_pending, Some(true));
                assert!(saved.retired_native_wake.is_none());
                let guarded = !handoff && (!retired || wakeup == Some("wakeup"));
                assert_eq!(
                    saved.native_resume_quota_required,
                    (guarded && wakeup.is_some()).then_some(true)
                );
                if fresh_budget && guarded {
                    assert!(matches!(saved.native_resume, Some(NativeResume::Preparing { deadline: fresh }) if fresh > deadline));
                } else {
                    assert_eq!(saved.native_resume, guarded.then_some(NativeResume::Preparing { deadline }));
                }
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_new_message_can_start_when_antigravity_has_no_verified_session() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let run = db.add_run_fixture(
                &json!({
                    "id": "run", "taskId": "chat", "status": "failed",
                    "startedAt": 1, "finishedAt": 900,
                    "chatExecution": {"messageId":"initial","text":"Initial","attachments":[]},
                    "snapshot": {"agent":{"provider":"antigravity"}},
                }),
            )?;
            db.save_checkpoint_boundary("run", &json!({
                "launched": true,
                "launchedTurn": "initial",
                "runnerId": "previous-environment",
                "antigravityFreshInputFor": "initial",
            }))?;
            let chat = json!({"id":"chat","runId":"run","agentId":"agent"});
            db.save_conversation_boundary(&chat)?;
            let execution = serde_json::from_value(json!({
                "messageId": "new-input", "text": "Continue with the preserved files.", "attachments": [],
            }))?;
            continue_run(db, &chat, &run, &run, execution)?;
            let current = db.run("run")?.unwrap();
            assert_eq!(current["chatExecution"]["messageId"], "new-input");
            assert!(current["chatExecution"]["context"].is_string());
            assert!(current["sessionId"].is_null());
            assert_eq!(current["recoveryPending"], true);
            let saved = RunCheckpoint::load_in(db, "run")?.unwrap();
            assert!(!saved.launched());
            assert_eq!(saved.runner_id(), Some("previous-environment"));
            assert_eq!(saved.workspace_initialized, Some(true));
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn later_turns_and_steering_return_only_what_never_left() {
    use crate::conversation_writers::{EntryWriter, record_message};
    use crate::native::policy::Origin;

    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            // An earlier turn launched; this turn's message never reached a process.
            let run = db.add_run_fixture(
                &json!({
                    "id": "run",
                    "taskId": "chat",
                    "createdAt": 0,
                    "startedAt": 1,
                    "status": "cancelled",
                    "cancelRequestedAt": 500,
                    "finishedAt": 900,
                    "chatExecution": { "messageId": "second", "text": "Second", "attachments": [], "recovery": false },
                    "snapshot": { "agent": { "provider": "codex" } },
                }),
            )?;
            db.save_checkpoint_boundary("run", &json!({
                "launched": true,
                "launchedTurn": "first",
            }))?;
            db.save_conversation_boundary(&json!({
                "id": "chat",
                "runId": "run",
                "agentId": "agent",
            }))?;
            let message = |id: &str, status: &str, created_at: i64| {
                json!({
                    "id": id,
                    "chatId": "chat",
                    "text": id,
                    "status": status,
                    "createdAt": created_at,
                })
            };
            db.put_message(&message("first", "delivered", 10))?;
            db.put_message(&message("second", "sending", 400))?;
            // Claimed for steering, but no process launched for this turn to read it.
            let mut steering = message("steering", "sending", 450);
            steering["mode"] = "steer".into();
            db.put_message(&steering)?;
            db.put_message(&message("since", "queued", 700))?;
            for id in ["second", "steering", "since"] {
                record_message(db, "chat", id, &EntryWriter::Person("alice".into()))?;
            }
            // The turn's own message still waits: resuming replays it first.
            assert!(!skips_replay(db, "chat", &run)?);

            settle_turn(db, "chat", &run)?;
            // Once it went back to its author, resuming sends what was written since.
            assert!(skips_replay(db, "chat", &run)?);
            assert_eq!(find_message(db, "chat", "second")?.unwrap().status, MessageStatus::Cancelled);
            assert_eq!(find_message(db, "chat", "steering")?.unwrap().status, MessageStatus::Cancelled);
            // Nothing is held: the cancellation itself paused the conversation, not this.
            assert!(!conversation(db, "chat")?.paused);

            // Only the author of a returned message takes it back.
            let refused = edit_as(db, "chat", "second", None, &Origin::Human("bob".into())).unwrap_err();
            assert!(refused.message.contains("person who wrote it"), "{}", refused.message);
            crate::admission_priority::record_plugin_person(db, "second")?;
            edit_as(db, "chat", "second", None, &Origin::Human("alice".into()))?;
            assert!(find_message(db, "chat", "second")?.is_none());
            assert!(db.kv("message-plugin-person:second")?.is_none());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_turn_after_a_failure_gives_up_the_retained_environment() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({
                "id": "chat",
                "agentId": crate::config::MAIN_AGENT_ID,
            }))?;
            let run = db.add_run_fixture(
                &json!({
                    "chatId": "chat",
                    "createdAt": 0,
                    "startedAt": 1,
                    "status": "failed",
                    "finishedAt": 900,
                    "sessionId": "native",
                    "chatExecution": { "messageId": "turn", "text": "Turn", "attachments": [], "recovery": false },
                    "snapshot": { "agent": { "provider": "codex" } },
                }),
            )?;
            let profile = serde_json::from_value(run["snapshot"]["agent"].clone())?;
            db.save_agent(&profile)?;
            let mut saved = RunCheckpoint::fresh(None);
            saved.launched = Some(true);
            saved.prepared = Some(Some(json!({ "workspace": "preserved" })));
            saved.runner_id = Some(Some("attempt".into()));
            saved.remaining_ms = Some(Some(0));
            saved.held_environment = Some(crate::worker::checkpoint::HeldEnvironment {
                attempt: "attempt".into(),
                generation: "generation".into(),
                expires_at: 1,
            });
            saved.store_in(db, "chat")?;
            let message = db.put_message(&json!({
                "id": "next",
                "chatId": "chat",
                "text": "Again",
                "status": "queued",
                "createdAt": 1000,
            }))?;
            launch_turn(db, "chat", Some(run.clone()), message, run)?;
            // Like a manual resume: the expired hold goes, recovery fences it, and the new
            // turn has a full budget instead of the old deadline.
            let checkpoint = RunCheckpoint::load_in(db, "chat")?.unwrap();
            assert!(checkpoint.held_environment.is_none());
            assert_ne!(checkpoint.remaining_ms, Some(Some(0)));
            assert_eq!(db.run("chat")?.unwrap()["recoveryPending"], true);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn compaction_runs_only_between_turns_and_keeps_the_last_reply() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let origin = crate::native::policy::Origin::default();
            let outcome = json!({ "status": "completed", "reason": "Done", "messageId": "first" });
            db.save_conversation_boundary(&json!({
                    "id": "chat",
                    "agentId": "agent",
                    "nativeProvenanceUnknown": false,
                }),
            )?;
            let run = json!({
                "chatId": "chat",
                "createdAt": 0,
                "status": "succeeded",
                "sessionId": "native-session",
                "summary": "Last reply",
                "finishedAt": 500,
                "outcome": outcome,
                "contextUsage": { "contextTokens": 150_000, "contextWindow": 200_000, "cachedTokens": 120_000, "estimated": false },
                "chatExecution": { "messageId": "first", "text": "First", "attachments": [], "recovery": false },
                "snapshot": { "agent": { "provider": "codex" } },
            });
            db.add_run_fixture(&run)?;
            db.save_checkpoint_boundary("chat", &json!({ "completed": true, "launched": true }))?;

            let idle = view(db, chat(db, "chat")?)?;
            assert_eq!(idle["contextUsage"]["contextTokens"], 150_000);
            assert_eq!(idle["compaction"], json!({ "supported": true, "running": false, "available": true, "reason": null }));

            let mut saved = RunCheckpoint::load_in(db, "chat")?.unwrap();
            saved.held_environment = Some(crate::worker::checkpoint::HeldEnvironment {
                attempt: "attempt".into(),
                generation: "generation".into(),
                expires_at: now() - 1,
            });
            saved.store_in(db, "chat")?;
            let expiring = view(db, chat(db, "chat")?)?;
            assert_eq!(expiring["compaction"]["available"], false);
            let error = compact(db, "chat", &origin).unwrap_err();
            assert_eq!(expiring["compaction"]["reason"], error.message);
            assert_eq!(db.run("chat")?.unwrap()["summary"], "Last reply");
            saved.held_environment = None;
            saved.store_in(db, "chat")?;

            // A queued follow-up is delivered first: compaction never reorders the queue.
            let queued = json!({ "id": "queued", "chatId": "chat", "text": "Next", "status": "queued", "createdAt": 1 });
            db.put_message(&queued)?;
            let error = compact(db, "chat", &origin).unwrap_err();
            assert!(error.message.contains("queued messages"), "{}", error.message);
            withdraw(db, "chat", &queued)?;

            let started = compact(db, "chat", &origin)?;
            let marker: String = db.0.query_row(
                "SELECT payload FROM events WHERE chat_id='chat' AND type='status' AND text='Compacting the conversation context' ORDER BY id DESC LIMIT 1",
                [], |row| row.get(0),
            )?;
            assert_eq!(serde_json::from_str::<Value>(&marker)?, json!({ "chatOperation": COMPACT }));
            assert_eq!(started["compaction"]["running"], true);
            assert_eq!(started["compaction"]["available"], false);
            let compacting = db.run("chat")?.unwrap();
            assert_eq!(compacting["status"], "queued");
            assert_eq!(compacting["recoveryPending"], true);
            assert_eq!(compacting["chatExecution"]["operation"], COMPACT);
            assert_eq!(
                compacting["chatExecution"]["previous"],
                json!({ "summary": "Last reply", "finishedAt": 500, "outcome": outcome })
            );
            // The previous reply and its outcome are not replaced by a compaction.
            assert_eq!(compacting["summary"], "Last reply");
            assert_eq!(compacting["outcome"], outcome);
            // A compaction is not a turn: it leaves the turn start alone.
            assert!(compacting["turnStartedAt"].is_null());
            assert!(db.messages("chat")?.is_empty());

            // A retried request keeps the compaction already started.
            let retried = compact(db, "chat", &origin)?;
            assert_eq!(db.run("chat")?.unwrap()["chatExecution"], compacting["chatExecution"]);
            assert_eq!(retried["compaction"]["running"], true);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn antigravity_compaction_requires_this_sessions_advertisement() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({
                "id": "chat",
                "agentId": "agent",
                "nativeProvenanceUnknown": false,
            }))?;
            let session = id();
            db.add_run_fixture(&json!({
                "chatId": "chat",
                "createdAt": 0,
                "status": "succeeded",
                "sessionId": session,
                "snapshot": { "agent": { "provider": "antigravity" } },
            }))?;
            for observed in [None, Some(id()), Some(session.clone())] {
                db.update_run_boundary("chat", &json!({ "antigravityCompactSession": observed }))?;
                let available = observed.as_ref() == Some(&session);
                let state = view(db, chat(db, "chat")?)?["compaction"].clone();
                assert_eq!(state["supported"], available);
                assert_eq!(state["available"], available);
                let card = db.active_conversation_runs()?.remove("chat").unwrap();
                assert_eq!(antigravity_offers_compaction(&card), available);
                if !available {
                    let err =
                        compact(db, "chat", &crate::native::policy::Origin::default()).unwrap_err();
                    assert_eq!(err.message, state["reason"]);
                }
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn antigravity_compaction_respects_frozen_terminal_restrictions() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            // Deny rules run through ACP from agy 1.6.2; the sandbox never does.
            for (chat_id, document, available) in [
                ("sandboxed", r#"{"enableTerminalSandbox":true}"#, false),
                (
                    "denying",
                    r#"{"permissions":{"deny":["command(*)"]}}"#,
                    true,
                ),
            ] {
                db.save_conversation_boundary(&json!({
                    "id": chat_id,
                    "agentId": "agent",
                    "nativeProvenanceUnknown": false,
                }))?;
                let session = id();
                db.add_run_fixture(&json!({
                    "chatId": chat_id,
                    "createdAt": 0,
                    "status": "succeeded",
                    "sessionId": session,
                    "antigravityCompactSession": session,
                    "snapshot": {
                        "agent": { "provider": "antigravity" },
                        "nativeConfiguration": {
                            "provider": "antigravity",
                            "revision": id(),
                            "document": document,
                        },
                    },
                }))?;
                let state = view(db, chat(db, chat_id)?)?["compaction"].clone();
                assert_eq!(state["available"], available, "{chat_id}");
                if !available {
                    assert!(text(&state, "reason").contains("requires ACP"));
                    let error = compact(db, chat_id, &crate::native::policy::Origin::default())
                        .unwrap_err();
                    assert_eq!(state["reason"], error.message);
                }
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn compaction_explains_why_it_is_unavailable() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let cases = [
                (
                    "opencode",
                    "succeeded",
                    Some("session"),
                    "OpenCode does not support",
                ),
                (
                    "claude",
                    "failed",
                    Some("session"),
                    "Continue or resolve the last turn",
                ),
                (
                    "claude",
                    "running",
                    Some("session"),
                    "Wait for the current turn",
                ),
                ("codex", "succeeded", None, "no saved native session"),
            ];
            for (index, (provider, status, session, reason)) in cases.into_iter().enumerate() {
                let id = format!("case-{index}");
                db.save_conversation_boundary(&json!({
                    "id": id,
                    "agentId": "agent",
                    "nativeProvenanceUnknown": false,
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": id,
                    "createdAt": 0,
                    "status": status,
                    "sessionId": session,
                    "snapshot": { "agent": { "provider": provider } },
                }))?;
                let state = view(db, chat(db, &id)?)?["compaction"].clone();
                assert_eq!(state["available"], false, "{provider} {status}");
                assert_eq!(state["supported"], provider != "opencode");
                assert!(text(&state, "reason").contains(reason), "{state}");
                assert!(view(db, chat(db, &id)?)?["contextUsage"].is_null());
                let error =
                    compact(db, &id, &crate::native::policy::Origin::default()).unwrap_err();
                assert!(error.message.contains(reason), "{}", error.message);
            }

            db.save_conversation_boundary(&json!({ "id": "empty", "agentId": "agent" }))?;
            let state = view(db, chat(db, "empty")?)?["compaction"].clone();
            assert_eq!(state["supported"], false);
            assert!(text(&state, "reason").contains("first message"));

            // A run that names no coding agent still shows its conversation.
            db.save_conversation_boundary(&json!({
                "id": "unnamed",
                "agentId": "agent",
                "nativeProvenanceUnknown": false,
            }))?;
            db.add_run_fixture(
                &json!({ "chatId": "unnamed", "createdAt": 0, "status": "succeeded" }),
            )?;
            let state = view(db, chat(db, "unnamed")?)?["compaction"].clone();
            assert_eq!(state["supported"], false);
            assert_eq!(state["available"], false);
            assert!(text(&state, "reason").contains("does not support"));
            Ok(())
        })
        .await
        .unwrap();
}

#[test]
fn implicit_follow_up_inherits_the_previous_engine_model_and_reasoning() {
    let template = json!({
        "snapshot": {
            "agent": { "provider": "codex", "model": "gpt-6-sol", "reasoning": "high" },
        },
    });
    let previous = json!({
        "snapshot": {
            "agent": { "provider": "opencode", "model": "opencode/ling-3.1-flash-free", "reasoning": "medium" },
        },
    });
    let mut snapshot = template.clone();
    select_agent(
        &mut snapshot,
        Some(&previous),
        &json!({ "text": "Continue" }),
    )
    .unwrap();
    assert_eq!(snapshot["snapshot"]["agent"], previous["snapshot"]["agent"]);

    let mut explicit = template;
    select_agent(
        &mut explicit,
        Some(&previous),
        &json!({ "provider": "opencode" }),
    )
    .unwrap();
    assert_eq!(
        explicit["snapshot"]["agent"]["model"],
        "opencode/ling-3.1-flash-free"
    );
    assert_eq!(explicit["snapshot"]["agent"]["reasoning"], "medium");
}

#[test]
fn provider_changes_must_wait_for_the_next_turn_and_model_aliases_are_valid() {
    let root = tempfile::tempdir().unwrap();
    drop(crate::store::Store::open(root.path()).unwrap());
    let connection = rusqlite::Connection::open(root.path().join("manager.db")).unwrap();
    let run = json!({
        "status": "running",
        "snapshot": {
            "agent": { "provider": "codex", "model": "gpt-6-sol", "reasoning": "high" },
        },
    });
    let db = Db(&connection);
    let mut run = run;
    run["chatId"] = "chat".into();
    db.add_run_fixture(&run).unwrap();
    let chat = json!({ "id": "chat" });
    let mut message = parse_message(json!({
        "id": id(),
        "text": "Continue",
        "provider": "claude",
        "model": "opus[1m]",
        "mode": "steer",
    }))
    .unwrap();
    assert_eq!(
        validate_steer(&db, &chat, &message).unwrap_err().status,
        409
    );
    message["mode"] = "queue".into();
    validate_steer(&db, &chat, &message).unwrap();
    message["mode"] = "steer".into();
    message["provider"] = "codex".into();
    message["model"] = "gpt-6-sol".into();
    validate_steer(&db, &chat, &message).unwrap();

    // The running turn keeps its speed; the run has none, so only an explicit one differs.
    message["speed"] = "priority".into();
    assert_eq!(
        validate_steer(&db, &chat, &message).unwrap_err().status,
        409
    );
    message["speed"] = "".into();
    validate_steer(&db, &chat, &message).unwrap();
    // Asking for Standard does not change a turn without a speed: it runs at Standard.
    message["speed"] = "standard".into();
    validate_steer(&db, &chat, &message).unwrap();
    message["speed"] = "".into();

    let unknown = json!({
        "id": id(),
        "text": "Continue",
        "provider": "unknown"
    });
    assert!(parse_message(unknown).is_err());
}

#[tokio::test]
async fn plan_requests_cannot_steer_a_working_turn_or_run_on_opencode() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let claude = cairn_contracts::AgentId(uuid::Uuid::new_v4());
            let settings = serde_json::from_value(json!({
                "name": "claude",
                "provider": "claude",
                "access": cairn_contracts::AccessPolicy::default(),
                "exclusiveNodes": [],
                "plugins": [],
            }))?;
            db.save_agent(&crate::agents::new_agent(settings, Some(claude)))?;
            for (id, provider, status, chat_execution) in [
                (
                    "working",
                    "claude",
                    "running",
                    json!({ "messageId": "first" }),
                ),
                (
                    "planning",
                    "claude",
                    "running",
                    json!({ "messageId": "first", "plan": true }),
                ),
                ("opencode", "opencode", "succeeded", Value::Null),
            ] {
                db.save_conversation_boundary(&json!({ "id": id, "agentId": claude }))?;
                db.add_run_fixture(&json!({
                    "chatId": id,
                    "createdAt": 0,
                    "status": status,
                    "snapshot": { "agent": { "provider": provider } },
                    "chatExecution": chat_execution,
                }))?;
            }
            let chat = |id: &str| json!({ "id": id, "agentId": claude });
            let (working, planning_chat, opencode) =
                (chat("working"), chat("planning"), chat("opencode"));
            let mut message = parse_message(
                json!({ "id": id(), "text": "Plan instead", "mode": "steer", "plan": true }),
            )?;

            // A plan request never joins a turn that can already change files.
            assert_eq!(
                validate_steer(db, &working, &message).unwrap_err().status,
                409
            );
            validate_steer(db, &planning_chat, &message)?;
            // Ordinary steering of a plan turn stays restricted by that turn.
            message["plan"] = false.into();
            validate_steer(db, &planning_chat, &message)?;

            message["plan"] = true.into();
            message["mode"] = "queue".into();
            validate_steer(db, &working, &message)?;
            require_plan_support(db, &working, &message)?;
            // The inherited engine and an explicit choice are both checked.
            assert_eq!(
                require_plan_support(db, &opencode, &message)
                    .unwrap_err()
                    .status,
                400
            );
            message["provider"] = "codex".into();
            require_plan_support(db, &opencode, &message)?;
            message["provider"] = "opencode".into();
            assert!(require_plan_support(db, &working, &message).is_err());

            // A queued message switching to OpenCode decides for the plan request after it.
            db.put_message(&json!({
                "id": "ahead",
                "chatId": "working",
                "createdAt": 1,
                "status": "queued",
                "provider": "opencode",
            }))?;
            message["provider"] = "".into();
            assert!(require_plan_support(db, &working, &message).is_err());

            // Omitting the plan request starts an ordinary turn.
            let ordinary = parse_message(json!({ "id": id(), "text": "Go" }))?;
            assert_eq!(ordinary["plan"], false);
            require_plan_support(db, &opencode, &ordinary)?;
            Ok(())
        })
        .await
        .unwrap();
}

#[test]
fn an_edit_without_a_plan_request_keeps_the_stored_one() {
    let kept = parse_edit(json!({ "id": id(), "text": "Revised" })).unwrap();
    assert!(kept.get("plan").is_none());
    let mut stored = json!({ "text": "Plan it", "plan": true });
    crate::store::merge(&mut stored, &kept);
    assert_eq!(stored["plan"], true);
    let ordinary = parse_edit(json!({ "id": id(), "text": "Do it", "plan": false })).unwrap();
    assert_eq!(ordinary["plan"], false);
}

#[test]
fn plan_turns_mark_the_execution_and_the_turn_that_follows() {
    let run = |plan: bool| json!({ "chatExecution": { "plan": plan } });
    assert!(planning(&run(true)));
    assert!(!planning(&run(false)));
    assert!(!planning(&json!({})));

    let execution = ChatExecution {
        message_id: "message".into(),
        text: "Implement".into(),
        attachments: Vec::new(),
        recovery: false,
        context: None,
        plan: false,
        after_plan: true,
        operation: None,
        previous: None,
    };
    let value = serde_json::to_value(execution).unwrap();
    assert!(value.get("plan").is_none());
    assert_eq!(value["afterPlan"], true);

    // A compaction starts no turn: the turn after it still follows the plan turn.
    assert!(follows_plan(&run(true)));
    assert!(!follows_plan(&run(false)));
    let compaction = |after_plan: bool| json!({ "chatExecution": { "operation": COMPACT, "afterPlan": after_plan } });
    assert!(follows_plan(&compaction(true)));
    assert!(!follows_plan(&compaction(false)));
    assert!(!follows_plan(
        &json!({ "chatExecution": { "afterPlan": true } })
    ));

    let event = serde_json::to_value(UserMessageEvent {
        message_id: "message",
        question_id: None,
        text: "Plan it",
        attachments: &[],
        created_at: 1,
        plan: true,
    })
    .unwrap();
    assert_eq!(event["plan"], true);
    let ordinary = serde_json::to_value(UserMessageEvent {
        message_id: "message",
        question_id: None,
        text: "Do it",
        attachments: &[],
        created_at: 1,
        plan: false,
    })
    .unwrap();
    assert!(ordinary.get("plan").is_none());
}

#[test]
fn speed_is_independent_of_the_model_but_belongs_to_codex() {
    let codex = |speed: Option<&str>| {
        let mut agent = json!({ "provider": "codex", "model": "gpt-6-sol", "reasoning": "high" });
        if let Some(speed) = speed {
            agent["speed"] = speed.into();
        }
        json!({ "snapshot": { "agent": agent } })
    };
    let select = |previous: &Value, message: Value| {
        let mut snapshot = codex(None);
        select_agent(&mut snapshot, Some(previous), &message).unwrap();
        snapshot["snapshot"]["agent"].clone()
    };

    // A model change resets the reasoning level, not the speed.
    let previous = codex(Some("priority"));
    let agent = select(&previous, json!({ "model": "gpt-6-astra" }));
    assert_eq!(agent["model"], "gpt-6-astra");
    assert_eq!(agent["reasoning"], "");
    assert_eq!(agent["speed"], "priority");

    // Reasoning changes keep it too, and an explicit speed replaces it.
    let agent = select(&previous, json!({ "reasoning": "low" }));
    assert_eq!(agent["speed"], "priority");
    let agent = select(&previous, json!({ "speed": "standard" }));
    assert_eq!(agent["speed"], "standard");
    assert_eq!(agent["reasoning"], "high");

    // Earlier runs and messages without a speed keep none.
    let agent = select(&codex(None), json!({ "text": "Continue" }));
    assert!(agent.get("speed").is_none());

    // Naming the conversation's coding agent keeps its latest turn's speed, even after the
    // agent's profile gained another default.
    let mut faster_profile = codex(Some("priority"));
    let continued = json!({ "provider": "codex", "model": "gpt-6-sol", "reasoning": "high" });
    select_agent(&mut faster_profile, Some(&codex(None)), &continued).unwrap();
    assert!(faster_profile["snapshot"]["agent"].get("speed").is_none());
    let mut standard_profile = codex(None);
    select_agent(&mut standard_profile, Some(&previous), &continued).unwrap();
    assert_eq!(standard_profile["snapshot"]["agent"]["speed"], "priority");

    // Another coding agent has no speed, and returning to Codex starts from its default.
    let agent = select(&previous, json!({ "provider": "claude" }));
    assert!(agent.get("speed").is_none());
    let claude = json!({ "snapshot": { "agent": { "provider": "claude", "model": "opus", "speed": "priority" } } });
    let agent = select(&claude, json!({ "text": "Continue" }));
    assert!(agent.get("speed").is_none());
    let agent = select(&claude, json!({ "provider": "codex" }));
    assert!(agent.get("speed").is_none());
    let agent = select(&claude, json!({ "provider": "codex", "speed": "priority" }));
    assert_eq!(agent["speed"], "priority");
}

#[tokio::test]
async fn a_speed_is_refused_for_turns_another_coding_agent_runs() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let codex = cairn_contracts::AgentId(uuid::Uuid::new_v4());
            let claude = cairn_contracts::AgentId(uuid::Uuid::new_v4());
            for (agent_id, provider) in [(codex, "codex"), (claude, "claude")] {
                let settings = serde_json::from_value(json!({
                    "name": provider,
                    "provider": provider,
                    "access": cairn_contracts::AccessPolicy::default(),
                    "exclusiveNodes": [],
                    "plugins": [],
                }))?;
                db.save_agent(&crate::agents::new_agent(settings, Some(agent_id)))?;
            }
            let new_codex = json!({ "id": "new-codex", "agentId": codex });
            let new_claude = json!({ "id": "new-claude", "agentId": claude });
            let switched = json!({ "id": "switched", "agentId": codex });
            db.save_conversation_boundary(&switched)?;
            let run = json!({
                "chatId": "switched",
                "createdAt": 0,
                "status": "succeeded",
                "snapshot": { "agent": { "provider": "claude" } },
            });
            db.add_run_fixture(&run)?;
            let fast =
                |provider: &str| json!({ "id": id(), "provider": provider, "speed": "priority" });
            let refused = |chat: &Value, message: &Value| {
                validate_speed(db, chat, message).unwrap_err().status == 400
            };

            // Without a provider, the message runs with the conversation's coding agent.
            validate_speed(db, &new_codex, &fast(""))?;
            assert!(refused(&new_claude, &fast("")));
            assert!(refused(&switched, &fast("")));
            validate_speed(db, &switched, &fast("codex"))?;
            assert!(refused(&new_codex, &fast("opencode")));
            validate_speed(db, &new_claude, &json!({ "id": id(), "speed": "" }))?;
            // Codex's name for Standard is not a speed choice.
            assert!(refused(
                &new_codex,
                &json!({ "id": id(), "speed": "default" })
            ));

            // A queued message switching coding agent decides for the ones after it.
            let mut ahead = json!({
                "id": "ahead",
                "chatId": "switched",
                "createdAt": 1,
                "status": "queued",
                "provider": "codex",
            });
            db.put_message(&ahead)?;
            validate_speed(db, &switched, &fast(""))?;
            ahead["status"] = "delivered".into();
            db.put_message(&ahead)?;
            assert!(refused(&switched, &fast("")));

            // A steering message joins the running turn, whatever the queue switches to next.
            let steering = json!({ "id": "steering", "agentId": codex });
            db.save_conversation_boundary(&steering)?;
            let running = json!({
                "chatId": "steering",
                "createdAt": 0,
                "status": "running",
                "snapshot": { "agent": { "provider": "codex", "speed": "priority" } },
            });
            db.add_run_fixture(&running)?;
            let switching = json!({
                "id": "switching",
                "chatId": "steering",
                "createdAt": 1,
                "status": "queued",
                "provider": "claude",
            });
            db.put_message(&switching)?;
            let mut steer = fast("");
            steer["mode"] = "steer".into();
            validate_speed(db, &steering, &steer)?;
            steer["mode"] = "queue".into();
            assert!(refused(&steering, &steer));
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn queue_admission_honors_a_wait_restored_during_retirement() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({
                "id": "chat", "agentId": crate::config::MAIN_AGENT_ID,
                "environmentExpired": true,
                "nativeProvenanceUnknown": false,
                "wakeup": {
                    "id": "wake", "messageId": "wake", "reason": "Wait", "seconds": 1,
                    "createdAt": 1, "wakeAt": 1001,
                },
            }))?;
            let run = db.add_run_fixture(&json!({
                "chatId": "chat", "status": "cancelled",
                "environmentExpired": true,
                "retiredWait": { "messageId": "wake" },
                "chatExecution": { "messageId": "wake", "text": "Continue from the receipt" },
                "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID, "provider": "claude" } },
            }))?;
            db.save_agent(&serde_json::from_value(run["snapshot"]["agent"].clone())?)?;
            let old_followup = db.put_message(&json!({
                "id": "queued", "chatId": "chat", "text": "Existing follow-up",
                "status": "queued", "createdAt": 2,
            }))?;
            RunCheckpoint::fresh(None).store_in(db, "chat")?;
            let retired = db.run("chat")?.unwrap();
            assert!(continuation::retirement_blocks_wait(
                db, &conversation(db, "chat")?, &retired
            )?);
            let selected = turns::next_queued(db, "chat")?;
            // Model a caller that read the chat before the wait was restored but
            // built its preparation from the current, already-retired run.
            launch_turn(db, "chat", Some(retired.clone()), old_followup, retired.clone())?;
            let current = conversation(db, "chat")?;
            assert_eq!(
                (selected.is_none(), current.wakeup.is_some(), db.run("chat")?.unwrap() == retired),
                (true, true, true),
            );
            assert_eq!(db.messages("chat")?[0]["status"], "queued");

            send(
                db,
                "chat",
                parse_message(json!({ "id": id(), "text": "Continue in a fresh environment" }))?,
                None,
                &crate::native::policy::Origin::default(),
            )?;
            assert!(conversation(db, "chat")?.wakeup.is_none());
            assert_eq!(turns::next_queued(db, "chat")?.unwrap()["id"], "queued");
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_turn_stopped_to_resume_its_wait_holds_nothing_to_replay() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let run = db.add_run_fixture(&json!({
                "id": "run",
                "taskId": "chat",
                "createdAt": 0,
                "startedAt": 1,
                "status": "cancelled",
                "cancelRequestedAt": 500,
                "finishedAt": 900,
                "chatExecution": { "messageId": "turn", "text": "Turn", "attachments": [], "recovery": false },
                "snapshot": { "agent": { "provider": "claude" } },
            }))?;
            db.save_checkpoint_boundary("run", &json!({ "launched": true, "launchedTurn": "turn" }))?;
            db.save_conversation_boundary(&json!({
                "id": "chat",
                "runId": "run",
                "agentId": "agent",
                "wakeup": {
                    "id": "wake", "messageId": "turn", "reason": "Job", "seconds": 60,
                    "createdAt": 100, "wakeAt": 200,
                },
            }))?;
            // A follow-up queued before the turn stopped.
            db.put_message(&json!({
                "id": "follow-up",
                "chatId": "chat",
                "text": "follow-up",
                "status": "queued",
                "createdAt": 300,
            }))?;
            assert!(turn_held(db, "chat", &run)?);
            let chat = conversation(db, "chat")?;
            continuation::request_takeover(db, &chat, &run, crate::config::now())?;
            // Neither an unpause nor a plugin's message replays the stopped turn: the
            // wait continues with its result, and the follow-up waits behind it.
            assert!(!turn_held(db, "chat", &run)?);
            assert!(skips_replay(db, "chat", &run)?);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn native_initial_queue_resume_uses_current_input_after_a_legacy_interruption() {
    use crate::worker::progress::Progress;

    for (provider, withdraw_first, failed_flush, prior_startup_retry) in [
        ("claude", false, false, false),
        ("opencode", true, false, false),
        ("codex", false, false, false),
        ("codex", true, false, false),
        ("codex", false, true, false),
        ("codex", false, false, true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(move |db| {
                let mut agent = json!({ "provider": provider, "access": { "backend": "native" } });
                if provider == "opencode" {
                    agent["model"] = "opencode/ling-3.1-flash-free".into();
                }
                db.save_conversation_boundary(&json!({
                    "id": "chat",
                    "agentId": crate::config::MAIN_AGENT_ID,
                }))?;
                let run = db.add_run_fixture(&json!({
                    "chatId": "chat",
                    "createdAt": 0,
                    "startedAt": 100,
                    "status": "failed",
                    "finishedAt": 900,
                    "chatExecution": {
                        "messageId": "first",
                        "text": "Original",
                        "attachments": [],
                        "recovery": true,
                    },
                    "snapshot": { "agent": agent },
                }))?;
                db.save_agent(&serde_json::from_value(run["snapshot"]["agent"].clone())?)?;
                let mut saved = RunCheckpoint::from_value(json!({
                    "runnerId": "attempt",
                    "launched": true,
                    "launchedBefore": false,
                    "launchedTurn": "first",
                    "nativeCodexTurn": (provider == "codex").then_some("controller-turn"),
                    "prepared": { "backend": "native", "isolated": true, "workspace": "preserved" },
                }))?;
                if provider != "codex" {
                    assert!(saved.initial_native_input().is_none());
                }
                if prior_startup_retry {
                    // A provider startup timeout left no session. Its replacement
                    // then stalled before input, with the old claim preserved.
                    saved.launched_before = Some(true);
                    saved.launched_turn_before = Some("first".into());
                    assert!(saved.initial_native_input().is_none());
                }
                if failed_flush {
                    saved.finalization_failure_attempt = Some("attempt".into());
                    saved.terminal_code = Some(Some(crate::runner::CONTROLLER_FAILED));
                }
                saved.progress = Some(Progress::launched(
                    "execution".into(),
                    Some("attempt".into()),
                    None,
                    Some("first".into()),
                    100,
                ));
                saved.store_in(db, "chat")?;
                db.put_message(&json!({
                    "id": "first",
                    "chatId": "chat",
                    "text": "Original",
                    "status": "sending",
                    "createdAt": 50,
                }))?;
                settle_turn(db, "chat", &run)?;
                assert!(conversation(db, "chat")?.paused);
                assert!(skips_replay(db, "chat", &run)?);
                let mut first = find_message(db, "chat", "first")?.unwrap();
                assert_eq!(first.status, MessageStatus::Queued);
                if withdraw_first {
                    super::withdraw(db, "chat", &first)?;
                } else {
                    first.text = "Edited".into();
                    db.save_message(&first)?;
                }
                db.put_message(&json!({
                    "id": "second",
                    "chatId": "chat",
                    "text": "Second",
                    "status": "queued",
                    "createdAt": 1000,
                }))?;
                pause_in(db, "chat", false)?;
                let message = next_queued(db, "chat")?.unwrap();
                launch_turn(db, "chat", Some(run.clone()), message, run)?;
                let next = db.run("chat")?.unwrap();
                assert_eq!(next["status"], "queued");
                assert_eq!(
                    next["chatExecution"]["text"],
                    if withdraw_first { "Second" } else { "Edited" }
                );
                assert_eq!(next["recoveryPending"], true);
                assert!(
                    next["chatExecution"]["context"]
                        .as_str()
                        .unwrap()
                        .contains("verify external effects")
                );
                let saved = RunCheckpoint::load_in(db, "chat")?.unwrap();
                assert!(!saved.launched());
                if failed_flush {
                    assert_eq!(
                        saved.acknowledged_finalization_failure_attempt.as_deref(),
                        Some("attempt")
                    );
                    assert!(saved.runner_id().is_some());
                    assert!(saved.turn_pending == Some(true));
                }
                assert_eq!(saved.prepared().unwrap()["workspace"], "preserved");
                if !withdraw_first {
                    // The next attempt failed in staging, before the relay
                    // could replace the original uncertain launch claim.
                    db.change_run(
                        "chat",
                        crate::runs::RunChanges {
                            status: Some(RunStatus::Failed),
                            recovery_pending: Some(false),
                            finished_at: Some(Some(1100)),
                            ..Default::default()
                        },
                    )?;
                    let failed = db.run("chat")?.unwrap();
                    settle_turn(db, "chat", &failed)?;
                    assert!(skips_replay(db, "chat", &failed)?);
                    pause_in(db, "chat", false)?;
                    let message = next_queued(db, "chat")?.unwrap();
                    launch_turn(db, "chat", Some(failed.clone()), message, failed)?;
                    let next = db.run("chat")?.unwrap();
                    assert_eq!(next["chatExecution"]["messageId"], "first");
                    assert!(
                        next["chatExecution"]["context"]
                            .as_str()
                            .unwrap()
                            .contains("verify external effects")
                    );

                    let mut saved = RunCheckpoint::load_in(db, "chat")?.unwrap();
                    saved.launched_before = Some(false);
                    saved.launched = Some(true);
                    saved.launched_turn_before = saved.launched_turn.clone();
                    saved.native_initial_turn = Some("second-attempt-turn".into());
                    saved.turn_pending = None;
                    saved.store_in(db, "chat")?;
                    let mut failed = next;
                    failed["status"] = "failed".into();
                    failed["recoveryPending"] = false.into();
                    assert!(saved.initial_native_input().is_none());
                    assert!(skips_replay(db, "chat", &failed)?);
                }
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn native_initial_resume_checks_frozen_input_before_and_after_placement() {
    for (backend, unchanged, switching, before_checkpoint) in [
        ("auto", false, false, true),
        ("auto", true, false, true),
        ("native", false, false, true),
        ("native", true, false, true),
        ("native", false, false, false),
        ("native", true, false, false),
        ("native", false, true, false),
        ("native", true, true, false),
    ] {
        let rejected = unchanged && !before_checkpoint;
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(move |db| {
                db.save_conversation_boundary(&json!({
                    "id": "chat",
                    "agentId": crate::config::MAIN_AGENT_ID,
                }))?;
                let run = db.add_run_fixture(&json!({
                    "chatId": "chat",
                    "status": "failed",
                    "sessionId": switching.then_some("previous-session"),
                    "snapshot": {
                        "agent": { "provider": "codex", "access": { "backend": backend } },
                    },
                }))?;
                db.save_agent(&serde_json::from_value(run["snapshot"]["agent"].clone())?)?;
                let message = db.put_message(&json!({
                    "id": "input",
                    "chatId": "chat",
                    "text": "Question",
                    "status": "queued",
                    "createdAt": 1,
                }))?;
                RunCheckpoint::fresh(None).store_in(db, "chat")?;
                let mut snapshot = run.clone();
                if switching {
                    snapshot["snapshot"]["agent"]["provider"] = "claude".into();
                }
                launch_turn(db, "chat", Some(run), message, snapshot)?;
                assert!(db.run("chat")?.unwrap()["sessionId"].is_null());
                if !switching && !unchanged && !before_checkpoint {
                    // Switching while waiting for an account goes straight
                    // through continue_run, without claiming a new message.
                    let original = db.run("chat")?.unwrap();
                    let chat = db.conversation_boundary("chat")?.unwrap();
                    let mut replacement = original.clone();
                    replacement["snapshot"]["agent"]["provider"] = "claude".into();
                    let mut execution: ChatExecution =
                        serde_json::from_value(original["chatExecution"].clone())?;
                    execution.recovery = true;
                    continue_run(db, &chat, &original, &replacement, execution)?;
                    let switched = db.run("chat")?.unwrap();
                    assert!(original["chatMessageDigest"].is_string());
                    assert_eq!(switched["chatMessageDigest"], original["chatMessageDigest"]);
                }
                let mut saved = RunCheckpoint::load_in(db, "chat")?.unwrap();
                // An explicit POST rejection restores the claim without requiring
                // a second refusal receipt from an environment that never started.
                saved.prepared = Some(Some(json!({ "backend": "native", "isolated": true })));
                saved.native_initial_turn = rejected.then(|| "wire".into());
                saved.start_rejected = rejected.then_some(true);
                saved.launched = Some(false);
                saved.turn_pending = None;
                if before_checkpoint {
                    // A Stop while waiting for the first placement has no worker yet.
                    db.delete_checkpoint("chat")?;
                } else {
                    saved.store_in(db, "chat")?;
                }
                db.change_run(
                    "chat",
                    crate::runs::RunChanges {
                        status: Some(if before_checkpoint {
                            RunStatus::Cancelled
                        } else {
                            RunStatus::Failed
                        }),
                        recovery_pending: Some(false),
                        finished_at: Some(Some(1000)),
                        ..Default::default()
                    },
                )?;
                settle_turn(db, "chat", &db.run("chat")?.unwrap())?;
                assert_eq!(
                    find_message(db, "chat", "input")?.unwrap().status,
                    MessageStatus::Queued
                );
                if !unchanged {
                    // A staging failure precedes POST. An edit must go through
                    // normal queue selection, not replay the frozen question.
                    let mut edited = find_message(db, "chat", "input")?.unwrap();
                    edited.text = "Updated".into();
                    db.save_message(&edited)?;
                    let error = crate::worker::control::requeue(
                        db,
                        "chat",
                        Some("input"),
                        None,
                        None,
                        None,
                    )
                    .unwrap_err();
                    assert!(error.message.contains("Resume the queue"));
                    let failed = db.run("chat")?.unwrap();
                    assert!(skips_replay(db, "chat", &failed)?);
                    pause_in(db, "chat", false)?;
                    let message = next_queued(db, "chat")?.unwrap();
                    launch_turn(db, "chat", Some(failed.clone()), message, failed)?;
                    assert_eq!(db.run("chat")?.unwrap()["chatExecution"]["text"], "Updated");
                    return Ok(());
                }
                let resumed =
                    crate::worker::control::requeue(db, "chat", Some("input"), None, None, None)?;
                assert_eq!(resumed["status"], "queued");
                assert_eq!(
                    find_message(db, "chat", "input")?.unwrap().status,
                    MessageStatus::Sending
                );
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_follow_up_launch_rechecks_that_the_wait_no_longer_holds_the_queue() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({
                "id": "chat",
                "agentId": crate::config::MAIN_AGENT_ID,
                "wakeup": {
                    "id": "wait", "messageId": "turn", "reason": "Wait for CI", "seconds": 60,
                    "createdAt": 1, "wakeAt": 60_001,
                },
            }))?;
            let run = db.add_run_fixture(&json!({
                "chatId": "chat",
                "createdAt": 0,
                "startedAt": 1,
                "status": "succeeded",
                "finishedAt": 900,
                "sessionId": "native",
                "chatExecution": { "messageId": "turn", "text": "Turn", "attachments": [], "recovery": false },
                "snapshot": { "agent": { "provider": "codex" } },
            }))?;
            let profile = serde_json::from_value(run["snapshot"]["agent"].clone())?;
            db.save_agent(&profile)?;
            db.put_message(&json!({
                "id": "rule", "chatId": "chat", "text": "Rule follow-up",
                "status": "queued", "createdAt": 1000,
            }))?;
            let person = db.put_message(&json!({
                "id": "person", "chatId": "chat", "text": "Person follow-up",
                "status": "queued", "createdAt": 1001,
            }))?;
            crate::conversation_writers::record_message(
                db,
                "chat",
                "person",
                &crate::conversation_writers::EntryWriter::Person("account".into()),
            )?;
            // The scheduler chose the rule's follow-up because a person's one was queued.
            let message = next_queued(db, "chat")?.unwrap();
            assert_eq!(message["id"], "rule");
            // The person withdrew theirs before the launch.
            let person: Message = serde_json::from_value(person)?;
            super::withdraw(db, "chat", &person)?;

            launch_turn(db, "chat", Some(run.clone()), message, run)?;
            assert_eq!(db.run("chat")?.unwrap()["chatExecution"]["messageId"], "turn");
            assert!(conversation(db, "chat")?.wakeup.is_some());
            let rule = find_message(db, "chat", "rule")?.unwrap();
            assert_eq!(rule.status, MessageStatus::Queued);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn forks_follow_card_order_exclude_interrupted_drafts_and_keep_native_restrictions() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let agent = cairn_contracts::AgentId(uuid::Uuid::new_v4());
            let mut settings = json!({
                "name": "Forkable",
                "provider": "codex",
                "access": cairn_contracts::AccessPolicy::default(),
                "exclusiveNodes": [],
                "plugins": [],
            });
            settings["access"]["backend"] = "auto".into();
            db.save_agent(&crate::agents::new_agent(
                serde_json::from_value(settings)?,
                Some(agent),
            ))?;

            let source = id();
            db.save_conversation_boundary(&json!({
                "id": source,
                "title": "Later topic",
                "agentId": agent,
                "nativeProvenanceUnknown": true,
            }))?;
            db.add_run_fixture(&json!({
                "chatId": source,
                "createdAt": 0,
                "status": "cancelled",
                "snapshot": {
                    "agent": {
                        "id": agent,
                        "provider": "codex",
                        "access": { "backend": "firecracker" },
                    },
                },
            }))?;

            let reply = |item: &str, body: &str| {
                json!({
                    "item": { "id": item, "type": "agent_message", "text": body },
                })
            };
            db.event(
                &source,
                &EventKind::ItemUpdated,
                "",
                Some(&reply("a", "Loading")),
            )?;
            db.event(
                &source,
                &EventKind::ChatUser,
                "Steer",
                Some(&json!({ "messageId": id() })),
            )?;
            let steer = db.0.last_insert_rowid();
            db.event(
                &source,
                &EventKind::ItemCompleted,
                "",
                Some(&reply("a", "Final")),
            )?;
            let answer = db.0.last_insert_rowid();
            db.event(
                &source,
                &EventKind::ItemUpdated,
                "",
                Some(&reply("b", "Draft")),
            )?;
            db.event(&source, &EventKind::TurnFailed, "Interrupted", None)?;

            let origin = crate::native::policy::Origin::Human(id());
            let through_steer = "Assistant:\nFinal\n\nUser:\nSteer";
            for (point, expected) in [
                (Some(answer), "Assistant:\nFinal"),
                (Some(steer), through_steer),
                (None, through_steer),
            ] {
                let result = fork(
                    db,
                    &json!({
                        "chatId": source,
                        "requestId": id(),
                        "eventId": point,
                    }),
                    &origin,
                )?;
                assert_eq!(result["nativeProvenanceUnknown"], true);
                assert_eq!(
                    text(&result, "title").contains("Later topic"),
                    point.is_none()
                );
                assert_eq!(handoff_context(db, text(&result, "id"))?, expected);
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn active_ticks_reuse_only_a_private_empty_inbox_and_resume_steering() {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    const CHAT: &str = "00000000-0000-4000-8000-000000000001";
    let root = tempfile::tempdir().unwrap();
    let service = Service::new(crate::common::config(root.path()))
        .await
        .unwrap();
    service
        .store
        .transaction(|db| {
            db.add_run_fixture(&json!({
                "chatId": CHAT, "status": "running",
                "chatExecution": { "messageId": "turn", "text": "Work", "attachments": [] },
                "snapshot": { "agent": { "provider": "codex" } },
            }))?;
            db.put_message(&json!({
                "id": "turn", "chatId": CHAT, "status": "delivered", "text": "Work",
            }))?;
            Ok(())
        })
        .await
        .unwrap();

    let active = HashSet::from([CHAT.to_owned()]);
    let directory = service
        .config
        .data_dir
        .join("runs")
        .join(CHAT)
        .join("chat-input");
    let inbox = directory.join("messages.json");
    service.chat_tick(&active).await.unwrap();
    assert_eq!(fs::read(&inbox).unwrap(), b"[]");
    let original = fs::File::open(&inbox).unwrap();
    service.chat_tick(&active).await.unwrap();
    assert_eq!(
        original.metadata().unwrap().ino(),
        fs::metadata(&inbox).unwrap().ino()
    );

    fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
    service.chat_tick(&active).await.unwrap();
    assert_eq!(fs::metadata(&directory).unwrap().mode() & 0o777, 0o700);

    fs::set_permissions(&inbox, fs::Permissions::from_mode(0o644)).unwrap();
    service.chat_tick(&active).await.unwrap();
    assert_eq!(fs::metadata(&inbox).unwrap().mode() & 0o777, 0o600);

    let alias = root.path().join("other");
    fs::rename(&inbox, &alias).unwrap();
    symlink(&alias, &inbox).unwrap();
    service.chat_tick(&active).await.unwrap();
    assert!(fs::symlink_metadata(&inbox).unwrap().is_file());
    assert_eq!(fs::read(&alias).unwrap(), b"[]");

    fs::remove_file(&inbox).unwrap();
    fs::hard_link(&alias, &inbox).unwrap();
    service.chat_tick(&active).await.unwrap();
    assert_eq!(fs::metadata(&alias).unwrap().nlink(), 1);

    fs::write(&inbox, b"{}").unwrap();
    service.chat_tick(&active).await.unwrap();
    assert_eq!(fs::read(&inbox).unwrap(), b"[]");

    service
        .store
        .transaction(|db| {
            db.put_message(&json!({
                "id": "new", "chatId": CHAT, "status": "queued", "mode": "steer", "text": "More",
            }))?;
            Ok(())
        })
        .await
        .unwrap();

    for attempt in 0..2 {
        service.chat_tick(&active).await.unwrap();
        let entries: Value = serde_json::from_slice(&fs::read(&inbox).unwrap()).unwrap();
        assert_eq!(entries[0]["id"], "new");
        assert_eq!(entries[0]["inboxTurn"], "turn");
        assert_eq!(entries[0]["status"], "sending");
        if attempt == 0 {
            fs::write(&inbox, b"[]").unwrap();
        }
    }

    service.chat_acknowledge(CHAT, "new").await.unwrap();
    service.chat_tick(&active).await.unwrap();
    assert_eq!(fs::read(&inbox).unwrap(), b"[]");
}

#[tokio::test]
async fn only_person_steering_can_invoke_the_installed_manual_skill() {
    use crate::conversation_writers::{EntryWriter, record_message};

    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store.transaction(|db| {
        let path = "/home/node/.agents/skills/.manual/1/release/SKILL.md";
        let skill = json!({
            "name": "release",
            "content": "---\nname: release\ndescription: Publish\ndisable-model-invocation: true\n---\n",
            "path": path,
        });
        db.add_run_fixture(&json!({
            "chatId": "chat",
            "status": "running",
            "chatExecution": { "messageId": "turn", "text": "Work", "attachments": [] },
            "snapshot": { "agent": { "provider": "codex" } },
        }))?;
        let mut run = db.run("chat")?.unwrap();
        let ordinary = json!({ "name": "review", "bundle": "same" });
        run["snapshot"]["skills"] = json!([skill, ordinary]);
        let writers = [
            ("person", EntryWriter::Person("alice".into())),
            ("agent", EntryWriter::Agent),
        ];
        for (id, writer) in writers {
            db.put_message(&json!({
                "id": id, "chatId": "chat", "status": "queued", "mode": "steer", "text": "$release",
            }))?;
            record_message(db, "chat", id, &writer)?;
        }
        let early = steering_candidates(db, "chat", false, &run)?;
        assert!(early.iter().all(|message| message["id"] != "person"));
        let mut stale = skill.clone();
        stale["path"] = "/shared/0/release/SKILL.md".into();
        db.save_checkpoint_boundary("chat", &json!({
            "prepared": { "isolated": false, "skills": [stale] },
        }))?;
        run["snapshot"]["skills"] = json!([ordinary, skill]);
        let refreshing = steering_candidates(db, "chat", false, &run)?;
        assert!(refreshing.iter().all(|message| message["id"] != "person"));
        db.save_checkpoint_boundary("chat", &json!({
            "prepared": { "isolated": false, "skills": [ordinary, skill] },
        }))?;
        let refreshed = steering_candidates(db, "chat", false, &run)?;
        assert!(refreshed.iter().any(|message| text(message, "text").contains(path)));

        // An unrelated global and project copy can share a revision even
        // after one of those two entries leaves the current selection.
        db.save_checkpoint_boundary("chat", &json!({
            "prepared": { "isolated": true, "skills": [ordinary, skill, ordinary] },
        }))?;

        for (comment, invoked) in [("No", false), ("Yes, $release", true)] {
            let input = format!("Should I run $release? {comment}");
            let source = serde_json::from_value(json!({
                "id": "person", "chatId": "chat", "text": input, "status": "queued",
                "questionId": "question",
                "answers": { "choice": { "selected": ["no"], "comment": comment } },
            }))?;
            let requested = manual_mentions(&run["snapshot"]["skills"], &source);
            let annotated = manual_invocation(&input, &requested, &json!([skill])).unwrap();
            assert_eq!(annotated.contains(path), invoked);
        }

        let candidates = steering_candidates(db, "chat", false, &run)?;
        assert_eq!(candidates.len(), 2);
        for candidate in candidates {
            let id = text(&candidate, "id");
            assert_eq!(text(&candidate, "text").contains(path), id == "person");
            assert_eq!(find_message(db, "chat", id)?.unwrap().text, "$release");
        }
        Ok(())
    }).await.unwrap();
}
