//! Reliability of the registered reply write and bounded reads through the
//! same entry point as the apps, public MCP and agent tool: duplicate clicks,
//! device races, lost responses, outages, partial batches and authority loss.
use super::*;
use crate::{config::MAIN_AGENT_ID, relay_fixture};
use cairn_contracts::Deliverable;

const OWNER: &str = "fixture-owner";

struct Fixture {
    _root: tempfile::TempDir,
    s: Arc<Service>,
    chat: String,
}

fn manages(args: &Value) -> bool {
    !matches!(text(args, "op"), "query" | "policy" | "pluginList")
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let s = Service::new(crate::config::Config::for_test(root.path()))
            .await
            .unwrap();
        relay_fixture::claimed(&s).await.unwrap();
        let chat = id();
        let conversation = json!({ "id": chat, "agentId": MAIN_AGENT_ID, "lifecycle": "active" });
        s.store
            .transaction(move |db| {
                db.save_conversation(&serde_json::from_value(conversation)?)?;
                Ok(())
            })
            .await
            .unwrap();
        Self {
            _root: root,
            s,
            chat,
        }
    }

    async fn call(&self, args: Value) -> Result<Value> {
        let context = ResumeContext::Human(OWNER.into());
        self.call_as(context, OWNER, args).await
    }

    async fn call_as(&self, context: ResumeContext, actor: &str, args: Value) -> Result<Value> {
        let manage = manages(&args);
        invoke(&self.s, context, actor, &self.chat, args, manage).await
    }

    async fn prepare(&self, items: Value, request: Option<&str>) -> Result<Value> {
        let mut args = json!({ "op": "prepare", "items": items });
        if let Some(request) = request {
            args["requestId"] = request.into();
        }
        self.call(args).await
    }

    async fn token(&self, op: &str, token: &Value) -> Result<Value> {
        self.call(json!({ "op": op, "token": token })).await
    }

    async fn artifacts(&self) -> Vec<Deliverable> {
        let chat = self.chat.clone();
        self.s
            .store
            .read(move |db| db.artifacts(Some(&chat)))
            .await
            .unwrap()
    }

    async fn keys(&self, prefix: &'static str) -> Vec<(String, Value)> {
        self.s.store.keys(prefix).await.unwrap()
    }

    async fn configure(&self, policy: Value) -> Result<Value> {
        let current = self.call(json!({ "op": "policy" })).await?;
        let mut args = json!({ "op": "configure", "revision": current["revision"] });
        args.as_object_mut()
            .unwrap()
            .extend(policy.as_object().unwrap().clone());
        self.call(args).await
    }

    async fn update_conversation(&self, change: impl FnOnce(&mut Value) + Send + 'static) {
        let chat = self.chat.clone();
        self.s
            .store
            .transaction(move |db| {
                let mut conversation = serde_json::to_value(db.conversation(&chat)?.unwrap())?;
                change(&mut conversation);
                db.save_conversation(&serde_json::from_value(conversation)?)?;
                Ok(())
            })
            .await
            .unwrap();
    }

    fn file(&self, id: &str) -> std::path::PathBuf {
        self.s.config.data_dir.join("artifacts").join(id)
    }

    async fn add_artifact(&self, name: &str, body: &[u8], visibility: &str) -> String {
        let artifact = id();
        let (chat, target) = (self.chat.clone(), artifact.clone());
        let directory = self.s.config.data_dir.join("artifacts");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join(&artifact), body).unwrap();
        let name = name.to_owned();
        let visibility = visibility.to_owned();
        let bytes = body.to_vec();
        self.s
            .store
            .transaction(move |db| {
                let (kind, media_type) = crate::artifacts::file::classify(&name, &bytes);
                db.insert_artifact(&Deliverable {
                    id: target.clone(),
                    chat_id: chat.clone(),
                    message_id: None,
                    key: name.clone(),
                    version: 1,
                    name: name.clone(),
                    title: name,
                    group: String::new(),
                    kind: kind.into(),
                    media_type: media_type.into(),
                    size: bytes.len() as u64,
                    digest: Some(hex::encode(Sha256::digest(&bytes))),
                    created_at: now(),
                    url: format!("/api/chats/{chat}/artifacts/{target}"),
                    preview_status: "none".into(),
                    excerpt: None,
                    visibility: Some(visibility),
                    public_token: None,
                    public_url: None,
                    width: None,
                    height: None,
                    duration: None,
                })
            })
            .await
            .unwrap();
        artifact
    }
}

fn item(title: &str, body: &str) -> Value {
    json!({ "title": title, "text": body })
}

fn revision(title: &str, body: &str, previous: &Value) -> Value {
    json!({ "title": title, "text": body, "previousId": previous })
}

