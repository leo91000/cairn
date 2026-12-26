use crate::common;

use common::TestRequest;

use common::{RelayedInstallation, chat_run_fixture};
use reqwest::StatusCode;
use serde_json::Value;
use std::time::Duration;

struct Stream {
    response: reqwest::Response,
    pending: String,
}

impl Stream {
    async fn batch(&mut self) -> (i64, Value) {
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                if let Some(end) = self.pending.find("\n\n") {
                    let frame: String = self.pending.drain(..end + 2).collect();
                    if !frame.lines().any(|line| line == "event: batch") {
                        continue;
                    }
                    let field = |prefix: &str| {
                        frame
                            .lines()
                            .find_map(|line| line.strip_prefix(prefix))
                            .unwrap()
                    };
                    return (
                        field("id: ").parse().unwrap(),
                        serde_json::from_str(field("data: ")).unwrap(),
                    );
                }
                let chunk = self
                    .response
                    .chunk()
                    .await
                    .unwrap()
                    .expect("live stream ended");
                self.pending.push_str(std::str::from_utf8(&chunk).unwrap());
            }
        })
        .await
        .expect("a relayed batch must arrive promptly")
    }
}

#[tokio::test]
async fn conversation_updates_arrive_through_the_real_relay() {
    let relay = RelayedInstallation::new(axum::Router::new()).await;
    let response = relay
        .get("/chats/stream")
        .expect_status(StatusCode::OK)
        .await;
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["content-security-policy"], "sandbox");
    assert_eq!(response.headers()["x-content-type-options"], "nosniff");
    let mut stream = Stream {
        response,
        pending: String::new(),
    };
    assert_eq!(
        stream.batch().await.1["state"]["chats"],
        serde_json::json!([])
    );

    let response = relay
        .app
        .client
        .post(format!("{}/chats", relay.base))
        .header("cookie", &relay.cookie)
        .header("origin", &relay.app.url)
        .header("x-csrf-token", relay.session["csrf"].as_str().unwrap())
        .json(&serde_json::json!({}))
        .expect_status(StatusCode::OK)
        .await;
    let chat: Value = response.json().await.unwrap();
    assert_eq!(
        stream.batch().await.1["chatChanges"]["upserts"][0]["id"],
        chat["id"]
    );
    drop(stream);
    relay.close().await;
}

#[tokio::test]
async fn relay_disconnect_replays_activity_and_does_not_stop_the_run() {
    use tokio_util::sync::CancellationToken;

    let mut relay = RelayedInstallation::new(axum::Router::new()).await;
    let (_, run) = chat_run_fixture(&relay.installation, "Continue independently").await;
    let run_id = run["chatId"].as_str().unwrap().to_owned();
    let active = run_id.clone();
    relay
        .installation
        .store
        .transaction(move |db| {
            db.change_run(
                &active,
                cairn_installation::runs::RunChanges {
                    status: Some(cairn_installation::run_status::RunStatus::Running),
                    ..Default::default()
                },
            )?;
            db.event(
                &active,
                &cairn_contracts::EventKind::Output,
                "before disconnect",
                None,
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let path = format!("/chats/{run_id}/stream");
    let mut stream = Stream {
        response: relay.get(&path).response().await,
        pending: String::new(),
    };
    let (cursor, batch) = stream.batch().await;
    let history = batch["history"].as_str().unwrap();
    assert_eq!(batch["state"]["execution"]["status"], "running");
    relay.stop.cancel();
    (&mut relay.connector).await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Ok(Some(_)) = stream.response.chunk().await {}
    })
    .await
    .expect("lost tunnels must close already-open streams");
    assert!(!relay.installation.shutdown.is_cancelled());

    let active = run_id.clone();
    relay
        .installation
        .store
        .transaction(move |db| {
            db.event(
                &active,
                &cairn_contracts::EventKind::Output,
                "during disconnect",
                None,
            )?;
            Ok(())
        })
        .await
        .unwrap();
    relay.stop = CancellationToken::new();
    relay.connector = tokio::spawn(cairn_installation::relay::connect(
        relay
            .installation
            .config
            .data_dir
            .join("installation-relay"),
        cairn_installation::http::router(relay.installation.clone())
            .await
            .unwrap(),
        relay.installation.clone(),
        relay.stop.clone(),
    ));
    // Reconnecting is fixture setup, bounded like the first relay connection.
    tokio::time::timeout(common::RELAY_STARTUP_LIMIT, async {
        while relay.get("/chats").response_status().await != StatusCode::OK {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("installation must become accessible through the relay again");
    let response = relay
        .get(&format!("{path}?history={history}"))
        .header("last-event-id", cursor.to_string())
        .expect_status(StatusCode::OK)
        .await;
    let mut resumed = Stream {
        response,
        pending: String::new(),
    };
    let (next, batch) = resumed.batch().await;
    assert!(next > cursor);
    assert_eq!(batch["reset"], false);
    let events = batch["events"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["text"], "during disconnect");
    assert!(events[0]["id"].as_i64().unwrap() > cursor);
    assert_eq!(batch["state"]["execution"]["status"], "running");
    drop(resumed);
    relay.close().await;
}
