use common::account_fixture::AccountFixtures;

use crate::common;

use cairn_installation::{
    accounts::{self, Lease},
    claude, claude_process,
    config::{Config, now},
    error::Result,
    provider::Provider,
    service::Service,
    validation::text,
};
use common::eventually;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const FIRST_RUN: &str = "11111111-1111-4111-8111-111111111111";
const SECOND_RUN: &str = "22222222-2222-4222-8222-222222222222";
const RESUMED_SESSION: &str = "70f5e7a1-8d65-4f5f-a545-af6ee8c0e1ab";

/// A service whose Claude Code binary is the repository fixture, without Codex.
fn config(root: &TempDir) -> Config {
    Config {
        codex_bin: "/nonexistent-codex".into(),
        claude_bin: common::fixture("claude.mjs"),
        opencode_bin: "opencode".into(),
        opencode_go_usage_url: cairn_installation::accounts::opencode::USAGE_URL.into(),
        antigravity_bin: "agy".into(),
        ..common::config(root.path())
    }
}

async fn sign_in_until(s: &Service, condition: impl Fn(&Value) -> bool) -> Value {
    eventually(
        Duration::from_secs(8),
        Duration::from_millis(30),
        async || {
            let view = serde_json::to_value(s.accounts.sign_in().await).unwrap();
            condition(&view).then_some(view)
        },
    )
    .await
}

/// Submits `code` once the sign-in page is ready, and waits for the outcome.
async fn finish_sign_in(s: &Service, code: &str) -> Value {
    let view = sign_in_until(s, |v| v["acceptsCode"] == true).await;
    assert_eq!(view["url"], "https://claude.com/oauth/authorize?fixture=1");
    s.accounts.submit_code(code).await.unwrap();
    sign_in_until(s, |v| v["state"] != "pending").await
}

/// A signed-in Claude account, as if it had completed sign-in.
async fn connected(s: &Arc<Service>) -> String {
    let mut account = serde_json::to_value(
        s.accounts
            .create(s, Provider::Claude, "Personal")
            .await
            .unwrap(),
    )
    .unwrap();
    let id = account["id"].as_str().unwrap().to_owned();
    let home = accounts::claude::account_home(&s.config, &id);
    std::fs::create_dir_all(&home).unwrap();
    let credentials = json!({
        "claudeAiOauth": {
            "accessToken": "fixture-access",
            "expiresAt": now() + 3_600_000,
            "scopes": ["user:inference"],
        },
    });
    std::fs::write(home.join(".credentials.json"), credentials.to_string()).unwrap();
    account["state"] = "ready".into();
    s.store.save_account_fixture(account).await.unwrap();
    id
}

async fn view(s: &Service, id: &str) -> Value {
    common::account_fixture::account_values(s.accounts.list(s).await.unwrap())
        .into_iter()
        .find(|a| a["id"] == id)
        .unwrap()
}

/// Makes the next refresh read usage again, regardless of its back-off.
async fn reset_usage_backoff(s: &Service, id: &str) {
    let mut account = serde_json::to_value(s.accounts.account(s, id).await.unwrap()).unwrap();
    account["usage"]["attemptedAt"] = 0.into();
    s.store.save_account_fixture(account).await.unwrap();
}

/// The catalog read by a signed-in account names the models and efforts Claude
/// Code uses, including for a catalog stored before those labels existed.
async fn assert_signed_in_catalog_describes_the_models(s: &Service) {
    let catalog = claude::model_catalog(s).await.unwrap();
    assert_eq!(catalog["stale"], false);
    assert_eq!(catalog["models"][0]["model"], "sonnet");
    assert!(
        catalog["models"][0]["supportedReasoningEfforts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|effort| effort["reasoningEffort"] == "high")
    );
    // The default alias shows the model and effort Claude Code actually uses.
    assert_eq!(catalog["models"][0]["defaultReasoningEffort"], "high");
    assert_eq!(catalog["models"][2]["model"], "default");
    assert_eq!(
        catalog["models"][2]["displayName"],
        "Opus Fixture (1M context)"
    );
    assert_eq!(catalog["models"][2]["defaultReasoningEffort"], "medium");
    // A catalog stored before these labels existed.
    s.store
        .set(
            claude::CATALOG,
            json!({
                "models": [{
                    "model": "default",
                    "displayName": "Default (recommended)",
                    "description": "Opus 5.5 with 1M context · Best for everyday tasks",
                    "isDefault": true,
                    "defaultReasoningEffort": "",
                    "supportedReasoningEfforts": [],
                }],
                "checkedAt": now(),
                "stale": false,
                "error": "",
            }),
            None,
        )
        .await
        .unwrap();
    let catalog = claude::model_catalog(s).await.unwrap();
    assert_eq!(
        catalog["models"][0]["displayName"],
        "Opus 5.5 with 1M context"
    );
}

/// Presentation must keep the default alias runnable while exposing its known identity,
/// even when the CLI cache or initialize metadata is incomplete.
#[tokio::test]
async fn default_model_labels_survive_missing_metadata_without_pinning() {
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    let directory =
        accounts::claude::account_home(&s.config, "catalog-fixture").join("cache/model-catalog");
    std::fs::create_dir_all(&directory).unwrap();
    let cache = directory.join("fixture.json");
    let resolved = "claude-opus-fixture[1m]";
    for (cached_name, display_name, description, identity, expected) in [
        (
            Some("Opus Fixture"),
            Some("Default (recommended)"),
            Some("Opus description · Details"),
            Some(resolved),
            "Opus Fixture (1M context)",
        ),
        (
            None,
            Some("Default (recommended)"),
            Some("Opus description · Details"),
            Some(resolved),
            "Opus description",
        ),
        (
            Some("Opus Fixture"),
            None,
            None,
            Some(resolved),
            "Opus Fixture (1M context)",
        ),
        (None, None, None, Some(resolved), resolved),
        (None, Some(""), Some(""), Some(resolved), resolved),
        (
            None,
            Some("Default (recommended)"),
            None,
            Some(resolved),
            resolved,
        ),
        (
            None,
            Some("Known human name"),
            None,
            Some(resolved),
            "Known human name",
        ),
        (
            None,
            Some("Default (recommended)"),
            Some("Opus description · Details"),
            None,
            "Opus description",
        ),
        (
            None,
            Some("Default (recommended)"),
            None,
            None,
            "Default (recommended)",
        ),
    ] {
        if let Some(name) = cached_name {
            std::fs::write(
                &cache,
                json!({
                    "fetchedAt": now(),
                    "catalog": { "config": { "models": [{
                        "id": "claude-opus-fixture",
                        "name": name,
                    }] } },
                })
                .to_string(),
            )
            .unwrap();
        } else if cache.exists() {
            std::fs::remove_file(&cache).unwrap();
        }
        s.store
            .set(
                claude::CATALOG,
                json!({
                    "models": [{
                        "model": "default",
                        "resolvedModel": identity,
                        "displayName": display_name,
                        "description": description,
                        "isDefault": true,
                    }],
                    "source": "catalog-fixture",
                    "checkedAt": now(),
                }),
                None,
            )
            .await
            .unwrap();
        let catalog = claude::model_catalog(&s).await.unwrap();
        let row = &catalog["models"][0];
        assert_eq!(
            row["displayName"], expected,
            "cache={cached_name:?}, display={display_name:?}, description={description:?}"
        );
        assert_eq!(row["model"], "default");
        assert_eq!(row["isDefault"], true);
    }
}

/// Optional native qualification: the real Claude Code release answers the control
/// protocol Cairn's model discovery and usage use, and the authentication status
/// account refresh reads, with synthetic credentials and no inference.
/// Run with CLAUDE_NATIVE_BIN set via the credential-isolated backend launcher.
#[tokio::test]
#[ignore = "requires a native Claude Code binary"]
async fn native_cli_lists_its_model_catalog_without_inference() {
    let binary = std::env::var("CLAUDE_NATIVE_BIN").expect("set CLAUDE_NATIVE_BIN");
    let root = TempDir::new().unwrap();
    let s = Service::new(Config {
        claude_bin: binary,
        ..config(&root)
    })
    .await
    .unwrap();
    // Token rotation sends the release's own OAuth client to its token endpoint.
    let executable = std::fs::read(&s.config.claude_bin).unwrap();
    for shipped in [accounts::claude::CLIENT_ID, accounts::claude::TOKEN_URL] {
        let literal = regex::bytes::Regex::new(&regex::escape(shipped)).unwrap();
        assert!(
            literal.is_match(&executable),
            "{shipped} is not in the release"
        );
    }
    let id = connected(&s).await;
    let catalog = claude::model_catalog(&s).await.unwrap();
    assert_eq!(catalog["stale"], false, "{catalog}");
    let models = catalog["models"].as_array().unwrap();
    // Agents without a chosen model run the CLI's default alias.
    assert!(
        models
            .iter()
            .any(|model| model["model"] == "default" && model["isDefault"] == true),
        "{catalog}"
    );
    assert!(
        models.iter().all(|model| {
            !model["model"].as_str().unwrap().is_empty()
                && model["displayName"]
                    .as_str()
                    .is_some_and(|name| !name.is_empty())
        }),
        "{catalog}"
    );
    // Agents can save exactly the effort levels the catalog offers: a level the
    // release adds would be refused, and one it drops would still be passed to it.
    let offered = models
        .iter()
        .flat_map(|model| model["supportedReasoningEfforts"].as_array().unwrap())
        .map(|effort| effort["reasoningEffort"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    let saved = claude::EFFORTS
        .into_iter()
        .filter(|effort| !effort.is_empty());
    assert_eq!(offered, saved.collect(), "{catalog}");
    // Account usage uses the same protocol. Without a subscription, the CLI answers
    // that no limits are available, in the fields the adapter reads.
    let usage = claude::query_metadata(
        &s,
        &id,
        Some(json!({ "subtype": "get_usage", "skip_behaviors": true })),
    )
    .await
    .unwrap();
    assert!(
        usage.get("rate_limits_available").is_some() && usage.get("rate_limits").is_some(),
        "{usage}"
    );
    // Account refresh reads `claude auth status` JSON, then usage. A changed status
    // format would mark the account as failed.
    s.accounts.refresh(&s, &id).await.unwrap();
    let account = view(&s, &id).await;
    assert_eq!(account["state"], "ready", "{account}");
}

#[tokio::test]
async fn sign_in_cancellation_failure_retry_identity_and_removal() {
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    let started = serde_json::to_value(
        s.accounts
            .add(&s, Provider::Claude, "Personal")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(started["provider"], "claude");
    sign_in_until(&s, |v| v["acceptsCode"] == true).await;
    // One sign-in at a time, whichever the coding agent.
    assert!(s.accounts.add(&s, Provider::Codex, "Other").await.is_err());
    s.accounts.cancel(&s).await.unwrap();
    assert!(
        serde_json::to_value(s.accounts.sign_in().await)
            .unwrap()
            .is_null()
    );
    assert!(common::account_fixture::account_values(s.accounts.list(&s).await.unwrap()).is_empty());
    assert!(s.accounts.submit_code("fixture-code").await.is_err());

    let failed = serde_json::to_value(
        s.accounts
            .add(&s, Provider::Claude, "Personal")
            .await
            .unwrap(),
    )
    .unwrap();
    let id = failed["accountId"].as_str().unwrap().to_owned();
    let failed = finish_sign_in(&s, "wrong").await;
    assert_eq!(failed["state"], "failed");
    assert!(!failed.to_string().contains("never-return"));
    assert_eq!(view(&s, &id).await["status"], "signIn");
    serde_json::to_value(s.accounts.reconnect(&s, &id).await.unwrap()).unwrap();
    assert_eq!(
        finish_sign_in(&s, "fixture-code").await["state"],
        "complete"
    );
    let account = view(&s, &id).await;
    assert_eq!(account["state"], "ready");
    assert_eq!(account["email"], "claude-fixture@example.test");
    assert_eq!(account["plan"], "max");
    assert_eq!(account["usage"]["windows"][0]["usedPercent"], 25.0);
    assert!(account.get("identity").is_none());
    assert!(!account.to_string().contains("never-return"));
    assert!(!account.to_string().contains("refresh"));
    assert!(!s.config.data_dir.join("account-login").join(&id).exists());

    assert_signed_in_catalog_describes_the_models(&s).await;

    // The same Claude identity cannot be connected twice; another one can.
    serde_json::to_value(
        s.accounts
            .add(&s, Provider::Claude, "Duplicate")
            .await
            .unwrap(),
    )
    .unwrap();
    let duplicate = finish_sign_in(&s, "fixture-code").await;
    assert_eq!(duplicate["state"], "failed");
    assert!(
        duplicate["error"]
            .as_str()
            .unwrap()
            .contains("already connected")
    );
    let second = serde_json::to_value(
        s.accounts
            .reconnect(&s, duplicate["accountId"].as_str().unwrap())
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        finish_sign_in(&s, "fixture-code:work@example.test").await["state"],
        "complete"
    );
    let second = second["accountId"].as_str().unwrap().to_owned();
    assert_eq!(view(&s, &second).await["email"], "work@example.test");
    assert_eq!(s.accounts.of(&s, Provider::Claude).await.unwrap().len(), 2);

    s.accounts.remove(&s, &id).await.unwrap();
    assert!(!accounts::claude::account_home(&s.config, &id).exists());
    assert_eq!(s.accounts.of(&s, Provider::Claude).await.unwrap().len(), 1);
}

fn plan(root: &TempDir, prompt: &str) -> Value {
    json!({
        "provider": "claude",
        "execution": { "messageId": "original", "text": prompt, "attachments": [] },
        "instructions": "Follow the task scope",
        "inputDirectory": root.path().join("inbox"),
        "output": root.path().join("result.md"),
        "cwd": root.path(),
        "model": "sonnet",
        "reasoning": "high",
        "sandbox": "yolo",
        "writableRoots": [root.path()],
        "claudeMcps": { "mcpServers": {} },
        "claudeDeniedTools": [],
    })
}

/// A configuration whose home holds Claude credentials, with an empty inbox.
fn setup(root: &TempDir) -> Config {
    let c = config(root);
    std::fs::create_dir_all(c.home.join(".claude")).unwrap();
    std::fs::write(c.home.join(".claude/.credentials.json"), "yes").unwrap();
    std::fs::create_dir(root.path().join("inbox")).unwrap();
    c
}

/// Runs the Claude process to completion and returns every event it sent.
async fn run_to_end(c: &Config, p: Value) -> (Result<()>, Vec<Value>) {
    let (tx, rx) = mpsc::channel(64);
    let result = claude_process::run(c, p, tx, CancellationToken::new()).await;
    (result, drain(rx).await)
}

/// Optional native qualification: the real Claude Code release runs a turn through
/// the adapter against a local Messages API, then resumes that session, optionally
/// with another release (CLAUDE_NATIVE_RESUME_BIN), as after an update or a rollback.
/// Run with CLAUDE_NATIVE_BIN set via the credential-isolated backend launcher.
#[tokio::test]
#[ignore = "requires a native Claude Code binary"]
async fn native_cli_executes_and_resumes_a_session_against_a_local_model() {
    use axum::{Router, body::Bytes, routing::post};
    const REPLY: &str = "Native Claude Code local model passed.";
    const STEERING: &str = "Also mention the steering.";
    const CONTINUATION: &str = "Continue the interrupted conversation.";
    let binary = std::env::var("CLAUDE_NATIVE_BIN").expect("set CLAUDE_NATIVE_BIN");
    let resume = std::env::var("CLAUDE_NATIVE_RESUME_BIN").unwrap_or_else(|_| binary.clone());
    let requests = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let recorded = requests.clone();
    let router = Router::new()
        .route(
            "/v1/messages",
            post(move |body: Bytes| async move {
                let request: Value = serde_json::from_slice(&body).unwrap();
                recorded.lock().unwrap().push(request.clone());
                let messages = request["messages"].to_string();
                let steered = messages.contains(STEERING) && !messages.contains(CONTINUATION);
                if steered {
                    // The interrupted turn never gets a reply to its steering.
                    std::future::pending::<()>().await;
                }
                let tool = messages.contains("Wait once")
                    && !messages.contains("tool_result")
                    && request["tools"].to_string().contains("\"Bash\"");
                let (block, delta, stop) = if tool {
                    (
                        json!({ "type": "tool_use", "id": "toolu_wait", "name": "Bash", "input": {} }),
                        json!({
                            "type": "input_json_delta",
                            "partial_json": json!({ "command": "sleep 2" }).to_string(),
                        }),
                        "tool_use",
                    )
                } else {
                    (
                        json!({ "type": "text", "text": "" }),
                        json!({ "type": "text_delta", "text": REPLY }),
                        "end_turn",
                    )
                };
                // A streamed Messages API reply, as Server-Sent Events named by their type.
                let body = [
                    json!({
                        "type": "message_start",
                        "message": {
                            "id": "msg_local",
                            "type": "message",
                            "role": "assistant",
                            "model": request["model"],
                            "content": [],
                            "stop_reason": null,
                            "usage": { "input_tokens": 10, "output_tokens": 0 },
                        },
                    }),
                    json!({
                        "type": "content_block_start",
                        "index": 0,
                        "content_block": block,
                    }),
                    json!({ "type": "content_block_delta", "index": 0, "delta": delta }),
                    json!({ "type": "content_block_stop", "index": 0 }),
                    json!({
                        "type": "message_delta",
                        "delta": { "stop_reason": stop },
                        "usage": { "output_tokens": 8 },
                    }),
                    json!({ "type": "message_stop" }),
                ]
                .iter()
                .map(|event| {
                    format!(
                        "event: {}\ndata: {event}\n\n",
                        event["type"].as_str().unwrap()
                    )
                })
                .collect::<String>();
                ([("content-type", "text/event-stream")], body)
            }),
        )
        .route(
            "/v1/messages/count_tokens",
            post(|| async { axum::Json(json!({ "input_tokens": 10 })) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let root = TempDir::new().unwrap();
    let mut c = setup(&root);
    // The adapter never forwards an API key or endpoint override to subscription runs.
    // Only this test's launcher points the CLI at the local model with a synthetic key.
    let launcher = |name: &str, binary: &str| {
        let path = root.path().join(name);
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\nexport ANTHROPIC_BASE_URL=http://{address} ANTHROPIC_API_KEY=sk-ant-local-test CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1\nexec '{binary}' \"$@\"\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        path.to_string_lossy().into_owned()
    };
    c.claude_bin = launcher("claude-first", &binary);
    let mut p = plan(
        &root,
        "Reply with the local model result. Do not call tools.",
    );
    let (result, events) =
        tokio::time::timeout(Duration::from_secs(120), run_to_end(&c, p.clone()))
            .await
            .expect("native execution timed out");
    result.unwrap();
    assert!(completes(&events), "{events:?}");
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        REPLY
    );
    let session = events
        .iter()
        .find(|event| event["type"] == "thread.started")
        .unwrap()["thread_id"]
        .as_str()
        .unwrap()
        .to_owned();

    c.claude_bin = launcher("claude-resume", &resume);
    let first_turn = requests.lock().unwrap().len();
    p["backend"] = "native".into();
    p["sessionId"] = session.clone().into();
    p["execution"]["messageId"] = "follow-up".into();
    p["execution"]["text"] = "Continue in the same session. Do not call tools.".into();
    p["output"] = root
        .path()
        .join("follow-up.md")
        .to_string_lossy()
        .into_owned()
        .into();
    let (result, events) =
        tokio::time::timeout(Duration::from_secs(120), run_to_end(&c, p.clone()))
            .await
            .expect("native resume timed out");
    result.unwrap();
    assert!(completes(&events), "{events:?}");
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "thread.started" && event["thread_id"] == session)
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("follow-up.md")).unwrap(),
        REPLY
    );
    // The resuming release sent the stored history rather than starting over.
    assert!(
        requests.lock().unwrap()[first_turn..]
            .iter()
            .any(|request| {
                let messages = request["messages"].to_string();
                messages.contains("Reply with the local model result")
                    && messages.contains(REPLY)
                    && messages.contains("Continue in the same session")
            }),
        "The follow-up request did not include the first turn"
    );

    // The manager stops during a turn that already took steering, and loses its
    // acknowledgement. The transcript authorizes one continuation, which reaches
    // the model without a second copy of either message.
    let steering = "b3a1c0de-5f0e-4b7e-9d55-0d6f7a1b2c3d";
    p["execution"]["messageId"] = "interrupted".into();
    p["execution"]["text"] = "Wait once, then reply.".into();
    p["output"] = root.path().join("interrupted.md").to_str().unwrap().into();
    let stop = CancellationToken::new();
    let (tx, mut rx) = mpsc::channel(64);
    let interrupted = tokio::spawn({
        let (c, p, stop) = (c.clone(), p.clone(), stop.clone());
        async move { claude_process::run(&c, p, tx, stop).await }
    });
    let mut delivered = false;
    tokio::time::timeout(Duration::from_secs(60), async {
        let mut poll = tokio::time::interval(Duration::from_millis(50));
        loop {
            tokio::select! {
                event = rx.recv() => {
                    let Some(event) = event else { break };
                    if !delivered && event["type"] == "chat.delivered" {
                        delivered = true;
                        let messages =
                            json!([{ "id": steering, "text": STEERING, "attachments": [] }]);
                        std::fs::write(
                            root.path().join("inbox/messages.json"),
                            messages.to_string(),
                        )
                        .unwrap();
                    }
                }
                _ = poll.tick() => {
                    let requests = requests.lock().unwrap();
                    if requests
                        .iter()
                        .any(|request| request["messages"].to_string().contains(STEERING))
                    {
                        stop.cancel();
                    }
                }
            }
        }
    })
    .await
    .expect("Claude Code never took the steering");
    assert!(interrupted.await.unwrap().is_err());

    let interrupted_turn = requests.lock().unwrap().len();
    p["reconcileNativeInput"] = true.into();
    p["execution"]["recovery"] = true.into();
    p["nativeHistoryPrompt"] = CONTINUATION.into();
    let (result, events) = tokio::time::timeout(Duration::from_secs(120), run_to_end(&c, p))
        .await
        .expect("native reconciliation timed out");
    server.abort();
    result.unwrap();
    assert!(completes(&events), "{events:?}");
    let delivered = events
        .iter()
        .filter(|event| event["type"] == "chat.delivered")
        .map(|event| event["messageId"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(delivered, ["interrupted", steering]);
    let requests = requests.lock().unwrap();
    let continued = requests[interrupted_turn..]
        .iter()
        .map(|request| request["messages"].to_string())
        .rfind(|messages| messages.contains(CONTINUATION))
        .expect("The continuation never reached the model");
    assert_eq!(continued.matches("Wait once, then reply.").count(), 1);
    assert_eq!(continued.matches(STEERING).count(), 1);
}

const HOUR: i64 = 3_600_000;

/// Serves a run's credential requests with each access token in turn, then with the last.
/// The first token expires after `first_lifetime`. Answers how many requests it served.
fn serve_tokens(
    directory: &Path,
    tokens: &'static [&'static str],
    first_lifetime: i64,
) -> Arc<AtomicUsize> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let listener = tokio::net::UnixListener::bind(directory.join("cairn-auth.sock")).unwrap();
    let served = Arc::new(AtomicUsize::new(0));
    let count = served.clone();
    let first_expiry = now() + first_lifetime;
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut stream = BufReader::new(stream);
            stream.read_line(&mut String::new()).await.unwrap();
            let request = count.fetch_add(1, Ordering::SeqCst);
            let snapshot = json!({
                "claudeAiOauth": {
                    "accessToken": tokens[request.min(tokens.len() - 1)],
                    "expiresAt": if request == 0 { first_expiry } else { now() + HOUR },
                    "scopes": ["user:inference"],
                    "subscriptionType": "team",
                },
            });
            stream
                .get_mut()
                .write_all(format!("{snapshot}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    served
}

fn refusals(events: &[Value]) -> usize {
    events
        .iter()
        .filter(|event| event["type"] == "engine.retry" && event["status"] == 401)
        .count()
}

/// The manager rotated the login after this run's last sync, so Anthropic refuses the
/// token the run still holds.
#[tokio::test]
async fn a_refused_token_is_replaced_before_claude_code_gives_up() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let served = serve_tokens(&c.home.join(".claude"), &["revoked", "rotated"], HOUR);
    let mut p = plan(&root, "fixture:revoked-token");
    p["claudeManagedAuth"] = true.into();
    let (result, events) = run_to_end(&c, p).await;
    result.unwrap();
    assert!(completes(&events), "{events:#?}");
    // A loaded host may only be ready for the second retry.
    assert!((1..=2).contains(&refusals(&events)), "{events:#?}");
    assert!(served.load(Ordering::SeqCst) >= 2);
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Continued with the replaced token"
    );
}

/// A foreground subagent's refusal is only reported in its tool progress, and is not shown.
#[tokio::test]
async fn a_token_refused_to_a_foreground_subagent_is_replaced() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let served = serve_tokens(&c.home.join(".claude"), &["revoked", "rotated"], HOUR);
    let mut p = plan(&root, "fixture:revoked-token foreground-subagent");
    p["claudeManagedAuth"] = true.into();
    let (result, events) = run_to_end(&c, p).await;
    result.unwrap();
    assert!(completes(&events), "{events:#?}");
    assert_eq!(refusals(&events), 0);
    assert!(served.load(Ordering::SeqCst) >= 2);
}

/// A login that is really revoked still fails, with Claude Code's own message.
#[tokio::test]
async fn a_token_the_manager_cannot_replace_still_fails_the_turn() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let served = serve_tokens(&c.home.join(".claude"), &["revoked"], HOUR);
    let mut p = plan(&root, "fixture:revoked-token");
    p["claudeManagedAuth"] = true.into();
    let (result, events) = run_to_end(&c, p).await;
    assert_eq!(
        result.unwrap_err().message,
        "Failed to authenticate: OAuth token revoked. Log in again."
    );
    assert!(!completes(&events), "{events:#?}");
    assert_eq!(refusals(&events), 2);
    // Refusals read together share one request.
    assert!((2..=3).contains(&served.load(Ordering::SeqCst)));
}

/// Claude Code does not report a background subagent's refused requests, so a run replaces its
/// token as soon as the manager can rotate the login, without waiting for a refusal.
#[tokio::test]
async fn a_token_is_replaced_as_soon_as_its_login_is_due() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    // The manager rotates a login five minutes before its token expires.
    let served = serve_tokens(
        &c.home.join(".claude"),
        &["due", "rotated"],
        5 * 60_000 + 5_000,
    );
    let mut p = plan(&root, "fixture:silent-token-refusal");
    p["claudeManagedAuth"] = true.into();
    let (result, events) = run_to_end(&c, p).await;
    result.unwrap();
    assert!(completes(&events), "{events:#?}");
    assert_eq!(refusals(&events), 0);
    assert_eq!(served.load(Ordering::SeqCst), 2);
}