fn statuses(receipt: &Value) -> Vec<&str> {
    receipt["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["status"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn prepare_replays_one_receipt_per_request_id_even_under_a_device_race() {
    let f = Fixture::new().await;
    let request = id();
    let items = json!([item("Summary", "# Summary\n\nFirst draft.")]);

    // Two devices submit the same reviewed proposal at the same moment.
    let (a, b) = tokio::join!(
        f.prepare(items.clone(), Some(&request)),
        f.prepare(items.clone(), Some(&request)),
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a["token"], b["token"]);
    assert_eq!(a["preparedAt"], b["preparedAt"]);
    assert_eq!(a["status"], "prepared");
    assert_eq!(a["visibility"], "private");
    assert_eq!(f.keys("reply-action:").await.len(), 1);
    assert_eq!(f.keys("reply-proposal:").await.len(), 1);

    let mut changed = items.clone();
    changed[0]["text"] = "# Summary\n\nAnother draft.".into();
    let reused = f.prepare(changed, Some(&request)).await.unwrap_err();
    assert_eq!(reused.status, 409);

    // Without a request ID every proposal is distinct.
    let first = f.prepare(items.clone(), None).await.unwrap();
    let second = f.prepare(items.clone(), None).await.unwrap();
    assert_ne!(first["token"], second["token"]);

    // A retried prepare after a lost execute response reports the outcome
    // instead of opening another proposal.
    let executed = f.token("execute", &a["token"]).await.unwrap();
    assert_eq!(executed["status"], "completed");
    let replay = f.prepare(items, Some(&request)).await.unwrap();
    assert_eq!(replay["token"], a["token"]);
    assert_eq!(replay["status"], "completed");
    assert_eq!(replay["results"], executed["results"]);
    assert_eq!(f.artifacts().await.len(), 1);
}

#[tokio::test]
async fn titles_fit_the_160_bytes_artifacts_store() {
    let f = Fixture::new().await;
    // 80 accented letters are 160 UTF-8 bytes: they prepare and save.
    let longest = "é".repeat(80);
    let prepared = f
        .prepare(json!([item(&longest, "# Note")]), None)
        .await
        .unwrap();
    let saved = f.token("execute", &prepared["token"]).await.unwrap();
    assert_eq!(saved["status"], "completed");
    let refused = f
        .prepare(json!([item(&format!("{longest}é"), "# Note")]), None)
        .await
        .unwrap_err();
    assert_eq!(refused.status, 400);
}

#[tokio::test]
async fn a_saved_artifact_marks_a_chat_another_person_created_as_reached() {
    let f = Fixture::new().await;
    let chat = f.chat.clone();
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "INSERT INTO conversation_writers(chat_id,account_id,agent_id,plugin_instructions,created_at) VALUES(?,'member',?,'',0)",
                rusqlite::params![chat, MAIN_AGENT_ID],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let prepared = f
        .prepare(json!([item("Report", "# Report")]), None)
        .await
        .unwrap();
    let executed = f.token("execute", &prepared["token"]).await.unwrap();
    assert_eq!(executed["status"], "completed");
    let chat = f.chat.clone();
    let reached =
        f.s.store
            .read(move |db| {
                Ok(db.0.query_row(
                "SELECT reached_by, reached_account_id FROM conversation_writers WHERE chat_id=?",
                [&chat],
                |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?)),
            )?)
            })
            .await
            .unwrap();
    assert_eq!(reached, (Some("person".into()), Some(OWNER.into())));
}

#[tokio::test]
async fn a_replayed_prepare_reports_its_receipt_after_the_original_is_deleted() {
    let f = Fixture::new().await;
    let base = f
        .prepare(json!([item("Base", "# Base\n\nOriginal.")]), None)
        .await
        .unwrap();
    let base = f.token("execute", &base["token"]).await.unwrap();
    let original = base["results"][0]["id"].clone();
    let request = id();
    let items = json!([revision("Base", "# Base\n\nEdited.", &original)]);
    let prepared = f.prepare(items.clone(), Some(&request)).await.unwrap();
    let executed = f.token("execute", &prepared["token"]).await.unwrap();
    assert_eq!(executed["status"], "completed");

    // Every version of the artifact is deleted before the lost response is retried.
    let chat = f.chat.clone();
    f.s.store
        .transaction(move |db| {
            db.0.execute("DELETE FROM artifacts WHERE chat_id=?", [&chat])?;
            Ok(())
        })
        .await
        .unwrap();
    let replay = f.prepare(items, Some(&request)).await.unwrap();
    assert_eq!(replay["token"], prepared["token"]);
    assert_eq!(replay["status"], "completed");
}

#[tokio::test]
async fn duplicate_execute_saves_each_item_once_and_both_clicks_see_the_outcome() {
    let f = Fixture::new().await;
    let items = json!([
        item("Plan", "# Plan\n\n- one"),
        item("Notes", "# Notes\n\nDetails."),
    ]);
    let prepared = f.prepare(items.clone(), Some(&id())).await.unwrap();
    let token = &prepared["token"];

    let (a, b) = tokio::join!(f.token("execute", token), f.token("execute", token));
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a["status"], "completed");
    assert_eq!(b["status"], "completed");
    assert_eq!(a["results"], b["results"]);

    let artifacts = f.artifacts().await;
    assert_eq!(artifacts.len(), 2);
    for (index, result) in a["results"].as_array().unwrap().iter().enumerate() {
        assert_eq!(result["status"], "saved");
        let saved = artifacts
            .iter()
            .find(|artifact| artifact.id == text(result, "id"))
            .expect("the receipt names committed metadata");
        let body = text(&items[index], "text");
        assert_eq!(saved.version, 1);
        assert_eq!(result["version"], 1);
        assert_eq!(saved.visibility.as_deref(), Some("private"));
        assert_eq!(saved.digest.as_deref(), Some(text(result, "digest")));
        assert_eq!(std::fs::read_to_string(f.file(&saved.id)).unwrap(), body);
    }
    assert!(f.keys("reply-proposal:").await.is_empty());

    // A late third click still reports the same, already committed result.
    let late = f.token("execute", token).await.unwrap();
    assert_eq!(late["results"], a["results"]);
    assert_eq!(f.artifacts().await.len(), 2);
}

