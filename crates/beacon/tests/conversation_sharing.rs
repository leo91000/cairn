use crate::common;

use common::TestRequest;

use common::{RelayedInstallation, seeded_artifact, seeded_conversation_artifact};
use reqwest::StatusCode;
use serde_json::{Value, json};

async fn change(
    relay: &RelayedInstallation,
    chat: &str,
    method: reqwest::Method,
    body: Value,
) -> reqwest::Response {
    relay
        .app
        .client
        .request(method, format!("{}/chats/{chat}/share", relay.base))
        .header("cookie", &relay.cookie)
        .header("origin", &relay.app.url)
        .header("x-csrf-token", relay.session["csrf"].as_str().unwrap())
        .json(&body)
        .response()
        .await
}

async fn fixture() -> (RelayedInstallation, String, String, String) {
    let relay = RelayedInstallation::new(axum::Router::new()).await;
    let (mut chat, run, artifact) =
        seeded_conversation_artifact(&relay, b"private report bytes", "text/plain").await;
    chat["title"] = "<script>alert('title')</script>".into();
    relay
        .installation
        .store
        .save_conversation_boundary(chat.clone())
        .await
        .unwrap();
    let chat_id = chat["id"].as_str().unwrap().to_owned();
    relay
        .installation
        .store
        .event(
            &run,
            &cairn_contracts::EventKind::ChatUser,
            "<img src=x onerror=alert(1)>",
            None,
        )
        .await
        .unwrap();
    (relay, chat_id, run, artifact)
}

