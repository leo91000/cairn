use crate::common::run_fixture::DbRunFixture;
use crate::common::run_fixture::RunFixture;

use crate::common;

use crate::relay_app::App;
use common::{RelayContext, installation_token, mcp_tool as tool};

use axum::http::StatusCode;
use cairn_installation::{
    config::{MAIN_AGENT_ID, id, now},
    notifications::pending,
    run_status::RunStatus,
    runs::RunChanges,
    validation::text,
};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
use tempfile::TempDir;

impl App {
    async fn new() -> Self {
        Self::from_root(TempDir::new().unwrap()).await
    }

    async fn get(&self, who: &RelayContext, path: &str) -> Value {
        let (status, body) = self.request(who, "GET", path, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    async fn snooze(&self, who: &RelayContext, chat: &str, action: Value) -> (StatusCode, Value) {
        self.request(
            who,
            "POST",
            "/api/snoozes",
            json!({ "chatId": chat, "action": action }),
        )
        .await
    }

    async fn read(&self, who: &RelayContext, items: &[Value]) -> (StatusCode, Value) {
        self.request(who, "POST", "/api/reads", json!({ "items": items }))
            .await
    }

    /// Records a run that finished now, with the agent's final message.
    async fn finished_run(&self, chat_id: &str, status: RunStatus) {
        // Finish strictly after any read mark taken in the same millisecond.
        tokio::time::sleep(Duration::from_millis(5)).await;
        let chat_id = chat_id.to_owned();
        let record = json!({
            "chatId": chat_id,
            "status": status,
            "createdAt": now(),
            "finishedAt": now(),
            "summary": "## Release ready\n\nI **shipped** the `0.53` notes.",
        });
        self.service
            .store
            .transaction(move |db| {
                if db.run(&chat_id)?.is_some() {
                    db.update_run_boundary_fixture(&chat_id, &record)?;
                } else {
                    db.add_run_fixture(&record)?;
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    async fn create_chat(&self) -> String {
        let (status, chat) = self
            .request(&self.owner, "POST", "/api/chats", json!({}))
            .await;
        assert_eq!(status, StatusCode::OK, "{chat}");
        chat["id"].as_str().unwrap().to_owned()
    }

    /// A conversation whose agent just finished a turn.
    async fn finished_chat(&self) -> Value {
        let (_, chat) = self
            .request(&self.owner, "POST", "/api/chats", json!({}))
            .await;
        self.finished_run(text(&chat, "id"), RunStatus::Succeeded)
            .await;
        chat
    }

    async fn queue_followup_after_snooze(&self, message: &str) -> (Value, Value) {
        let chat = self.finished_chat().await;
        let chat_id = text(&chat, "id");
        let listed = self.get(&self.owner, "/api/chats").await;
        let previous = find(&listed, "id", chat_id);
        let previous_at = &previous["readAt"];
        let (status, mark) = self
            .read(&self.owner, &[chat_read(chat_id, previous_at)])
            .await;
        assert_eq!(status, StatusCode::OK, "{mark}");
        assert_eq!(mark["read"], 1);

        let until = now() + 60_000;
        let action = json!({ "kind": "snooze", "finishedAt": previous_at, "until": until });
        let (status, snoozed) = self.snooze(&self.owner, chat_id, action.clone()).await;
        assert_eq!(status, StatusCode::OK, "{snoozed}");
        assert_eq!(snoozed["snoozedUntil"], until);

        tokio::time::sleep(Duration::from_millis(5)).await;
        let (status, sent) = self
            .request(
                &self.owner,
                "POST",
                &format!("/api/chats/{chat_id}/messages"),
                json!({ "id": id(), "text": message }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{sent}");

        (previous.clone(), action)
    }
}

fn chat_read(id: &str, finished_at: &Value) -> Value {
    json!({ "target": { "kind": "chat", "chatId": id }, "finishedAt": finished_at })
}

fn find<'a>(list: &'a Value, key: &str, id: &str) -> &'a Value {
    list.as_array()
        .unwrap()
        .iter()
        .find(|item| item[key] == id)
        .unwrap()
}

#[tokio::test]
async fn finished_conversations_stay_unread_for_each_account_until_opened() {
    let app = App::new().await;
    // Both accounts start reading before the work finishes: earlier history counts as read.
    app.get(&app.owner, "/api/chats").await;
    app.get(&app.member, "/api/chats").await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");

    for who in [&app.owner, &app.member] {
        let listed = app.get(who, "/api/chats").await;
        let item = find(&listed, "id", chat_id);
        assert_eq!(item["unread"], true, "{item}");
        assert_eq!(item["status"], "succeeded");
        assert!(item["finishedAt"].as_i64().is_some());
        assert_eq!(item["preview"], "Release ready. I shipped the 0.53 notes.");
    }

    let finished_at =
        find(&app.get(&app.owner, "/api/chats").await, "id", chat_id)["finishedAt"].clone();
    let (status, marked) = app
        .read(&app.owner, &[chat_read(chat_id, &finished_at)])
        .await;
    assert_eq!(status, StatusCode::OK, "{marked}");
    assert_eq!(marked["read"], 1);
    let owner = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&owner, "id", chat_id)["unread"], false);
    assert!(find(&owner, "id", chat_id)["preview"].is_null());
    // The member has not opened it yet.
    let member = app.get(&app.member, "/api/chats").await;
    assert_eq!(find(&member, "id", chat_id)["unread"], true);

    // The agent's next turn is new again.
    app.finished_run(chat_id, RunStatus::Succeeded).await;
    let owner = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&owner, "id", chat_id)["unread"], true);
}

#[tokio::test]
async fn a_waiting_conversation_only_notifies_after_it_finishes() {
    let app = App::new().await;
    let public = common::relay_fixture::grant(&app.service, &["read"]).await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    let mut stored = app.service.conversation_boundary(chat_id).await.unwrap();
    let time = now();
    stored["wakeup"] = json!({
        "id": id(),
        "reason": "Wait for the background job",
        "seconds": 420,
        "createdAt": time,
        "wakeAt": time + 420_000,
        "condition": { "type": "job_finished", "jobId": id() },
    });
    let mut stored = app
        .service
        .store
        .save_conversation_boundary(stored)
        .await
        .unwrap();

    let listed = app.get(&app.owner, "/api/chats").await;
    let waiting = find(&listed, "id", chat_id);
    assert_eq!(waiting["status"], "succeeded");
    assert!(waiting["wakeup"].is_object());
    assert_eq!(waiting["unread"], false, "{waiting}");
    assert!(waiting["preview"].is_null());

    let listed = tool(&app.router, "/mcp", &public, "list_chats", json!({})).await;
    let waiting = find(&result(&listed)["chats"], "id", chat_id);
    assert_eq!(waiting["unread"], false, "{waiting}");
    assert!(waiting["preview"].is_null());

    stored["wakeup"] = Value::Null;
    app.service
        .store
        .save_conversation_boundary(stored)
        .await
        .unwrap();
    app.finished_run(chat_id, RunStatus::Succeeded).await;
    let listed = app.get(&app.owner, "/api/chats").await;
    let finished = find(&listed, "id", chat_id);
    assert_eq!(finished["unread"], true, "{finished}");
    assert_eq!(
        finished["preview"],
        "Release ready. I shipped the 0.53 notes."
    );
}

#[tokio::test]
async fn work_finished_before_an_account_first_reads_is_not_unread() {
    let app = App::new().await;
    let chat = app.finished_chat().await;
    let listed = app.get(&app.member, "/api/chats").await;
    assert_eq!(find(&listed, "id", text(&chat, "id"))["unread"], false);
}

#[tokio::test]
async fn plugin_conversations_answer_in_their_channel_and_surface_reminders_and_blocked_outcomes() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    app.service
        .store
        .set(
            &format!("plugin-conversation:{chat_id}"),
            json!({ "connectionId": "discord", "thread": "support" }),
            None,
        )
        .await
        .unwrap();
    let listed = app.get(&app.owner, "/api/chats").await;
    let quiet = find(&listed, "id", chat_id);
    assert_eq!(quiet["unread"], false);
    let until = now() + 60_000;
    let (status, snoozed) = app
        .snooze(
            &app.owner,
            chat_id,
            json!({ "kind": "snooze", "finishedAt": quiet["readAt"], "until": until }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{snoozed}");
    assert_eq!(snoozed["snoozedUntil"], until);
    let (status, result) = app
        .snooze(&app.owner, chat_id, json!({ "kind": "restore" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let listed = app.get(&app.owner, "/api/chats").await;
    let reminder = find(&listed, "id", chat_id);
    assert_eq!(reminder["unread"], true);
    let (status, marked) = app
        .read(&app.owner, &[chat_read(chat_id, &reminder["readAt"])])
        .await;
    assert_eq!(status, StatusCode::OK, "{marked}");
    tokio::time::sleep(Duration::from_millis(5)).await;
    app.service
        .store
        .change_run_fixture(
            chat_id,
            json!({
                "finishedAt": now(),
                "outcome": { "status": "blocked", "reason": "Needs a person." },
            }),
        )
        .await
        .unwrap();
    let listed = app.get(&app.owner, "/api/chats").await;
    let blocked = find(&listed, "id", chat_id);
    assert_eq!(blocked["unread"], true);
    assert!(blocked["snoozedUntil"].is_null());
}

#[tokio::test]
async fn errors_can_be_read_without_changing_their_status() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let (_, chat) = app
        .request(&app.owner, "POST", "/api/chats", json!({}))
        .await;
    for status in [RunStatus::Failed, RunStatus::Cancelled] {
        app.finished_run(text(&chat, "id"), status).await;
        let listed = app.get(&app.owner, "/api/chats").await;
        let item = find(&listed, "id", text(&chat, "id"));
        assert_eq!(item["unread"], status == RunStatus::Failed);
        assert_eq!(
            app.read(&app.owner, &[chat_read(text(&chat, "id"), &item["readAt"])])
                .await
                .0,
            StatusCode::OK
        );
        let listed = app.get(&app.owner, "/api/chats").await;
        let read = find(&listed, "id", text(&chat, "id"));
        assert_eq!(read["unread"], false);
        assert_eq!(read["status"], item["status"]);
    }
}

#[tokio::test]
async fn marking_as_read_accepts_only_conversations() {
    let app = App::new().await;
    let at = json!(now() - 1000);
    for items in [
        json!([]),
        json!([{ "target": { "kind": "agent", "agentId": id() }, "finishedAt": at }]),
        json!([{ "target": { "kind": "mission", "taskId": id() }, "finishedAt": at }]),
        json!([chat_read("not-a-uuid", &at)]),
        json!([format!("chat:{}", id())]),
        json!([chat_read(&id(), &json!(0))]),
        json!([chat_read(&id(), &json!(now() + 60_000))]),
        json!([{ "target": { "kind": "chat", "chatId": id() } }]),
        json!(vec![chat_read(&id(), &at); 201]),
    ] {
        let (status, body) = app
            .request(&app.member, "POST", "/api/reads", json!({ "items": items }))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{items}: {body}");
    }
    let (status, body) = app
        .read(&app.member, &[chat_read(&id(), &at), chat_read(&id(), &at)])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["read"], 2);
}

#[tokio::test]
async fn reading_an_observed_completion_does_not_consume_newer_work() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    let listed = app.get(&app.owner, "/api/chats").await;
    let first_at = find(&listed, "id", chat_id)["finishedAt"].as_i64().unwrap();
    app.finished_run(chat_id, RunStatus::Succeeded).await;

    let read = |at: i64| json!({ "items": [chat_read(chat_id, &json!(at))] });
    let (status, _) = app
        .request(&app.owner, "POST", "/api/reads", read(first_at))
        .await;
    assert_eq!(status, StatusCode::OK);
    let listed = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&listed, "id", chat_id)["unread"], true);
    let latest_at = find(&listed, "id", chat_id)["finishedAt"].as_i64().unwrap();

    let (status, _) = app
        .request(&app.owner, "POST", "/api/reads", read(latest_at))
        .await;
    assert_eq!(status, StatusCode::OK);
    // An older request finishing later never lowers the watermark.
    app.request(&app.owner, "POST", "/api/reads", read(first_at))
        .await;
    let listed = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&listed, "id", chat_id)["unread"], false);
}