#[tokio::test]
async fn stale_revision_fails_alone_retries_touch_only_unresolved_items_and_cancel_keeps_saved_ones()
 {
    let f = Fixture::new().await;
    let base = f
        .prepare(json!([item("Base", "# Base\n\nOriginal.")]), None)
        .await
        .unwrap();
    let base = f.token("execute", &base["token"]).await.unwrap();
    let original = &base["results"][0]["id"];

    let batch = f
        .prepare(
            json!([
                item("Fresh", "# Fresh\n\nNew page."),
                revision("Base", "# Base\n\nEdited on the phone.", original),
            ]),
            None,
        )
        .await
        .unwrap();
    assert_eq!(batch["items"][1]["before"], "# Base\n\nOriginal.");
    assert_eq!(batch["items"][1]["beforeVersion"], 1);

    // Another device saves a newer version of the same original first.
    let other = f
        .prepare(
            json!([revision("Base", "# Base\n\nEdited on the web.", original)]),
            None,
        )
        .await
        .unwrap();
    let other = f.token("execute", &other["token"]).await.unwrap();
    assert_eq!(other["results"][0]["version"], 2);

    let partial = f.token("execute", &batch["token"]).await.unwrap();
    assert_eq!(partial["status"], "partial");
    assert_eq!(statuses(&partial), ["saved", "stale"]);
    assert!(text(&partial["results"][1], "error").contains("latest private Markdown"));
    assert_eq!(f.artifacts().await.len(), 3);

    // A retry changes nothing: the saved one is never saved twice, and the stale one needs a
    // new review.
    let retried = f.token("execute", &batch["token"]).await.unwrap();
    assert_eq!(retried["status"], "partial");
    assert_eq!(retried["results"], partial["results"]);
    assert_eq!(statuses(&retried), ["saved", "stale"]);
    assert_eq!(f.artifacts().await.len(), 3);
    let status = f.token("status", &batch["token"]).await.unwrap();
    assert_eq!(status["results"], retried["results"]);

    // Nothing is left to save or cancel, and the reviewed content is gone.
    let cancelled = f.token("cancel", &batch["token"]).await.unwrap();
    assert_eq!(cancelled["results"], partial["results"]);
    assert!(f.keys("reply-proposal:").await.is_empty());
    assert_eq!(f.artifacts().await.len(), 3);

    // A batch whose only item went stale saved nothing: it failed, with nothing to retry.
    let latest = &other["results"][0]["id"];
    let lone = f
        .prepare(
            json!([revision("Base", "# Base\n\nToo late.", latest)]),
            None,
        )
        .await
        .unwrap();
    let newer = f
        .prepare(json!([revision("Base", "# Base\n\nFirst.", latest)]), None)
        .await
        .unwrap();
    f.token("execute", &newer["token"]).await.unwrap();
    let failed = f.token("execute", &lone["token"]).await.unwrap();
    assert_eq!(failed["status"], "failed");
    assert_eq!(statuses(&failed), ["stale"]);
}

#[tokio::test]
async fn status_reports_the_true_outcome_after_a_lost_response_and_expiry_purges_the_proposal() {
    let f = Fixture::new().await;
    let executed = f
        .prepare(json!([item("Saved", "# Saved")]), None)
        .await
        .unwrap();
    let saved = f.token("execute", &executed["token"]).await.unwrap();
    // The execute response was lost: status is the source of truth.
    let truth = f.token("status", &executed["token"]).await.unwrap();
    assert_eq!(truth["status"], "completed");
    assert_eq!(truth["results"], saved["results"]);

    let stale = f
        .prepare(json!([item("Later", "# Later")]), None)
        .await
        .unwrap();
    let token = text(&stale, "token").to_owned();
    let deadline = stale["expiresAt"].as_i64().unwrap();
    let (receipt_key, mut receipt) = f
        .keys("reply-action:")
        .await
        .into_iter()
        .find(|(key, _)| key.ends_with(&token))
        .unwrap();
    let payload_key = receipt_key.replace("reply-action:", "reply-proposal:");
    let bounded = payload_key.clone();
    f.s.store
        .read(move |db| {
            assert!(db.kv_as_at::<Value>(&bounded, deadline - 1)?.is_some());
            assert!(db.kv_as_at::<Value>(&bounded, deadline)?.is_none());
            Ok(())
        })
        .await
        .unwrap();

    receipt["expiresAt"] = (now() - 1).into();
    f.s.store.set(&receipt_key, receipt, None).await.unwrap();
    let expired = f.token("status", &stale["token"]).await.unwrap();
    assert_eq!(expired["status"], "expired");
    assert_eq!(statuses(&expired), ["pending"]);
    let late = f.token("execute", &stale["token"]).await.unwrap();
    assert_eq!(late["status"], "expired");
    let cancel = f.token("cancel", &stale["token"]).await.unwrap();
    assert_eq!(cancel["status"], "expired");
    assert_eq!(f.artifacts().await.len(), 1);
}