/// Optional native qualification: the real Claude Code release reads the credentials the
/// adapter replaced after Anthropic refused the token of the agent, then of its foreground
/// subagent only. A local Messages API stands in for Anthropic and every token is synthetic.
/// Run with CLAUDE_NATIVE_BIN set via the credential-isolated backend launcher.
#[tokio::test]
#[ignore = "requires a native Claude Code binary"]
async fn native_cli_continues_with_a_replaced_token() {
    let binary = std::env::var("CLAUDE_NATIVE_BIN").expect("set CLAUDE_NATIVE_BIN");
    for subagent in [false, true] {
        continue_with_a_replaced_token(&binary, subagent).await;
    }
}

async fn continue_with_a_replaced_token(binary: &str, subagent: bool) {
    use axum::{Router, http::HeaderMap, response::IntoResponse, routing::post};
    const REPLY: &str = "Continued with the replaced token.";
    const AGENT: &str = "Reply with the local model result.";
    const SUBAGENT: &str = "Answer the delegated question.";
    const DELEGATED_REPLY: &str = "Delegated answer.";
    let refused = Arc::new(AtomicUsize::new(0));
    let count = refused.clone();
    let messages = move |headers: HeaderMap, body: String| {
        let count = count.clone();
        async move {
            let delegated = !body.contains(AGENT);
            if delegated == subagent && headers["authorization"] != "Bearer sk-ant-oat01-rotated" {
                count.fetch_add(1, Ordering::SeqCst);
                let error = json!({
                    "type": "error",
                    "error": {
                        "type": "authentication_error",
                        "message": "OAuth access token has been revoked.",
                        "details": { "error_code": "oauth_token_revoked" },
                    },
                });
                return (axum::http::StatusCode::UNAUTHORIZED, axum::Json(error)).into_response();
            }
            // The agent delegates first, then replies once it has the subagent's result.
            let delegates = subagent && !delegated && !body.contains("tool_result");
            let (block, delta, stop) = if delegates {
                let input = json!({
                    "description": "Delegate",
                    "prompt": SUBAGENT,
                    "subagent_type": "general-purpose",
                    "run_in_background": false,
                });
                (
                    json!({ "type": "tool_use", "id": "toolu_local", "name": "Agent", "input": {} }),
                    json!({ "type": "input_json_delta", "partial_json": input.to_string() }),
                    "tool_use",
                )
            } else {
                // The agent also finishes when its subagent failed: only a real answer counts.
                let reply = if delegated {
                    DELEGATED_REPLY
                } else if subagent && !body.contains(DELEGATED_REPLY) {
                    "The subagent did not answer."
                } else {
                    REPLY
                };
                (
                    json!({ "type": "text", "text": "" }),
                    json!({ "type": "text_delta", "text": reply }),
                    "end_turn",
                )
            };
            let body = [
                json!({
                    "type": "message_start",
                    "message": {
                        "id": format!("msg_{delegated}_{delegates}"),
                        "type": "message",
                        "role": "assistant",
                        "model": "claude-local",
                        "content": [],
                        "stop_reason": null,
                        "usage": { "input_tokens": 10, "output_tokens": 0 },
                    },
                }),
                json!({ "type": "content_block_start", "index": 0, "content_block": block }),
                json!({ "type": "content_block_delta", "index": 0, "delta": delta }),
                json!({ "type": "content_block_stop", "index": 0 }),
                json!({
                    "type": "message_delta",
                    "delta": { "stop_reason": stop },
                    "usage": { "output_tokens": 8 },
                }),
                json!({ "type": "message_stop" }),
            ]
            .iter()
            .map(|event| {
                format!(
                    "event: {}\ndata: {event}\n\n",
                    event["type"].as_str().unwrap()
                )
            })
            .collect::<String>();
            ([("content-type", "text/event-stream")], body).into_response()
        }
    };
    let router = Router::new().route("/v1/messages", post(messages));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let root = TempDir::new().unwrap();
    let mut c = setup(&root);
    let launcher = root.path().join("claude-local");
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\nexport ANTHROPIC_BASE_URL=http://{address} CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1\nexec '{binary}' \"$@\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        &launcher,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    c.claude_bin = launcher.to_string_lossy().into_owned();
    let served = serve_tokens(
        &c.home.join(".claude"),
        &["sk-ant-oat01-revoked", "sk-ant-oat01-rotated"],
        HOUR,
    );
    let mut p = plan(&root, AGENT);
    p["claudeManagedAuth"] = true.into();
    let (result, events) = tokio::time::timeout(Duration::from_secs(120), run_to_end(&c, p))
        .await
        .expect("native execution timed out");
    server.abort();
    result.unwrap();
    assert!(completes(&events), "{events:?}");
    assert!(refused.load(Ordering::SeqCst) >= 1);
    // Only the agent's own retries are shown.
    assert_eq!(refusals(&events) == 0, subagent, "{events:?}");
    assert!(served.load(Ordering::SeqCst) >= 2);
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        REPLY
    );
}

#[tokio::test]
async fn managed_native_credentials_use_the_transient_store_and_keep_user_state() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let home = c.home.join(".claude");
    std::fs::remove_file(home.join(".credentials.json")).unwrap();
    std::fs::write(home.join("CLAUDE.md"), "durable user instructions").unwrap();
    let credentials = root.path().join("transient-auth");
    std::fs::create_dir(&credentials).unwrap();
    let listener = tokio::net::UnixListener::bind(credentials.join("cairn-auth.sock")).unwrap();
    let broker = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut request = String::new();
        stream.read_line(&mut request).await.unwrap();
        let snapshot = json!({
            "claudeAiOauth": {
                "accessToken": "synthetic-native-access",
                "refreshToken": "manager-only-refresh",
                "expiresAt": now() + 3_600_000,
                "scopes": ["user:inference"]
            }
        });
        stream
            .get_mut()
            .write_all(format!("{snapshot}\n").as_bytes())
            .await
            .unwrap();
    });

    let mut p = plan(&root, "Inspect the workspace");
    p["claudeManagedAuth"] = true.into();
    p["claudeCredentialsDirectory"] = json!(credentials);
    let (result, events) = run_to_end(&c, p).await;
    result.unwrap();
    broker.await.unwrap();

    assert!(completes(&events));
    assert!(home.join("invocations.jsonl").exists());
    assert_eq!(
        std::fs::read_to_string(home.join("CLAUDE.md")).unwrap(),
        "durable user instructions"
    );
    assert!(!home.join(".credentials.json").exists());
    let snapshot: Value =
        serde_json::from_slice(&std::fs::read(credentials.join(".credentials.json")).unwrap())
            .unwrap();
    assert_eq!(
        snapshot["claudeAiOauth"]["accessToken"],
        "synthetic-native-access"
    );
    assert!(snapshot["claudeAiOauth"]["refreshToken"].is_null());
}

async fn drain(mut rx: mpsc::Receiver<Value>) -> Vec<Value> {
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    events
}

/// Writes messages the running process reads from its inbox.
fn deliver(root: &TempDir, messages: &Value) {
    std::fs::write(
        root.path().join("inbox/messages.json"),
        messages.to_string(),
    )
    .unwrap();
}

async fn acquire(s: &Service, run: &str, model: &str) -> Result<Option<Lease>> {
    s.accounts.acquire(s, run, Provider::Claude, model).await
}

fn completes(events: &[Value]) -> bool {
    events.iter().any(|event| event["type"] == "turn.completed")
}

#[tokio::test]
async fn oversized_inbox_fails_before_submitting_messages() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    std::fs::write(
        root.path().join("inbox/messages.json"),
        vec![b' '; 2_000_001],
    )
    .unwrap();
    let (result, events) = tokio::time::timeout(
        Duration::from_secs(10),
        run_to_end(&c, plan(&root, "fixture:question")),
    )
    .await
    .unwrap();
    let error = result.unwrap_err();
    assert_eq!(error.status, 400);
    assert_eq!(error.message, "Chat inbox is too large.");
    assert!(!completes(&events));
}

#[tokio::test]
async fn invalid_and_exact_limit_empty_inboxes_do_not_interrupt_a_turn() {
    for bytes in [
        b"invalid json".to_vec(),
        format!("[]{}", " ".repeat(1_999_998)).into_bytes(),
    ] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        std::fs::write(root.path().join("inbox/messages.json"), bytes).unwrap();
        let (result, events) = run_to_end(&c, plan(&root, "fixture:slow")).await;
        result.unwrap();
        assert!(completes(&events));
    }
}

#[tokio::test]
async fn fresh_and_resumed_sessions_disable_native_background_tasks() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let mut p = plan(&root, "Inspect the workspace");
    for index in 0..2 {
        if index > 0 {
            p["sessionId"] = RESUMED_SESSION.into();
            p["execution"]["messageId"] = "continued".into();
        }

        let (result, events) = run_to_end(&c, p.clone()).await;
        result.unwrap();
        assert!(completes(&events));
        let invocations =
            std::fs::read_to_string(c.home.join(".claude/invocations.jsonl")).unwrap();
        let invocation: Value =
            serde_json::from_str(invocations.lines().nth(index).unwrap()).unwrap();
        assert_eq!(invocation["backgroundTasksDisabled"], "1");
    }
}

#[tokio::test]
async fn large_system_instructions_reach_claude_unchanged() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let mut p = plan(&root, "Inspect the workspace");
    let instructions = format!("{}\nKeep accents: é and 漢字.\n", "x".repeat(135_518));
    for (index, instructions) in [instructions, "é".repeat(140_000)].into_iter().enumerate() {
        p["instructions"] = instructions.clone().into();
        if index > 0 {
            p["sessionId"] = RESUMED_SESSION.into();
            p["execution"]["messageId"] = "continued".into();
        }

        let (result, events) = run_to_end(&c, p.clone()).await;
        result.unwrap();
        assert!(completes(&events));
        let invocations =
            std::fs::read_to_string(c.home.join(".claude/invocations.jsonl")).unwrap();
        let invocation: Value =
            serde_json::from_str(invocations.lines().nth(index).unwrap()).unwrap();
        assert_eq!(invocation["instructions"], instructions);
        assert_eq!(invocation["instructionsMode"], 0o600);
        let args = invocation["args"].as_array().unwrap();
        let file = args
            .windows(2)
            .find(|pair| pair[0] == "--append-system-prompt-file")
            .unwrap();
        assert!(!std::path::Path::new(file[1].as_str().unwrap()).exists());
    }
}

#[tokio::test]
async fn launch_errors_report_the_os_failure_without_exposing_instructions() {
    let root = TempDir::new().unwrap();
    let mut c = setup(&root);
    c.claude_bin = root
        .path()
        .join("missing-claude")
        .to_string_lossy()
        .into_owned();
    let mut p = plan(&root, "Inspect the workspace");
    p["instructions"] = "never-return-this-secret".into();

    let error = run_to_end(&c, p).await.0.unwrap_err();
    assert!(error.message.contains("Unable to start Claude Code"));
    assert!(error.message.contains("os error 2"));
    assert!(!error.message.contains("never-return-this-secret"));
}