#[tokio::test]
async fn unlisted_conversation_links_expire_revoke_and_include_private_files() {
    let (relay, chat, run, artifact) = fixture().await;
    let started = cairn_installation::config::now();
    let response = change(&relay, &chat, reqwest::Method::PUT, json!({})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let share: Value = response.json().await.unwrap();
    let expires = share["expiresAt"].as_i64().unwrap();
    assert!(
        (started + 86_400_000..=cairn_installation::config::now() + 86_400_000).contains(&expires)
    );
    let url = share["publicUrl"].as_str().unwrap();
    let file_url = format!("{url}/artifacts/{artifact}");
    let response = relay
        .app
        .client
        .get(url)
        .expect_status(StatusCode::OK)
        .await;
    assert!(
        response.headers()["x-robots-tag"]
            .to_str()
            .unwrap()
            .contains("noindex")
    );
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["referrer-policy"], "no-referrer");
    assert!(!response.headers().contains_key("content-disposition"));
    assert!(!response.headers().contains_key("set-cookie"));
    let html = response.text().await.unwrap();
    assert!(html.contains("&lt;script&gt;"));
    assert!(!html.contains("<script>"));
    assert!(html.contains(&file_url));
    let response = relay
        .app
        .client
        .get(&file_url)
        .expect_status(StatusCode::OK)
        .await;
    assert_eq!(response.bytes().await.unwrap(), "private report bytes");
    assert_eq!(
        relay
            .installation
            .store
            .artifact(&run, &artifact)
            .await
            .unwrap()
            .unwrap()
            .visibility
            .as_deref(),
        Some("private")
    );
    let response = relay
        .app
        .client
        .get(&file_url)
        .header("range", "bytes=0-6")
        .expect_status(StatusCode::PARTIAL_CONTENT)
        .await;
    assert_eq!(response.bytes().await.unwrap(), "private");
    relay
        .app
        .client
        .head(&file_url)
        .expect_status(StatusCode::OK)
        .await;
    let (_, other) = seeded_artifact(&relay, b"not shared", "text/plain").await;
    relay
        .app
        .client
        .get(format!("{url}/artifacts/{other}"))
        .expect_status(StatusCode::NOT_FOUND)
        .await;
    let replacement = change(
        &relay,
        &chat,
        reqwest::Method::PUT,
        json!({"expiresInHours": 1}),
    )
    .await;
    assert_eq!(replacement.status(), StatusCode::OK);
    let replacement: Value = replacement.json().await.unwrap();
    relay
        .app
        .client
        .get(url)
        .expect_status(StatusCode::NOT_FOUND)
        .await;
    relay
        .app
        .client
        .get(&file_url)
        .expect_status(StatusCode::NOT_FOUND)
        .await;
    let url = replacement["publicUrl"].as_str().unwrap();
    assert_eq!(
        change(&relay, &chat, reqwest::Method::DELETE, json!({}))
            .await
            .status(),
        StatusCode::OK
    );
    relay
        .app
        .client
        .get(url)
        .expect_status(StatusCode::NOT_FOUND)
        .await;
    let response = change(
        &relay,
        &chat,
        reqwest::Method::PUT,
        json!({"expiresInHours": 720}),
    )
    .await;
    let share: Value = response.json().await.unwrap();
    let token = share["token"].as_str().unwrap().to_owned();
    relay
        .installation
        .store
        .transaction(move |db| {
            db.0.execute(
                "UPDATE kv SET expires=0 WHERE key=?",
                [format!("conversation-link:{token}")],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let expired = share["publicUrl"].as_str().unwrap();
    relay
        .app
        .client
        .get(expired)
        .expect_status(StatusCode::NOT_FOUND)
        .await;
    relay
        .app
        .client
        .get(format!("{expired}/artifacts/{artifact}"))
        .expect_status(StatusCode::NOT_FOUND)
        .await;
    assert_eq!(
        change(&relay, &chat, reqwest::Method::PUT, Value::Null)
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    for hours in [0, 721, -1] {
        assert_eq!(
            change(
                &relay,
                &chat,
                reqwest::Method::PUT,
                json!({"expiresInHours": hours})
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
    }
    relay.close().await;
}

#[tokio::test]
async fn deleting_a_conversation_revokes_its_link_and_files() {
    let (relay, chat, _, artifact) = fixture().await;
    let response = change(&relay, &chat, reqwest::Method::PUT, json!({})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let share: Value = response.json().await.unwrap();
    relay.installation.chat_delete(&chat, true).await.unwrap();
    let url = share["publicUrl"].as_str().unwrap();
    for path in [url.to_owned(), format!("{url}/artifacts/{artifact}")] {
        let response = relay
            .app
            .client
            .get(path)
            .expect_status(StatusCode::NOT_FOUND)
            .await;
        assert!(
            response.headers()["x-robots-tag"]
                .to_str()
                .unwrap()
                .contains("noindex")
        );
    }
    relay.close().await;
}

#[tokio::test]
async fn public_mcp_sharing_requires_manage_scope_and_matches_the_apps() {
    let (relay, chat, _, _) = fixture().await;
    let worker = std::env::var_os("CAIRN_TEST_CODE_WORKER")
        .map(std::path::PathBuf::from)
        .expect("Use the credential-isolating backend launcher");
    relay.installation.code_mode.use_worker(worker);
    let installation = relay.session["installations"][0]["id"].as_str().unwrap();
    for scope in ["read", "manage"] {
        let grant = relay
            .app
            .client
            .post(format!(
                "{}/api/installations/{installation}/tokens",
                relay.app.url
            ))
            .header("cookie", &relay.cookie)
            .header("origin", &relay.app.url)
            .header("x-csrf-token", relay.session["csrf"].as_str().unwrap())
            .json(&json!({"label": "Sharing test", "scopes": [scope]}))
            .expect_status(StatusCode::CREATED)
            .await;
        let grant: Value = grant.json().await.unwrap();
        let response = relay.app.client.post(format!("{}/mcp", relay.app.url))
            .bearer_auth(grant["token"].as_str().unwrap()).json(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name":"execute", "arguments": {"code":"return await cairn.set_chat_share(input)", "input":{"chatId":chat,"expiresInHours":48}}}
            })).expect_status(StatusCode::OK).await;
        let response: Value = response.json().await.unwrap();
        if scope == "read" {
            assert_eq!(response["result"]["isError"], true, "{response}");
            assert!(
                response["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("manage scope"),
                "{response}"
            );
            let response = change(&relay, &chat, reqwest::Method::GET, json!({})).await;
            assert_eq!(response.status(), StatusCode::OK);
            let inactive: Value = response.json().await.unwrap();
            assert_eq!(inactive.get("publicUrl"), Some(&Value::Null));
            continue;
        }
        assert_ne!(response["result"]["isError"], true, "{response}");
        let share = &response["result"]["structuredContent"]["result"];
        let app_share: Value = change(&relay, &chat, reqwest::Method::GET, json!({}))
            .await
            .json()
            .await
            .unwrap();
        assert_eq!(share, &app_share);
        relay
            .app
            .client
            .get(share["publicUrl"].as_str().unwrap())
            .expect_status(StatusCode::OK)
            .await;
    }
    relay.close().await;
}

#[tokio::test]
async fn oversized_replies_remain_readable_in_bounded_utf8_sections() {
    let (relay, chat, run, _) = fixture().await;
    let text = format!("LONG_REPLY_START{}LONG_REPLY_END", "λ<&".repeat(2_200_000));
    let payload = json!({"type": "item.completed", "item": {"id": "long-reply", "type": "agent_message", "text": &text}});
    relay
        .installation
        .store
        .event(
            &run,
            &cairn_contracts::EventKind::ItemCompleted,
            &text,
            Some(payload),
        )
        .await
        .unwrap();
    let response = change(&relay, &chat, reqwest::Method::PUT, json!({})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let share: Value = response.json().await.unwrap();
    let url = share["publicUrl"].as_str().unwrap();
    let response = relay
        .app
        .client
        .get(url)
        .header("accept-encoding", "identity")
        .expect_status(StatusCode::OK)
        .await;
    let html = response.text().await.unwrap();
    assert!(html.len() < 1_000_000);
    assert!(html.contains("LONG_REPLY_START"));
    assert!(!html.contains("LONG_REPLY_END"));
    assert!(html.contains("λ&lt;&amp;"));
    let query = html
        .split("href=\"?message=")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .replace("&amp;", "&");
    let next = format!("{url}?message={query}");
    let response = relay
        .app
        .client
        .get(&next)
        .header("accept-encoding", "identity")
        .expect_status(StatusCode::OK)
        .await;
    let html = response.text().await.unwrap();
    assert!(html.len() < 1_000_000);
    assert!(html.contains("Continue message"));
    let mut part = reqwest::Url::parse(&next).unwrap();
    let message = part
        .query_pairs()
        .find(|(key, _)| key == "message")
        .unwrap()
        .1
        .into_owned();
    part.set_query(None);
    part.query_pairs_mut()
        .append_pair("message", &message)
        .append_pair(
            "offset",
            &text.floor_char_boundary(text.len() - 100).to_string(),
        );
    let response = relay
        .app
        .client
        .get(part.clone())
        .header("accept-encoding", "identity")
        .expect_status(StatusCode::OK)
        .await;
    assert!(response.text().await.unwrap().contains("LONG_REPLY_END"));
    part.set_query(None);
    // LONG_REPLY_START is 16 ASCII bytes, followed by a two-byte lambda.
    part.query_pairs_mut()
        .append_pair("message", &message)
        .append_pair("offset", "17");
    relay
        .app
        .client
        .get(part)
        .expect_status(StatusCode::BAD_REQUEST)
        .await;
    relay.close().await;
}

async fn data(relay: &RelayedInstallation, url: &str) -> Value {
    let response = relay
        .app
        .client
        .get(url)
        .expect_status(StatusCode::OK)
        .await;
    assert_eq!(response.headers()["content-type"], "application/json");
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["access-control-allow-origin"], "*");
    assert!(!response.headers().contains_key("set-cookie"));
    response.json().await.unwrap()
}

#[tokio::test]
async fn a_link_publishes_messages_and_files_as_data_and_nothing_else() {
    let (relay, chat, run, artifact) = fixture().await;
    let store = &relay.installation.store;
    for (id, text) in [
        ("first", "First answer".to_owned()),
        (
            "archived",
            "Before\n```cairn-ui\n{\"summary\":\"Forecast\",\"nodes\":[{\"value\":\"hidden\"}]}\n```"
                .into(),
        ),
        (
            "long",
            format!("LONG_START_{}LONG_END", "é".repeat(200_000)),
        ),
    ] {
        store
            .event(
                &run,
                &cairn_contracts::EventKind::ItemCompleted,
                &text,
                Some(json!({"type": "item.completed", "item": {"id": id, "type": "agent_message", "text": text}})),
            )
            .await
            .unwrap();
        store
            .event(
                &run,
                &cairn_contracts::EventKind::ItemCompleted,
                "",
                Some(json!({"type": "item.completed", "item": {"id": format!("{id}-command"), "type": "command_execution", "command": "cat private-command", "aggregated_output": "private-output", "exit_code": 0, "status": "completed"}})),
            )
            .await
            .unwrap();
    }
    store
        .event(
            &run,
            &cairn_contracts::EventKind::ChatUser,
            "Tuesday",
            Some(json!({"text": "Tuesday", "questionId": "private-question"})),
        )
        .await
        .unwrap();
    let response = change(&relay, &chat, reqwest::Method::PUT, json!({})).await;
    let share: Value = response.json().await.unwrap();
    let url = share["publicUrl"].as_str().unwrap();

    let shared = data(&relay, &format!("{url}?data=1")).await;
    assert_eq!(shared["title"], "<script>alert('title')</script>");
    assert_eq!(shared["expiresAt"], share["expiresAt"]);
    assert_eq!(shared["before"], Value::Null);
    let messages = shared["messages"].as_array().unwrap();
    assert_eq!(
        messages
            .iter()
            .map(|message| message["role"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["user", "agent", "agent", "agent", "user"]
    );
    assert_eq!(messages[0]["text"], "<img src=x onerror=alert(1)>");
    assert_eq!(messages[1]["text"], "First answer");
    assert_eq!(messages[1]["nextOffset"], Value::Null);
    // The page draws answers to questions as such.
    assert_eq!(messages[4]["answers"], true);
    assert!(messages[0]["answers"].is_null());
    assert_eq!(messages[2]["text"], "Before\n```text\nForecast\n```");
    let whole = shared.to_string();
    assert!(!whole.contains("private-") && !whole.contains("hidden"));

    let file = &shared["files"][0];
    assert_eq!(file["id"], artifact.as_str());
    assert_eq!(file["title"], "Report");
    // A new field must be published on purpose.
    let fields = |value: &Value| {
        value
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(
        fields(&shared),
        [
            "before",
            "expiresAt",
            "files",
            "messages",
            "previousAt",
            "title"
        ]
    );
    assert_eq!(
        fields(&messages[1]),
        ["createdAt", "id", "nextOffset", "role", "text"]
    );
    assert_eq!(
        fields(file),
        [
            "answer",
            "createdAt",
            "file",
            "id",
            "kind",
            "mediaType",
            "name",
            "previewStatus",
            "size",
            "title",
            "version"
        ]
    );
    assert!(!whole.contains(&chat));
    // Identifiers say nothing of the installation, whose own are counters and engine names.
    for message in messages {
        let id = message["id"].as_str().unwrap();
        assert!(id.len() == 43 && !id.contains(':'), "{id}");
    }

    // The rest of a long reply continues where its section ended.
    let long = &messages[3];
    let start = long["text"].as_str().unwrap();
    assert!(start.starts_with("LONG_START_é") && !start.contains("LONG_END"));
    let rest = data(
        &relay,
        &format!(
            "{url}?data=1&message={}&offset={}",
            url::form_urlencoded::byte_serialize(long["id"].as_str().unwrap().as_bytes())
                .collect::<String>(),
            long["nextOffset"]
        ),
    )
    .await;
    assert_eq!(rest["nextOffset"], Value::Null);
    assert_eq!(
        format!("{start}{}", rest["text"].as_str().unwrap()),
        format!("LONG_START_{}LONG_END", "é".repeat(200_000))
    );

    change(&relay, &chat, reqwest::Method::DELETE, json!({})).await;
    relay
        .app
        .client
        .get(format!("{url}?data=1"))
        .expect_status(StatusCode::NOT_FOUND)
        .await;
    relay.close().await;
}

#[tokio::test]
async fn earlier_pages_count_messages_and_leave_the_files_to_the_latest() {
    let (relay, chat, run, _) = fixture().await;
    for index in 0..120 {
        if index == 20 {
            // Sent long before the reply it follows: it waited for the agent.
            relay
                .installation
                .store
                .event(
                    &run,
                    &cairn_contracts::EventKind::ChatUser,
                    "Queued",
                    Some(json!({"text": "Queued", "createdAt": 1})),
                )
                .await
                .unwrap();
        }
        let text = format!("Answer {index}");
        relay
            .installation
            .store
            .event(
                &run,
                &cairn_contracts::EventKind::ItemCompleted,
                &text,
                Some(json!({"type": "item.completed", "item": {"id": format!("reply-{index}"), "type": "agent_message", "text": text}})),
            )
            .await
            .unwrap();
    }
    let response = change(&relay, &chat, reqwest::Method::PUT, json!({})).await;
    let share: Value = response.json().await.unwrap();
    let url = share["publicUrl"].as_str().unwrap();
    let latest = data(&relay, &format!("{url}?data=1")).await;
    assert_eq!(latest["messages"].as_array().unwrap().len(), 100);
    assert_eq!(latest["messages"][0]["text"], "Answer 20");
    let earlier = data(&relay, &format!("{url}?data=1&before={}", latest["before"])).await;
    assert_eq!(earlier["messages"].as_array().unwrap().len(), 22);
    assert_eq!(earlier["messages"][20]["text"], "Answer 19");
    assert_eq!(earlier["messages"][21]["createdAt"], 1);
    assert_eq!(earlier["before"], Value::Null);
    // The reader tells the files of the first message from those of earlier ones.
    assert_eq!(latest["previousAt"], earlier["messages"][20]["createdAt"]);
    assert_eq!(earlier["previousAt"], Value::Null);
    assert_eq!(earlier["files"], json!([]));
    relay.close().await;
}

#[tokio::test]
async fn a_page_loads_many_files_at_once() {
    let (relay, chat, run, artifact) = fixture().await;
    let response = change(&relay, &chat, reqwest::Method::PUT, json!({})).await;
    let share: Value = response.json().await.unwrap();
    let shared: Value = relay
        .app
        .client
        .put(format!(
            "{}/chats/{run}/artifacts/{artifact}/visibility",
            relay.base
        ))
        .header("cookie", &relay.cookie)
        .header("origin", &relay.app.url)
        .header("x-csrf-token", relay.session["csrf"].as_str().unwrap())
        .json(&json!({ "visibility": "public" }))
        .expect_status(StatusCode::OK)
        .await
        .json()
        .await
        .unwrap();
    let public = shared["publicUrl"].as_str().unwrap().to_owned();
    let file = format!(
        "{}/artifacts/{artifact}",
        share["publicUrl"].as_str().unwrap()
    );
    // More than the four public requests an installation answers at once, and more
    // than the thirty pages a reader opens in a minute.
    let statuses = futures_util::future::join_all((0..40).map(|_| async {
        let response = relay.app.client.get(&file).send().await.unwrap();
        let status = response.status();
        assert_eq!(response.bytes().await.unwrap(), "private report bytes");
        status
    }));
    // Meanwhile, the file's own public link never finds the installation busy.
    let others = async {
        for _ in 0..10 {
            relay
                .app
                .client
                .get(&public)
                .expect_status(StatusCode::OK)
                .await
                .bytes()
                .await
                .unwrap();
        }
    };
    let (statuses, ()) = tokio::join!(statuses, others);
    assert!(statuses.iter().all(|status| *status == StatusCode::OK));
    relay.close().await;
}

#[tokio::test]
async fn long_transfers_leave_room_for_text_and_previews() {
    let relay = RelayedInstallation::new(axum::Router::new()).await;
    // More than the relay and the sockets hold, so that unread transfers keep their slots.
    let (conversation, _, artifact) =
        seeded_conversation_artifact(&relay, &vec![7; 48 * 1024 * 1024], "video/mp4").await;
    let chat = conversation["id"].as_str().unwrap();
    let response = change(&relay, chat, reqwest::Method::PUT, json!({})).await;
    let share: Value = response.json().await.unwrap();
    let url = share["publicUrl"].as_str().unwrap();
    let original = format!("{url}/artifacts/{artifact}");
    let mut transfers = Vec::new();
    for _ in 0..2 {
        transfers.push(
            relay
                .app
                .client
                .get(&original)
                .expect_status(StatusCode::OK)
                .await,
        );
    }
    // One more waits for its turn, without taking the slot left to the rest.
    let next = tokio::spawn(relay.app.client.get(&original).send());
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!next.is_finished());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        data(&relay, &format!("{url}?data=1")).await;
        // This file has no preview: the installation says so without waiting.
        relay
            .app
            .client
            .get(format!("{original}?preview=1"))
            .expect_status(StatusCode::NOT_FOUND)
            .await;
    })
    .await
    .expect("text and previews must not wait for long transfers");
    next.abort();
    drop(transfers);
    relay.close().await;
}