#[tokio::test]
async fn writes_receipts_and_policy_need_the_person_in_the_apps() {
    let f = Fixture::new().await;
    let owner = f
        .prepare(json!([item("Owner", "# Owner")]), None)
        .await
        .unwrap();

    // A public grant of the same account reads, but never writes or redeems.
    let grant = relay_fixture::grant(&f.s, &["read", "manage"]).await;
    let digest = crate::auth::digest(&grant);
    let public = ResumeContext::Public(vec!["read".into(), "manage".into()], Some(digest));
    for args in [
        json!({ "op": "status", "token": owner["token"] }),
        json!({ "op": "execute", "token": owner["token"] }),
        json!({ "op": "cancel", "token": owner["token"] }),
        json!({ "op": "prepare", "items": [item("Public", "# Public")] }),
        json!({ "op": "configure", "enabled": false, "maxBytes": 10, "maxItems": 1 }),
    ] {
        let op = text(&args, "op").to_owned();
        let error = f.call_as(public.clone(), OWNER, args).await.unwrap_err();
        assert_eq!(error.status, 403, "{op}");
    }
    let policy = f
        .call_as(public, OWNER, json!({ "op": "policy" }))
        .await
        .unwrap();
    assert_eq!(policy["enabled"], true);

    let intruder = ResumeContext::Human("someone-else".into());
    let args = json!({ "op": "status", "token": owner["token"] });
    let error = f.call_as(intruder, "someone-else", args).await.unwrap_err();
    assert_eq!(error.status, 403);
    let untouched = f.token("status", &owner["token"]).await.unwrap();
    assert_eq!(untouched["status"], "prepared");
    assert!(f.artifacts().await.is_empty());
}

#[tokio::test]
async fn saved_writes_and_policy_changes_are_audited_and_deletion_forgets_receipts() {
    let f = Fixture::new().await;
    let proposal = f
        .prepare(json!([item("Notes", "# Notes")]), Some(&id()))
        .await
        .unwrap();
    let done = f.token("execute", &proposal["token"]).await.unwrap();
    assert_eq!(done["status"], "completed");
    f.configure(json!({ "enabled": true, "maxBytes": 4096, "maxItems": 2 }))
        .await
        .unwrap();
    let audit: Vec<(String, Value)> =
        f.s.store
            .read(|db| {
                let mut rows =
                    db.0.prepare("SELECT action, detail FROM audit ORDER BY rowid")?;
                let rows = rows
                    .query_map([], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows
                    .into_iter()
                    .map(|(action, detail)| (action, serde_json::from_str(&detail).unwrap()))
                    .collect())
            })
            .await
            .unwrap();
    let saved = audit
        .iter()
        .find(|(action, _)| action == "reply.artifact.saved")
        .expect("saved write audited");
    assert_eq!(saved.1["receipt"], proposal["token"]);
    assert_eq!(saved.1["artifactId"], done["results"][0]["id"]);
    assert_eq!(saved.1["actor"], OWNER);
    let policy = audit
        .iter()
        .find(|(action, _)| action == "reply.policy.updated")
        .expect("policy change audited");
    assert_eq!(policy.1["policy"]["maxItems"], 2);

    let open = f
        .prepare(json!([item("Draft", "# Draft")]), Some(&id()))
        .await
        .unwrap();
    assert_eq!(open["status"], "prepared");
    for root in ["reply-action:", "reply-action-id:", "reply-proposal:"] {
        assert!(!f.keys(root).await.is_empty(), "{root}");
    }
    let chat = f.chat.clone();
    f.s.store
        .transaction(move |db| forget(db, &chat))
        .await
        .unwrap();
    for root in ["reply-action:", "reply-action-id:", "reply-proposal:"] {
        assert!(f.keys(root).await.is_empty(), "{root}");
    }
}

#[tokio::test]
async fn a_lost_notebook_write_replays_its_receipt_after_the_switch_turns_off() {
    let f = Fixture::new().await;
    let human = ResumeContext::Human(OWNER.into());
    let publish = json!({
        "op": "publish", "requestId": id(), "blockId": "plan", "expectedRevision": 0, "text": "Shared",
    });
    let invoke = |args: Value, agent: Option<String>| {
        crate::interactive_reply::notebook::invoke(
            &f.s,
            human.clone(),
            OWNER,
            &f.chat,
            args,
            true,
            false,
            agent,
        )
    };
    let first = invoke(publish.clone(), None).await.unwrap();
    f.configure(json!({ "enabled": false, "maxBytes": 4096, "maxItems": 1, "blockedAgents": [MAIN_AGENT_ID] }))
        .await
        .unwrap();

    // The retry learns that the first attempt was applied.
    let replayed = invoke(publish.clone(), None).await.unwrap();
    assert_eq!(replayed["receipt"]["replayed"], json!(true));
    assert_eq!(
        replayed["receipt"]["revision"],
        first["receipt"]["revision"]
    );
    // A new request still meets the switch, and a blocked agent learns nothing.
    let mut fresh = publish.clone();
    fresh["requestId"] = id().into();
    fresh["expectedRevision"] = first["receipt"]["revision"].clone();
    assert_eq!(invoke(fresh, None).await.unwrap_err().status, 403);
    assert_eq!(
        invoke(publish, Some(MAIN_AGENT_ID.to_owned()))
            .await
            .unwrap_err()
            .status,
        403
    );
}