#[tokio::test]
async fn corrupted_session_environment_blocks_launch_until_repaired() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let home = c.home.join(".claude");
    let environment = home.join("session-env").join(RESUMED_SESSION);
    std::fs::create_dir_all(&environment).unwrap();
    let hook = environment.join("sessionstart-hook-0.sh");
    let mut corrupt = b"export PRIVATE=never-return-this-secret\n".to_vec();
    corrupt.extend([0; 100]);
    corrupt.extend(b"export PATH=\"$HOME/.safe-chain/bin:$PATH\"\n");
    std::fs::write(&hook, &corrupt).unwrap();
    let mut p = plan(&root, "Inspect the workspace");
    p["sessionId"] = RESUMED_SESSION.into();

    let error = run_to_end(&c, p.clone()).await.0.unwrap_err();
    assert!(error.message.contains("session environment"));
    assert!(error.message.contains("sessionstart-hook-0.sh"));
    assert!(!error.message.contains("never-return-this-secret"));
    assert!(!home.join("invocations.jsonl").exists());
    assert!(!root.path().join("result.claude-receipt.json").exists());
    assert_eq!(std::fs::read(&hook).unwrap(), corrupt);

    // Repair is explicit: Cairn must not guess what a corrupted shell script meant.
    std::fs::write(&hook, "export PATH=\"$HOME/.safe-chain/bin:$PATH\"\n").unwrap();
    let other = home.join("session-env/00000000-0000-4000-8000-000000000001");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("sessionstart-hook-0.sh"), &corrupt).unwrap();
    let (result, events) = run_to_end(&c, p.clone()).await;
    result.unwrap();
    assert!(completes(&events));

    // A completed receipt remains replayable without reopening the environment
    // or starting another process, even if a hook became corrupt afterward.
    std::fs::write(&hook, &corrupt).unwrap();
    run_to_end(&c, p).await.0.unwrap();
    let invocations = std::fs::read_to_string(home.join("invocations.jsonl")).unwrap();
    assert_eq!(invocations.lines().count(), 1);
}

#[tokio::test]
async fn shell_environment_failure_stops_before_success_and_does_not_save_a_receipt() {
    for prompt in [
        "fixture:shell-environment",
        "fixture:shell-environment array-content",
        "fixture:shell-environment monitor-tool",
    ] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);

        let (result, events) = run_to_end(&c, plan(&root, prompt)).await;
        let error = result.unwrap_err();
        assert!(error.message.contains("session environment"));
        assert!(error.message.contains("fresh process"));
        assert!(!error.message.contains("never-return-this-secret"));
        let mut failed = false;
        for event in &events {
            assert_ne!(event["type"], "turn.completed");
            assert!(!event.to_string().contains("never-return-this-secret"));
            failed |= event["type"] == "item.completed" && event["item"]["status"] == "failed";
        }
        assert!(failed);
        assert!(!root.path().join("result.claude-receipt.json").exists());

        let mut resume = plan(&root, "Continue after repairing the shell environment");
        resume["sessionId"] = RESUMED_SESSION.into();
        run_to_end(&c, resume).await.0.unwrap();
        let calls = std::fs::read_to_string(c.home.join(".claude/invocations.jsonl")).unwrap();
        assert_eq!(calls.lines().count(), 2);
        assert!(calls.lines().last().unwrap().contains("--resume"));
        assert!(root.path().join("result.claude-receipt.json").exists());
    }
}

#[tokio::test]
async fn ordinary_tool_errors_and_read_content_do_not_abort_claude() {
    for prompt in [
        "fixture:shell-environment ordinary-error",
        "fixture:shell-environment read-tool",
        "fixture:shell-environment successful-tool",
    ] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        let (result, events) = run_to_end(&c, plan(&root, prompt)).await;
        result.unwrap();
        assert!(completes(&events));
    }
}

#[tokio::test]
async fn todo_writes_show_as_the_agent_plan() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let (result, events) = run_to_end(&c, plan(&root, "fixture:plan")).await;
    result.unwrap();

    let plans: Vec<_> = events
        .iter()
        .filter(|e| e["item"]["type"] == "todo_list")
        .map(|e| {
            (
                e["type"].as_str().unwrap(),
                e["item"]["id"].as_str().unwrap(),
            )
        })
        .collect();
    // Each list shows once Claude Code accepts it.
    assert_eq!(
        plans,
        vec![("item.completed", "todo-1"), ("item.completed", "todo-2")]
    );
    let last = events
        .iter()
        .rfind(|e| e["item"]["type"] == "todo_list")
        .unwrap();
    assert_eq!(last["item"]["status"], "completed");
    assert_eq!(last["item"]["items"][1]["status"], "in_progress");
    assert_eq!(
        last["item"]["items"][1]["active_text"],
        "Adding the migration"
    );
    // The tool result only acknowledges the list.
    assert!(last["item"].get("result").is_none());
    assert!(!events.iter().any(|e| e["item"]["tool"] == "TodoWrite"));
}

fn wait_plan(root: &TempDir, mode: &str) -> Value {
    let prompt = format!("fixture:wait-result:{mode}");
    if matches!(mode, "before" | "during" | "separate") {
        deliver(
            root,
            &json!([{ "id": "steer", "text": prompt, "attachments": [] }]),
        );
        plan(root, "fixture:wait-steering")
    } else {
        plan(root, &prompt)
    }
}

#[tokio::test]
async fn deferred_workspace_wait_completes_before_claude_continues() {
    for mode in [
        "deferred",
        "blocks",
        "parallel",
        "stopped",
        "server",
        "before",
        "separate",
        "notification",
        "replay",
    ] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        let mut p = wait_plan(&root, mode);
        // A resumed CLI receives a fresh UUID, while the wait names the durable request.
        p["sessionId"] = json!(uuid::Uuid::new_v4());
        let (result, events) =
            tokio::time::timeout(Duration::from_secs(15), run_to_end(&c, p.clone()))
                .await
                .expect("deferred wait did not end the turn");
        result.unwrap();
        assert!(completes(&events), "{events:?}");
        assert!(
            events
                .iter()
                .any(|e| e["type"] == "item.completed" && e["item"]["id"] == "wait")
        );
        if mode == "parallel" {
            assert!(
                events
                    .iter()
                    .any(|e| e["type"] == "item.completed" && e["item"]["id"] == "parallel")
            );
        }
        if mode == "notification" {
            assert!(
                events
                    .iter()
                    .any(|e| e["type"] == "chat.background_tasks" && e["active"] == false)
            );
        }
        if mode == "server" {
            assert!(
                events
                    .iter()
                    .any(|e| e["type"] == "chat.unprojected_tools" && e["active"] == false)
            );
        }
        let output = root.path().join("result.md");
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "", "{mode}");
        let mut offline = c;
        offline.claude_bin = "/nonexistent-claude".into();
        let (replay, events) = run_to_end(&offline, p).await;
        replay.unwrap();
        assert!(completes(&events));
        assert!(
            events
                .iter()
                .any(|e| e["type"] == "chat.delivered" && e["messageId"] == "original")
        );
    }
}

#[tokio::test]
async fn only_the_current_top_level_deferred_workspace_wait_ends_a_turn() {
    for mode in [
        "ready",
        "error",
        "other",
        "stale",
        "child",
        "child-ready",
        "overlap",
        "unacknowledged",
        "during",
    ] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        let p = wait_plan(&root, mode);
        let (result, events) = run_to_end(&c, p).await;
        result.unwrap();
        assert!(completes(&events));
        assert_eq!(
            std::fs::read_to_string(root.path().join("result.md")).unwrap(),
            "Continued after the call",
            "{mode}"
        );
    }
}

#[tokio::test]
async fn steering_submitted_after_wait_started_needs_its_own_reply() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let p = plan(&root, "fixture:wait-result:in-flight");
    let (tx, mut rx) = mpsc::channel(64);
    let task =
        tokio::spawn(async move { claude_process::run(&c, p, tx, CancellationToken::new()).await });
    tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(event) = rx.recv().await {
            if event["type"] == "item.started" && event["item"]["id"] == "wait" {
                deliver(
                    &root,
                    &json!([{
                        "id": "steer",
                        "text": "fixture:wait-result:steered",
                        "attachments": [],
                    }]),
                );
            }
        }
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();

    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Continued after the call"
    );
}

#[tokio::test]
async fn streaming_tools_receipts_resume_and_no_replay_after_completion() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let p = plan(&root, "Inspect the workspace");
    let (result, events) = run_to_end(&c, p.clone()).await;
    result.unwrap();
    assert!(events.iter().any(|e| e["type"] == "thread.started"));
    assert!(events.iter().any(|e| e["type"] == "item.updated"));
    assert!(
        events
            .iter()
            .any(|e| e["item"]["aggregated_output"] == "fixture")
    );
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "chat.delivered" && e["messageId"] == "original")
    );
    run_to_end(&c, p.clone()).await.0.unwrap();
    let invocations = || std::fs::read_to_string(c.home.join(".claude/invocations.jsonl")).unwrap();
    assert_eq!(invocations().lines().count(), 1);
    let mut next = p;
    next["execution"]["messageId"] = "next".into();
    next["sessionId"] = RESUMED_SESSION.into();
    run_to_end(&c, next).await.0.unwrap();
    let calls = invocations();
    assert!(calls.contains("--resume"));
    assert_eq!(calls.lines().count(), 2);
}

#[tokio::test]
async fn interrupted_resume_uses_a_fresh_wire_id_and_preserves_chat_receipts() {
    for prompt in [
        "fixture:resume-dedup",
        "fixture:resume-dedup fixture:result-ack",
    ] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        let mut p = plan(&root, prompt);
        let stop = CancellationToken::new();
        let (tx, mut rx) = mpsc::channel(64);
        let first = tokio::spawn({
            let c = c.clone();
            let p = p.clone();
            let stop = stop.clone();
            async move { claude_process::run(&c, p, tx, stop).await }
        });
        tokio::time::timeout(Duration::from_secs(8), async {
            while let Some(event) = rx.recv().await {
                if event["type"] == "chat.delivered" {
                    assert_eq!(event["messageId"], "original");
                    stop.cancel();
                }
            }
        })
        .await
        .unwrap();
        assert!(first.await.unwrap().is_err());
        assert!(!root.path().join("result.claude-receipt.json").exists());

        p["sessionId"] = RESUMED_SESSION.into();
        let (tx, mut rx) = mpsc::channel(64);
        tokio::time::timeout(
            Duration::from_secs(8),
            claude_process::run(&c, p, tx, CancellationToken::new()),
        )
        .await
        .expect("replayed UUID must not leave the continuation waiting")
        .unwrap();
        let mut completed = false;
        while let Some(event) = rx.recv().await {
            if event["type"] == "chat.delivered" {
                assert_eq!(event["messageId"], "original");
            }
            completed |= event["type"] == "turn.completed";
        }
        assert!(completed);
        let inputs = std::fs::read_to_string(c.home.join(".claude/user-messages.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[0]["uuid"], "original");
        assert_ne!(inputs[1]["uuid"], inputs[0]["uuid"]);
        let receipt: Value = serde_json::from_slice(
            &std::fs::read(root.path().join("result.claude-receipt.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(receipt["messageId"], "original");
        assert_eq!(receipt["delivered"], json!(["original"]));
    }
}

#[tokio::test]
async fn reasoning_before_text_keeps_one_message_per_block() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let (result, events) = run_to_end(&c, plan(&root, "Inspect fixture:thinking")).await;
    result.unwrap();
    let ids = |kind: &str| {
        events
            .iter()
            .filter(|e| e["item"]["type"] == kind)
            .map(|e| e["item"]["id"].as_str().unwrap().to_owned())
            .collect::<BTreeSet<_>>()
    };
    // Streamed deltas and the per-block assistant events must describe the same items.
    let texts = ids("agent_message");
    let reasoning = ids("reasoning");
    assert_eq!(texts.len(), 1, "{events:#?}");
    assert_eq!(reasoning.len(), 1, "{events:#?}");
    assert!(texts.is_disjoint(&reasoning));
    let thoughts: Vec<_> = events
        .iter()
        .filter(|e| e["item"]["type"] == "reasoning")
        .map(|e| (text(e, "type"), text(&e["item"], "text")))
        .collect();
    assert_eq!(
        thoughts,
        [
            ("item.started", ""),
            ("item.updated", "Fixture"),
            ("item.updated", "Fixture reasoning"),
            ("item.completed", "Fixture reasoning"),
        ]
    );
    assert!(events.iter().any(|e| e["type"] == "item.completed"
        && e["item"]["type"] == "agent_message"
        && e["item"]["text"] == "Claude fixture completed"));
}

#[tokio::test]
async fn native_questions_are_denied_with_the_common_tool_instructions() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let (result, events) = run_to_end(&c, plan(&root, "fixture:question")).await;
    result.unwrap();
    assert!(completes(&events));
    assert!(!events.iter().any(|event| event["type"] == "chat.question"));
    let response: Value = serde_json::from_slice(
        &std::fs::read(root.path().join("home/.claude/question-response.json")).unwrap(),
    )
    .unwrap();
    let decision = &response["response"]["response"];
    assert_eq!(decision["behavior"], "deny");
    assert!(text(decision, "message").contains("cairn_workspace.ask_questions"));
    assert!(decision["updatedInput"].is_null());
}

const UNCERTAIN: &str = "The native continuation may already have reached the agent. Check its partial output and send a new message to continue.";

#[tokio::test]
async fn a_reconciled_native_turn_never_repeats_its_steering() {
    const FIRST: &str = "b3a1c0de-5f0e-4b7e-9d55-0d6f7a1b2c3d";
    const SECOND: &str = "c4b2d1ef-6a1f-4c8f-8e66-1e7a8b2c3d4e";
    let steering = |id: &str| json!({ "id": id, "text": format!("Push {id}"), "attachments": [] });
    for case in ["saved", "missing", "foreign"] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        let mut p = plan(&root, "fixture:hang fixture:echo private wait result");
        p["backend"] = "native".into();
        p["sessionId"] = RESUMED_SESSION.into();
        // The manager lost every acknowledgement, so the inbox keeps each message. The
        // second attempt is a reconciliation that stops after its own steering.
        let mut inbox = Vec::new();
        for sent in [FIRST, SECOND] {
            inbox.push(steering(sent));
            let stop = CancellationToken::new();
            let (tx, mut rx) = mpsc::channel(64);
            let attempt = tokio::spawn({
                let (c, p, stop) = (c.clone(), p.clone(), stop.clone());
                async move { claude_process::run(&c, p, tx, stop).await }
            });
            tokio::time::timeout(Duration::from_secs(8), async {
                while let Some(event) = rx.recv().await {
                    if event["type"] != "chat.delivered" {
                        continue;
                    }
                    if event["messageId"] == "original" {
                        std::fs::write(
                            root.path().join("inbox/messages.json"),
                            json!(inbox).to_string(),
                        )
                        .unwrap();
                    } else if event["messageId"] == sent {
                        stop.cancel();
                    }
                }
            })
            .await
            .unwrap();
            assert!(attempt.await.unwrap().is_err());
            p["reconcileNativeInput"] = true.into();
            p["execution"]["recovery"] = true.into();
            p["nativeHistoryPrompt"] = "fixture:hang fixture:echo Continue.".into();
        }

        let transcript = c
            .home
            .join(".claude/projects/fixture")
            .join(format!("{RESUMED_SESSION}.jsonl"));
        let content = std::fs::read_to_string(&transcript).unwrap();
        let mut entries = content
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(entries.len(), 4);
        match case {
            "missing" => drop(entries.pop()),
            "foreign" => entries[1]["sessionId"] = "other".into(),
            _ => {}
        }
        let content = entries.iter().map(|entry| format!("{entry}\n"));
        std::fs::write(&transcript, content.collect::<String>()).unwrap();

        p["nativeHistoryPrompt"] = "Continue the interrupted conversation.".into();
        let (result, events) =
            tokio::time::timeout(Duration::from_secs(8), run_to_end(&c, p.clone()))
                .await
                .unwrap();
        let inputs = std::fs::read_to_string(c.home.join(".claude/inputs.jsonl")).unwrap();
        for sent in [FIRST, SECOND] {
            let text = format!("Push {sent}");
            assert_eq!(inputs.matches(&text).count(), 1, "{case}");
        }
        if case != "saved" {
            assert_eq!(result.unwrap_err().message, UNCERTAIN, "{case}");
            assert!(events.is_empty(), "{case}: {events:?}");
            continue;
        }
        result.unwrap();
        assert!(completes(&events));
        let delivered = events
            .iter()
            .filter(|event| event["type"] == "chat.delivered")
            .map(|event| event["messageId"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(delivered, ["original", FIRST, SECOND]);
    }
}

#[tokio::test]
async fn a_dispatched_native_input_continues_only_from_its_saved_transcript_entry() {
    let transcript = |c: &Config| {
        c.home
            .join(".claude/projects/fixture")
            .join(format!("{RESUMED_SESSION}.jsonl"))
    };
    let edit = |path: std::path::PathBuf, change: fn(&mut Value)| {
        let content = std::fs::read_to_string(&path).unwrap();
        let mut entry = serde_json::from_str::<Value>(content.trim()).unwrap();
        change(&mut entry);
        std::fs::write(&path, format!("{entry}\n")).unwrap();
    };
    for case in [
        "saved",
        "other message",
        "other session",
        "no submission",
        "no transcript",
        "torn transcript",
        "other entry",
        "subagent entry",
        "foreign entry",
        "quoted entry",
        "no prompt",
    ] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        let submission = root.path().join("result.claude-submission.json");
        let mut p = plan(&root, "fixture:hang fixture:echo private wait result");
        p["backend"] = "native".into();
        p["sessionId"] = RESUMED_SESSION.into();
        let stop = CancellationToken::new();
        let (tx, mut rx) = mpsc::channel(64);
        let first = tokio::spawn({
            let (c, p, stop) = (c.clone(), p.clone(), stop.clone());
            async move { claude_process::run(&c, p, tx, stop).await }
        });
        tokio::time::timeout(Duration::from_secs(8), async {
            while let Some(event) = rx.recv().await {
                if event["type"] == "chat.delivered" {
                    stop.cancel();
                }
            }
        })
        .await
        .unwrap();
        assert!(first.await.unwrap().is_err());

        p["reconcileNativeInput"] = true.into();
        p["execution"]["recovery"] = true.into();
        p["nativeHistoryPrompt"] = "Continue the interrupted conversation.".into();
        match case {
            "saved" => {}
            "other message" => p["execution"]["messageId"] = "another".into(),
            "other session" => edit(submission.clone(), |saved| {
                saved["sessionId"] = "7be6ad0c-ff2f-4a68-93c1-2f0a4aef9ef5".into();
            }),
            "no submission" => std::fs::remove_file(&submission).unwrap(),
            "no transcript" => std::fs::remove_file(transcript(&c)).unwrap(),
            "torn transcript" => {
                let content = std::fs::read(transcript(&c)).unwrap();
                std::fs::write(transcript(&c), &content[..content.len() - 3]).unwrap();
            }
            "other entry" => edit(transcript(&c), |entry| entry["type"] = "attachment".into()),
            "subagent entry" => edit(transcript(&c), |entry| entry["isSidechain"] = true.into()),
            "foreign entry" => edit(transcript(&c), |entry| entry["sessionId"] = "other".into()),
            "quoted entry" => edit(transcript(&c), |entry| {
                let wire = entry["uuid"].take();
                entry["uuid"] = "another".into();
                entry["message"]["content"][0]["text"] = wire;
            }),
            "no prompt" => p["nativeHistoryPrompt"] = "".into(),
            _ => unreachable!(),
        }

        let inputs = || {
            std::fs::read_to_string(c.home.join(".claude/inputs.jsonl"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        };
        // A second lost attempt still proves the original input, never its own prompt.
        for attempt in 1..=2 {
            let saved = std::fs::read(&submission).ok();
            let (result, events) =
                tokio::time::timeout(Duration::from_secs(8), run_to_end(&c, p.clone()))
                    .await
                    .unwrap();
            if case != "saved" {
                assert_eq!(result.unwrap_err().message, UNCERTAIN, "{case}");
                assert!(events.is_empty(), "{case}: {events:?}");
                assert_eq!(inputs().len(), 1, "{case}");
                break;
            }
            result.unwrap();
            assert!(completes(&events));
            assert!(
                events
                    .iter()
                    .any(|event| event["type"] == "chat.delivered"
                        && event["messageId"] == "original")
            );
            assert_eq!(std::fs::read(&submission).ok(), saved);
            let inputs = inputs();
            assert_eq!(inputs.len(), attempt + 1);
            assert_eq!(
                inputs[attempt]["message"]["content"],
                json!([{ "type": "text", "text": "Continue the interrupted conversation." }])
            );
            assert_ne!(inputs[attempt]["uuid"], inputs[0]["uuid"]);
            // The completed reply was saved but the manager never recorded it.
            let receipt = root.path().join("result.claude-receipt.json");
            let (replayed, events) = run_to_end(&c, p.clone()).await;
            replayed.unwrap();
            assert!(completes(&events));
            std::fs::remove_file(receipt).unwrap();
        }
    }
}

#[tokio::test]
async fn planned_native_pause_drains_a_buffered_claude_result() {
    let root = TempDir::new().unwrap();
    let config = setup(&root);
    let mut input = plan(&root, "fixture:queued-result");
    input["backend"] = "native".into();
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    // Backpressure keeps the adapter behind its terminal frame until Stop.
    let (tx, mut rx) = mpsc::channel(1);
    let task = tokio::spawn(async move { claude_process::run(&config, input, tx, stop).await });
    tokio::time::timeout(Duration::from_secs(10), async {
        while !root.path().join("queued-result").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    cancel.cancel();
    let mut completed = false;
    while let Some(event) = rx.recv().await {
        completed |= event["type"] == "turn.completed";
    }
    task.await.unwrap().unwrap();
    assert!(completed);
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Already finished"
    );
}

#[tokio::test]
async fn cancellation_and_provider_errors_do_not_complete_the_turn() {
    for prompt in ["fixture:hang", "fixture:fail", "fixture:background"] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        let p = plan(&root, prompt);
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let (tx, mut rx) = mpsc::channel(64);
        let task = tokio::spawn(async move { claude_process::run(&c, p, tx, stop).await });
        let timer = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            timer.cancel();
        });
        while let Some(e) = rx.recv().await {
            assert_ne!(e["type"], "turn.completed");
        }
        assert!(task.await.unwrap().is_err());
        assert!(!root.path().join("result.md").exists());
    }
}

#[test]
fn explicit_provider_and_sandbox_arguments_preserve_boundaries() {
    assert!(Provider::of_agent(&json!({})).is_err());
    assert!(
        claude::validate_agent(&json!({ "provider": "claude", "reasoning": "ultra" })).is_err()
    );
    let root = TempDir::new().unwrap();
    let mut p = plan(&root, "test");
    p["sandbox"] = "workspace-write".into();
    let a = claude_process::args(&p, &root.path().join("instructions.txt"));
    assert!(!a.contains(&"--dangerously-skip-permissions".into()));
    assert!(a.iter().any(|s| s.contains("failIfUnavailable")));
    assert!(a.contains(&"--strict-mcp-config".into()));
}

#[tokio::test]
async fn selected_claude_command_mcp_tools_filter_the_live_catalogue_and_calls() {
    verify_stdio_tool_selection(false).await;
    verify_stdio_tool_selection(true).await;
}

async fn verify_stdio_tool_selection(use_sockets: bool) {
    use std::{
        os::{fd::OwnedFd, unix::net::UnixStream as StdUnixStream},
        process::Stdio,
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
        net::UnixStream,
    };

    let root = TempDir::new().unwrap();
    let selection = root.path().join("tools.json");
    std::fs::write(&selection, r#"["read"]"#).unwrap();
    let fixture = r#"
        const readline = require('node:readline')
        const requests = readline.createInterface({ input: process.stdin })
        requests.on('line', line => {
          const request = JSON.parse(line)
          const result = request.method === 'tools/list'
            ? { tools: [{ name: 'read' }, { name: 'new_write' }], nextCursor: 'page-2' }
            : { content: [{ type: 'text', text: request.params.large ? 'x'.repeat(2_000_001) : request.params.name }] }
          process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: request.id, result }) + '\n')
        })
    "#;
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cairn"));
    command
        .arg("mcp-stdio-allowlist")
        .arg(&selection)
        .args(["node", "--eval", fixture])
        .kill_on_drop(true);
    let sockets = if use_sockets {
        let (input, child_input) = StdUnixStream::pair().unwrap();
        let (output, child_output) = StdUnixStream::pair().unwrap();
        input.set_nonblocking(true).unwrap();
        output.set_nonblocking(true).unwrap();
        command
            .stdin(Stdio::from(OwnedFd::from(child_input)))
            .stdout(Stdio::from(OwnedFd::from(child_output)));
        Some((input, output))
    } else {
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        None
    };
    let mut child = command.spawn().unwrap();
    drop(command);
    let (mut input, output): (Box<dyn AsyncWrite + Unpin>, Box<dyn AsyncRead + Unpin>) =
        if let Some((input, output)) = sockets {
            (
                Box::new(UnixStream::from_std(input).unwrap()),
                Box::new(UnixStream::from_std(output).unwrap()),
            )
        } else {
            (
                Box::new(child.stdin.take().unwrap()),
                Box::new(child.stdout.take().unwrap()),
            )
        };
    let mut output = BufReader::new(output).lines();
    for (request, expected) in [
        (
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "id": 1, "result": { "tools": [{ "name": "read" }], "nextCursor": "page-2" } }),
        ),
        (
            json!({ "jsonrpc": "2.0", "id": "future", "method": "tools/call", "params": { "name": "new_write" } }),
            json!({ "jsonrpc": "2.0", "id": "future", "error": { "code": -32602, "message": "This MCP tool is not enabled." } }),
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "read" } }),
            json!({ "jsonrpc": "2.0", "id": 2, "result": { "content": [{ "type": "text", "text": "read" }] } }),
        ),
    ] {
        input
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let line = tokio::time::timeout(Duration::from_secs(5), output.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), expected);
    }
    let large = json!({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": { "name": "read", "large": true },
    });
    input
        .write_all(format!("{large}\n").as_bytes())
        .await
        .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(5), output.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let response: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(
        response["result"]["content"][0]["text"]
            .as_str()
            .map(str::len),
        Some(2_000_001)
    );
    input.shutdown().await.unwrap();
    drop(input);
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.success());
}

