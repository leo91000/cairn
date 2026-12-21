use super::*;
use crate::{
    agent_fixture,
    attempt_fixture::DbAttemptFixture,
    auth,
    config::{Config, id},
    node_fixture::DbNodeFixture,
    run_fixture::DbRunFixture,
    service::Service,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::time::{sleep, timeout};

struct Inbox {
    _root: tempfile::TempDir,
    service: Arc<Service>,
    source: PathBuf,
    target: PathBuf,
    session: Session,
    polls: Arc<AtomicUsize>,
    seeds: Arc<AtomicUsize>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Inbox {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Inbox {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let service = Service::new(Config {
            public_url: url.clone(),
            ..Config::for_test(root.path())
        })
        .await
        .unwrap();
        let (run, attempt, node) = service
            .store
            .transaction(|db| {
                let (run, attempt, node) = (id(), id(), id());
                db.put_node_fixture(&json!({ "id": node, "revoked": false }))?;
                let agent = agent_fixture::profile(json!({
                    "id": id(),
                    "provider": "codex",
                    "access": { "nodes": [node] }
                }))?;
                db.save_agent(&agent)?;
                db.add_run_fixture(&json!({
                    "chatId": run,
                    "status": "running",
                    "createdAt": 0,
                    "snapshot": { "agent": agent }
                }))?;
                db.put_attempt_fixture(&json!({
                    "id": attempt,
                    "runId": run,
                    "nodeId": node,
                    "released": false
                }))?;
                db.save_checkpoint_boundary(
                    &run,
                    &json!({
                        "runnerId": attempt, "nodeId": node
                    }),
                )?;
                Ok((run, attempt, node))
            })
            .await
            .unwrap();
        let token = auth::token();
        service
            .store
            .set(
                &format!("node-token:{}", auth::digest(&token)),
                json!(node),
                None,
            )
            .await
            .unwrap();
        let plan = super::super::workspace::runner_plan_path(&service, &attempt);
        std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
        std::fs::write(plan, json!({ "runId": run }).to_string()).unwrap();
        let source = service
            .config
            .data_dir
            .join("runs")
            .join(run)
            .join("chat-input");
        let target = root.path().join("node");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&target).unwrap();

        let polls = Arc::new(AtomicUsize::new(0));
        let seeds = Arc::new(AtomicUsize::new(0));
        let (requests, transfers) = (polls.clone(), seeds.clone());
        let app =
            crate::http::router(service.clone())
                .await
                .unwrap()
                .layer(axum::middleware::from_fn(
                    move |request: axum::extract::Request, next: axum::middleware::Next| {
                        if request.uri().path().ends_with("/inbox") {
                            requests.fetch_add(1, Ordering::SeqCst);
                        } else if request.uri().path().ends_with("/seed") {
                            transfers.fetch_add(1, Ordering::SeqCst);
                        }
                        next.run(request)
                    },
                ));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let session = Session {
            client: reqwest::Client::new(),
            master: url.parse().unwrap(),
            token,
            attempt,
        };
        Self {
            _root: root,
            service,
            source,
            target,
            session,
            polls,
            seeds,
            server,
        }
    }

    async fn publish(&self, bytes: &[u8]) {
        crate::chat_inbox::publish(
            self.source.parent().unwrap(),
            &self.source.join("messages.json"),
            bytes.to_vec(),
        )
        .await
        .unwrap();
    }

    async fn received(&self, bytes: &[u8]) {
        let path = self.target.join("chat-input/messages.json");
        timeout(Duration::from_secs(3), async {
            while std::fs::read(&path).as_deref().ok() != Some(bytes) {
                sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn waiting(&self) {
        timeout(Duration::from_secs(2), async {
            while !crate::chat_inbox::Observer::waiting(&self.source) {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    fn start(&self, stop: &CancellationToken) -> tokio::task::JoinHandle<()> {
        tokio::spawn(refresh_inbox(
            self.session.clone(),
            self.target.clone(),
            stop.clone(),
        ))
    }
}

#[tokio::test]
async fn loopback_inbox_wakes_for_publication_and_reconciles_unannounced_changes() {
    let inbox = Inbox::new().await;
    assert_eq!(
        inbox.session.json("inbox", &json!({})).await.unwrap(),
        json!({ "messages": [] })
    );
    let stop = CancellationToken::new();
    let refresh = inbox.start(&stop);
    // Initial missing messages and the first explicit empty file are distinct.
    timeout(Duration::from_secs(3), async {
        while !inbox.target.join("chat-input").is_dir() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    inbox.waiting().await;
    inbox.publish(b"[]").await;
    inbox.received(b"[]").await;
    inbox.waiting().await;

    let attachment = "attachments/image/test.png";
    let path = inbox.source.join(attachment);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"example").unwrap();
    let message = br#"[{"id":"follow-up","inboxTurn":"first","attachments":[{"id":"image"}]}]"#;
    inbox.publish(message).await;
    timeout(Duration::from_millis(850), inbox.received(message))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(inbox.target.join("chat-input").join(attachment)).unwrap(),
        b"example"
    );

    inbox.waiting().await;
    let polls = inbox.polls.load(Ordering::SeqCst);
    // Worker ticks can republish the same steering on unrelated activity.
    for _ in 0..5 {
        inbox.publish(message).await;
        sleep(Duration::from_millis(30)).await;
    }
    sleep(Duration::from_millis(950)).await;
    assert!(inbox.polls.load(Ordering::SeqCst) <= polls + 1);
    assert_eq!(inbox.seeds.load(Ordering::SeqCst), 3);
    std::fs::write(inbox.source.join("messages.json"), b"[]").unwrap();
    inbox.received(b"[]").await;

    inbox.waiting().await;
    stop.cancel();
    timeout(Duration::from_millis(500), refresh)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn parked_inbox_rechecks_node_identity_and_attempt_ownership() {
    for revoke_token in [true, false] {
        let inbox = Inbox::new().await;
        inbox.publish(b"[]").await;
        let mut request = json!({ "observeInbox": true });
        let initial = inbox.session.json("inbox", &request).await.unwrap();
        request["after"] = initial["inboxRevision"].clone();
        let session = inbox.session.clone();
        let poll = tokio::spawn(async move { session.json("inbox", &request).await });
        inbox.waiting().await;

        if revoke_token {
            let key = format!("node-token:{}", auth::digest(&inbox.session.token));
            inbox.service.store.delete(&key).await.unwrap();
        } else {
            let id = inbox.session.attempt.clone();
            inbox
                .service
                .store
                .transaction(move |db| {
                    let mut attempt = db.attempt(&id)?.unwrap();
                    attempt.released = true;
                    db.save_attempt(&attempt)
                })
                .await
                .unwrap();
        }
        inbox.publish(b"[1]").await;
        let error = poll.await.unwrap().unwrap_err();
        assert_eq!(error.status, if revoke_token { 401 } else { 403 });
    }
}

#[tokio::test]
async fn duplicate_observer_falls_back_to_paced_legacy_reads_and_retries_failed_seed() {
    let inbox = Inbox::new().await;
    let _other = crate::chat_inbox::Observer::register(&inbox.source).unwrap();
    // A missing directory gives the legacy empty detector but fails the seed.
    std::fs::remove_dir(&inbox.source).unwrap();
    let stop = CancellationToken::new();
    let refresh = inbox.start(&stop);
    timeout(Duration::from_secs(3), async {
        while inbox.seeds.load(Ordering::SeqCst) == 0 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    sleep(Duration::from_millis(200)).await;
    assert_eq!(inbox.polls.load(Ordering::SeqCst), 1);

    std::fs::create_dir(&inbox.source).unwrap();
    inbox.publish(b"[]").await;
    inbox.received(b"[]").await;
    sleep(Duration::from_millis(200)).await;
    stop.cancel();
    refresh.await.unwrap();
    assert_eq!(inbox.polls.load(Ordering::SeqCst), 2);
    assert_eq!(inbox.seeds.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn observer_preserves_invalid_and_oversized_detection() {
    let inbox = Inbox::new().await;
    inbox.publish(b"invalid").await;
    let request = json!({ "observeInbox": true });
    assert_eq!(
        inbox
            .session
            .json("inbox", &request)
            .await
            .unwrap_err()
            .status,
        500
    );
    let path = inbox.source.join("messages.json");
    std::fs::File::create(path)
        .unwrap()
        .set_len(crate::chat_inbox::TRANSPORT_LIMIT as u64 + 1)
        .unwrap();
    let result = inbox.session.json("inbox", &request).await.unwrap();
    assert_eq!(result["inboxRevision"]["file"], "oversized");
}

#[tokio::test]
async fn mismatched_seed_cannot_acknowledge_a_replaced_snapshot() {
    let inbox = Inbox::new().await;
    inbox.publish(b"[1]").await;
    let before = inbox
        .session
        .json("inbox", &json!({ "observeInbox": true }))
        .await
        .unwrap();
    inbox.publish(b"[2]").await;
    let target = inbox.target.join("chat-input");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("messages.json"), b"[0]").unwrap();
    for expected in [before["inboxRevision"]["file"].clone(), json!("missing")] {
        let selection = json!({ "kind": "inbox", "expectedInboxFile": expected });
        assert!(inbox.session.seed(selection, &target).await.is_err());
        assert_eq!(std::fs::read(target.join("messages.json")).unwrap(), b"[0]");
    }

    let messages = inbox.source.join("messages.json");
    std::fs::remove_file(&messages).unwrap();
    std::os::unix::fs::symlink("missing-file", &messages).unwrap();
    let selection = json!({ "kind": "inbox", "expectedInboxFile": "missing" });
    assert!(inbox.session.seed(selection, &target).await.is_err());
    assert_eq!(std::fs::read(target.join("messages.json")).unwrap(), b"[0]");
}