#[tokio::test]
async fn the_policy_governs_notebook_writes_and_blocked_agents() {
    let f = Fixture::new().await;
    admit_notebook(&f.s, None, true, false).await.unwrap();
    f.configure(json!({ "enabled": false, "maxBytes": 4096, "maxItems": 1, "blockedAgents": [MAIN_AGENT_ID] }))
        .await
        .unwrap();
    // The emergency switch stops writes but keeps reading and removing your own view.
    assert_eq!(
        admit_notebook(&f.s, None, true, false)
            .await
            .unwrap_err()
            .status,
        403
    );
    admit_notebook(&f.s, None, true, true).await.unwrap();
    admit_notebook(&f.s, None, false, false).await.unwrap();
    // A blocked agent can neither read nor write.
    let agent = Some(MAIN_AGENT_ID.to_owned());
    assert_eq!(
        admit_notebook(&f.s, agent.clone(), false, false)
            .await
            .unwrap_err()
            .status,
        403
    );
    assert_eq!(
        admit_notebook(&f.s, agent, true, true)
            .await
            .unwrap_err()
            .status,
        403
    );
    admit_notebook(&f.s, Some("other-agent".into()), false, false)
        .await
        .unwrap();

    // The switch is enforced again inside the write transaction, and blocked
    // agent IDs are stored canonically whatever form the owner typed.
    let save = json!({
        "op": "publish", "requestId": id(), "blockId": "plan", "expectedRevision": 0, "text": "Shared",
    });
    let human = ResumeContext::Human(OWNER.into());
    let late = crate::interactive_reply::notebook::invoke(
        &f.s,
        human.clone(),
        OWNER,
        &f.chat,
        save.clone(),
        true,
        false,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(late.status, 403);
    let shown = f
        .configure(json!({ "enabled": true, "maxBytes": 4096, "maxItems": 1, "blockedAgents": [format!("{{{MAIN_AGENT_ID}}}")] }))
        .await
        .unwrap();
    assert_eq!(shown["blockedAgents"], json!([MAIN_AGENT_ID]));
    let blocked = crate::interactive_reply::notebook::invoke(
        &f.s,
        human,
        OWNER,
        &f.chat,
        save,
        true,
        false,
        Some(MAIN_AGENT_ID.to_owned()),
    )
    .await
    .unwrap_err();
    assert_eq!(blocked.status, 403);

    // Only a person records a shared decision; a public grant is refused before any write.
    let grant = relay_fixture::grant(&f.s, &["read", "manage"]).await;
    let public = ResumeContext::Public(
        vec!["read".into(), "manage".into()],
        Some(crate::auth::digest(&grant)),
    );
    let decide = json!({
        "op": "decide", "requestId": id(), "blockId": "plan", "expectedRevision": 0, "text": "Yes",
    });
    let refused = crate::interactive_reply::notebook::invoke(
        &f.s, public, OWNER, &f.chat, decide, true, false, None,
    )
    .await
    .unwrap_err();
    assert_eq!(refused.status, 403);
    assert!(f.keys("reply-notebook:").await.is_empty());
}

#[tokio::test]
async fn authority_outage_fails_closed_and_the_retry_completes_once() {
    let f = Fixture::new().await;
    let prepared = f
        .prepare(json!([item("Report", "# Report")]), None)
        .await
        .unwrap();

    relay_fixture::authority_unavailable(&f.s, true).await;
    let timeout = f.token("execute", &prepared["token"]).await.unwrap_err();
    assert_eq!(timeout.status, 503);
    assert_eq!(
        f.token("status", &prepared["token"])
            .await
            .unwrap_err()
            .status,
        503
    );
    assert!(f.artifacts().await.is_empty());

    relay_fixture::authority_unavailable(&f.s, false).await;
    let status = f.token("status", &prepared["token"]).await.unwrap();
    assert_eq!(status["status"], "prepared");
    let done = f.token("execute", &prepared["token"]).await.unwrap();
    assert_eq!(done["status"], "completed");
    assert_eq!(f.artifacts().await.len(), 1);
}

#[tokio::test]
async fn policy_revision_and_switches_bind_each_operation() {
    let f = Fixture::new().await;
    let request = id();
    let items = json!([item("Draft", "# Draft")]);
    let prepared = f.prepare(items.clone(), Some(&request)).await.unwrap();

    let policy = json!({ "enabled": true, "maxBytes": 4096, "maxItems": 1 });
    f.configure(policy.clone()).await.unwrap();
    let current = f.call(json!({ "op": "policy" })).await.unwrap();
    assert_eq!(current["maxItems"], 1);
    assert_eq!(
        f.token("execute", &prepared["token"])
            .await
            .unwrap_err()
            .status,
        409
    );
    assert_eq!(
        f.prepare(items.clone(), Some(&request))
            .await
            .unwrap_err()
            .status,
        409
    );
    assert_eq!(
        f.token("status", &prepared["token"]).await.unwrap()["status"],
        "prepared"
    );
    assert!(f.artifacts().await.is_empty());

    let two = json!([item("A", "# A"), item("B", "# B")]);
    assert_eq!(f.prepare(two, None).await.unwrap_err().status, 400);
    let large = json!([item("Large", &format!("# Large\n\n{}", "x".repeat(4096)))]);
    assert_eq!(f.prepare(large, None).await.unwrap_err().status, 413);
    let invalid = json!({ "enabled": true, "maxBytes": 4096, "maxItems": 6 });
    assert_eq!(f.configure(invalid).await.unwrap_err().status, 400);
    let unknown =
        json!({ "enabled": true, "maxBytes": 4096, "maxItems": 1, "blockedAgents": ["x"] });
    assert_eq!(f.configure(unknown).await.unwrap_err().status, 400);

    // Configure is owner-only from the apps; a public grant or a read-scoped
    // transport cannot change it, even with manage scope.
    let grant = relay_fixture::grant(&f.s, &["read", "manage"]).await;
    let public = ResumeContext::Public(
        vec!["read".into(), "manage".into()],
        Some(crate::auth::digest(&grant)),
    );
    let mut configure = policy.clone();
    configure["op"] = "configure".into();
    assert_eq!(
        f.call_as(public, OWNER, configure.clone())
            .await
            .unwrap_err()
            .status,
        403
    );
    let context = ResumeContext::Human(OWNER.into());
    let read_only = invoke(&f.s, context.clone(), OWNER, &f.chat, configure, false).await;
    assert_eq!(read_only.unwrap_err().status, 403);
    let query = json!({ "op": "query", "kind": "conversation", "id": "self" });
    let as_write = invoke(&f.s, context, OWNER, &f.chat, query.clone(), true).await;
    assert_eq!(as_write.unwrap_err().status, 403);

    let open = f.prepare(items.clone(), None).await.unwrap();
    let plugins = json!({
        "op": "pluginList", "pluginId": "example", "instanceId": id(), "resourceType": "file",
    });
    let plugin_query = json!({ "op": "query", "kind": "plugin", "id": id() });
    let refusal = "This operation is unavailable for the current conversation and authority.";
    // The third list passes the policy: it may still fail later (this fixture has no plugin
    // instance), but never with the policy's own refusal.
    for (switch, denied_ops, allowed_ops, past_policy) in [
        (
            json!({ "enabled": false }),
            vec![query.clone(), plugins.clone(), items.clone()],
            vec![],
            vec![],
        ),
        (
            json!({ "blockedAgents": [MAIN_AGENT_ID] }),
            vec![query.clone(), items.clone()],
            vec![],
            vec![],
        ),
        (
            // A plugin read answers to the plugins switch alone.
            json!({ "queries": false }),
            vec![query.clone()],
            vec![items.clone()],
            vec![plugins.clone()],
        ),
        (
            json!({ "plugins": false }),
            vec![plugins.clone(), plugin_query.clone()],
            vec![items.clone(), query.clone()],
            vec![],
        ),
    ] {
        let mut next = policy.clone();
        next.as_object_mut()
            .unwrap()
            .extend(switch.as_object().unwrap().clone());
        f.configure(next).await.unwrap();
        let run = |args: Value| async {
            if args.is_array() {
                f.prepare(args, None).await
            } else {
                f.call(args).await
            }
        };
        for args in denied_ops {
            let label = format!("{switch} {args}");
            let error = run(args).await.unwrap_err();
            assert_eq!(error.status, 403, "{label}");
            assert_eq!(error.message, refusal, "{label}");
        }
        for args in allowed_ops {
            run(args).await.unwrap();
        }
        for args in past_policy {
            let label = format!("{switch} {args}");
            if let Err(error) = run(args).await {
                assert_ne!(error.message, refusal, "{label}");
            }
        }
        // The user can always see and stop what was already proposed.
        let status = f.token("status", &open["token"]).await.unwrap();
        assert_eq!(status["status"], "prepared", "{switch}");
    }
    // With every switch on, a plugin result this principal never started
    // (so the policy cannot tell which plugin it belongs to) is refused.
    f.configure(policy.clone()).await.unwrap();
    assert_eq!(f.call(plugin_query).await.unwrap_err().status, 403);
    let cancelled = f.token("cancel", &open["token"]).await.unwrap();
    assert_eq!(cancelled["status"], "cancelled");
    assert!(f.artifacts().await.is_empty());
}

#[tokio::test]
async fn closed_or_reassigned_conversations_deny_reads_and_writes_without_writing() {
    let f = Fixture::new().await;
    let request = id();
    let items = json!([item("Pending", "# Pending")]);
    let prepared = f.prepare(items.clone(), Some(&request)).await.unwrap();
    let query = json!({ "op": "query", "kind": "conversation", "id": "self" });

    // A proposal reviewed for one agent never executes for its replacement,
    // and its request ID cannot be replayed into the new agent's scope.
    f.update_conversation(|chat| chat["agentId"] = id().into())
        .await;
    assert_eq!(
        f.token("execute", &prepared["token"])
            .await
            .unwrap_err()
            .status,
        409
    );
    assert_eq!(
        f.prepare(items, Some(&request)).await.unwrap_err().status,
        409
    );
    let status = f.token("status", &prepared["token"]).await.unwrap();
    assert_eq!(status["status"], "prepared");
    assert_eq!(status["agent"], MAIN_AGENT_ID);
    assert!(f.artifacts().await.is_empty());

    f.update_conversation(|chat| chat["agentId"] = MAIN_AGENT_ID.into())
        .await;

    f.update_conversation(|chat| chat["lifecycle"] = "deleted".into())
        .await;
    for result in [
        f.token("execute", &prepared["token"]).await,
        f.token("cancel", &prepared["token"]).await,
        f.call(query).await,
        f.prepare(json!([item("Other", "# Other")]), None).await,
    ] {
        assert_eq!(result.unwrap_err().status, 409);
    }
    assert!(f.artifacts().await.is_empty());
    assert!(
        !f.s.config.data_dir.join("artifacts").exists() || {
            std::fs::read_dir(f.s.config.data_dir.join("artifacts"))
                .unwrap()
                .next()
                .is_none()
        }
    );
}

#[tokio::test]
async fn table_queries_page_with_revision_bound_cursors_and_self_names_the_chat() {
    let f = Fixture::new().await;
    let body = "name,score\nada,9\nbob,4\ncy,7\n";
    let artifact = id();
    let (chat, target) = (f.chat.clone(), artifact.clone());
    let directory = f.s.config.data_dir.join("artifacts");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join(&artifact), body).unwrap();
    f.s.store
        .transaction(move |db| {
            let (kind, media_type) =
                crate::artifacts::file::classify("scores.csv", body.as_bytes());
            db.insert_artifact(&Deliverable {
                id: target.clone(),
                chat_id: chat.clone(),
                message_id: None,
                key: "scores".into(),
                version: 1,
                name: "scores.csv".into(),
                title: "Scores".into(),
                group: String::new(),
                kind: kind.into(),
                media_type: media_type.into(),
                size: body.len() as u64,
                digest: Some(hex::encode(Sha256::digest(body.as_bytes()))),
                created_at: now(),
                url: format!("/api/chats/{chat}/artifacts/{target}"),
                preview_status: "none".into(),
                excerpt: None,
                visibility: Some("private".into()),
                public_token: None,
                public_url: None,
                width: None,
                height: None,
                duration: None,
            })
        })
        .await
        .unwrap();

    let mut query = json!({
        "op": "query", "kind": "artifact", "id": artifact, "sort": "score", "limit": 2,
    });
    let first = f.call(query.clone()).await.unwrap();
    assert_eq!(first["total"], 3);
    assert_eq!(first["partial"], true);
    assert_eq!(
        first["rows"],
        json!([{ "name": "bob", "score": 4 }, { "name": "cy", "score": 7 }])
    );
    query["cursor"] = first["nextCursor"].clone();
    let second = f.call(query.clone()).await.unwrap();
    assert_eq!(second["rows"], json!([{ "name": "ada", "score": 9 }]));
    assert!(second["nextCursor"].is_null());

    // A cursor never continues a different query or another principal's read.
    query["descending"] = true.into();
    assert_eq!(f.call(query.clone()).await.unwrap_err().status, 409);
    query["descending"] = false.into();
    let grant = relay_fixture::grant(&f.s, &["read"]).await;
    let public = ResumeContext::Public(vec!["read".into()], Some(crate::auth::digest(&grant)));
    let other = f.call_as(public, OWNER, query).await.unwrap_err();
    assert_eq!(other.status, 409);

    let own = f
        .call(json!({ "op": "query", "kind": "conversation", "id": "self" }))
        .await
        .unwrap();
    assert_eq!(own["source"], format!("conversation:{}", f.chat));
    let foreign = json!({ "op": "query", "kind": "conversation", "id": id() });
    assert_eq!(f.call(foreign).await.unwrap_err().status, 403);
}