fn plan_turn(root: &TempDir) -> Value {
    let mut p = plan(root, "fixture:plan-turn");
    // Chat plans make every plan turn read-only, including YOLO agents' turns.
    p["planning"] = true.into();
    p["sandbox"] = "read-only".into();
    p["claudePlanTools"] = json!(["mcp__cairn_fixture__search", "mcp__cairn_workspace__*"]);
    p
}

#[test]
fn plan_turn_arguments_use_plan_mode_a_networkless_sandbox_and_deny_workspace_edits() {
    let root = TempDir::new().unwrap();
    let a = claude_process::args(&plan_turn(&root), &root.path().join("instructions.txt"));
    let mode = a.iter().position(|arg| arg == "--permission-mode").unwrap();
    assert_eq!(a[mode + 1], "plan");
    assert!(!a.contains(&"--dangerously-skip-permissions".into()));

    let settings = a.iter().position(|arg| arg == "--settings").unwrap();
    let settings: Value = serde_json::from_str(&a[settings + 1]).unwrap();
    assert_eq!(settings["sandbox"]["enabled"], true);
    assert_eq!(settings["sandbox"]["failIfUnavailable"], true);
    assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], false);
    assert_eq!(settings["sandbox"]["network"]["allowedDomains"], json!([]));
    // No command widens the allowlist, and Cairn's callback decides rather than Claude
    // Code's auto-mode classifier.
    assert_eq!(settings["sandbox"]["network"]["strictAllowlist"], true);
    assert_eq!(settings["useAutoModeDuringPlan"], false);
    assert_eq!(settings["permissions"]["disableAutoMode"], "disable");
    assert_eq!(
        settings["sandbox"]["filesystem"]["denyWrite"],
        json!([root.path()])
    );

    let denied = a.iter().position(|arg| arg == "--disallowedTools").unwrap();
    let denied = a[denied + 1].split(',').collect::<Vec<_>>();
    let rule = format!("Edit(/{}/**)", root.path().display());
    // Questions use Cairn's own tool, in plan turns as elsewhere.
    assert_eq!(denied, vec!["AskUserQuestion", rule.as_str()]);

    // Outside plan turns, YOLO keeps its existing arguments.
    let a = claude_process::args(&plan(&root, "test"), &root.path().join("instructions.txt"));
    assert!(a.contains(&"--dangerously-skip-permissions".into()));
    assert!(!a.iter().any(|arg| arg.contains("allowedDomains")));
    let mut writing = plan(&root, "test");
    writing["sandbox"] = "workspace-write".into();
    let a = claude_process::args(&writing, &root.path().join("instructions.txt"));
    let settings = a.iter().position(|arg| arg == "--settings").unwrap();
    let settings: Value = serde_json::from_str(&a[settings + 1]).unwrap();
    assert!(
        settings["sandbox"]["network"]
            .get("strictAllowlist")
            .is_none()
    );
    assert!(settings.get("useAutoModeDuringPlan").is_none());
}

#[tokio::test]
async fn only_a_cairn_plan_turn_shows_exit_plan_mode_as_a_proposed_plan() {
    // Claude Code's own plan mode, in an ordinary turn, may implement right after
    // ExitPlanMode: the call is not a proposal nothing has acted on.
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let (result, events) = run_to_end(&c, plan(&root, "fixture:plan-turn")).await;
    result.unwrap();
    assert!(completes(&events));
    assert!(
        !events
            .iter()
            .any(|event| event["item"]["type"] == "proposed_plan"),
        "{events:?}"
    );
    assert!(events.iter().any(|event| {
        event["item"]["type"] == "mcp_tool_call" && event["item"]["tool"] == "ExitPlanMode"
    }));
    // Ordinary permissions are unchanged: the callback still allows leaving plan mode.
    let responses = std::fs::read_to_string(c.home.join(".claude/plan-responses.jsonl")).unwrap();
    let exit = responses
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|response| response["id"] == "exit-plan")
        .unwrap();
    assert_eq!(exit["behavior"], "allow");
}

#[tokio::test]
async fn a_clarification_delivered_before_exit_plan_result_belongs_to_the_completed_proposal() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let mut p = plan_turn(&root);
    p["execution"]["messageId"] = "request-a".into();
    p["execution"]["text"] = "fixture:plan-proposal-before-steering".into();
    let (tx, mut rx) = mpsc::channel(64);
    let task =
        tokio::spawn(async move { claude_process::run(&c, p, tx, CancellationToken::new()).await });

    let events = tokio::time::timeout(Duration::from_secs(15), async {
        let mut events = Vec::new();
        let mut steering_sent = false;
        while let Some(event) = rx.recv().await {
            if event["type"] == "item.started"
                && event["item"]["type"] == "proposed_plan"
                && !steering_sent
            {
                // Hold ExitPlanMode's result until the adapter consumes this later
                // clarification, reproducing the delivery/result interleaving.
                deliver(
                    &root,
                    &json!([{
                        "id": "request-b",
                        "text": "Clarify the proposed approach",
                        "attachments": [],
                        "plan": true,
                    }]),
                );
                steering_sent = true;
            }
            let completed = event["type"] == "turn.completed";
            events.push(event);
            if completed {
                break;
            }
        }
        (events, steering_sent)
    })
    .await
    .expect("Claude fixture should finish the interleaved Plan turn");
    let (events, steering_sent) = events;
    task.await.unwrap().unwrap();
    assert!(steering_sent, "{events:?}");

    let started = events
        .iter()
        .find(|event| event["type"] == "item.started" && event["item"]["type"] == "proposed_plan")
        .unwrap();
    assert_eq!(started["item"]["request_id"], "request-a");
    let delivered = events
        .iter()
        .position(|event| event["type"] == "chat.delivered" && event["messageId"] == "request-b")
        .unwrap();
    let completed = events
        .iter()
        .position(|event| {
            event["type"] == "item.completed" && event["item"]["type"] == "proposed_plan"
        })
        .unwrap();
    assert!(delivered < completed, "{events:?}");
    assert_eq!(events[completed]["item"]["request_id"], "request-b");
}

#[tokio::test]
async fn plan_turns_deny_writes_effects_and_leaving_plan_mode() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let (result, events) = run_to_end(&c, plan_turn(&root)).await;
    result.unwrap();
    assert!(completes(&events));

    let responses = std::fs::read_to_string(c.home.join(".claude/plan-responses.jsonl")).unwrap();
    let decisions = responses
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .map(|response| (response["id"].as_str().unwrap().to_owned(), response))
        .collect::<std::collections::HashMap<_, _>>();
    for allowed in [
        "plan-file",
        "sandboxed-shell",
        "read",
        "read-only-mcp",
        "gateway-mcp",
    ] {
        assert_eq!(decisions[allowed]["behavior"], "allow", "{allowed}");
    }
    for denied in [
        "workspace-write",
        "workspace-edit",
        "notebook-edit",
        "home-write",
        "escaping-plan-file",
        "unsandboxed-shell",
        "widening-shell",
        "excluded-mcp",
        "scheduler",
        "exit-plan",
        "exit-without-plan",
    ] {
        assert_eq!(decisions[denied]["behavior"], "deny", "{denied}");
    }
    let exit = decisions["exit-plan"]["message"].as_str().unwrap();
    assert!(exit.contains("plan was shown to the user"), "{exit}");
    // Without a plan file there is nothing to show: Claude is told so, and no empty
    // proposal appears.
    let missing = decisions["exit-without-plan"]["message"].as_str().unwrap();
    assert!(missing.contains("No plan reached the user"), "{missing}");
    assert!(
        decisions["workspace-write"]["message"]
            .as_str()
            .unwrap()
            .contains("plan turn")
    );

    let proposed = events
        .iter()
        .filter(|event| event["item"]["type"] == "proposed_plan")
        .collect::<Vec<_>>();
    assert_eq!(proposed.len(), 2);
    assert_eq!(proposed[1]["type"], "item.completed");
    assert_eq!(proposed[1]["item"]["status"], "completed");
    assert_eq!(
        proposed[1]["item"]["text"],
        "1. Change main.rs\n2. Run the tests"
    );
    assert!(proposed[1]["item"].get("result").is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn plan_turn_rejects_a_symlinked_plan_directory() {
    use std::os::unix::fs::symlink;

    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let plans = c.home.join(".claude/plans");
    symlink(root.path(), &plans).unwrap();

    let (result, events) = run_to_end(&c, plan_turn(&root)).await;
    result.unwrap();
    assert!(completes(&events));

    let responses = std::fs::read_to_string(c.home.join(".claude/plan-responses.jsonl")).unwrap();
    let plan_write = responses
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|response| response["id"] == "plan-file")
        .unwrap();
    assert_eq!(plan_write["behavior"], "deny");
}

#[tokio::test]
async fn completed_plan_receipt_replays_the_proposal_without_starting_another_turn() {
    let root = TempDir::new().unwrap();
    let mut c = setup(&root);
    let p = plan_turn(&root);
    let (result, events) = run_to_end(&c, p.clone()).await;
    result.unwrap();
    let completed: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "item.completed" && event["item"]["type"] == "proposed_plan"
        })
        .map(|event| event["item"].clone())
        .collect();
    assert_eq!(completed.len(), 1);

    // Model output was buffered when the controller stopped: replay starts with no
    // durable proposal event or output file, only the adapter's completion receipt.
    std::fs::remove_file(root.path().join("result.md")).unwrap();
    c.claude_bin = "/nonexistent-claude-for-receipt".into();
    // A later clarification was delivered after the proposal, before the receipt was saved.
    let receipt_path = root.path().join("result.claude-receipt.json");
    let mut receipt: Value =
        serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
    receipt["delivered"]
        .as_array_mut()
        .unwrap()
        .push(json!("later-clarification"));
    std::fs::write(&receipt_path, receipt.to_string()).unwrap();
    let (result, replayed) = run_to_end(&c, p).await;
    result.unwrap();
    assert!(completes(&replayed));
    let proposals: Vec<_> = replayed
        .iter()
        .filter(|event| {
            event["type"] == "item.completed" && event["item"]["type"] == "proposed_plan"
        })
        .map(|event| event["item"].clone())
        .collect();
    assert_eq!(proposals, completed);
    assert_eq!(proposals[0]["request_id"], "original");
    assert!(
        replayed
            .iter()
            .any(|event| event["type"] == "chat.delivered"
                && event["messageId"] == "later-clarification")
    );
    let invocations = std::fs::read_to_string(c.home.join(".claude/invocations.jsonl")).unwrap();
    assert_eq!(invocations.lines().count(), 1);
}