#[tokio::test]
async fn the_live_conversation_list_follows_each_subscribers_reads() {
    let app = App::new().await;
    let (url, server) = common::serve_locally(app.router.clone()).await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id").to_owned();

    let token = app.owner.token().to_owned();
    let mut response = reqwest::Client::new()
        .get(format!("{url}/api/chats/stream"))
        .header("x-test-relay-token", &token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut received = String::new();
    let mut unread_states = Vec::new();
    let marker = format!("\"id\":\"{chat_id}\"");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let chunk = response.chunk().await.unwrap().expect("stream ended");
            received.push_str(std::str::from_utf8(&chunk).unwrap());
            while let Some(end) = received.find("\n\n") {
                let frame: String = received.drain(..end + 2).collect();
                let Some(data) = frame.lines().find_map(|line| line.strip_prefix("data: ")) else {
                    continue;
                };
                if !data.contains(&marker) {
                    continue;
                }
                let batch: Value = serde_json::from_str(data).unwrap();
                let chats = batch["state"]
                    .get("chats")
                    .unwrap_or(&batch["chatChanges"]["upserts"]);
                if chats.is_array() {
                    unread_states.push(find(chats, "id", &chat_id)["unread"].clone());
                }
                if unread_states.len() == 1 {
                    let finished_at = find(chats, "id", &chat_id)["finishedAt"].clone();
                    app.read(&app.owner, &[chat_read(&chat_id, &finished_at)])
                        .await;
                }
            }
            if unread_states.len() == 2 {
                return;
            }
        }
    })
    .await
    .expect("the read mark reached the stream");
    assert_eq!(unread_states, [json!(true), json!(false)]);
    server.abort();
}