#[tokio::test]
async fn a_retried_revision_prepare_reports_the_saved_outcome_after_a_lost_response() {
    let f = Fixture::new().await;
    let base = f
        .prepare(json!([item("Base", "# Base")]), None)
        .await
        .unwrap();
    let base = f.token("execute", &base["token"]).await.unwrap();
    let request = id();
    let items = json!([revision(
        "Base",
        "# Base\n\nRevised.",
        &base["results"][0]["id"]
    )]);
    let prepared = f.prepare(items.clone(), Some(&request)).await.unwrap();
    let saved = f.token("execute", &prepared["token"]).await.unwrap();
    assert_eq!(saved["results"][0]["version"], 2);

    // The device never saw the response and repeats the same prepare. The
    // original is no longer the latest version, but this request already saved it.
    let replay = f.prepare(items, Some(&request)).await.unwrap();
    assert_eq!(replay["token"], prepared["token"]);
    assert_eq!(replay["status"], "completed");
    assert_eq!(replay["results"], saved["results"]);
    assert_eq!(f.artifacts().await.len(), 2);
}

#[tokio::test]
async fn a_stale_policy_screen_never_undoes_a_newer_change() {
    let f = Fixture::new().await;
    let seen = f.call(json!({ "op": "policy" })).await.unwrap();
    // Another device switches writes off after this screen was read.
    f.configure(json!({ "enabled": false, "maxBytes": 4096, "maxItems": 1 }))
        .await
        .unwrap();
    let stale = json!({
        "op": "configure", "revision": seen["revision"], "enabled": true, "maxBytes": 4096, "maxItems": 2,
    });
    assert_eq!(f.call(stale).await.unwrap_err().status, 409);
    let missing = json!({ "op": "configure", "enabled": true, "maxBytes": 4096, "maxItems": 2 });
    assert_eq!(f.call(missing).await.unwrap_err().status, 400);
    let current = f.call(json!({ "op": "policy" })).await.unwrap();
    assert_eq!(current["enabled"], false);
    assert_ne!(current["revision"], seen["revision"]);
}