#[tokio::test]
async fn completed_plan_receipt_preserves_unbound_proposals_and_subagent_parentage() {
    for clarified in [false, true] {
        let root = TempDir::new().unwrap();
        let mut c = setup(&root);
        c.claude_bin = "/nonexistent-claude-for-receipt".into();
        let proposals = json!([
            {
                "id": "root-proposal",
                "type": "proposed_plan",
                "text": "The root approach",
                "status": "completed",
            },
            {
                "id": "child-proposal",
                "parent_id": "delegated-actor",
                "type": "proposed_plan",
                "text": "The child approach stays with its actor",
                "status": "completed",
            },
        ]);
        let receipt = json!({
            "messageId": "original",
            "delivered": if clarified { json!(["original", "later-clarification"]) } else { json!(["original"]) },
            "text": "Waiting for approval",
            "itemId": "final-reply",
            "proposals": proposals,
        });
        std::fs::write(
            root.path().join("result.claude-receipt.json"),
            receipt.to_string(),
        )
        .unwrap();

        let (result, replayed) = run_to_end(&c, plan_turn(&root)).await;
        result.unwrap();
        assert!(completes(&replayed));
        let actual: Vec<_> = replayed
            .iter()
            .filter(|event| event["item"]["type"] == "proposed_plan")
            .map(|event| event["item"].clone())
            .collect();
        assert_eq!(json!(actual), proposals);
        assert!(!c.home.join(".claude/invocations.jsonl").exists());
        assert_eq!(
            std::fs::read_to_string(root.path().join("result.md")).unwrap(),
            "Waiting for approval"
        );
    }
}

#[tokio::test]
async fn completed_plan_receipt_replays_the_proposal_without_another_native_turn() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let mut p = plan_turn(&root);
    p["execution"]["text"] = "fixture:plan-turn fixture:receipt-child".into();
    let (result, original) = run_to_end(&c, p.clone()).await;
    result.unwrap();
    let proposals = |events: Vec<Value>| {
        events
            .into_iter()
            .filter(|event| {
                event["type"] == "item.completed" && event["item"]["type"] == "proposed_plan"
            })
            .collect::<Vec<_>>()
    };
    let expected = proposals(original);
    assert_eq!(expected.len(), 2);
    assert_eq!(expected[0]["item"]["parent_id"], "child-agent");
    assert!(expected[1]["item"]["parent_id"].is_null());
    for event in &expected {
        assert_eq!(event["item"]["request_id"], "original");
    }
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        ""
    );
    // Only the receipt survives: this new receiver has no earlier proposal events.
    let (result, recovered) = run_to_end(&c, p).await;
    result.unwrap();
    assert!(completes(&recovered));
    assert_eq!(proposals(recovered), expected);
    let calls = std::fs::read_to_string(c.home.join(".claude/invocations.jsonl")).unwrap();
    assert_eq!(calls.lines().count(), 1);
}

#[tokio::test]
async fn disk_notice_reaches_engine_without_user_receipts_including_replay() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let input = plan(&root, "fixture:slow");
    std::fs::write(
        root.path().join("inbox/disk-notice.json"),
        json!({ "id": "disk-notice", "operationalNotice": true,
            "text": "fixture:slow Runtime disk pressure" })
        .to_string(),
    )
    .unwrap();
    let (result, events) = run_to_end(&c, input.clone()).await;
    result.unwrap();
    assert!(completes(&events));
    let inputs = std::fs::read_to_string(c.home.join(".claude/user-messages.jsonl")).unwrap();
    assert!(inputs.contains("Runtime disk pressure"));
    for round in [events, run_to_end(&c, input).await.1] {
        assert!(
            !round
                .iter()
                .any(|event| event["type"] == "chat.delivered"
                    && event["messageId"] == "disk-notice")
        );
        assert!(
            round
                .iter()
                .any(|event| event["type"] == "chat.delivered" && event["messageId"] == "original")
        );
    }
}

#[tokio::test]
async fn steering_waits_for_both_responses_and_acknowledges_each_message() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let p = plan(&root, "fixture:slow");
    let (tx, mut rx) = mpsc::channel(64);
    let task =
        tokio::spawn(async move { claude_process::run(&c, p, tx, CancellationToken::new()).await });
    let mut delivered = Vec::new();
    let mut responses = 0;
    tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(event) = rx.recv().await {
            if event["type"] == "chat.delivered" {
                delivered.push(event["messageId"].clone());
                if event["messageId"] == "original" {
                    deliver(
                        &root,
                        &json!([{
                            "id": "steering",
                            "text": "fixture:slow additional instruction",
                            "attachments": [],
                        }]),
                    );
                }
            }
            if event["type"] == "item.completed" && event["item"]["type"] == "agent_message" {
                responses += 1;
            }
            if event["type"] == "turn.completed" {
                assert_eq!(responses, 2);
            }
        }
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();
    assert_eq!(delivered, vec![json!("original"), json!("steering")]);
    let receipt: Value = serde_json::from_slice(
        &std::fs::read(root.path().join("result.claude-receipt.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(receipt["delivered"], json!(["original", "steering"]));
}

#[tokio::test]
async fn plan_requests_only_join_a_plan_turn() {
    for planning in [false, true] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        // Left in the inbox for an earlier turn, or claimed before the turn changed.
        deliver(
            &root,
            &json!([
                { "id": "plan-request", "text": "fixture:slow plan it", "attachments": [], "plan": true },
                { "id": "ordinary", "text": "fixture:slow keep going", "attachments": [] },
            ]),
        );
        let mut p = plan(&root, "fixture:slow");
        if planning {
            p["planning"] = true.into();
            p["sandbox"] = "read-only".into();
        }
        let (result, events) = tokio::time::timeout(Duration::from_secs(15), run_to_end(&c, p))
            .await
            .unwrap();
        result.unwrap();
        let delivered = events
            .iter()
            .filter(|event| event["type"] == "chat.delivered")
            .map(|event| event["messageId"].clone())
            .collect::<Vec<_>>();
        assert!(delivered.contains(&json!("ordinary")), "{delivered:?}");
        // A turn that can change files never receives the plan request.
        assert_eq!(
            delivered.contains(&json!("plan-request")),
            planning,
            "{delivered:?}"
        );
        let inputs = std::fs::read_to_string(c.home.join(".claude/user-messages.jsonl")).unwrap();
        assert_eq!(inputs.contains("plan it"), planning);
    }
}

fn side_question(id: &str, text: &str) -> Value {
    json!({ "id": format!("side-question:{id}"), "sideQuestion": { "id": id, "text": text } })
}

#[cfg(target_os = "linux")]
async fn main_result_through_full_side_control(withdrawals: bool) {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let home = c.home.join(".claude");
    let prompt = if withdrawals {
        "fixture:side-block-after-asks"
    } else {
        "fixture:side-block-control"
    };
    let p = plan(&root, prompt);
    // Force observation before the inbox loop can retire its whole side batch.
    let (tx, mut rx) = mpsc::channel(1);
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let task = tokio::spawn(async move { claude_process::run(&c, p, tx, stop).await });
    let id = |index| format!("a1b2c3d4-0000-4000-8000-{index:012}");
    let mut events = Vec::new();
    let mut dispatched = false;
    let mut observed_while_frozen = false;
    let result = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = rx.recv().await {
            let message = event["type"] == "item.completed";
            let text = text(&event["item"], "text");
            if message && text == "Fixture ready for side controls" {
                let asks = (1..=3)
                    .map(|index| side_question(&id(index), "fixture:side-fill-control"))
                    .collect::<Vec<_>>();
                deliver(&root, &json!(asks));
            }
            if message && text == "Fixture control pipe full" {
                assert!(
                    std::fs::read_to_string(home.join("control-pipe-full"))
                        .unwrap()
                        .parse::<usize>()
                        .unwrap()
                        > 0
                );
                let mut entries = if withdrawals {
                    vec![side_question(&id(4), "Why?"), side_question(&id(5), "Why?")]
                } else {
                    (1..=5)
                        .map(|index| side_question(&id(index), "Why?"))
                        .collect()
                };
                if withdrawals {
                    for index in 1..=3 {
                        entries.push(json!({
                            "id": format!("withdraw-side-question:{}", id(index)),
                            "sideQuestionId": id(index),
                            "sideQuestionCancelled": true,
                        }));
                    }
                }
                deliver(&root, &json!(entries));
                dispatched = true;
            }
            let first_blocked_send = dispatched && event["type"] == "chat.side.failed";
            events.push(event);
            if first_blocked_send && !home.join("release-main-result").exists() {
                // The one-slot event channel keeps later side writes behind this
                // observer. Freeze their deadlines, then release the real result
                // through a separate channel while the control pipe stays full.
                tokio::time::pause();
                let frozen = tokio::time::Instant::now();
                std::fs::write(home.join("release-main-result"), "ready").unwrap();
                let limit = std::time::Instant::now() + Duration::from_secs(5);
                while std::time::Instant::now() < limit {
                    if let Ok(next) = rx.try_recv() {
                        observed_while_frozen = next["type"] == "turn.completed";
                        events.push(next);
                        if observed_while_frozen {
                            break;
                        }
                    }
                    // Keep the test runnable so Tokio cannot auto-advance the
                    // frozen control deadlines while actual process I/O runs.
                    tokio::task::yield_now().await;
                }
                assert_eq!(tokio::time::Instant::now(), frozen);
                tokio::time::resume();
            }
        }
    })
    .await;
    cancel.cancel();
    let adapter = task.await.unwrap();
    assert!(
        result.is_ok(),
        "Full-pipe fixture timed out: dispatched={dispatched}, events={events:?}"
    );
    adapter.unwrap();
    assert!(dispatched);
    assert!(events.iter().any(|event| event["type"] == "turn.completed"));
    assert!(
        observed_while_frozen,
        "A ready main result must not await side-control deadlines"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn side_control_dispatch_does_not_hold_main_result_for_pending_asks() {
    main_result_through_full_side_control(false).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn side_control_dispatch_does_not_hold_main_result_for_withdrawals() {
    main_result_through_full_side_control(true).await;
}

/// Runs `prompt`, delivering `inbox` once the adapter announces side questions, and
/// returns every event.
async fn with_side_questions(
    prompt: &str,
    inbox: impl Fn(&TempDir, &Value),
) -> (TempDir, Config, Vec<Value>) {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let p = plan(&root, prompt);
    let (tx, mut rx) = mpsc::channel(64);
    let config = c.clone();
    let task =
        tokio::spawn(
            async move { claude_process::run(&config, p, tx, CancellationToken::new()).await },
        );
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = rx.recv().await {
            inbox(&root, &event);
            events.push(event);
        }
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();
    (root, c, events)
}

fn position(events: &[Value], kind: &str) -> usize {
    events
        .iter()
        .position(|event| event["type"] == kind)
        .unwrap_or_else(|| panic!("missing {kind}"))
}

#[tokio::test]
async fn a_side_question_is_answered_natively_while_the_turn_continues() {
    let (_root, c, events) = with_side_questions("fixture:slow", |root, event| {
        if event["type"] == "chat.side.available" {
            deliver(
                root,
                &json!([side_question(
                    "a1b2c3d4-0000-4000-8000-000000000001",
                    "Why this order?"
                )]),
            );
        }
    })
    .await;

    let answered = position(&events, "chat.side.answered");
    assert!(answered < position(&events, "turn.completed"));
    assert_eq!(
        events[answered]["sideQuestionId"],
        "a1b2c3d4-0000-4000-8000-000000000001"
    );
    assert_eq!(events[answered]["text"], "Side answer: Why this order?");

    // The question reached Claude as a control request, never as a user message.
    let home = c.home.join(".claude");
    let asked = std::fs::read_to_string(home.join("side-questions.jsonl")).unwrap();
    assert!(asked.contains("\"subtype\":\"side_question\""));
    let inputs = std::fs::read_to_string(home.join("inputs.jsonl")).unwrap();
    assert_eq!(inputs.lines().count(), 1);
    assert!(!inputs.contains("Why this order?"));
    // The reply is the main turn's own answer, not the side answer.
    let reply = events
        .iter()
        .rfind(|event| {
            event["type"] == "item.completed" && event["item"]["type"] == "agent_message"
        })
        .unwrap();
    assert_eq!(reply["item"]["text"], "Claude fixture completed");
}

#[tokio::test]
async fn oversized_side_responses_are_bounded_before_worker_transport() {
    let (_root, _config, events) = with_side_questions("fixture:slow", |root, event| {
        if event["type"] == "chat.side.available" {
            deliver(
                root,
                &json!([
                    side_question(
                        "a1b2c3d4-0000-4000-8000-000000000001",
                        "fixture:side-huge-answer"
                    ),
                    side_question(
                        "a1b2c3d4-0000-4000-8000-000000000002",
                        "fixture:side-huge-error"
                    ),
                ]),
            );
        }
    })
    .await;
    let failed = events
        .iter()
        .filter(|event| event["type"] == "chat.side.failed")
        .collect::<Vec<_>>();
    assert_eq!(failed.len(), 2);
    for event in failed {
        let encoded = serde_json::to_string(event).unwrap();
        assert!(encoded.len() < 2_000_000);
        assert!(!encoded.contains("SECRET"));
        assert!(!encoded.contains(&"x".repeat(100)));
        assert!(encoded.contains("exceeded the size limit"));
    }
    assert!(
        !events
            .iter()
            .any(|event| event["type"] == "chat.side.answered")
    );
}

#[tokio::test]
async fn closed_side_control_does_not_fail_a_completed_main_turn() {
    let (root, _config, events) = with_side_questions("fixture:slow", |root, event| {
        if event["type"] == "chat.side.available" {
            deliver(
                root,
                &json!([side_question(
                    "a1b2c3d4-0000-4000-8000-000000000001",
                    "fixture:side-slow fixture:side-close-input",
                )]),
            );
        }
    })
    .await;
    assert!(position(&events, "chat.side.failed") < position(&events, "turn.completed"));
    assert!(root.path().join("result.claude-receipt.json").exists());
}

#[tokio::test]
async fn closed_control_before_side_request_does_not_fail_the_main_turn() {
    let (root, _config, events) =
        with_side_questions("fixture:slow fixture:close-before-side", |root, event| {
            if event["type"] == "chat.side.available" {
                deliver(
                    root,
                    &json!([side_question(
                        "a1b2c3d4-0000-4000-8000-000000000001",
                        "Why?"
                    )]),
                );
            }
        })
        .await;
    assert!(position(&events, "chat.side.failed") < position(&events, "turn.completed"));
    assert!(root.path().join("result.claude-receipt.json").exists());
}

#[tokio::test]
async fn side_control_frame_larger_than_pipe_atomic_limit_is_refused_whole() {
    let (root, config, events) = with_side_questions("fixture:slow", |root, event| {
        if event["type"] == "chat.side.available" {
            deliver(
                root,
                &json!([side_question(
                    "a1b2c3d4-0000-4000-8000-000000000001",
                    &"\u{1}".repeat(1000)
                )]),
            );
        }
    })
    .await;
    let failure = &events[position(&events, "chat.side.failed")];
    assert!(failure["error"].as_str().unwrap().contains("too large"));
    assert!(events.iter().any(|event| event["type"] == "turn.completed"));
    assert!(root.path().join("result.claude-receipt.json").exists());
    assert!(!config.home.join(".claude/side-questions.jsonl").exists());
}

#[tokio::test]
async fn synthetic_side_error_preserves_secret_boundaries_for_worker_redaction() {
    let (_root, _config, events) = with_side_questions("fixture:slow", |root, event| {
        if event["type"] == "chat.side.available" {
            deliver(
                root,
                &json!([side_question(
                    "a1b2c3d4-0000-4000-8000-000000000001",
                    "fixture:side-secret",
                )]),
            );
        }
    })
    .await;
    assert_eq!(
        events[position(&events, "chat.side.failed")]["error"],
        "(fixture-secret)"
    );
}

#[tokio::test]
async fn a_claude_release_not_qualified_for_side_questions_never_takes_one() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    std::fs::create_dir_all(c.home.join(".claude")).unwrap();
    std::fs::write(c.home.join(".claude/fixture-claude-2.1.280"), "").unwrap();
    let p = plan(&root, "Hello");
    let (tx, mut rx) = mpsc::channel(64);
    let config = c.clone();
    let task =
        tokio::spawn(
            async move { claude_process::run(&config, p, tx, CancellationToken::new()).await },
        );
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    task.await.unwrap().unwrap();
    assert!(events.iter().any(|event| event["type"] == "turn.completed"));
    assert!(
        !events
            .iter()
            .any(|event| event["type"] == "chat.side.available")
    );
    let unavailable = events
        .iter()
        .find(|event| event["type"] == "chat.side.unavailable")
        .unwrap();
    assert_eq!(unavailable["release"], "2.1.280");
}

#[tokio::test]
async fn a_finished_turn_withdraws_the_side_questions_it_is_still_answering() {
    let (_root, c, events) = with_side_questions("fixture:slow", |root, event| {
        if event["type"] == "chat.side.available" {
            deliver(
                root,
                &json!([
                    side_question(
                        "a1b2c3d4-0000-4000-8000-000000000002",
                        "fixture:side-slow explain"
                    ),
                    side_question(
                        "a1b2c3d4-0000-4000-8000-000000000003",
                        "fixture:side-fail explain"
                    ),
                    side_question(
                        "a1b2c3d4-0000-4000-8000-000000000005",
                        "fixture:side-tool run it"
                    ),
                ]),
            );
        }
    })
    .await;

    // The reply ends without waiting for the slower side question, which it withdraws.
    let completed = position(&events, "turn.completed");
    let outcome = |id: &str| {
        events
            .iter()
            .position(|event| event["type"] == "chat.side.failed" && event["sideQuestionId"] == id)
            .unwrap_or_else(|| panic!("missing failure of {id}"))
    };
    let unfinished = outcome("a1b2c3d4-0000-4000-8000-000000000002");
    assert!(unfinished < completed);
    assert_eq!(
        events[unfinished]["error"],
        "The reply stopped before this side question was answered. Ask it again while the agent works, or ask in the conversation."
    );
    let failed = outcome("a1b2c3d4-0000-4000-8000-000000000003");
    assert_eq!(
        events[failed]["error"],
        "Claude Code could not answer this side question."
    );
    // A tool Claude Code refused comes back as its own explanation.
    let refused = outcome("a1b2c3d4-0000-4000-8000-000000000005");
    assert_eq!(
        events[refused]["error"],
        "(The model tried to call Bash instead of answering directly. Try rephrasing or ask in the main conversation.)"
    );
    assert!(
        !events
            .iter()
            .any(|event| event["type"] == "chat.side.answered")
    );
    let cancelled =
        std::fs::read_to_string(c.home.join(".claude/side-cancellations.jsonl")).unwrap();
    assert!(cancelled.contains("side-question-a1b2c3d4-0000-4000-8000-000000000002"));
}

#[tokio::test]
async fn a_withdrawn_side_question_cancels_the_native_request_silently() {
    let (_root, c, events) = with_side_questions("fixture:slow", |root, event| {
        let id = "a1b2c3d4-0000-4000-8000-000000000004";
        if event["type"] == "chat.side.available" {
            deliver(
                root,
                &json!([side_question(id, "fixture:side-pending explain")]),
            );
            let inbox = root.path().join("inbox/messages.json");
            tokio::spawn(async move {
                // After the adapter has read and asked the question.
                tokio::time::sleep(Duration::from_millis(600)).await;
                let withdrawal = json!([{
                    "id": format!("withdraw-side-question:{id}"),
                    "sideQuestionId": id,
                    "sideQuestionCancelled": true,
                }]);
                std::fs::write(inbox, withdrawal.to_string()).unwrap();
            });
        }
    })
    .await;

    assert!(completes(&events));
    assert!(!events.iter().any(|event| {
        event["type"].as_str().is_some_and(|kind| {
            kind.starts_with("chat.side.")
                && !matches!(kind, "chat.side.available" | "chat.side.closed")
        })
    }));
    let cancelled =
        std::fs::read_to_string(c.home.join(".claude/side-cancellations.jsonl")).unwrap();
    assert!(cancelled.contains("side-question-a1b2c3d4-0000-4000-8000-000000000004"));
}

#[tokio::test]
async fn restored_background_results_cannot_complete_an_undelivered_prompt() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:startup-result")).await;
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "chat.delivered" && e["messageId"] == "original")
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Actual requested response"
    );
}