#[tokio::test]
async fn conversations_can_be_snoozed_restored_and_cleared_by_mark_read() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    app.get(&app.member, "/api/chats").await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    let stored = app
        .service
        .store
        .change_run_fixture(
            chat_id,
            json!({ "outcome": { "status": "blocked", "reason": "Waiting on deployment approval." } }),
        )
        .await
        .unwrap();
    let finished_at = stored["finishedAt"].as_i64().unwrap();

    let listed = app.get(&app.owner, "/api/chats").await;
    let item = find(&listed, "id", chat_id);
    assert_eq!(item["outcome"]["status"], "blocked");
    assert!(item["snoozedUntil"].is_null());
    assert_eq!(item["unread"], true);

    let until = now() + 60_000;
    let (status, snoozed) = app
        .snooze(
            &app.owner,
            chat_id,
            json!({ "kind": "snooze", "finishedAt": finished_at, "until": until }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{snoozed}");
    assert_eq!(snoozed, json!({ "chatId": chat_id, "snoozedUntil": until }));

    let (status, stale) = app
        .snooze(
            &app.owner,
            chat_id,
            json!({ "kind": "snooze", "finishedAt": finished_at - 1, "until": until + 60_000 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{stale}");
    assert_eq!(stale["snoozedUntil"], until);

    // Owner sees snoozedUntil and unread=false while snooze is active; member is unaffected.
    let owner_list = app.get(&app.owner, "/api/chats").await;
    let owner_item = find(&owner_list, "id", chat_id);
    assert_eq!(owner_item["snoozedUntil"], until);
    assert_eq!(owner_item["unread"], false);
    let member_list = app.get(&app.member, "/api/chats").await;
    assert!(find(&member_list, "id", chat_id)["snoozedUntil"].is_null());
    assert_eq!(find(&member_list, "id", chat_id)["unread"], true);

    // Restore brings it back to For you.
    let (status, restored) = app
        .snooze(&app.owner, chat_id, json!({ "kind": "restore" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored, json!({ "chatId": chat_id, "snoozedUntil": null }));
    let owner_list = app.get(&app.owner, "/api/chats").await;
    let reminder = find(&owner_list, "id", chat_id);
    assert_eq!(reminder["readAt"], reminder["snoozedUntil"]);
    assert!(reminder["readAt"].as_i64().unwrap() < until);
    assert_eq!(reminder["unread"], true);

    // A delayed request based on the original turn cannot hide the restored reminder.
    let (status, stale) = app
        .snooze(
            &app.owner,
            chat_id,
            json!({ "kind": "snooze", "finishedAt": finished_at, "until": until }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{stale}");
    assert!(stale["snoozedUntil"].is_null());

    // A fresh snooze and a delayed read both observed the restored reminder.
    let finished_at = reminder["readAt"].as_i64().unwrap();
    let (status, snoozed) = app
        .snooze(
            &app.owner,
            chat_id,
            json!({ "kind": "snooze", "finishedAt": finished_at, "until": until }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{snoozed}");
    assert_eq!(snoozed["snoozedUntil"], until);
    let (status, _) = app
        .read(&app.owner, &[chat_read(chat_id, &json!(finished_at))])
        .await;
    assert_eq!(status, StatusCode::OK);
    let owner_list = app.get(&app.owner, "/api/chats").await;
    let owner_item = find(&owner_list, "id", chat_id);
    assert_eq!(owner_item["snoozedUntil"], until);
    assert_eq!(owner_item["unread"], false);

    // A delayed dismissal of the old deadline cannot clear a rescheduled reminder.
    let rescheduled = until + 60_000;
    let (status, _) = app
        .snooze(
            &app.owner,
            chat_id,
            json!({ "kind": "snooze", "finishedAt": finished_at, "until": rescheduled }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let mut dismiss = chat_read(chat_id, &json!(finished_at));
    dismiss["snoozedUntil"] = json!(until);
    assert_eq!(
        app.read(&app.owner, &[dismiss.clone()]).await.0,
        StatusCode::OK
    );
    let owner_list = app.get(&app.owner, "/api/chats").await;
    assert_eq!(
        find(&owner_list, "id", chat_id)["snoozedUntil"],
        rescheduled
    );

    dismiss["snoozedUntil"] = json!(rescheduled);
    assert_eq!(app.read(&app.owner, &[dismiss]).await.0, StatusCode::OK);
    let owner_list = app.get(&app.owner, "/api/chats").await;
    let owner_item = find(&owner_list, "id", chat_id);
    assert!(owner_item["snoozedUntil"].is_null());
    assert_eq!(owner_item["unread"], false);

    // A Restore sent by another device after Mark read has nothing left to restore.
    assert_eq!(
        app.snooze(&app.owner, chat_id, json!({ "kind": "restore" }))
            .await
            .0,
        StatusCode::OK
    );
    let owner_list = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&owner_list, "id", chat_id)["unread"], false);

    // Validation checks on /api/snoozes.
    for action in [
        json!({ "kind": "snooze" }),
        json!({ "kind": "snooze", "finishedAt": 0, "until": until }),
        json!({ "kind": "dismiss", "finishedAt": finished_at }),
        json!({ "kind": "snooze", "finishedAt": finished_at, "until": now() - 1 }),
        json!({ "kind": "snooze", "finishedAt": finished_at, "until": now() + 31 * 24 * 60 * 60 * 1000 }),
    ] {
        let (status, body) = app.snooze(&app.owner, chat_id, action.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{action}: {body}");
    }
    let (status, body) = app
        .snooze(&app.owner, "not-a-chat", json!({ "kind": "restore" }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn restoring_and_expiring_a_snooze_both_remind_the_account_of_an_idle_conversation() {
    let app = App::new().await;
    let (status, chat) = app
        .request(&app.owner, "POST", "/api/chats", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{chat}");
    let chat_id = text(&chat, "id");

    for restore in [true, false] {
        let listed = app.get(&app.owner, "/api/chats").await;
        let observed = find(&listed, "id", chat_id);
        let activity = &observed["updatedAt"];
        let until = now() + 60_000;
        let (status, snoozed) = app
            .snooze(
                &app.owner,
                chat_id,
                json!({ "kind": "snooze", "finishedAt": activity, "until": until }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{snoozed}");
        assert_eq!(snoozed["snoozedUntil"], until);
        tokio::time::sleep(Duration::from_millis(5)).await;
        if restore {
            let (status, restored) = app
                .snooze(&app.owner, chat_id, json!({ "kind": "restore" }))
                .await;
            assert_eq!(status, StatusCode::OK, "{restored}");
        } else {
            let chat_id = chat_id.to_owned();
            app.service
                .store
                .transaction(move |db| {
                    db.0.execute(
                        "UPDATE account_snoozes SET snoozed_until=?1 WHERE chat_id=?2",
                        rusqlite::params![now(), chat_id],
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
        }

        let listed = app.get(&app.owner, "/api/chats").await;
        let reminder = find(&listed, "id", chat_id);
        assert_eq!(reminder["status"], "idle");
        assert_eq!(reminder["unread"], true, "{reminder}");
        assert_eq!(reminder["readAt"], reminder["snoozedUntil"]);

        let observed_at = &reminder["readAt"];
        let until = now() + 60_000;
        let (status, snoozed) = app
            .snooze(
                &app.owner,
                chat_id,
                json!({ "kind": "snooze", "finishedAt": observed_at, "until": until }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{snoozed}");
        let listed = app.get(&app.owner, "/api/chats").await;
        let snoozed = find(&listed, "id", chat_id);
        assert_eq!(snoozed["readAt"], *observed_at);
        assert_eq!(snoozed["snoozedUntil"], until);
        assert_eq!(snoozed["unread"], false);

        let mut dismiss = chat_read(chat_id, &snoozed["readAt"]);
        dismiss["snoozedUntil"] = snoozed["snoozedUntil"].clone();
        assert_eq!(app.read(&app.owner, &[dismiss]).await.0, StatusCode::OK);
        let listed = app.get(&app.owner, "/api/chats").await;
        let cleared = find(&listed, "id", chat_id);
        assert_eq!(cleared["unread"], false);
        assert!(cleared["snoozedUntil"].is_null());
        let member = app.get(&app.member, "/api/chats").await;
        assert_eq!(find(&member, "id", chat_id)["unread"], false);
    }
}

#[tokio::test]
async fn a_withdrawn_question_cannot_restore_an_older_snooze() {
    let app = App::new().await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    let listed = app.get(&app.owner, "/api/chats").await;
    let previous = find(&listed, "id", chat_id);
    let observed_at = previous["readAt"].as_i64().unwrap();

    app.service
        .store
        .change_run_fixture(chat_id, json!({ "status": "running", "finishedAt": null }))
        .await
        .unwrap();
    let until = now() + 60_000;
    let action = json!({ "kind": "snooze", "finishedAt": observed_at, "until": until });
    let (status, snoozed) = app.snooze(&app.owner, chat_id, action.clone()).await;
    assert_eq!(status, StatusCode::OK, "{snoozed}");
    assert_eq!(snoozed["snoozedUntil"], until);

    tokio::time::sleep(Duration::from_millis(5)).await;
    let question_id = id();
    let question = json!({
        "id": question_id, "chatId": chat_id, "blocking": false,
        "source": "cairn", "status": "pending", "createdAt": now(),
        "fields": [{ "id": "response", "title": "What should I do next?", "mode": "single", "options": [] }],
    });
    app.service
        .store
        .transaction(move |db| db.save_question(&serde_json::from_value(question)?))
        .await
        .unwrap();

    let listed = app.get(&app.owner, "/api/chats").await;
    let pending = find(&listed, "id", chat_id);
    assert_eq!(pending["pendingQuestions"], 1);
    assert!(pending["snoozedUntil"].is_null());

    let (status, withdrawn) = app
        .request(
            &app.owner,
            "POST",
            &format!("/api/chats/{chat_id}/questions/{question_id}/cancel"),
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{withdrawn}");
    let listed = app.get(&app.owner, "/api/chats").await;
    let withdrawn = find(&listed, "id", chat_id);
    assert_eq!(withdrawn["pendingQuestions"], 0);
    assert!(withdrawn["snoozedUntil"].is_null());
    assert_eq!(withdrawn["unread"], false);

    let (status, delayed) = app.snooze(&app.owner, chat_id, action).await;
    assert_eq!(status, StatusCode::OK, "{delayed}");
    assert!(delayed["snoozedUntil"].is_null());

    // Use the refreshed activity fields exactly as the app does. The older
    // request remains stale, while a new deliberate snooze is valid.
    let fresh_observation = withdrawn["readAt"]
        .as_i64()
        .or_else(|| withdrawn["finishedAt"].as_i64())
        .or_else(|| withdrawn["updatedAt"].as_i64())
        .max(withdrawn["lastActivityAt"].as_i64())
        .unwrap();
    assert!(fresh_observation > observed_at);
    let fresh_until = until + 60_000;
    let (status, fresh) = app
        .snooze(
            &app.owner,
            chat_id,
            json!({ "kind": "snooze", "finishedAt": fresh_observation, "until": fresh_until }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{fresh}");
    assert_eq!(fresh["snoozedUntil"], fresh_until);
}

#[tokio::test]
async fn preparation_failure_surfaces_after_an_acknowledged_and_snoozed_turn() {
    let app = App::new().await;
    let (previous, action) = app.queue_followup_after_snooze("Please follow up.").await;
    let chat_id = text(&previous, "id");
    let previous_at = &previous["readAt"];

    // The fixture has no managed Codex home for preparing this next turn.
    app.service.chat_tick(&HashSet::new()).await.unwrap();
    let listed = app.get(&app.owner, "/api/chats").await;
    let failed = find(&listed, "id", chat_id);
    assert_eq!(failed["finishedAt"], previous["finishedAt"]);
    assert!(failed["readAt"].as_i64().unwrap() > previous_at.as_i64().unwrap());
    assert!(failed["error"].is_string(), "{failed}");
    assert!(failed["snoozedUntil"].is_null(), "{failed}");
    assert_eq!(failed["unread"], true, "{failed}");

    let (status, delayed) = app.snooze(&app.owner, chat_id, action).await;
    assert_eq!(status, StatusCode::OK, "{delayed}");
    assert!(delayed["snoozedUntil"].is_null(), "{delayed}");
}

#[tokio::test]
async fn a_queued_followup_ends_a_snooze_without_marking_a_read_result_unread() {
    let app = App::new().await;
    let (previous, action) = app
        .queue_followup_after_snooze("Please verify the totals.")
        .await;
    let chat_id = text(&previous, "id");
    let until = action["until"].as_i64().unwrap();

    let listed = app.get(&app.owner, "/api/chats").await;
    let current = find(&listed, "id", chat_id);
    assert_eq!(current["finishedAt"], previous["finishedAt"]);
    assert_eq!(current["readAt"], previous["readAt"]);
    assert_eq!(current["unread"], false);
    assert!(current["snoozedUntil"].is_null());

    let (status, stale) = app.snooze(&app.owner, chat_id, action).await;
    assert_eq!(status, StatusCode::OK, "{stale}");
    assert!(stale["snoozedUntil"].is_null());
    let (status, latest) = app
        .snooze(
            &app.owner,
            chat_id,
            json!({ "kind": "snooze", "finishedAt": current["lastActivityAt"], "until": until }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{latest}");
    assert_eq!(latest["snoozedUntil"], until);
}

#[tokio::test]
async fn snoozing_a_previous_observation_leaves_a_new_turn_unread() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    let listed = app.get(&app.owner, "/api/chats").await;
    let observed = find(&listed, "id", chat_id);
    let previous = observed["readAt"].as_i64().unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    app.service
        .store
        .change_run_fixture(chat_id, json!({ "finishedAt": now() }))
        .await
        .unwrap();

    let (status, result) = app
        .snooze(
            &app.owner,
            chat_id,
            json!({ "kind": "snooze", "finishedAt": previous, "until": now() + 60_000 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(result["snoozedUntil"].is_null());
    let chats = app.get(&app.owner, "/api/chats").await;
    let current = find(&chats, "id", chat_id);
    assert!(current["snoozedUntil"].is_null());
    assert_eq!(current["unread"], true);
}

#[tokio::test]
async fn rule_started_conversations_stay_quiet_unless_blocked_or_a_person_writes() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id").to_owned();
    let rule_id = id();

    // Attach chat as started by a clock rule without human participation.
    let chat_id_for_db = chat_id.clone();
    let rule_id_for_db = rule_id.clone();
    app.service
        .store
        .transaction(move |db| {
            db.0.execute(
                "INSERT INTO hook_rules(id,creator_account_id,creator_access_id,creator_owner,revision,version,created_at,updated_at) \
                 VALUES(?1,'owner-account','owner-access',1,'revision',1,?2,?2)",
                rusqlite::params![rule_id_for_db, now()],
            )?;
            db.0.execute(
                "INSERT INTO hook_rule_conversations(chat_id,creator_account_id,rule_id,agent_id,origin,created_at) \
                 VALUES(?1,'owner-account',?2,?3,?4,?5)",
                rusqlite::params![
                    chat_id_for_db,
                    rule_id_for_db,
                    MAIN_AGENT_ID,
                    json!({ "ruleName": "Morning digest", "schedule": true }).to_string(),
                    now(),
                ],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    // Quiet on ordinary completion.
    let listed = app.get(&app.owner, "/api/chats").await;
    let item = find(&listed, "id", &chat_id);
    assert_eq!(item["originRule"]["ruleId"], rule_id);
    assert_eq!(item["originRule"]["ruleName"], "Morning digest");
    assert_eq!(item["originRule"]["schedule"], true);
    assert_eq!(item["personParticipated"], false);
    assert_eq!(
        item["unread"], false,
        "quiet rule chat must not be unread: {item}"
    );

    // Surfaces when blocked waiting on user.
    app.service
        .store
        .change_run_fixture(
            &chat_id,
            json!({ "outcome": { "status": "blocked", "reason": "Needs review." } }),
        )
        .await
        .unwrap();
    let listed = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&listed, "id", &chat_id)["unread"], true);

    // First-read history suppression still lets a new reader see unresolved work.
    let first_visit = app.get(&app.member, "/api/chats").await;
    assert_eq!(find(&first_visit, "id", &chat_id)["unread"], true);

    // A blocked outcome also surfaces while an outside check runs.
    app.service
        .store
        .change_run_fixture(
            &chat_id,
            json!({ "outcome": { "status": "blocked", "reason": "CI running", "waitingOn": "external" } }),
        )
        .await
        .unwrap();
    let listed = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&listed, "id", &chat_id)["unread"], true);

    // Once a person participates, even an ordinary completion becomes unread.
    app.service
        .store
        .change_run_fixture(
            &chat_id,
            json!({ "outcome": { "status": "completed", "reason": "Done." } }),
        )
        .await
        .unwrap();
    let message = id();
    let (status, sent) = app
        .request(
            &app.owner,
            "POST",
            &format!("/api/chats/{chat_id}/messages"),
            json!({ "id": message, "text": "Please continue the review." }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    app.service
        .store
        .transaction(move |db| {
            db.0.execute(
                "UPDATE chat_messages SET status='delivered' WHERE id=?",
                [&message],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let listed = app.get(&app.owner, "/api/chats").await;
    let item = find(&listed, "id", &chat_id);
    assert_eq!(item["personParticipated"], true);
    assert_eq!(item["unread"], true);
}

fn result(response: &Value) -> &Value {
    assert_ne!(response["result"]["isError"], true, "{response}");
    assert!(response["error"].is_null(), "{response}");
    &response["result"]["structuredContent"]["result"]
}

#[tokio::test]
async fn personal_state_follows_the_authorizing_account_and_never_an_execution() {
    let app = App::new().await;
    let execution = installation_token(&app.service).await;
    let public = common::relay_fixture::grant(&app.service, &["read", "manage"]).await;
    app.get(&app.owner, "/api/chats").await;
    app.get(&app.member, "/api/chats").await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    let page = json!({ "limit": 100, "offset": 0 });

    // The public grant belongs to the owner who authorized it.
    let listed = tool(&app.router, "/mcp", &public, "list_chats", page.clone()).await;
    let item = find(&result(&listed)["chats"], "id", chat_id).clone();
    assert_eq!(item["unread"], true, "{item}");
    assert_eq!(item["preview"], "Release ready. I shipped the 0.53 notes.");
    // An execution has no account: nothing is unread for it, and nothing borrowed.
    let listed = tool(
        &app.router,
        "/mcp-installation",
        &execution,
        "list_chats",
        page.clone(),
    )
    .await;
    let unowned = find(&result(&listed)["chats"], "id", chat_id);
    assert_eq!(unowned["unread"], false, "{unowned}");
    assert!(unowned["preview"].is_null());

    let mark = json!({ "items": [chat_read(chat_id, &item["finishedAt"])] });
    let refused = tool(
        &app.router,
        "/mcp-installation",
        &execution,
        "mark_read",
        mark.clone(),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(refused.to_string().contains("no delegation"), "{refused}");
    let readonly = common::relay_fixture::grant(&app.service, &["read"]).await;
    let refused = tool(&app.router, "/mcp", &readonly, "mark_read", mark.clone()).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    for who in [&app.owner, &app.member] {
        let listed = app.get(who, "/api/chats").await;
        assert_eq!(find(&listed, "id", chat_id)["unread"], true);
    }

    let marked = tool(&app.router, "/mcp", &public, "mark_read", mark).await;
    assert_eq!(result(&marked)["read"], 1, "{marked}");
    let owner = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&owner, "id", chat_id)["unread"], false);
    let member = app.get(&app.member, "/api/chats").await;
    assert_eq!(find(&member, "id", chat_id)["unread"], true);
}

#[tokio::test]
async fn disk_wait_is_shared_by_chat_readers_and_yields_to_an_unavailable_node() {
    let app = App::new().await;
    let execution = installation_token(&app.service).await;
    let public = common::relay_fixture::grant(&app.service, &["read"]).await;
    let chat = app.finished_chat().await;
    let id = text(&chat, "id");
    let path = format!("/api/chats/{id}");
    let reason = "Waiting for capacity. No authorized node has a free execution slot and enough shared headroom.\nTitan needs 2.15 GB more disk space (staging reserve). The existing environment is preserved.";

    app.service
        .store
        .change_run_fixture(
            id,
            json!({
                "status": "queued",
                "finishedAt": null,
                "accountWaitReason": reason,
            }),
        )
        .await
        .unwrap();

    let expected = json!({ "nodeName": "Titan", "shortfallGb": "2.15", "checking": false });
    assert_eq!(
        app.get(&app.owner, &path).await["execution"]["diskWait"],
        expected
    );
    for (route, token) in [("/mcp", &public), ("/mcp-installation", &execution)] {
        let detail = tool(
            &app.router,
            route,
            token,
            "get_chat",
            json!({ "chatId": id }),
        )
        .await;
        assert_eq!(result(&detail)["chat"]["execution"]["diskWait"], expected);
    }

    app.service
        .store
        .change_run_fixture(
            id,
            json!({
                "recoveryPending": true,
                "nodeState": "waiting-for-node",
            }),
        )
        .await
        .unwrap();
    let blocked = &app.get(&app.owner, &path).await["execution"];
    assert_eq!(blocked["accountWaitReason"], reason);
    assert_eq!(blocked["nodeState"], "waiting-for-node");
    assert!(blocked["diskWait"].is_null());
}

#[tokio::test]
async fn conversation_snoozes_on_a_tool_stay_with_its_account() {
    let app = App::new().await;
    let execution = installation_token(&app.service).await;
    let public = common::relay_fixture::grant(&app.service, &["read", "manage"]).await;
    app.get(&app.owner, "/api/chats").await;
    app.get(&app.member, "/api/chats").await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    let finished_at =
        find(&app.get(&app.owner, "/api/chats").await, "id", chat_id)["finishedAt"].clone();
    let until = now() + 60_000;
    let snooze = json!({
        "chatId": chat_id,
        "action": { "kind": "snooze", "finishedAt": finished_at, "until": until },
    });

    let refused = tool(
        &app.router,
        "/mcp-installation",
        &execution,
        "snooze_chat",
        snooze.clone(),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(refused.to_string().contains("no delegation"), "{refused}");
    let set = tool(&app.router, "/mcp", &public, "snooze_chat", snooze).await;
    assert_eq!(
        result(&set),
        &json!({ "chatId": chat_id, "snoozedUntil": until })
    );

    let owner = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&owner, "id", chat_id)["snoozedUntil"], until);
    let member = app.get(&app.member, "/api/chats").await;
    assert!(find(&member, "id", chat_id)["snoozedUntil"].is_null());

    let page = json!({ "limit": 100, "offset": 0 });
    let public_chats = tool(&app.router, "/mcp", &public, "list_chats", page.clone()).await;
    assert_eq!(
        find(&result(&public_chats)["chats"], "id", chat_id)["snoozedUntil"],
        until
    );
    let exec_chats = tool(
        &app.router,
        "/mcp-installation",
        &execution,
        "list_chats",
        page,
    )
    .await;
    assert!(find(&result(&exec_chats)["chats"], "id", chat_id)["snoozedUntil"].is_null());

    let input = json!({ "chatId": chat_id });
    let public_detail = tool(&app.router, "/mcp", &public, "get_chat", input.clone()).await;
    assert_eq!(result(&public_detail)["chat"]["snoozedUntil"], until);
    assert_eq!(result(&public_detail)["chat"]["readAt"], finished_at);
    let exec_detail = tool(
        &app.router,
        "/mcp-installation",
        &execution,
        "get_chat",
        input,
    )
    .await;
    assert_eq!(result(&exec_detail)["chat"]["id"], chat_id);
    assert!(result(&exec_detail)["chat"]["snoozedUntil"].is_null());
}

#[tokio::test]
async fn reading_a_pending_question_does_not_answer_it_and_new_questions_notify_again() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    app.get(&app.member, "/api/chats").await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id").to_owned();
    for index in 0..2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
        let chat_id = chat_id.clone();
        app.service.store.transaction(move |db| {
            let chat = db.conversation(&chat_id)?.unwrap();
            db.update_run_boundary_fixture(&chat.id, &json!({ "status": "running", "finishedAt": null }))?;
            db.save_question(&serde_json::from_value(json!({
                "id": format!("question-{index}"), "chatId": chat_id,
                "source": "cairn", "status": "pending", "blocking": false, "createdAt": now(),
                "fields": [{ "id": "field", "title": "Pick one", "mode": "single", "secret": false, "options": [] }],
            }))?)?;
            Ok(())
        }).await.unwrap();
        let listed = app.get(&app.owner, "/api/chats").await;
        let item = find(&listed, "id", text(&chat, "id"));
        assert_eq!(item["unread"], true);
        assert_eq!(item["pendingQuestions"], index + 1);
        assert_eq!(
            app.read(&app.owner, &[chat_read(text(&chat, "id"), &item["readAt"])])
                .await
                .0,
            StatusCode::OK
        );
        let listed = app.get(&app.owner, "/api/chats").await;
        let item = find(&listed, "id", text(&chat, "id"));
        assert_eq!(item["unread"], false);
        assert_eq!(item["pendingQuestions"], index + 1);
        assert_eq!(item["status"], "running");
        let member = app.get(&app.member, "/api/chats").await;
        assert_eq!(find(&member, "id", text(&chat, "id"))["unread"], true);
    }
}

#[tokio::test]
async fn delegated_replies_and_failures_stay_quiet_until_they_report_a_block() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let parent = app.finished_chat().await;
    let child = app.finished_chat().await;
    let mut stored = app
        .service
        .conversation_boundary(text(&child, "id"))
        .await
        .unwrap();
    let child_run = text(&stored, "id").to_owned();
    stored["requestedBy"] = json!({ "chatId": parent["id"], "requestId": null });
    app.service
        .store
        .save_conversation_boundary(stored)
        .await
        .unwrap();
    let listed = app.get(&app.owner, "/api/chats").await;
    let item = find(&listed, "id", text(&child, "id"));
    assert_eq!(item["status"], "succeeded");
    assert_eq!(item["unread"], false);
    assert_eq!(item["requester"]["chatId"], parent["id"]);
    assert!(item["preview"].is_null());

    for status in [RunStatus::Failed, RunStatus::Interrupted] {
        app.service
            .store
            .change_run_fixture(
                &child_run,
                json!({ "status": status, "error": "A delegated turn failed." }),
            )
            .await
            .unwrap();
        let listed = app.get(&app.owner, "/api/chats").await;
        let item = find(&listed, "id", text(&child, "id"));
        assert_eq!(item["status"], status.as_str());
        assert_eq!(item["unread"], false, "{item}");
        assert!(item["preview"].is_null());
    }

    app.service
        .store
        .change_run_fixture(
            &child_run,
            json!({
                "status": "succeeded",
                "error": null,
                "outcome": { "status": "blocked", "reason": "Waiting for a person." },
            }),
        )
        .await
        .unwrap();
    let listed = app.get(&app.owner, "/api/chats").await;
    let item = find(&listed, "id", text(&child, "id"));
    assert_eq!(item["outcome"]["status"], "blocked");
    assert_eq!(item["unread"], true, "{item}");
}

impl App {
    /// A turn the account asked for, ending as the worker records it.
    async fn turn(&self, who: &RelayContext, chat: &str, status: RunStatus) {
        self.turn_with(who, chat, status, None).await;
    }

    async fn turn_with(
        &self,
        who: &RelayContext,
        chat: &str,
        status: RunStatus,
        blocked: Option<&'static str>,
    ) {
        let message = id();
        let (sent, body) = self
            .request(
                who,
                "POST",
                &format!("/api/chats/{chat}/messages"),
                json!({ "id": message, "text": "Private request" }),
            )
            .await;
        assert_eq!(sent, StatusCode::OK, "{body}");

        let chat = chat.to_owned();
        self.service
            .store
            .transaction(move |db| {
                db.0.execute(
                    "UPDATE chat_messages SET status='delivered' WHERE id=?",
                    [&message],
                )?;
                if db.run(&chat)?.is_none() {
                    db.add_run_fixture(&json!({
                        "chatId": chat, "status": "running", "createdAt": now(),
                    }))?;
                }
                db.change_run(&chat, RunChanges::status(RunStatus::Running))?;
                db.change_run(
                    &chat,
                    RunChanges {
                        status: Some(status),
                        finished_at: Some(Some(now())),
                        summary: Some("Private reply".into()),
                        ..Default::default()
                    },
                )?;
                if let Some(reason) = blocked {
                    db.update_run_boundary_fixture(
                        &chat,
                        &json!({ "outcome": { "status": "blocked", "reason": reason } }),
                    )?;
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    /// Lets the time a present reader has to open the conversation go by.
    async fn elapse(&self) {
        self.service
            .store
            .transaction(|db| {
                for (key, mut notice) in db.keys("turn-notice:")? {
                    notice["after"] = 0.into();
                    db.set(&key, &notice, None)?;
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    async fn pushed(&self) -> Vec<Value> {
        pending(&self.service, HashSet::new(), String::new(), 10, true)
            .await
            .unwrap()
            .iter()
            .map(|event| serde_json::to_value(event).unwrap())
            .collect()
    }
}

#[tokio::test]
async fn a_finished_turn_notifies_the_person_who_asked_for_it_unless_they_read_it() {
    let app = App::new().await;
    common::relay_fixture::allow_member(&app.service, "fixture-member", MAIN_AGENT_ID).await;
    app.get(&app.owner, "/api/chats").await;
    app.get(&app.member, "/api/chats").await;
    let chat = app.create_chat().await;

    app.turn(&app.member, &chat, RunStatus::Succeeded).await;
    assert!(
        app.pushed().await.is_empty(),
        "a present reader has time to see it"
    );
    app.elapse().await;
    let pushed = app.pushed().await;
    assert_eq!(pushed.len(), 1);
    assert_eq!(pushed[0]["turn"], "finished");
    assert_eq!(pushed[0]["chatId"], chat);
    assert_eq!(pushed[0]["members"], json!(["fixture-member"]));
    assert!(!pushed[0].to_string().contains("Private"));

    // Another account's read says nothing about the person who asked.
    let listed = app.get(&app.owner, "/api/chats").await;
    let finished_at = find(&listed, "id", &chat)["readAt"].clone();
    assert_eq!(pushed[0]["turnEndedAt"], finished_at);
    app.read(&app.owner, &[chat_read(&chat, &finished_at)])
        .await;
    assert_eq!(app.pushed().await.len(), 1);

    // Read while the installation was offline: the queued event is dropped.
    app.read(&app.member, &[chat_read(&chat, &finished_at)])
        .await;
    assert!(app.pushed().await.is_empty());

    // Read before the delay: never queued.
    app.turn(&app.member, &chat, RunStatus::Failed).await;
    let listed = app.get(&app.member, "/api/chats").await;
    let finished_at = find(&listed, "id", &chat)["readAt"].clone();
    app.read(&app.member, &[chat_read(&chat, &finished_at)])
        .await;
    app.elapse().await;
    assert!(app.pushed().await.is_empty());

    app.turn(&app.member, &chat, RunStatus::Failed).await;
    app.elapse().await;
    assert_eq!(app.pushed().await[0]["turn"], "failed");
}

#[tokio::test]
async fn stopped_working_and_unattended_turns_notify_nobody() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.create_chat().await;

    app.turn(&app.owner, &chat, RunStatus::Cancelled).await;
    app.elapse().await;
    assert!(app.pushed().await.is_empty(), "the person stopped it");

    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    app.service
        .store
        .change_run(&chat, RunChanges::status(RunStatus::Running))
        .await
        .unwrap();
    app.elapse().await;
    assert!(app.pushed().await.is_empty(), "it is working again");

    // Written again before the notice leaves, while the next turn has yet to start.
    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    let (sent, body) = app
        .request(
            &app.owner,
            "POST",
            &format!("/api/chats/{chat}/messages"),
            json!({ "id": id(), "text": "One more thing" }),
        )
        .await;
    assert_eq!(sent, StatusCode::OK, "{body}");
    app.elapse().await;
    assert!(app.pushed().await.is_empty(), "the person wrote again");

    // A compaction leaves the reply it follows as it was.
    let compacted = chat.clone();
    app.service
        .store
        .transaction(move |db| {
            db.delete(&format!("turn-notice:{compacted}"))?;
            db.update_run_boundary_fixture(
                &compacted,
                &json!({ "status": "running", "chatExecution": { "operation": "compact" } }),
            )?;
            db.change_run(&compacted, RunChanges::status(RunStatus::Succeeded))?;
            assert!(db.kv(&format!("turn-notice:{compacted}"))?.is_none());
            Ok(())
        })
        .await
        .unwrap();

    // Nobody wrote in this one, as in a rule's or a delegated conversation.
    let unattended = app.create_chat().await;
    app.service
        .store
        .transaction(move |db| {
            db.add_run_fixture(&json!({
                "chatId": unattended, "status": "running", "createdAt": now(),
            }))?;
            db.change_run(&unattended, RunChanges::status(RunStatus::Succeeded))?;
            assert!(
                db.kv(&format!("turn-notice:{unattended}"))?.is_none(),
                "no person to notify"
            );
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn only_the_latest_turn_is_told_to_the_last_person_who_wrote() {
    let app = App::new().await;
    common::relay_fixture::allow_member(&app.service, "fixture-member", MAIN_AGENT_ID).await;
    app.get(&app.owner, "/api/chats").await;
    app.get(&app.member, "/api/chats").await;
    let chat = app.create_chat().await;

    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    app.elapse().await;
    let first = app.pushed().await;
    assert_eq!(first.len(), 1);
    assert_ne!(first[0]["members"], json!(["fixture-member"]));

    // Beacon was away: another turn that ends the same way is not the one still queued, even
    // before its own notice leaves.
    tokio::time::sleep(Duration::from_millis(5)).await;
    app.turn(&app.member, &chat, RunStatus::Succeeded).await;
    assert!(app.pushed().await.is_empty(), "for whoever asked first");
    app.elapse().await;
    let second = app.pushed().await;
    assert_eq!(second.len(), 1);
    assert_eq!(second[0]["members"], json!(["fixture-member"]));

    // The next turn takes the place of the one still queued.
    app.turn_with(
        &app.member,
        &chat,
        RunStatus::Succeeded,
        Some("Private need"),
    )
    .await;
    assert!(app.pushed().await.is_empty(), "no longer how it ended");
    app.elapse().await;
    let pushed = app.pushed().await;
    assert_eq!(pushed.len(), 1);
    assert_eq!(pushed[0]["turn"], "blocked");
    assert_eq!(pushed[0]["members"], json!(["fixture-member"]));
    assert!(!pushed[0].to_string().contains("Private"));

    // A device checks the conversation itself before showing anything.
    let detail = app.get(&app.member, &format!("/api/chats/{chat}")).await;
    assert_eq!(detail["unread"], true);
    app.read(&app.member, &[chat_read(&chat, &detail["readAt"])])
        .await;
    let detail = app.get(&app.member, &format!("/api/chats/{chat}")).await;
    assert_eq!(detail["unread"], false);
}

#[tokio::test]
async fn a_person_who_writes_where_the_fil_stays_quiet_is_still_told() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let parent = app.finished_chat().await;
    let child = app.finished_chat().await;
    let child = text(&child, "id").to_owned();
    let mut stored = app.service.conversation_boundary(&child).await.unwrap();
    stored["requestedBy"] = json!({ "chatId": parent["id"], "requestId": null });
    app.service
        .store
        .save_conversation_boundary(stored)
        .await
        .unwrap();

    for (status, told) in [
        (RunStatus::Succeeded, "finished"),
        (RunStatus::Failed, "failed"),
    ] {
        app.turn(&app.owner, &child, status).await;
        app.elapse().await;
        let pushed = app.pushed().await;
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0]["turn"], told);
        let listed = app.get(&app.owner, "/api/chats").await;
        let item = find(&listed, "id", &child);
        assert_eq!(item["unread"], false, "the Fil stays quiet: {item}");
        let detail = app.get(&app.owner, &format!("/api/chats/{child}")).await;
        assert_eq!(detail["unread"], true, "{detail}");

        app.read(&app.owner, &[chat_read(&child, &item["readAt"])])
            .await;
        assert!(app.pushed().await.is_empty());
        let detail = app.get(&app.owner, &format!("/api/chats/{child}")).await;
        assert_eq!(detail["unread"], false, "{detail}");
    }

    // Paused while the agent worked: the turn still ends, and nothing follows it.
    app.turn(&app.owner, &child, RunStatus::Succeeded).await;
    let mut stored = app.service.conversation_boundary(&child).await.unwrap();
    stored["requestedBy"] = Value::Null;
    stored["paused"] = true.into();
    app.service
        .store
        .save_conversation_boundary(stored)
        .await
        .unwrap();
    app.elapse().await;
    assert_eq!(app.pushed().await[0]["turn"], "finished");
}

#[tokio::test]
async fn a_compaction_only_delays_the_end_of_the_turn_it_follows() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.create_chat().await;
    let compaction = async |status: RunStatus, finished_at: Option<i64>| {
        app.service
            .store
            .change_run_fixture(
                &chat,
                json!({
                    "status": status, "finishedAt": finished_at,
                    "chatExecution": { "operation": "compact" },
                }),
            )
            .await
            .unwrap();
    };

    // Before the notice is queued, then once it waits for Beacon.
    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    let finished_at = now();
    compaction(RunStatus::Running, None).await;
    app.elapse().await;
    assert!(app.pushed().await.is_empty());
    compaction(RunStatus::Succeeded, Some(finished_at)).await;
    assert_eq!(app.pushed().await.len(), 1);
    compaction(RunStatus::Running, None).await;
    assert!(app.pushed().await.is_empty());
    compaction(RunStatus::Succeeded, Some(finished_at)).await;
    let pushed = app.pushed().await;
    assert_eq!(pushed.len(), 1);
    assert_eq!(pushed[0]["turn"], "finished");
}

#[tokio::test]
async fn only_the_question_a_turn_stops_on_stands_for_its_end() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.create_chat().await;
    let turns = async || {
        app.elapse().await;
        let mut pushed = app.pushed().await;
        pushed.retain(|event| event["turn"].is_string());
        pushed
    };

    // The agent asks, then stops there: the question is the notification.
    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    app.service
        .question_receive(
            &chat,
            json!({
                "id": "a".repeat(64), "blocking": false,
                "fields": [{ "id": "answer", "title": "Which?" }],
            }),
        )
        .await
        .unwrap();
    assert!(turns().await.is_empty());

    // It fails right after asking: the question alone would not say so.
    app.turn(&app.owner, &chat, RunStatus::Failed).await;
    assert_eq!(turns().await[0]["turn"], "failed");

    // Left open by the previous turn, then a turn over in seconds.
    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    app.service
        .store
        .change_run_fixture(&chat, json!({ "turnStartedAt": now() + 1 }))
        .await
        .unwrap();
    assert_eq!(turns().await[0]["turn"], "finished");
    // The app following the conversation tells the two apart by the same start.
    let path = format!("/api/chats/{chat}");
    let detail = app.get(&app.owner, &path).await;
    assert!(detail["execution"]["turnStartedAt"].is_i64());
    app.service
        .store
        .change_run_fixture(&chat, json!({ "turnStartedAt": null }))
        .await
        .unwrap();

    // Asked long before the end.
    app.service
        .store
        .transaction(|db| {
            db.0.execute("UPDATE chat_questions SET created_at=created_at-120000", [])?;
            Ok(())
        })
        .await
        .unwrap();
    for (blocked, told) in [(None, "finished"), (Some("Private need"), "blocked")] {
        app.turn_with(&app.owner, &chat, RunStatus::Succeeded, blocked)
            .await;
        let pushed = turns().await;
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0]["turn"], told);
    }

    // The agent will resume by itself: the open question does not make this an end.
    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    let waiting = chat.clone();
    app.service
        .store
        .transaction(move |db| {
            let wakeup = serde_json::from_value(json!({
                "id": id(), "reason": "Waiting for the build", "seconds": 60,
                "createdAt": now(), "wakeAt": now() + 60_000, "messageId": null,
            }))?;
            db.update_run_boundary_fixture(&waiting, &json!({ "outcome": null }))?;
            db.save_wakeup(&waiting, Some(&wakeup))
        })
        .await
        .unwrap();
    assert!(turns().await.is_empty());
}

#[tokio::test]
async fn an_answer_moves_on_even_while_the_queue_is_paused() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.create_chat().await;
    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    app.request(
        &app.owner,
        "POST",
        &format!("/api/chats/{chat}/pause"),
        json!({ "paused": true }),
    )
    .await;
    let (sent, body) = app
        .request(
            &app.owner,
            "POST",
            &format!("/api/chats/{chat}/messages"),
            json!({ "id": id(), "text": "Private answer" }),
        )
        .await;
    assert_eq!(sent, StatusCode::OK, "{body}");
    let answers = async |question: Option<String>| {
        app.service
            .store
            .transaction(move |db| {
                db.0.execute(
                    "UPDATE chat_messages SET question_id=? WHERE status='queued'",
                    [question],
                )?;
                Ok(())
            })
            .await
            .unwrap();
    };

    // The pause lets an answer start the next turn, which may only be slow to.
    answers(Some("a".repeat(64))).await;
    app.elapse().await;
    assert!(app.pushed().await.is_empty());

    // A Stop holds that answer too, and the app following the conversation is told so.
    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    let path = format!("/api/chats/{chat}");
    assert!(app.get(&app.owner, &path).await["answersHeld"].is_null());
    let (stopped, body) = app
        .request(&app.owner, "POST", &format!("{path}/stop"), json!({}))
        .await;
    assert_eq!(stopped, StatusCode::OK, "{body}");
    assert_eq!(app.get(&app.owner, &path).await["answersHeld"], true);
    app.elapse().await;
    let pushed = app.pushed().await;
    assert_eq!(pushed.len(), 1);
    assert_eq!(pushed[0]["turn"], "finished");

    // Any other message waits for the person to resume the queue.
    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    answers(None).await;
    app.elapse().await;
    let pushed = app.pushed().await;
    assert_eq!(pushed.len(), 1);
    assert_eq!(pushed[0]["turn"], "finished");
}

#[tokio::test]
async fn a_failure_is_told_whatever_was_waiting_or_said_before() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.create_chat().await;
    let write = async || {
        let (sent, body) = app
            .request(
                &app.owner,
                "POST",
                &format!("/api/chats/{chat}/messages"),
                json!({ "id": id(), "text": "Private request" }),
            )
            .await;
        assert_eq!(sent, StatusCode::OK, "{body}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    };

    // Said finished, then its environment could not be put away: the end keeps its time.
    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    app.elapse().await;
    let finished = app.pushed().await;
    assert_eq!(finished[0]["turn"], "finished");
    app.service
        .store
        .change_run(&chat, RunChanges::status(RunStatus::Failed))
        .await
        .unwrap();
    app.elapse().await;
    let failed = app.pushed().await;
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["turn"], "failed");
    assert_eq!(failed[0]["turnEndedAt"], finished[0]["turnEndedAt"]);

    // Written before the failure, and yet to be returned: nothing starts from it.
    write().await;
    app.turn(&app.owner, &chat, RunStatus::Failed).await;
    app.elapse().await;
    assert_eq!(app.pushed().await[0]["turn"], "failed");

    tokio::time::sleep(Duration::from_millis(5)).await;
    write().await;
    assert!(app.pushed().await.is_empty(), "written since");
}

#[tokio::test]
async fn an_answer_that_cannot_start_is_told_once_while_it_is_retried() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.create_chat().await;
    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    let answer = async || {
        tokio::time::sleep(Duration::from_millis(5)).await;
        let (sent, body) = app
            .request(
                &app.owner,
                "POST",
                &format!("/api/chats/{chat}/messages"),
                json!({ "id": id(), "text": "Private answer" }),
            )
            .await;
        assert_eq!(sent, StatusCode::OK, "{body}");
        app.service
            .store
            .transaction(|db| {
                db.0.execute(
                    "UPDATE chat_messages SET question_id=? WHERE status='queued'",
                    ["a".repeat(64)],
                )?;
                Ok(())
            })
            .await
            .unwrap();
    };
    // The fixture has no managed Codex home for preparing this next turn.
    let tick = async || {
        tokio::time::sleep(Duration::from_millis(5)).await;
        app.service.chat_tick(&HashSet::new()).await.unwrap();
        let listed = app.get(&app.owner, "/api/chats").await;
        let failed = find(&listed, "id", &chat).clone();
        assert!(failed["error"].is_string(), "{failed}");
        failed["readAt"].clone()
    };

    answer().await;
    let failed_at = tick().await;
    app.elapse().await;
    assert_eq!(tick().await, failed_at, "the same failure");
    for _ in 0..2 {
        let pushed = app.pushed().await;
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0]["turn"], "failed");
        assert_eq!(pushed[0]["turnEndedAt"], failed_at);
        tick().await;
    }

    // Whoever writes again is told again.
    answer().await;
    assert_ne!(tick().await, failed_at);
    assert!(app.pushed().await.is_empty());
    app.elapse().await;
    assert_eq!(app.pushed().await.len(), 1);
}

#[tokio::test]
async fn an_older_beacon_receives_no_turn() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.create_chat().await;
    let old = async || {
        pending(&app.service, HashSet::new(), String::new(), 10, false)
            .await
            .unwrap()
            .len()
    };
    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    app.elapse().await;
    assert_eq!(old().await, 0);
    assert_eq!(app.pushed().await.len(), 1);
    assert_eq!(old().await, 0, "queued for a newer Beacon");
}

#[tokio::test]
async fn a_goal_notifies_only_once_it_stops_continuing() {
    let app = App::new().await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.create_chat().await;
    let (sent, body) = app
        .request(
            &app.owner,
            "POST",
            &format!("/api/chats/{chat}/messages"),
            json!({ "id": id(), "text": "Ship it", "goal": true }),
        )
        .await;
    assert_eq!(sent, StatusCode::OK, "{body}");
    app.service
        .store
        .transaction(|db| {
            db.0.execute("UPDATE chat_messages SET status='delivered'", [])?;
            Ok(())
        })
        .await
        .unwrap();

    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    app.elapse().await;
    assert!(app.pushed().await.is_empty(), "the next turn follows");

    let (paused, body) = app
        .request(
            &app.owner,
            "POST",
            &format!("/api/chats/{chat}/goal"),
            json!({ "action": "pause" }),
        )
        .await;
    assert_eq!(paused, StatusCode::OK, "{body}");
    app.turn(&app.owner, &chat, RunStatus::Succeeded).await;
    app.elapse().await;
    assert_eq!(app.pushed().await[0]["turn"], "finished");
}

#[tokio::test]
async fn groups_and_search_obey_account_scope_across_all_three_transports() {
    let app = App::new().await;
    let execution = installation_token(&app.service).await;
    let public = common::relay_fixture::grant(&app.service, &["read", "manage"]).await;
    let readonly = common::relay_fixture::grant(&app.service, &["read"]).await;
    app.get(&app.owner, "/api/chats").await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    let path = format!("/api/chats/{chat_id}");
    let detail = app.get(&app.owner, &path).await;
    let title = json!({ "title": "Launch rehearsal", "revision": detail["revision"] });
    let (status, renamed) = app.request(&app.owner, "PUT", &path, title).await;
    assert_eq!(status, StatusCode::OK, "{renamed}");

    let groups = "/api/chats/organize";
    let search = "/api/chats/search";
    let create = json!({ "action": { "kind": "create", "name": "  Launch  " } });
    let list = json!({ "action": { "kind": "list" } });
    let (status, created) = app
        .request(&app.owner, "POST", groups, create.clone())
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let group = &created["groups"][0]["id"];
    assert_eq!(created["groups"][0]["name"], "Launch");

    let edit = |ids: Value| {
        json!({
            "action": { "kind": "add", "groupId": group, "chatIds": ids }
        })
    };
    let add = edit(json!([chat_id]));
    let unauthorized = app.request(&app.member, "POST", groups, add.clone()).await;
    assert_eq!(unauthorized.0, StatusCode::NOT_FOUND);
    assert_eq!(
        app.request(&app.member, "POST", groups, list.clone())
            .await
            .1,
        json!({"groups":[]})
    );
    for (route, token) in [("/mcp-installation", &execution), ("/mcp", &readonly)] {
        let response = tool(&app.router, route, token, "organize_chats", create.clone()).await;
        assert_eq!(response["result"]["isError"], true, "{response}");
    }

    // Reject the whole batch, including any earlier valid IDs.
    let bad_batch = edit(json!([chat_id, id()]));
    assert_eq!(
        app.request(&app.owner, "POST", groups, bad_batch).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.request(&app.owner, "POST", groups, list.clone())
            .await
            .1,
        created
    );
    let response = tool(&app.router, "/mcp", &public, "organize_chats", add).await;
    let added = result(&response);
    assert_eq!(added["groups"][0]["chatIds"], json!([chat_id]));
    assert_eq!(
        app.request(&app.owner, "POST", groups, list.clone())
            .await
            .1,
        *added
    );

    let query = json!({ "query": "REHEARSAL", "source": "title" });
    let (status, hits) = app
        .request(&app.member, "POST", search, query.clone())
        .await;
    assert_eq!(status, StatusCode::OK, "{hits}");
    assert_eq!(hits["hits"][0]["anchor"]["chatId"], chat_id);
    for (route, token) in [("/mcp-installation", &execution), ("/mcp", &readonly)] {
        let response = tool(&app.router, route, token, "search_chats", query.clone()).await;
        assert_eq!(*result(&response), hits);
    }
    let filtered = json!({ "query": "REHEARSAL", "source": "title", "groupId": group });
    let response = tool(
        &app.router,
        "/mcp",
        &public,
        "search_chats",
        filtered.clone(),
    )
    .await;
    assert_eq!(*result(&response), hits);
    let response = tool(
        &app.router,
        "/mcp-installation",
        &execution,
        "search_chats",
        filtered.clone(),
    )
    .await;
    assert_eq!(response["result"]["isError"], true);
    assert_eq!(
        app.request(&app.member, "POST", search, filtered).await.0,
        StatusCode::NOT_FOUND
    );

    let open = json!({ "query": "rehearsal", "open": hits["hits"][0]["anchor"] });
    assert_eq!(
        app.request(&app.owner, "POST", search, open.clone())
            .await
            .1["stale"],
        false
    );
    assert_eq!(
        find(&app.get(&app.owner, "/api/chats").await, "id", chat_id)["unread"],
        true
    );

    let deleted = app
        .request(&app.owner, "DELETE", &path, json!({ "confirm": true }))
        .await;
    assert_eq!(deleted.0, StatusCode::OK, "{deleted:?}");
    assert_eq!(
        app.request(&app.owner, "POST", groups, list).await.1,
        created
    );
    let stale = app.request(&app.owner, "POST", search, open).await.1;
    assert_eq!(stale["stale"], true, "{stale}");
    assert_eq!(stale["hits"], json!([]));
}

#[tokio::test]
async fn stale_dismissal_preserves_a_replacement_with_the_same_deadline() {
    let app = App::new().await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    let at = now();
    let until = at + 60_000;
    let mut read = chat_read(chat_id, &json!(at));
    read["snoozedUntil"] = json!(until);
    for action in [
        json!({ "kind": "snooze", "finishedAt": at, "until": until }),
        json!({ "kind": "wait", "finishedAt": at, "until": until, "trigger": "attention" }),
    ] {
        let (status, response) = app.snooze(&app.owner, chat_id, action).await;
        assert_eq!(status, StatusCode::OK, "{response}");
    }
    assert_eq!(
        app.read(&app.owner, std::slice::from_ref(&read)).await.0,
        StatusCode::OK
    );
    let list = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&list, "id", chat_id)["snoozeTrigger"], "attention");

    read["snoozeTrigger"] = json!("attention");
    assert_eq!(app.read(&app.owner, &[read]).await.0, StatusCode::OK);
    let list = app.get(&app.owner, "/api/chats").await;
    assert!(find(&list, "id", chat_id)["snoozedUntil"].is_null());
}

#[tokio::test]
async fn delayed_restore_cannot_wake_a_replacement_with_the_same_deadline() {
    let app = App::new().await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    let at = now();
    let until = at + 60_000;
    for action in [
        json!({ "kind": "snooze", "finishedAt": at, "until": until }),
        json!({ "kind": "wait", "finishedAt": at, "until": until, "trigger": "attention" }),
    ] {
        let (status, response) = app.snooze(&app.owner, chat_id, action).await;
        assert_eq!(status, StatusCode::OK, "{response}");
    }

    for action in [
        json!({ "kind": "restore", "finishedAt": at, "until": until }),
        json!({ "kind": "restore", "finishedAt": at, "until": until + 1, "trigger": "attention" }),
    ] {
        let (status, response) = app.snooze(&app.owner, chat_id, action).await;
        assert_eq!(status, StatusCode::CONFLICT, "{response}");
    }
    let list = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&list, "id", chat_id)["snoozeTrigger"], "attention");

    let action = json!({
        "kind": "restore",
        "finishedAt": at,
        "until": until,
        "trigger": "attention"
    });
    let (status, response) = app.snooze(&app.owner, chat_id, action).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response, json!({ "chatId": chat_id, "snoozedUntil": null }));

    // The Fil keeps the due reminder until the account acknowledges it.
    let list = app.get(&app.owner, "/api/chats").await;
    let reminder = find(&list, "id", chat_id);
    assert_eq!(reminder["readAt"], reminder["snoozedUntil"]);
    assert!(reminder["readAt"].as_i64().unwrap() < until);
    assert_eq!(reminder["unread"], true);
}

#[tokio::test]
async fn restore_cannot_wake_a_newer_turn_with_the_same_deadline_and_trigger() {
    let app = App::new().await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    let at = now();
    let until = at + 60_000;
    let timed = |finished_at| {
        json!({
            "kind": "snooze",
            "finishedAt": finished_at,
            "until": until
        })
    };
    let (status, response) = app.snooze(&app.owner, chat_id, timed(at)).await;
    assert_eq!(status, StatusCode::OK, "{response}");

    tokio::time::sleep(Duration::from_millis(5)).await;
    let later = now();
    app.service
        .store
        .change_run_fixture(
            chat_id,
            json!({
                "status": "succeeded",
                "finishedAt": later
            }),
        )
        .await
        .unwrap();
    let (status, response) = app.snooze(&app.owner, chat_id, timed(now())).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["snoozedUntil"], until);

    let action = json!({ "kind": "restore", "finishedAt": at, "until": until });
    let (status, response) = app.snooze(&app.owner, chat_id, action).await;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    let list = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&list, "id", chat_id)["snoozedUntil"], until);
}

#[tokio::test]
async fn conditional_snoozes_follow_transitions_even_when_the_reader_is_offline() {
    let app = App::new().await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    let current = async || find(&app.get(&app.owner, "/api/chats").await, "id", chat_id).clone();
    let action = |trigger: &str| {
        json!({
            "kind": "wait", "trigger": trigger, "finishedAt": now(), "until": now() + 60_000
        })
    };
    let change = async |patch: Value| {
        tokio::time::sleep(Duration::from_millis(5)).await;
        app.service
            .store
            .change_run_fixture(chat_id, patch)
            .await
            .unwrap();
    };
    let schedule = async |trigger: &str| {
        let (status, body) = app.snooze(&app.owner, chat_id, action(trigger)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(current().await["snoozeTrigger"], trigger);
    };

    schedule("attention").await;
    let original = current().await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    change(json!({ "status": "running", "finishedAt": null })).await;
    change(json!({ "status": "succeeded", "finishedAt": now() })).await;
    assert_eq!(current().await["snoozeTrigger"], "attention");
    assert_eq!(current().await["unread"], false);

    let stale = json!({
        "kind": "snooze",
        "finishedAt": original["readAt"],
        "until": original["snoozedUntil"],
    });
    let (status, response) = app.snooze(&app.owner, chat_id, stale).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert!(response["snoozedUntil"].is_null());
    let mut stale = action("attention");
    stale["finishedAt"] = original["readAt"].clone();
    assert_eq!(
        app.snooze(&app.owner, chat_id, stale).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(current().await["snoozedUntil"], original["snoozedUntil"]);

    change(json!({ "status": "failed", "finishedAt": now() })).await;
    change(json!({ "status": "running", "finishedAt": null })).await;
    let returned = current().await;
    assert_eq!(returned["unread"], true, "{returned}");
    assert!(returned["snoozeTrigger"].is_null());
    let read = chat_read(chat_id, &returned["readAt"]);
    assert_eq!(app.read(&app.owner, &[read]).await.0, StatusCode::OK);
    assert!(current().await["snoozedUntil"].is_null());

    change(json!({ "status": "queued", "accountWaitReason": "Waiting for capacity." })).await;
    assert_eq!(
        app.snooze(&app.owner, chat_id, action("quota")).await.0,
        StatusCode::CONFLICT
    );
    change(json!({ "accountWaitReason": "Waiting for a Codex account with available usage." }))
        .await;
    schedule("quota").await;
    change(json!({ "accountWaitReason": "Usage exhausted. Retrying shortly." })).await;
    assert_eq!(current().await["unread"], false);
    let waiting = current().await;
    change(json!({ "accountWaitReason": null })).await;
    let returned = current().await;
    assert_eq!(returned["unread"], true, "{returned}");
    assert!(returned["snoozeTrigger"].is_null());
    assert_eq!(returned["updatedAt"], waiting["updatedAt"]);
    assert_eq!(returned["readAt"], returned["snoozedUntil"]);
    assert!(returned["readAt"].as_i64().unwrap() > waiting["readAt"].as_i64().unwrap());

    let delayed = json!({
        "kind": "snooze",
        "finishedAt": waiting["readAt"],
        "until": now() + 60_000,
    });
    let (status, response) = app.snooze(&app.owner, chat_id, delayed).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert!(response["snoozedUntil"].is_null());
    let mut reschedule = action("attention");
    reschedule["finishedAt"] = waiting["readAt"].clone();
    assert_eq!(
        app.snooze(&app.owner, chat_id, reschedule.clone()).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(current().await["unread"], true);
    reschedule["finishedAt"] = returned["readAt"].clone();
    let (status, response) = app.snooze(&app.owner, chat_id, reschedule).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(current().await["snoozeTrigger"], "attention");
    let member = app.get(&app.member, "/api/chats").await;
    assert!(find(&member, "id", chat_id)["snoozedUntil"].is_null());
}

#[tokio::test]
async fn attention_waits_for_a_pending_question_or_a_final_block() {
    let app = App::new().await;
    for question in [false, true] {
        let chat = app.finished_chat().await;
        let chat_id = text(&chat, "id");
        let until = now() + 60_000;
        let action = json!({
            "kind": "wait",
            "trigger": "attention",
            "finishedAt": now(),
            "until": until,
        });
        let (status, response) = app.snooze(&app.owner, chat_id, action).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let change = async |patch: Value| {
            tokio::time::sleep(Duration::from_millis(5)).await;
            app.service
                .store
                .change_run_fixture(chat_id, patch)
                .await
                .unwrap();
        };
        change(json!({ "status": "running", "finishedAt": null })).await;
        if question {
            let asked = json!({
                "id": id(),
                "chatId": chat_id,
                "blocking": false,
                "source": "cairn",
                "status": "pending",
                "createdAt": now(),
                "fields": [{
                    "id": "selection", "title": "Which option?", "mode": "single", "options": []
                }],
            });
            app.service
                .store
                .transaction(move |db| db.save_question(&serde_json::from_value(asked)?))
                .await
                .unwrap();
        } else {
            change(json!({
                "outcome": { "status": "blocked", "reason": "Needs a decision." },
            }))
            .await;
            let listed = app.get(&app.owner, "/api/chats").await;
            assert_eq!(find(&listed, "id", chat_id)["snoozedUntil"], until);
            change(json!({ "status": "succeeded", "finishedAt": now() })).await;
        }
        let listed = app.get(&app.owner, "/api/chats").await;
        let reminder = find(&listed, "id", chat_id);
        assert!(
            reminder["snoozedUntil"]
                .as_i64()
                .is_some_and(|at| at <= now())
        );
        assert_eq!(reminder["unread"], true, "{reminder}");
    }
}

#[tokio::test]
async fn successful_compaction_does_not_repeat_a_blocked_turn_for_attention_reminders() {
    let app = App::new().await;
    let chat = app.finished_chat().await;
    let chat_id = text(&chat, "id");
    let change = async |patch: Value| {
        app.service
            .store
            .change_run_fixture(chat_id, patch)
            .await
            .unwrap()
    };
    let blocked = json!({ "status": "blocked", "reason": "Needs a decision." });
    let previous = change(json!({ "outcome": blocked })).await;
    let until = now() + 60_000;
    let action = json!({
        "kind": "wait",
        "trigger": "attention",
        "finishedAt": now(),
        "until": until,
    });
    let (status, response) = app.snooze(&app.owner, chat_id, action).await;
    assert_eq!(status, StatusCode::OK, "{response}");

    change(json!({
        "status": "running",
        "finishedAt": null,
        "chatExecution": { "operation": "compact" },
        "outcome": null,
    }))
    .await;
    change(json!({
        "status": "succeeded",
        "finishedAt": previous["finishedAt"],
        "outcome": blocked,
    }))
    .await;
    let listed = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&listed, "id", chat_id)["snoozedUntil"], until);

    change(json!({
        "status": "running",
        "finishedAt": null,
        "chatExecution": { "operation": null },
        "outcome": null,
    }))
    .await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    change(json!({
        "status": "succeeded",
        "finishedAt": now(),
        "outcome": blocked,
    }))
    .await;
    let listed = app.get(&app.owner, "/api/chats").await;
    assert_eq!(find(&listed, "id", chat_id)["unread"], true);
}