#[tokio::test]
async fn the_owner_moderates_through_the_public_grant_but_agents_never_do() {
    use crate::interactive_reply::notebook::invoke as notebook;
    let f = Fixture::new().await;
    let member = "account:member";
    let published = notebook(
        &f.s,
        ResumeContext::Human(member.into()),
        member,
        &f.chat,
        json!({ "op": "publish", "requestId": id(), "blockId": "plan", "expectedRevision": 0, "text": "Shared" }),
        true,
        false,
        None,
    )
    .await
    .unwrap();
    let revision = published["receipt"]["revision"].clone();
    let grant = relay_fixture::grant(&f.s, &["read", "manage"]).await;
    let public = ResumeContext::Public(
        vec!["read".into(), "manage".into()],
        Some(crate::auth::digest(&grant)),
    );
    let revoked = notebook(
        &f.s,
        public,
        OWNER,
        &f.chat,
        json!({ "op": "revoke", "requestId": id(), "blockId": "plan", "expectedRevision": revision }),
        true,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(revoked["shared"], json!([]));
}

#[tokio::test]
async fn blocked_agent_gets_403_on_notebook_replay_and_list_and_uuids_canonicalize() {
    use crate::interactive_reply::notebook::invoke as notebook;
    let f = Fixture::new().await;
    let req = id();
    let initial = notebook(
        &f.s,
        ResumeContext::Human(OWNER.into()),
        OWNER,
        &f.chat,
        json!({
            "op": "publish",
            "requestId": req,
            "blockId": "plan",
            "expectedRevision": 0,
            "text": "Shared",
        }),
        true,
        false,
        Some(MAIN_AGENT_ID.to_owned()),
    )
    .await
    .unwrap();
    assert_eq!(initial["receipt"]["replayed"], false);

    // Block the agent in policy; probing with a mismatched replay or listing returns 403, not 409.
    let policy = f.call(json!({ "op": "policy" })).await.unwrap();
    f.call(json!({
        "op": "configure",
        "revision": policy["revision"],
        "enabled": true,
        "maxBytes": 4096,
        "maxItems": 2,
        "blockedAgents": [MAIN_AGENT_ID],
    }))
    .await
    .unwrap();
    let probe = notebook(
        &f.s,
        ResumeContext::Human(OWNER.into()),
        OWNER,
        &f.chat,
        json!({
            "op": "publish",
            "requestId": req,
            "blockId": "plan",
            "expectedRevision": 0,
            "text": "Different",
        }),
        true,
        false,
        Some(MAIN_AGENT_ID.to_owned()),
    )
    .await
    .unwrap_err();
    assert_eq!(probe.status, 403);
    let list_err = notebook(
        &f.s,
        ResumeContext::Human(OWNER.into()),
        OWNER,
        &f.chat,
        json!({ "op": "list" }),
        false,
        false,
        Some(MAIN_AGENT_ID.to_owned()),
    )
    .await
    .unwrap_err();
    assert_eq!(list_err.status, 403);

    // Unblock agent and verify uppercase/lowercase UUIDs work across prepare, status, and query.
    let policy2 = f.call(json!({ "op": "policy" })).await.unwrap();
    f.call(json!({
        "op": "configure",
        "revision": policy2["revision"],
        "enabled": true,
        "maxBytes": 4096,
        "maxItems": 2,
        "blockedAgents": [],
    }))
    .await
    .unwrap();
    let prep_req = id();
    let prepared = f
        .call(json!({
            "op": "prepare",
            "requestId": prep_req.to_ascii_uppercase(),
            "items": [{ "title": "Notes", "text": "# Hello" }],
        }))
        .await
        .unwrap();
    let token = text(&prepared, "token").to_owned();
    let replayed = f
        .call(json!({
            "op": "prepare",
            "requestId": prep_req.to_ascii_lowercase(),
            "items": [{ "title": "Notes", "text": "# Hello" }],
        }))
        .await
        .unwrap();
    assert_eq!(text(&replayed, "token"), token);
    let checked = f
        .call(json!({
            "op": "status",
            "token": token.to_ascii_uppercase(),
        }))
        .await
        .unwrap();
    assert_eq!(text(&checked, "token"), token);
}

#[tokio::test]
async fn prepare_replay_policy_tighten_target_precheck_and_header_only_csv() {
    let f = Fixture::new().await;
    // Prepare 2 items, then tighten maxItems to 1: replaying the requestId returns 409, not 400.
    let req = id();
    let two = json!([item("One", "# 1"), item("Two", "# 2")]);
    f.prepare(two.clone(), Some(&req)).await.unwrap();
    f.configure(json!({
        "enabled": true,
        "maxBytes": 4096,
        "maxItems": 1,
    }))
    .await
    .unwrap();
    let tightened = f.prepare(two, Some(&req)).await.unwrap_err();
    assert_eq!(tightened.status, 409);

    // Pre-checking target eligibility rejects a large non-Markdown artifact with 409 before
    // streaming its bytes, and rejects a 0-byte Markdown artifact with a Markdown-specific 400.
    let big_bin = f
        .add_artifact("big.bin", &vec![b'x'; 60_000], "private")
        .await;
    let wrong_kind = f
        .prepare(
            json!([{
                "title": "Revised",
                "text": "# Revised",
                "previousId": big_bin,
            }]),
            Some(&id()),
        )
        .await
        .unwrap_err();
    assert_eq!(wrong_kind.status, 409);

    let empty_md = f.add_artifact("empty.md", b"", "private").await;
    let empty_err = f
        .prepare(
            json!([{
                "title": "Revised",
                "text": "# Revised",
                "previousId": empty_md,
            }]),
            Some(&id()),
        )
        .await
        .unwrap_err();
    assert_eq!(empty_err.status, 400);
    assert!(
        empty_err.message.contains("Empty artifacts"),
        "{}",
        empty_err.message
    );

    // Header-only CSV preserves its header column names and rejects unknown sort columns.
    let header_csv = f
        .add_artifact("empty.csv", b"alpha,beta\n", "private")
        .await;
    let ok = f
        .call(json!({
            "op": "query",
            "kind": "artifact",
            "id": header_csv,
            "sort": "alpha",
        }))
        .await
        .unwrap();
    assert_eq!(ok["columns"], json!(["alpha", "beta"]));
    assert_eq!(ok["rows"], json!([]));
    let bad_sort = f
        .call(json!({
            "op": "query",
            "kind": "artifact",
            "id": header_csv,
            "sort": "missing",
        }))
        .await
        .unwrap_err();
    assert_eq!(bad_sort.status, 400);
}