/// Drains one turn while the adapter flushes its receipt and closes the child.
async fn run_events(c: &Config, p: Value) -> Vec<Value> {
    let (tx, mut rx) = mpsc::channel(128);
    let mut events = Vec::new();
    let (result, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        let collect = async {
            while let Some(event) = rx.recv().await {
                events.push(event);
            }
        };
        tokio::join!(
            claude_process::run(c, p, tx, CancellationToken::new()),
            collect
        )
    })
    .await
    .unwrap_or_else(|_| panic!("Claude fixture did not finish: {events:?}"));
    result.unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e["type"] == "turn.completed")
            .count(),
        1
    );
    events
}

#[tokio::test]
async fn stopped_background_tasks_do_not_wait_for_a_notification_that_never_arrives() {
    for prompt in [
        "fixture:stopped-background",
        "fixture:stopped-background snapshot-first",
        "fixture:stopped-background legacy-id",
    ] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        let events = run_events(&c, plan(&root, prompt)).await;
        assert!(events.iter().any(|event| event["type"] == "turn.waiting"));
        assert_eq!(
            std::fs::read_to_string(root.path().join("result.md")).unwrap(),
            "Stopped all background work"
        );
        let receipt: Value = serde_json::from_slice(
            &std::fs::read(root.path().join("result.claude-receipt.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(receipt["delivered"], json!(["original"]));
        assert_eq!(receipt["text"], "Stopped all background work");
    }
}

#[tokio::test]
async fn stopped_children_release_only_their_own_unprojected_tools() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:subagent-unprojected-tools")).await;
    let activity: Vec<_> = events
        .iter()
        .enumerate()
        .filter(|(_, event)| event["type"] == "chat.unprojected_tools")
        .map(|(index, event)| (index, event["active"].as_bool().unwrap()))
        .collect();
    let closed: Vec<_> = events
        .iter()
        .enumerate()
        .filter(|(_, event)| {
            event["type"] == "item.updated"
                && event["item"]["type"] == "subagent"
                && event["item"]["status"] == "stopped"
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        activity
            .iter()
            .map(|(_, active)| *active)
            .collect::<Vec<_>>(),
        [true, false]
    );
    assert_eq!(closed.len(), 2);
    assert!(activity[0].0 < closed[0] && closed[1] < activity[1].0);
    assert!(
        !events
            .iter()
            .any(|event| event["item"]["activity"] == "Late nested progress")
    );
}

#[tokio::test]
async fn fine_stream_previews_bound_repeated_bytes_and_keep_the_final_answer() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:preview-interleaved")).await;
    let notices: Vec<_> = events
        .iter()
        .enumerate()
        .filter(|(_, event)| event["type"] == "engine.notice")
        .map(|(index, _)| index)
        .collect();
    assert_eq!(notices.len(), 1);
    assert_eq!(events[notices[0] - 1]["item"]["text"], "🌱🌱");

    let answer = "🌱".repeat(6000);
    let updates: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "item.updated")
        .collect();
    assert_eq!(updates[0]["item"]["text"], "🌱");
    assert_eq!(updates.last().unwrap()["item"]["text"], answer);

    let mut previous = 0;
    let mut bytes = 0;
    for event in updates {
        let item = &event["item"];
        let preview = text(item, "text");
        assert_eq!(item["id"], "preview-0");
        assert_eq!(item["type"], "agent_message");
        assert!(answer.starts_with(preview));
        assert!(preview.len() > previous && preview.len() - previous <= 96);
        previous = preview.len();
        bytes += serde_json::to_vec(event).unwrap().len();
    }
    assert!(bytes < 6_000_000, "{bytes} bytes of previews");

    let completed = events
        .iter()
        .find(|event| event["type"] == "item.completed")
        .unwrap();
    assert_eq!(completed["item"]["id"], "preview-0");
    assert_eq!(completed["item"]["text"], answer);
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        answer
    );
}

#[tokio::test]
async fn steady_deltas_reset_the_idle_deadline_across_inbox_ticks() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:preview-steady")).await;
    let sizes: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "item.updated")
        .map(|event| text(&event["item"], "text").len())
        .collect();
    // Four-byte deltas at 50 ms intervals span several 250 ms inbox ticks.
    // Allow an extra idle flush if the fixture is briefly descheduled.
    assert_eq!(sizes.first(), Some(&4));
    assert_eq!(sizes.last(), Some(&96));
    assert!(sizes.len() <= 5, "{sizes:?}");
}

#[tokio::test]
async fn identical_streamed_blocks_flush_before_each_completion() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:preview-identical")).await;
    let replies: Vec<_> = events
        .iter()
        .filter(|event| event["item"]["text"] == "Same reply")
        .map(|event| (text(event, "type"), text(&event["item"], "id")))
        .collect();
    assert_eq!(
        replies,
        [
            ("item.updated", "preview-0"),
            ("item.completed", "preview-0"),
            ("item.updated", "preview-1"),
            ("item.completed", "preview-1"),
        ]
    );
}

#[tokio::test]
async fn disconnect_flushes_the_partial_answer_without_completing() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let (result, events) = tokio::time::timeout(
        Duration::from_secs(10),
        run_to_end(&c, plan(&root, "fixture:preview-disconnect")),
    )
    .await
    .unwrap();
    assert!(result.unwrap_err().message.contains("disconnected"));
    let updates: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "item.updated")
        .map(|event| text(&event["item"], "text"))
        .collect();
    assert_eq!(updates, ["First", "First 🌱"]);
    assert!(!completes(&events));
}

#[tokio::test]
async fn quiet_and_replayed_tails_are_visible_before_interruption() {
    for replay in [false, true] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        let prompt = if replay {
            "fixture:preview-replay"
        } else {
            "fixture:preview-interrupt"
        };
        let mut p = plan(&root, prompt);
        p["backend"] = "native".into();
        let stop = CancellationToken::new();
        let cancel = stop.clone();
        let (tx, mut rx) = mpsc::channel(16);
        let task = tokio::spawn(async move { claude_process::run(&c, p, tx, stop).await });
        let mut previews = Vec::new();
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(event) = rx.recv().await {
                assert_ne!(event["type"], "turn.completed");
                if event["type"] == "item.updated" {
                    previews.push(text(&event["item"], "text").to_owned());
                    if !replay && previews.len() == 2 {
                        cancel.cancel();
                    }
                }
                if event["type"] == "chat.unprojected_tools" && event["active"] == true {
                    assert_eq!(previews, ["First", "First 🌱", "First 🌱!"]);
                    cancel.cancel();
                }
            }
        })
        .await
        .unwrap();
        assert!(task.await.unwrap().is_err());
        assert!(cancel.is_cancelled());
        if !replay {
            assert_eq!(previews, ["First", "First 🌱"]);
        }
        assert!(!root.path().join("result.md").exists());
    }
}

#[tokio::test]
async fn replayed_completed_replies_keep_the_original_item_identity() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:replayed-reply")).await;
    let replies: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "item.completed" && event["item"]["text"] == "Repeated reply block"
        })
        .collect();
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert_eq!(replies[0]["item"]["id"], "replayed-provider-message-0");
    let distinct: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "item.completed" && event["item"]["text"] == "Identical but distinct"
        })
        .map(|event| text(&event["item"], "id"))
        .collect();
    assert_eq!(distinct, ["two-provider-blocks-0", "two-provider-blocks-1"]);
    let identified: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "item.completed"
                && event["item"]["text"] == "Separate identified blocks"
        })
        .map(|event| text(&event["item"], "id"))
        .collect();
    assert_eq!(
        identified,
        ["separate-provider-blocks-0", "separate-provider-blocks-1"]
    );
    let partial: Vec<_> = events
        .iter()
        .filter(|event| event["item"]["id"] == "replayed-partial-message-0")
        .map(|event| (text(event, "type"), text(&event["item"], "text")))
        .collect();
    assert_eq!(
        partial,
        [
            ("item.started", ""),
            ("item.updated", "Partial reply"),
            ("item.updated", "Partial reply continues"),
        ]
    );
    let active: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "chat.unprojected_tools")
        .map(|event| event["active"].as_bool().unwrap())
        .collect();
    assert_eq!(active, [true, false]);
    assert!(events.iter().any(|event| event["type"] == "turn.completed"));
}

#[tokio::test]
async fn a_foreground_childs_terminal_notification_does_not_finish_the_call() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:foreground-child-tool-result")).await;
    let opened = events
        .iter()
        .position(|event| event["type"] == "chat.unprojected_tools" && event["active"] == true)
        .unwrap();
    let child_stopped = events
        .iter()
        .position(|event| {
            event["type"] == "item.updated"
                && event["item"]["id"] == "foreground-child"
                && event["item"]["status"] == "stopped"
        })
        .unwrap();
    let result = events
        .iter()
        .position(|event| {
            event["type"] == "item.completed" && event["item"]["id"] == "foreground-child"
        })
        .unwrap();
    let settled = events
        .iter()
        .position(|event| event["type"] == "chat.unprojected_tools" && event["active"] == false)
        .unwrap();
    assert!(opened < child_stopped && child_stopped < result && result < settled);
}

#[tokio::test]
async fn failed_stops_and_unrelated_results_still_wait_for_background_followups() {
    for prompt in [
        "fixture:stopped-background failed-stop",
        "fixture:stopped-background unrelated-tool",
    ] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        run_events(&c, plan(&root, prompt)).await;
        assert_eq!(
            std::fs::read_to_string(root.path().join("result.md")).unwrap(),
            "Background followup handled"
        );
    }
}

#[tokio::test]
async fn background_work_and_its_followup_finish_before_the_run_completes() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:background")).await;
    let task_signal = position(&events, "chat.background_tasks");
    assert_eq!(events[task_signal]["active"], true);
    assert!(task_signal < position(&events, "turn.waiting"));
    let waits: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "turn.waiting")
        .map(|e| e["tasks"].clone())
        .collect();
    // Idle while the build runs, then resuming once it finishes.
    assert_eq!(
        waits,
        vec![
            json!([{ "id": "build", "description": "Wait for build" }]),
            json!([]),
        ]
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Build checked and task finished"
    );
    let receipt: Value = serde_json::from_slice(
        &std::fs::read(root.path().join("result.claude-receipt.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(receipt["text"], "Build checked and task finished");
}

#[tokio::test]
async fn subagents_report_their_own_steps_without_replacing_the_reply() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:subagents")).await;
    let subagent = |id: &str| {
        events
            .iter()
            .filter(|e| e["item"]["type"] == "subagent" && e["item"]["id"] == id)
            .map(|e| (e["type"].as_str().unwrap(), e["item"].clone()))
            .collect::<Vec<_>>()
    };

    let count = subagent("agent-count");
    assert_eq!(count[0].0, "item.started", "{count:#?}");
    assert_eq!(count[0].1["name"], "Count lines");
    assert_eq!(count[0].1["agent_type"], "general-purpose");
    assert_eq!(count[0].1["prompt"], "Count lines in the workspace.");
    assert!(
        count
            .iter()
            .any(|(_, item)| item["activity"] == "Running wc -l")
    );
    let (kind, last) = count.last().unwrap();
    assert_eq!(*kind, "item.completed");
    assert_eq!(last["status"], "completed");
    assert_eq!(last["task_id"], "task-agent-count");
    // The report drops Claude Code's hand-back framing and keeps the final usage.
    assert_eq!(last["result"], "Total: 3 lines.");
    assert_eq!(last["tokens"], 1510);
    assert_eq!(last["duration_ms"], 1150);

    // A background subagent outlives its tool call and settles with its notification.
    let list = subagent("agent-list");
    let launched = list
        .iter()
        .find(|(kind, _)| *kind == "item.completed")
        .unwrap();
    assert_eq!(launched.1["status"], "in_progress");
    assert_eq!(launched.1["background"], true);
    let (kind, last) = list.last().unwrap();
    assert_eq!(*kind, "item.updated");
    assert_eq!(last["status"], "completed");
    assert_eq!(last["result"], "Files: one.txt, two.txt");

    let children: Vec<_> = events
        .iter()
        .filter(|e| e["item"]["parent_id"].is_string())
        .map(|e| {
            (
                e["item"]["parent_id"].as_str().unwrap(),
                e["item"]["type"].as_str().unwrap(),
            )
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_eq!(
        children,
        vec![
            ("agent-count", "command_execution"),
            ("agent-count", "subagent_message"),
            ("agent-list", "command_execution"),
            ("agent-list", "subagent_message"),
        ]
    );
    let replies: Vec<_> = events
        .iter()
        .filter(|e| e["item"]["type"] == "agent_message" && e["type"] == "item.completed")
        .map(|e| e["item"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(
        replies,
        vec![
            "Counted while the listing continues",
            "Both subagents reported back"
        ]
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Both subagents reported back"
    );
}

#[tokio::test]
async fn a_subagent_tool_result_preserves_its_stopped_notification() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:subagents-stopped")).await;
    let last = events
        .iter()
        .rfind(|event| event["item"]["id"] == "agent-count")
        .unwrap();
    assert_eq!(last["item"]["status"], "stopped");
    assert_eq!(last["item"]["result"], "Total: 3 lines.");
}

#[tokio::test]
async fn task_updates_during_a_streamed_response_do_not_announce_an_idle_agent() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:background-stream")).await;
    let waits: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "turn.waiting")
        .map(|event| event["tasks"].clone())
        .collect();
    assert_eq!(
        waits,
        vec![json!([{ "id": "build", "description": "Wait for build" }])]
    );
    assert!(events.iter().any(|event| {
        event["type"] == "item.updated" && event["item"]["text"] == "Checking progress"
    }));
}

#[tokio::test]
async fn engine_retries_limits_and_notices_are_reported_without_ending_the_turn() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let started = now();
    let events = run_events(&c, plan(&root, "fixture:engine-retry")).await;
    let of = |kind: &str| {
        events
            .iter()
            .filter(|event| event["type"] == kind)
            .collect::<Vec<_>>()
    };

    // A retry the engine makes itself is not a failure: the turn completes with its reply.
    let retries = of("engine.retry");
    assert_eq!(retries.len(), 2, "{events:#?}");
    assert_eq!(retries[0]["attempt"], 1);
    assert_eq!(retries[0]["maxRetries"], 10);
    assert_eq!(retries[0]["delayMs"], 600);
    assert_eq!(retries[0]["status"], 529);
    assert_eq!(retries[0]["reason"], "overloaded");
    assert!(retries[0]["retryAt"].as_i64().unwrap() >= started + 600);
    assert!(retries[0].get("noResponse").is_none());
    assert!(retries[1]["status"].is_null());
    assert_eq!(
        retries[1]["noResponse"],
        json!({ "waitedMs": 30000, "retryWaitMs": 60000 })
    );
    assert!(of("turn.failed").is_empty());
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Answered after the retries"
    );

    // Only changes of the usage limit are shown: the warning once, then its end.
    let limits: Vec<_> = of("provider.limit")
        .into_iter()
        .map(|event| (event["status"].clone(), event["resetsAt"].clone()))
        .collect();
    assert_eq!(
        limits,
        vec![
            (json!("allowed_warning"), json!(1_893_499_200_000_i64)),
            (json!("allowed"), json!(1_893_517_200_000_i64)),
        ]
    );
    assert_eq!(of("provider.limit")[0]["window"], "five_hour");
    assert_eq!(of("provider.limit")[0]["blocked"], false);

    // Blank notices and frames this adapter does not know are ignored.
    let notices = of("engine.notice");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["level"], "warning");
    assert_eq!(notices[0]["message"], "Context is almost full.");
    let known = [
        "thread.started",
        "chat.side.available",
        "chat.side.unavailable",
        "chat.side.closed",
        "chat.side.compacting",
        "context.usage",
        "chat.delivered",
        "engine.retry",
        "provider.limit",
        "engine.notice",
        "item.started",
        "item.updated",
        "item.completed",
        "chat.question.closed",
        "turn.completed",
    ];
    for event in &events {
        assert!(known.contains(&kind(event)), "{event}");
    }
}

fn kind(event: &Value) -> &str {
    event["type"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn a_start_claude_code_refuses_reports_its_own_cause() {
    const GENERIC: &str =
        "Claude Code could not complete this turn. Check sign-in, model access, or usage limits.";
    const PROMPT: &str = "Continue the task";
    const INTERNAL: &str = "An internal error occurred. Check the server logs.";
    let cause = "Your organization requires its settings before a session starts, and they could not be loaded.";
    let refused = |errors: Value| {
        json!({
            "type": "result",
            "subtype": "error_during_execution",
            "is_error": true,
            "num_turns": 0,
            "session_id": RESUMED_SESSION,
            "errors": errors,
            "startup_failure_reason": "org_config_required_unavailable",
        })
    };

    let reported = format!("Claude Code could not start this turn: {cause}");
    // Claude Code refuses without reading its input: a message larger than the pipe
    // cannot be written in full.
    let large = "x".repeat(200_000);
    let large = large.as_str();
    for (prompt, follow_up, errors, expected) in [
        (
            PROMPT,
            None,
            json!(["  ", cause, "Another diagnostic"]),
            reported.as_str(),
        ),
        (large, None, json!([cause]), reported.as_str()),
        (PROMPT, Some(large), json!([cause]), reported.as_str()),
        // An account switch only follows a limit reported while the turn runs.
        (
            PROMPT,
            None,
            json!(["Claude AI usage limit reached"]),
            "Claude Code could not start this turn: Claude AI usage limit reached",
        ),
        (PROMPT, None, json!([]), GENERIC),
        (PROMPT, None, Value::Null, GENERIC),
        // Without a cause, the failed write stays the error.
        (large, None, json!([]), INTERNAL),
    ] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        std::fs::write(
            c.home.join(".claude/fixture-startup-failure.json"),
            refused(errors).to_string(),
        )
        .unwrap();
        let mut p = plan(&root, prompt);
        p["sessionId"] = RESUMED_SESSION.into();
        if let Some(text) = follow_up {
            deliver(&root, &json!([{ "id": "follow-up", "text": text }]));
        }

        let (result, events) = run_to_end(&c, p).await;
        let error = result.unwrap_err();
        assert_eq!(error.message, expected);
        assert!(!cairn_installation::run_output::exhausted(
            &json!({ "type": "turn.failed", "error": { "message": error.message } })
        ));
        assert!(
            events
                .iter()
                .all(|event| !["thread.started", "chat.delivered"].contains(&kind(event))),
            "{events:?}"
        );
        assert!(!root.path().join("result.claude-receipt.json").exists());
    }

    // A disk error Claude Code printed explains the failed write better than its refusal.
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let mut failure = refused(json!([cause]));
    failure["fixtureStderr"] = "EDQUOT: disk quota exceeded\n".into();
    std::fs::write(
        c.home.join(".claude/fixture-startup-failure.json"),
        failure.to_string(),
    )
    .unwrap();
    let mut p = plan(&root, large);
    p["backend"] = "native".into();
    let (result, _) = run_to_end(&c, p).await;
    assert_eq!(
        result.unwrap_err().message,
        "Claude Code reported a local disk error (ENOSPC or EDQUOT)."
    );

    // Once the session is open, `errors` lists internal diagnostics instead.
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let (result, events) = run_to_end(&c, plan(&root, "fixture:failure-after-init")).await;
    assert_eq!(result.unwrap_err().message, GENERIC);
    assert!(events.iter().any(|event| kind(event) == "thread.started"));
}

#[tokio::test]
async fn a_usage_limit_that_stops_requests_fails_the_turn_with_its_reset() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let (result, events) = run_to_end(&c, plan(&root, "fixture:usage-limit")).await;
    assert!(result.is_err());
    assert!(!completes(&events));
    let limit = events
        .iter()
        .find(|event| event["type"] == "provider.limit")
        .unwrap();
    assert_eq!(limit["status"], "rejected");
    assert_eq!(limit["blocked"], true);

    // The engine said why; its wording does not need to be recognized.
    let failure = events
        .iter()
        .find(|event| event["type"] == "turn.failed")
        .unwrap();
    assert_eq!(
        failure["error"],
        json!({
            "message": "Your usage allowance is used up for now.",
            "code": "usage_limit_reached",
            "window": "five_hour",
            "resetsAt": 1_893_499_200_000_i64,
        })
    );
    assert!(cairn_installation::run_output::exhausted(failure));
    assert!(!root.path().join("result.claude-receipt.json").exists());

    // A limit Claude Code answered after explains a later failure once it refuses a request
    // again: it repeats the unchanged limit, and the agent's request fails with rate_limit.
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let (result, events) = run_to_end(
        &c,
        plan(&root, "fixture:usage-limit answered refused-again"),
    )
    .await;
    assert!(result.is_err());
    let limits = events
        .iter()
        .filter(|event| event["type"] == "provider.limit")
        .count();
    assert_eq!(limits, 1, "an unchanged limit is shown once");
    let failure = events
        .iter()
        .find(|event| event["type"] == "turn.failed")
        .unwrap();
    assert_eq!(failure["error"]["code"], "usage_limit_reached");
    assert_eq!(failure["error"]["window"], "seven_day_opus");

    // A limit does not explain a failure it did not cause: Claude Code answered after it (on
    // another model), its reset time passed, or the agent's request failed for another reason.
    for scenario in [
        "fixture:usage-limit answered",
        "fixture:usage-limit reset-passed",
        "fixture:usage-limit unrelated",
    ] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        let (result, events) = run_to_end(&c, plan(&root, scenario)).await;
        assert!(result.is_err(), "{scenario}");
        assert!(
            events
                .iter()
                .filter(|event| event["type"] == "turn.failed")
                .all(|failure| failure["error"]["code"] != "usage_limit_reached"
                    && !cairn_installation::run_output::exhausted(failure)),
            "{scenario}: {events:?}"
        );
    }

    // Extra usage takes over: the limit is shown, and the turn goes on.
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:usage-limit extra-usage")).await;
    let limit = events
        .iter()
        .find(|event| event["type"] == "provider.limit")
        .unwrap();
    assert_eq!(limit["blocked"], false);
    assert_eq!(limit["usingExtraUsage"], true);
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Finished on extra usage"
    );
}

#[tokio::test]
async fn nested_and_resumed_subagents_keep_their_identity_and_the_parent_reply() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:subagents-resumed")).await;
    let updates = |id: &str| {
        events
            .iter()
            .filter(|event| event["item"]["type"] == "subagent" && event["item"]["id"] == id)
            .map(|event| event["item"].clone())
            .collect::<Vec<_>>()
    };

    let nested = updates("agent-nested");
    let nested = nested.last().unwrap();
    assert_eq!(nested["parent_id"], "agent-review");
    assert_eq!(nested["parent_task_id"], "task-review");
    assert_eq!(nested["status"], "completed");

    // The first run reports back, then the resumed run reopens the same subagent.
    let review = updates("agent-review");
    let first = review
        .iter()
        .find(|item| item["status"] == "completed")
        .unwrap();
    assert_eq!(first["run_id"], "run-1");
    assert_eq!(first["result"], "Looks good.");
    assert!(first.get("resumed").is_none());
    let reopened = review.iter().find(|item| item["resumed"] == true).unwrap();
    assert_eq!(reopened["status"], "in_progress");
    assert_eq!(reopened["run_id"], "run-2");
    // Late frames of the first run, a repeated start among them, neither reopen nor lose it.
    assert!(
        review
            .iter()
            .filter(|item| item["resumed"] == true)
            .all(|item| item["run_id"] == "run-2")
    );
    let last = review.last().unwrap();
    assert_eq!(last["status"], "completed");
    assert_eq!(last["task_id"], "task-review");
    assert_eq!(last["run_id"], "run-2");
    assert_eq!(last["result"], "Docs are fine too.");
    assert_eq!(last["tokens"], 700);
    // A late frame of the first run changes nothing.
    assert!(
        review
            .iter()
            .all(|item| item["activity"] != "Late progress of the first run")
    );

    // The resumed subagent's message is one of its steps, never the agent's reply.
    let steps: Vec<_> = events
        .iter()
        .filter(|event| event["item"]["type"] == "subagent_message")
        .map(|event| {
            (
                event["item"]["parent_id"].as_str().unwrap(),
                event["item"]["text"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        steps,
        vec![
            ("agent-nested", "Tests pass."),
            ("agent-review", "Looks good."),
            ("agent-review", "Docs are fine too."),
            ("agent-review", "Changelog too."),
        ]
    );
    let replies: Vec<_> = events
        .iter()
        .filter(|event| {
            event["item"]["type"] == "agent_message" && event["type"] == "item.completed"
        })
        .map(|event| event["item"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(replies, vec!["Review resumed and finished"]);
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Review resumed and finished"
    );
}

#[tokio::test]
async fn a_subagent_resumed_before_its_call_returns_keeps_its_new_run() {
    for prompt in [
        "fixture:resumed-before-result",
        "fixture:resumed-before-result after-report",
    ] {
        resumed_before_result(prompt).await;
    }
}

async fn resumed_before_result(prompt: &str) {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, prompt)).await;
    let rows: Vec<_> = events
        .iter()
        .filter(|event| event["item"]["type"] == "subagent" && event["item"]["id"] == "agent-a")
        .map(|event| &event["item"])
        .collect();
    // The call that started it returns during the new run, or after it, which reports for
    // itself.
    let last = rows.last().unwrap();
    assert_eq!(last["status"], "completed", "{prompt}");
    assert_eq!(last["run_id"], "run-2");
    assert_eq!(last["resumed"], true);
    assert_eq!(last["result"], "A second report.", "{prompt}");
    assert_eq!(last["tokens"], 700, "{prompt}");
    assert!(
        rows.iter()
            .filter(|item| item["run_id"] == "run-2")
            .all(|item| item["result"] != "A done.")
    );
}

#[tokio::test]
async fn a_subagent_resumed_by_a_later_execution_shows_as_resumed() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:resumed-later")).await;
    let all: Vec<_> = events
        .iter()
        .filter(|event| event["item"]["type"] == "subagent")
        .collect();
    // Only the subagents resumed, by the agent or by Claude Code: an agent its workflow starts,
    // one a subagent starts from work this execution does not see, a new agent started without
    // a call, or a housekeeping agent Claude Code starts itself, is not one.
    assert!(all.iter().all(|event| {
        ["task-old:run-3", "task-orphan:run-5"].contains(&event["item"]["id"].as_str().unwrap())
    }));
    // Claude Code resumed this one itself: its run names the earlier execution's call. Each row
    // is this execution's, named after the subagent's run: a later execution that resumes it
    // again gets its own.
    let orphan = all
        .iter()
        .find(|event| event["item"]["id"] == "task-orphan:run-5")
        .unwrap();
    assert_eq!(orphan["item"]["task_id"], "task-orphan");
    assert_eq!(orphan["item"]["resumed"], true);
    assert_eq!(orphan["item"]["run_id"], "run-5");
    assert_eq!(orphan["item"]["name"], "Finish the migration");
    let subagents: Vec<_> = all
        .into_iter()
        .filter(|event| event["item"]["id"] == "task-old:run-3")
        .collect();
    let started = subagents.first().unwrap();
    assert_eq!(started["type"], "item.started");
    assert_eq!(started["item"]["resumed"], true);
    assert_eq!(started["item"]["task_id"], "task-old");
    assert_eq!(started["item"]["run_id"], "run-3");
    assert_eq!(started["item"]["name"], "Review the change");
    let last = &subagents.last().unwrap()["item"];
    assert_eq!(last["status"], "completed");
    assert_eq!(last["result"], "Picked up again.");

    // Their messages are their steps, never the agent's reply, whether they carry an agent ID or
    // name the call that resumed or started the subagent.
    let steps: Vec<_> = events
        .iter()
        .filter(|event| event["item"]["type"] == "subagent_message")
        .map(|event| event["item"]["parent_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        steps,
        vec!["task-orphan:run-5", "task-old:run-3", "task-old:run-3"]
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Resumed in a later turn"
    );

    // Claude Code repeats a running tool's progress notice; it is reported once. A warning about
    // the same tool use is not progress.
    let notices: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "engine.notice")
        .map(|event| event["message"].as_str().unwrap())
        .collect();
    assert_eq!(
        notices,
        vec!["Tool SendMessage running for 5s…", "SendMessage is slow."]
    );
}

#[tokio::test]
async fn ambient_watchers_do_not_keep_the_run_alive() {
    for prompt in [
        "fixture:background-ambient",
        "fixture:background-ambient-flip",
    ] {
        let root = TempDir::new().unwrap();
        let c = setup(&root);
        let events = run_events(&c, plan(&root, prompt)).await;
        assert!(!events.iter().any(|e| e["type"] == "turn.waiting"));
    }
}

#[tokio::test]
async fn correlated_result_acknowledges_a_prompt_without_a_user_replay() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let events = run_events(&c, plan(&root, "fixture:result-ack")).await;
    assert_eq!(
        events
            .iter()
            .filter(|e| e["type"] == "chat.delivered" && e["messageId"] == "original")
            .count(),
        1
    );
}

#[tokio::test]
async fn merged_prompts_need_only_one_correlated_result() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    deliver(
        &root,
        &json!([{ "id": "steering", "text": "fixture:batch second prompt", "attachments": [] }]),
    );
    let events = run_events(&c, plan(&root, "fixture:batch first prompt")).await;
    assert_eq!(
        events
            .iter()
            .filter(|e| e["type"] == "chat.delivered")
            .count(),
        2
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Both prompts processed"
    );
}

#[tokio::test]
async fn usage_is_sanitized_cached_and_preserved_on_failure_without_changing_connection() {
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    let id = connected(&s).await;
    let home = accounts::claude::account_home(&s.config, &id);
    s.accounts.refresh(&s, &id).await.unwrap();
    let first = view(&s, &id).await;
    assert_eq!(first["state"], "ready");
    assert_eq!(first["status"], "next");
    assert_eq!(first["remainingPercent"], 40.0);
    assert_eq!(first["usage"]["windows"][0]["usedPercent"], 25.0);
    assert_eq!(first["usage"]["windows"][0]["resetsAt"], 1893499200i64);
    assert_eq!(first["usage"]["windows"][2]["label"], "Weekly · Sonnet");
    assert_eq!(first["usage"]["windows"][2]["models"], json!(["sonnet"]));
    assert_eq!(first["stale"], false);
    assert!(!first.to_string().contains("never-return"));
    assert!(
        !home.join("user-messages.jsonl").exists(),
        "Quota reads must not submit a prompt"
    );
    let requests = || {
        std::fs::read_to_string(home.join("usage-requests.jsonl"))
            .unwrap()
            .lines()
            .count()
    };
    // Usage is read at most every five minutes, even when the account is refreshed again.
    s.accounts.refresh(&s, &id).await.unwrap();
    assert_eq!(view(&s, &id).await["usage"], first["usage"]);
    assert_eq!(requests(), 1);
    assert!(
        std::fs::read_to_string(home.join("usage-requests.jsonl"))
            .unwrap()
            .contains("\"skip_behaviors\":true")
    );

    // A failed read keeps dated values, backs off, and does not disconnect.
    reset_usage_backoff(&s, &id).await;
    std::fs::write(home.join("fixture-usage.json"), "{\"fixtureError\":true}").unwrap();
    s.accounts.refresh(&s, &id).await.unwrap();
    let failed = view(&s, &id).await;
    assert_eq!(failed["state"], "ready");
    assert_eq!(failed["usage"]["windows"], first["usage"]["windows"]);
    assert_eq!(failed["usage"]["checkedAt"], first["usage"]["checkedAt"]);
    assert!(failed["usage"]["error"].is_string());
    assert!(!failed.to_string().contains("never-return"));
    s.accounts.refresh(&s, &id).await.unwrap();
    assert_eq!(requests(), 2);

    // Usage is read while the account runs: only the manager rotates its credentials.
    reset_usage_backoff(&s, &id).await;
    std::fs::remove_file(home.join("fixture-usage.json")).unwrap();
    let lease = acquire(&s, FIRST_RUN, "sonnet").await.unwrap().unwrap();
    s.accounts.refresh(&s, &id).await.unwrap();
    let running = view(&s, &id).await;
    assert!(running["usage"]["error"].is_null());
    assert_eq!(running["activeChatIds"], json!([FIRST_RUN]));
    assert_eq!(requests(), 3);
    s.accounts.release(&s, &lease).await.unwrap();

    s.accounts.remove(&s, &id).await.unwrap();
    assert!(common::account_fixture::account_values(s.accounts.list(&s).await.unwrap()).is_empty());
}

#[tokio::test]
async fn an_exhausted_account_returns_once_usage_shows_capacity_again() {
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    let id = connected(&s).await;
    let home = accounts::claude::account_home(&s.config, &id);
    let read = async |used: u32| {
        let payload = json!({
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": { "utilization": used, "resets_at": "2030-01-01T12:00:00Z" },
                "seven_day": { "utilization": 60 },
            },
        });
        std::fs::write(home.join("fixture-usage.json"), payload.to_string()).unwrap();
        reset_usage_backoff(&s, &id).await;
        tokio::time::sleep(Duration::from_millis(5)).await;
        s.accounts.refresh(&s, &id).await.unwrap();
        view(&s, &id).await["status"].clone()
    };
    read(90).await;
    s.accounts.exhausted(&s, &id, "sonnet").await.unwrap();
    assert_eq!(view(&s, &id).await["status"], "waiting");
    // Usage that has not come down yet keeps the account waiting.
    assert_eq!(read(100).await, "waiting");
    assert!(acquire(&s, FIRST_RUN, "sonnet").await.is_err());
    assert_eq!(read(0).await, "next");
    let lease = acquire(&s, FIRST_RUN, "sonnet").await.unwrap().unwrap();
    s.accounts.release(&s, &lease).await.unwrap();

    // Without usage to compare, the account is tried again after a while.
    std::fs::write(home.join("fixture-usage.json"), "{\"fixtureError\":true}").unwrap();
    s.accounts.exhausted(&s, &id, "sonnet").await.unwrap();
    let mut account = serde_json::to_value(s.accounts.account(&s, &id).await.unwrap()).unwrap();
    account["usage"] = Value::Null;
    account["exhausted"]["usage"] = Value::Null;
    s.store.save_account_fixture(account).await.unwrap();
    s.accounts.refresh(&s, &id).await.unwrap();
    assert_eq!(view(&s, &id).await["status"], "waiting");
    let mut account = serde_json::to_value(s.accounts.account(&s, &id).await.unwrap()).unwrap();
    account["exhausted"]["at"] = (now() - 16 * 60_000).into();
    s.store.save_account_fixture(account).await.unwrap();
    s.accounts.refresh(&s, &id).await.unwrap();
    assert_eq!(view(&s, &id).await["status"], "next");
}

#[tokio::test]
async fn opus_windows_limit_every_model_that_runs_opus() {
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    let id = connected(&s).await;
    let home = accounts::claude::account_home(&s.config, &id);
    s.store
        .set(
            claude::CATALOG,
            json!({
                "models": [
                    { "model": "opus" },
                    { "model": "default", "resolvedModel": "claude-opus-fixture[1m]" },
                    { "model": "sonnet", "resolvedModel": "claude-sonnet-fixture" },
                ],
            }),
            None,
        )
        .await
        .unwrap();
    let payload = json!({
        "rate_limits_available": true,
        "rate_limits": {
            "five_hour": { "utilization": 10 },
            "seven_day": { "utilization": 20 },
            "seven_day_opus": { "utilization": 100 },
        },
    });
    std::fs::write(home.join("fixture-usage.json"), payload.to_string()).unwrap();
    s.accounts.refresh(&s, &id).await.unwrap();
    assert_eq!(view(&s, &id).await["remainingPercent"], 80.0);
    for model in ["opus", "default", ""] {
        assert!(
            acquire(&s, FIRST_RUN, model)
                .await
                .unwrap_err()
                .message
                .contains("available usage"),
            "{model}"
        );
    }
    let lease = acquire(&s, FIRST_RUN, "sonnet").await.unwrap().unwrap();
    s.accounts.release(&s, &lease).await.unwrap();

    // A worker can record exhaustion with the original empty snapshot model.
    s.accounts.exhausted(&s, &id, "").await.unwrap();
    let mut payload = payload;
    for (used, status) in [(100, "waiting"), (40, "next")] {
        reset_usage_backoff(&s, &id).await;
        tokio::time::sleep(Duration::from_millis(5)).await;
        payload["rate_limits"]["seven_day_opus"]["utilization"] = used.into();
        std::fs::write(home.join("fixture-usage.json"), payload.to_string()).unwrap();
        s.accounts.refresh(&s, &id).await.unwrap();
        assert_eq!(view(&s, &id).await["status"], status);
    }
    let lease = acquire(&s, FIRST_RUN, "").await.unwrap().unwrap();
    assert_eq!(lease.model, "default");
    s.accounts.release(&s, &lease).await.unwrap();
}

#[tokio::test]
async fn implicit_default_uses_its_family_for_account_ranking_and_recovery() {
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    s.store
        .set(
            claude::CATALOG,
            json!({
                "models": [{ "model": "default", "resolvedModel": "claude-sonnet-fixture" }],
            }),
            None,
        )
        .await
        .unwrap();
    let read = async |id: &str, global: u32, sonnet: u32| {
        let home = accounts::claude::account_home(&s.config, id);
        let payload = json!({
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": { "utilization": global },
                "seven_day_sonnet": { "utilization": sonnet },
            },
        });
        std::fs::write(home.join("fixture-usage.json"), payload.to_string()).unwrap();
        s.accounts.refresh(&s, id).await.unwrap();
    };

    let most_global = connected(&s).await;
    let most_sonnet = connected(&s).await;
    read(&most_global, 10, 90).await;
    read(&most_sonnet, 40, 50).await;
    assert_eq!(view(&s, &most_global).await["status"], "next");
    let lease = acquire(&s, FIRST_RUN, "").await.unwrap().unwrap();
    assert_eq!(lease.account_id, most_sonnet);
    assert_eq!(lease.model, "default");
    s.accounts.release(&s, &lease).await.unwrap();

    // The worker records the empty model from the run snapshot. A global reset
    // cannot lift the refusal while the default's weekly window is still full.
    s.accounts.exhausted(&s, &most_sonnet, "").await.unwrap();
    reset_usage_backoff(&s, &most_sonnet).await;
    read(&most_sonnet, 0, 100).await;
    assert_eq!(view(&s, &most_sonnet).await["status"], "waiting");
    reset_usage_backoff(&s, &most_sonnet).await;
    read(&most_sonnet, 0, 20).await;
    assert_eq!(view(&s, &most_sonnet).await["status"], "next");
}

#[tokio::test]
async fn auto_keeps_saved_models_the_catalog_no_longer_lists_within_their_family_windows() {
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    // A newer Claude Code catalog lists "opus" but no longer "opus[1m]", which agents
    // saved under an earlier release still run.
    s.store
        .set(
            claude::CATALOG,
            json!({
                "models": [
                    { "model": "opus" },
                    { "model": "sonnet", "resolvedModel": "claude-sonnet-fixture" },
                ],
            }),
            None,
        )
        .await
        .unwrap();
    let read = async |id: &str, opus: u32| {
        let home = accounts::claude::account_home(&s.config, id);
        let payload = json!({
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": { "utilization": 10 },
                "seven_day": { "utilization": 20 },
                "seven_day_opus": { "utilization": opus },
            },
        });
        std::fs::write(home.join("fixture-usage.json"), payload.to_string()).unwrap();
        s.accounts.refresh(&s, id).await.unwrap();
    };
    let spent = connected(&s).await;
    read(&spent, 100).await;
    for model in ["opus[1m]", "claude-opus-4-6[1m]"] {
        let error = acquire(&s, FIRST_RUN, model).await.unwrap_err();
        assert!(error.message.contains("available usage"), "{model}");
    }
    // Other families keep the account's capacity.
    for model in ["sonnet[1m]", "claude-haiku-4-5"] {
        let lease = acquire(&s, FIRST_RUN, model).await.unwrap().unwrap();
        assert_eq!(lease.account_id, spent, "{model}");
        s.accounts.release(&s, &lease).await.unwrap();
    }

    // Auto picks the account with Opus capacity left; other families still prefer the
    // account with the most capacity.
    let open = connected(&s).await;
    read(&open, 50).await;
    let mut account = serde_json::to_value(s.accounts.account(&s, &open).await.unwrap()).unwrap();
    account["usage"]["windows"][0]["usedPercent"] = 80.into();
    s.store.save_account_fixture(account).await.unwrap();
    let lease = acquire(&s, FIRST_RUN, "opus[1m]").await.unwrap().unwrap();
    assert_eq!(lease.account_id, open);
    s.accounts.release(&s, &lease).await.unwrap();
    let lease = acquire(&s, FIRST_RUN, "sonnet").await.unwrap().unwrap();
    assert_eq!(lease.account_id, spent);
    s.accounts.release(&s, &lease).await.unwrap();

    // An exhaustion recorded for the old alias clears once Opus capacity returns.
    s.accounts.exhausted(&s, &open, "opus[1m]").await.unwrap();
    reset_usage_backoff(&s, &open).await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    read(&open, 100).await;
    assert_eq!(view(&s, &open).await["status"], "waiting");
    reset_usage_backoff(&s, &open).await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    read(&open, 40).await;
    assert_eq!(view(&s, &open).await["status"], "next");
}

#[tokio::test]
async fn usage_handles_partial_invalid_and_unavailable_windows() {
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    let id = connected(&s).await;
    let home = accounts::claude::account_home(&s.config, &id);
    let payload = json!({
        "rate_limits_available": true,
        "rate_limits": {
            "five_hour": { "utilization": 0, "resets_at": null },
            "seven_day": { "utilization": 105, "resets_at": "invalid" },
            "seven_day_opus": { "utilization": null },
            "seven_day_sonnet": { "utilization": -1 },
            "model_scoped": [{
                "display_name": "Fable",
                "utilization": 42,
                "resets_at": "2030-01-07T12:00:00Z",
                "secret": "never-return",
            }],
            "unknown_secret": "never-return",
        },
    });
    std::fs::write(home.join("fixture-usage.json"), payload.to_string()).unwrap();
    s.accounts.refresh(&s, &id).await.unwrap();
    let account = view(&s, &id).await;
    let windows = account["usage"]["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[0]["usedPercent"], 0.0);
    assert_eq!(windows[1]["usedPercent"], 105.0);
    assert!(windows[1]["resetsAt"].is_null());
    assert_eq!(windows[2]["label"], "Weekly · Fable");
    assert!(!account.to_string().contains("never-return"));
    // The weekly window is spent, so the account waits for its reset.
    assert_eq!(account["status"], "waiting");
    assert!(
        acquire(&s, FIRST_RUN, "")
            .await
            .unwrap_err()
            .message
            .contains("available usage")
    );

    for payload in [
        json!({ "rate_limits_available": false, "rate_limits": null }),
        json!({
            "rate_limits_available": true,
            "rate_limits": { "five_hour": { "utilization": "25" } },
        }),
    ] {
        let mut account = serde_json::to_value(s.accounts.account(&s, &id).await.unwrap()).unwrap();
        account["usage"] = Value::Null;
        s.store.save_account_fixture(account).await.unwrap();
        std::fs::write(home.join("fixture-usage.json"), payload.to_string()).unwrap();
        s.accounts.refresh(&s, &id).await.unwrap();
        let account = view(&s, &id).await;
        assert_eq!(account["state"], "ready");
        assert_eq!(account["usage"]["windows"], json!([]));
        assert!(account["usage"]["checkedAt"].is_null());
        assert_eq!(account["stale"], true);
        // Unknown Claude usage never blocks runs.
        assert_eq!(account["status"], "next");
    }
}

#[tokio::test]
async fn parallel_runs_are_validated_and_lowering_them_keeps_current_runs() {
    let root = TempDir::new().unwrap();
    let s = Service::new(config(&root)).await.unwrap();
    let id = connected(&s).await;
    assert_eq!(view(&s, &id).await["maxConcurrentRuns"], 4);
    for limit in [json!(0), json!(-1), json!(1.5), json!("4"), Value::Null] {
        assert!(
            common::account_fixture::update_account_fixture(
                &s,
                &id,
                &json!({ "maxConcurrentRuns": limit })
            )
            .await
            .is_err()
        );
    }
    let mut held = Vec::new();
    for run in [FIRST_RUN, SECOND_RUN] {
        held.push(acquire(&s, run, "sonnet").await.unwrap().unwrap());
    }
    let updated = common::account_fixture::update_account_fixture(
        &s,
        &id,
        &json!({ "maxConcurrentRuns": 1 }),
    )
    .await
    .unwrap();
    assert_eq!(updated["maxConcurrentRuns"], 1);
    assert_eq!(updated["status"], "full");
    assert_eq!(updated["activeChatIds"].as_array().unwrap().len(), 2);
    assert!(
        acquire(&s, "33333333-3333-4333-8333-333333333333", "")
            .await
            .unwrap_err()
            .message
            .contains("free Claude Code account slot")
    );
    for lease in &held {
        s.accounts.release(&s, lease).await.unwrap();
    }
    assert!(!updated.to_string().contains("refreshToken"));
}

fn compaction_plan(root: &TempDir) -> Value {
    let mut p = plan(root, "");
    p["sessionId"] = RESUMED_SESSION.into();
    p["execution"] = json!({
        "messageId": "compact:fixture",
        "text": "",
        "attachments": [],
        "recovery": false,
        "operation": "compact",
    });
    p
}

fn context_usage(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|e| e["type"] == "context.usage")
        .map(|e| e["usage"].clone())
        .collect()
}

#[tokio::test]
async fn context_usage_uses_the_native_report_and_each_response_prompt() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let (result, events) = run_to_end(&c, plan(&root, "Inspect the workspace")).await;
    result.unwrap();

    // The estimate before the first response, then the measured prompt of that response.
    assert_eq!(
        context_usage(&events),
        [
            json!({ "contextTokens": 18_000, "contextWindow": 200_000, "cachedTokens": null, "estimated": true }),
            json!({ "contextTokens": 42_200, "contextWindow": 200_000, "cachedTokens": 40_000, "estimated": false }),
        ]
    );
    let requests = std::fs::read_to_string(c.home.join(".claude/context-requests.jsonl")).unwrap();
    assert_eq!(
        requests.trim(),
        json!({ "subtype": "get_context_usage", "detail": "summary" }).to_string()
    );
}

#[tokio::test]
async fn automatic_compaction_defers_stale_side_requests_until_it_succeeds_or_fails() {
    for prompt in [
        "fixture:side-autocompact",
        "fixture:side-autocompact-failure",
    ] {
        let (_root, c, events) = with_side_questions(prompt, |root, event| {
            if event["type"] == "item.started" && event["item"]["type"] == "context_compaction" {
                // The same inbox poll sees a stale side request before the steering
                // that releases compaction. The fixture records premature native dispatch.
                deliver(root, &json!([
                    side_question("a1b2c3d4-0000-4000-8000-000000000001", "Why this order?"),
                    { "id": "a1b2c3d4-0000-4000-8000-000000000011", "text": "fixture:release-side-compaction" },
                ]));
            }
            if event["type"] == "chat.side.answered" {
                deliver(root, &json!([
                    { "id": "a1b2c3d4-0000-4000-8000-000000000012", "text": "fixture:finish-side-compaction" },
                ]));
            }
        }).await;
        assert!(
            !c.home.join(".claude/side-during-compaction").exists(),
            "{prompt}"
        );
        let completed = events
            .iter()
            .position(|event| {
                event["type"] == "item.completed" && event["item"]["type"] == "context_compaction"
            })
            .unwrap();
        assert!(
            position(&events, "chat.side.answered") > completed,
            "{prompt}"
        );
        let states = events
            .iter()
            .filter(|event| event["type"] == "chat.side.compacting")
            .map(|event| event["compacting"].clone())
            .collect::<Vec<_>>();
        assert_eq!(states, vec![json!(true), json!(false)], "{prompt}");
        assert!(events.iter().any(|event| event["type"] == "turn.completed"));
    }
}

#[tokio::test]
async fn automatic_compaction_shows_without_rewriting_the_reply() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let (result, events) = run_to_end(&c, plan(&root, "fixture:autocompact")).await;
    result.unwrap();

    let compaction = events
        .iter()
        .filter(|e| e["item"]["type"] == "context_compaction")
        .collect::<Vec<_>>();
    assert_eq!(compaction.len(), 2);
    assert_eq!(compaction[0]["type"], "item.started");
    assert_eq!(compaction[0]["item"]["status"], "in_progress");
    assert_eq!(
        compaction[1]["item"],
        json!({
            "id": compaction[0]["item"]["id"],
            "type": "context_compaction",
            "status": "completed",
            "trigger": "auto",
            "pre_tokens": 167_500,
            "post_tokens": 9_100,
        })
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Claude fixture completed"
    );
    // The response after the compaction measured the compacted context.
    assert_eq!(context_usage(&events).last().unwrap()["estimated"], false);
}

#[tokio::test]
async fn a_resumed_compaction_shows_as_its_own_divider() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    run_to_end(&c, plan(&root, "Inspect the workspace"))
        .await
        .0
        .unwrap();

    // The same execution, attempted again after a stop or failure, compacts again.
    let mut attempts = Vec::new();
    for _ in 0..2 {
        let (result, events) = run_to_end(&c, compaction_plan(&root)).await;
        result.unwrap();
        let items = events
            .iter()
            .filter(|e| e["item"]["type"] == "context_compaction")
            .map(|e| e["item"]["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        // Its start and end update one divider.
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], items[1]);
        attempts.push(items[0].clone());
    }
    assert_ne!(attempts[0], attempts[1]);
}

#[tokio::test]
async fn side_admission_closes_before_waiting_for_a_final_context_report() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    run_to_end(&c, plan(&root, "Inspect the workspace"))
        .await
        .0
        .unwrap();
    std::fs::write(c.home.join(".claude/fixture-context-unanswered"), "").unwrap();
    let mut p = compaction_plan(&root);
    p["backend"] = "native".into();
    let (tx, mut rx) = mpsc::channel(64);
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let task = tokio::spawn(async move { claude_process::run(&c, p, tx, stop).await });
    let mut closed = false;
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(event) = rx.recv().await {
            if event["type"] == "chat.side.closed" {
                assert!(!closed);
                closed = true;
                // The native result has ended inbox consumption, but its context
                // deadline has not elapsed. No completion is needed to close admission.
                assert!(!task.is_finished());
                assert!(
                    tokio::time::timeout(Duration::from_millis(100), rx.recv())
                        .await
                        .is_err()
                );
                // A restart while only this optional report is missing
                // must finish the successful turn without another request.
                cancel.cancel();
            }
            if event["type"] == "turn.completed" {
                assert!(closed);
            }
            events.push(event);
        }
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();
    assert!(closed);
    assert!(completes(&events));
}

#[tokio::test]
async fn native_stop_during_the_final_context_wait_flushes_before_completion() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    run_to_end(&c, plan(&root, "Inspect the workspace"))
        .await
        .0
        .unwrap();
    for marker in ["fixture-context-unanswered", "fixture-late-preview"] {
        std::fs::write(c.home.join(".claude").join(marker), "").unwrap();
    }

    let mut p = compaction_plan(&root);
    p["backend"] = "native".into();
    let (tx, mut rx) = mpsc::channel(64);
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let task = tokio::spawn(async move { claude_process::run(&c, p, tx, stop).await });
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        if event["item"]["text"] == "Late" {
            cancel.cancel();
        }
        events.push(event);
    }
    task.await.unwrap().unwrap();
    assert!(cancel.is_cancelled());
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "item.updated" && e["item"]["text"] == "Late tail")
    );
    assert_eq!(events.last().unwrap()["type"], "turn.completed");
}

#[tokio::test]
async fn compaction_completes_when_its_context_report_never_answers() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    run_to_end(&c, plan(&root, "Inspect the workspace"))
        .await
        .0
        .unwrap();

    std::fs::write(c.home.join(".claude/fixture-context-unanswered"), "").unwrap();
    let started = std::time::Instant::now();
    let (result, events) = run_to_end(&c, compaction_plan(&root)).await;
    result.unwrap();

    // The wait is bounded, and the run keeps the last usage it knew.
    assert!(started.elapsed() < Duration::from_secs(15));
    assert!(completes(&events));
    assert!(
        context_usage(&events)
            .iter()
            .all(|usage| usage["contextTokens"] != 6_200)
    );
}

#[tokio::test]
async fn compaction_runs_the_native_command_without_a_user_turn() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    run_to_end(&c, plan(&root, "Inspect the workspace"))
        .await
        .0
        .unwrap();

    // A message written meanwhile is not sent into the compaction.
    deliver(&root, &json!([{ "id": "later", "text": "Next request" }]));
    let (result, events) = run_to_end(&c, compaction_plan(&root)).await;
    result.unwrap();

    let inputs = std::fs::read_to_string(c.home.join(".claude/user-messages.jsonl")).unwrap();
    let last: Value = serde_json::from_str(inputs.lines().last().unwrap()).unwrap();
    assert_eq!(last["message"]["content"][0]["text"], "/compact");
    assert!(!inputs.contains("Next request"));
    assert!(!inputs.contains("Continue the interrupted request"));

    let completed = events
        .iter()
        .find(|e| e["type"] == "item.completed" && e["item"]["type"] == "context_compaction")
        .unwrap();
    assert_eq!(completed["item"]["trigger"], "manual");
    assert_eq!(completed["item"]["status"], "completed");
    assert!(!events.iter().any(|e| e["item"]["type"] == "agent_message"));
    // Claude Code answers the boundary's context request after its result: the run still
    // shows the compacted estimate rather than the usage before the compaction.
    let usage = context_usage(&events);
    assert_eq!(
        usage.last().unwrap(),
        &json!({ "contextTokens": 6_200, "contextWindow": 200_000, "cachedTokens": null, "estimated": true })
    );
    assert_eq!(events.last().unwrap()["type"], "turn.completed");
    // No receipt: a restart compacts again instead of replaying an empty reply.
    let receipt = root.path().join("result.claude-receipt.json");
    let saved: Value = serde_json::from_slice(&std::fs::read(&receipt).unwrap()).unwrap();
    assert_eq!(saved["messageId"], "original");
}

#[tokio::test]
async fn compaction_with_nothing_to_compact_or_no_session_fails() {
    let root = TempDir::new().unwrap();
    let c = setup(&root);
    let mut sessionless = compaction_plan(&root);
    sessionless.as_object_mut().unwrap().remove("sessionId");
    let (result, events) = run_to_end(&c, sessionless).await;
    assert!(
        result
            .unwrap_err()
            .message
            .contains("no saved Claude Code session")
    );
    assert!(events.is_empty());

    std::fs::write(c.home.join(".claude/fixture-empty-session"), "").unwrap();
    let (result, events) = run_to_end(&c, compaction_plan(&root)).await;
    assert_eq!(result.unwrap_err().message, "Error: No messages to compact");
    assert!(!completes(&events));
}
