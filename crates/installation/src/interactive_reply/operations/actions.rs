//! A single registered write: publish reviewed Markdown as a private version.
//! The token identifies immutable inputs bound to a single principal and chat.
//! Receipts and artifact metadata commit in the same store transaction.
use super::*;
use crate::artifacts;
use cairn_contracts::{Deliverable, EventKind};
use std::io::Write;
use tempfile::NamedTempFile;

const REVIEW_MS: i64 = 10 * 60_000;
const AUDIT_MS: i64 = 30 * 24 * 60 * 60_000;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Prepare {
    items: Vec<Item>,
    request_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Item {
    title: String,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    token: String,
    actor: String,
    chat_id: String,
    agent: String,
    policy: String,
    prepared_at: i64,
    expires_at: i64,
    bytes: usize,
    results: Vec<Value>,
}

impl Receipt {
    fn open(&self) -> bool {
        self.open_at(now())
    }

    fn open_at(&self, at: i64) -> bool {
        self.expires_at > at && self.results.iter().any(unresolved)
    }

    fn result(&self) -> Result<Value> {
        // A batch that saved something never reads as if nothing happened.
        let saved = self.results.iter().any(|r| r["status"] == "saved");
        let status = if self.results.iter().all(|r| r["status"] == "saved") {
            "completed"
        } else if self.results.iter().any(|r| r["status"] == "cancelled") {
            if saved {
                "partial-cancelled"
            } else {
                "cancelled"
            }
        } else if !self.results.iter().any(unresolved) {
            // Only saved items and stale ones, which no retry can save, remain.
            if saved { "partial" } else { "failed" }
        } else if !self.open() {
            if saved { "partial-expired" } else { "expired" }
        } else if self.results.iter().all(|r| r["status"] == "pending") {
            "prepared"
        } else if saved {
            "partial"
        } else {
            // Nothing saved yet, but failed or pending items can still be retried.
            "retryable"
        };
        let mut result = serde_json::to_value(self)?;
        result["status"] = status.into();
        Ok(result)
    }

    fn save(&self, db: &Db<'_>, scope: &Scope) -> Result<()> {
        db.set_as(
            &receipt_key(scope, &self.token),
            self,
            Some(self.prepared_at + AUDIT_MS),
        )?;
        if !self.open() {
            db.delete(&payload_key(scope, &self.token))?;
        }
        Ok(())
    }
}

fn unresolved(result: &Value) -> bool {
    result["status"] == "pending" || result["status"] == "failed"
}

fn receipt_key(scope: &Scope, token: &str) -> String {
    format!("reply-action:{}:{}:{token}", scope.chat, scope.principal)
}

fn payload_key(scope: &Scope, token: &str) -> String {
    format!("reply-proposal:{}:{}:{token}", scope.chat, scope.principal)
}

fn receipt(db: &Db<'_>, scope: &Scope, token: &str) -> Result<Receipt> {
    let receipt: Receipt = db.kv_as(&receipt_key(scope, token))?.ok_or_else(|| {
        Error::not_found("No receipt for this account, conversation and request.")
    })?;
    if receipt.chat_id != scope.chat || receipt.actor != scope.actor {
        return Err(denied());
    }
    Ok(receipt)
}

fn validate(items: &mut [Item], config: &Policy) -> Result<usize> {
    if items.is_empty() || items.len() > config.max_items {
        return Err(Error::bad(
            "Check the batch size against the current action policy.",
        ));
    }
    let mut selected = std::collections::HashSet::new();
    let mut bytes = 0;
    for item in items {
        if item.title.trim().is_empty()
            // Artifact titles are stored with a 160-byte limit.
            || item.title.len() > 160
            || item.title.chars().any(char::is_control)
            || item.text.trim().is_empty()
            || item.text.contains('\0')
            || artifacts::file::classify("reply.md", item.text.as_bytes()).0 != "markdown"
        {
            return Err(Error::bad(
                "Provide a single-line title of at most 160 bytes and nonempty UTF-8 Markdown.",
            ));
        }
        if let Some(previous) = &mut item.previous_id {
            *previous = super::canonical_uuid(previous)?;
            if !selected.insert(previous.clone()) {
                return Err(Error::bad("Select each original version only once."));
            }
        }
        bytes += item.text.len();
    }
    if bytes > config.max_bytes {
        return Err(Error::too_large(
            "Reduce the batch to the allowed number of bytes.",
        ));
    }
    Ok(bytes)
}

fn target<'a>(existing: &'a [Deliverable], item: &Item) -> Result<Option<&'a Deliverable>> {
    let Some(previous) = &item.previous_id else {
        return Ok(None);
    };
    let original = existing
        .iter()
        .find(|f| f.id == *previous)
        .ok_or_else(stale)?;
    if original.kind != "markdown"
        || original.visibility.as_deref() == Some("public")
        || original.version + 1 != artifacts::next_version(existing, &original.key)
    {
        return Err(stale());
    }
    Ok(Some(original))
}

fn stale() -> Error {
    Error::conflict("Review the latest private Markdown version before saving a revision.")
}

fn scope_changed() -> Error {
    Error::conflict("The workspace policy or conversation agent changed. Prepare again.")
}

pub(super) async fn prepare(
    s: &Service,
    scope: &Scope,
    context: ResumeContext,
    mut input: Prepare,
) -> Result<Value> {
    if let Some(request) = &mut input.request_id {
        *request = super::canonical_uuid(request)?;
    }
    // Check an existing requestId first so a retried prepare after a tightened policy returns
    // 409 Conflict instead of 400/413 against the new limits.
    let replayed = match &input.request_id {
        Some(request) => {
            let key = format!(
                "reply-action-id:{}:{}:{request}",
                scope.chat, scope.principal
            );
            let auth = scope.clone();
            s.store
                .read(move |db| {
                    let Some(previous) = db.kv(&key)? else {
                        return Ok(false);
                    };
                    let prior = receipt(db, &auth, text(&previous, "token"))?;
                    if prior.policy != auth.config.revision || prior.agent != auth.agent {
                        return Err(scope_changed());
                    }
                    Ok(true)
                })
                .await?
        }
        None => false,
    };
    let bytes = validate(&mut input.items, &scope.config.policy)?;
    // Pre-check revision targets before streaming bytes so non-Markdown, public, or superseded
    // originals fail with 409 instead of a size/read error.
    if !replayed && input.items.iter().any(|item| item.previous_id.is_some()) {
        let chat = scope.chat.clone();
        let items = input.items.clone();
        s.store
            .read(move |db| {
                let existing = db.artifacts(Some(&chat))?;
                for item in &items {
                    target(&existing, item)?;
                }
                Ok(())
            })
            .await?;
    }
    let mut review = Vec::new();
    let mut budget = MAX_BYTES;
    for item in &input.items {
        let mut row = serde_json::to_value(item)?;
        if let Some(previous) = &item.previous_id {
            // The review always shows the original while it exists, replay or not.
            let (original, data) = match query::artifact(s, scope, &context, previous, budget).await
            {
                Ok(found) => found,
                Err(_) if replayed => {
                    review.push(row);
                    continue;
                }
                Err(error) => return Err(error),
            };
            budget -= data.len();
            row["before"] = String::from_utf8(data).map_err(|_| stale())?.into();
            row["beforeTitle"] = original["title"].clone();
            row["beforeVersion"] = original["version"].clone();
        }
        review.push(row);
    }
    if encoded_size(&review)? > 225 * 1024 {
        return Err(Error::too_large(
            "Shorten the proposed changes to fit the comparison.",
        ));
    }
    let audience = scope.clone();
    scope.recheck(s, true).await?;
    s.store
        .transaction(move |db| {
            let scope = &audience;
            scope.check(db, true)?;
            let fingerprint = hex::encode(Sha256::digest(serde_json::to_vec(&input.items)?));
            let request_key = input
                .request_id
                .map(|key| format!("reply-action-id:{}:{}:{key}", scope.chat, scope.principal));
            let saved = match &request_key {
                Some(key) => db.kv(key)?,
                None => None,
            };

            let record = if let Some(previous) = saved {
                if previous["fingerprint"] != fingerprint {
                    return Err(Error::conflict(
                        "Request ID already in use for another proposal.",
                    ));
                }
                let prior = receipt(db, scope, text(&previous, "token"))?;
                if prior.policy != scope.config.revision || prior.agent != scope.agent {
                    return Err(scope_changed());
                }
                prior
            } else {
                // Only a new proposal must target the latest versions. A replay
                // reports its receipt, including revisions it already saved.
                let existing = db.artifacts(Some(&scope.chat))?;
                for item in &input.items {
                    target(&existing, item)?;
                }

                let active: i64 = db.0.query_row(
                    "SELECT COUNT(*) FROM kv WHERE key>=?1 AND key<?2 AND expires>?3",
                    rusqlite::params!["reply-proposal:", "reply-proposal;", now()],
                    |row| row.get(0),
                )?;
                let open_here = db.keys(&payload_key(scope, ""))?.len();
                if active >= 128 || open_here >= 8 {
                    return Err(Error::too_many_requests(
                        "Cancel an open proposal or wait for it to expire.",
                    ));
                }

                let prepared_at = now();
                let results = input
                    .items
                    .iter()
                    .map(|item| {
                        json!({
                            "status": "pending",
                            "title": item.title,
                            "previousId": item.previous_id,
                            "digest": hex::encode(Sha256::digest(item.text.as_bytes())),
                        })
                    })
                    .collect();
                let record = Receipt {
                    token: id(),
                    actor: scope.actor.clone(),
                    chat_id: scope.chat.clone(),
                    agent: scope.agent.clone(),
                    policy: scope.config.revision.clone(),
                    prepared_at,
                    expires_at: prepared_at + REVIEW_MS,
                    bytes,
                    results,
                };
                if let Some(key) = request_key {
                    db.set(
                        &key,
                        &json!({ "fingerprint": fingerprint, "token": record.token }),
                        Some(prepared_at + AUDIT_MS),
                    )?;
                }
                db.set_as(
                    &payload_key(scope, &record.token),
                    &input.items,
                    Some(record.expires_at),
                )?;
                record.save(db, scope)?;
                record
            };

            let mut response = record.result()?;
            response["items"] = review.into();
            response["operation"] = "savePrivateMarkdown".into();
            response["visibility"] = "private".into();
            response["reversible"] = false.into();
            Ok(response)
        })
        .await
}

pub(super) async fn status(s: &Service, scope: &Scope, token: &str, cancel: bool) -> Result<Value> {
    let token = super::canonical_uuid(token)?;
    let auth = scope.clone();
    let inspect = move |db: &mut Db<'_>| {
        auth.check(db, false)?;
        let mut record = receipt(db, &auth, &token)?;
        if cancel && record.open() {
            for result in &mut record.results {
                if unresolved(result) {
                    result["status"] = "cancelled".into();
                    result["at"] = now().into();
                }
            }
            record.save(db, &auth)?;
        }
        record.result()
    };
    if cancel {
        scope.recheck(s, false).await?;
        s.store.transaction(inspect).await
    } else {
        s.store.read(inspect).await
    }
}

// One file at a time. Never use a caller's path or filename. Cancellation
// before a transaction and a failed fsync leave no published metadata.
async fn stage(s: &Service, text: String) -> Result<NamedTempFile> {
    let directory = s.config.data_dir.join("artifacts");
    crate::skills::private_dir(&directory).await?;
    tokio::task::spawn_blocking(move || {
        let mut file = NamedTempFile::new_in(&directory)?;
        file.write_all(text.as_bytes())?;
        file.as_file().sync_all()?;
        Ok(file)
    })
    .await
    .map_err(Error::internal)?
}

fn publish(
    db: &Db<'_>,
    scope: &Scope,
    record: &mut Receipt,
    index: usize,
    item: &Item,
    artifact_id: &str,
) -> Result<bool> {
    let existing = db.artifacts(Some(&scope.chat))?;
    let previous = target(&existing, item);
    let result = &mut record.results[index];
    result["at"] = now().into();
    let size = item.text.len() as u64;
    let Ok(previous) = previous else {
        // The original changed after the review: only a new review can save this item.
        result["status"] = "stale".into();
        result["error"] = stale().message.into();
        return Ok(false);
    };
    if artifacts::over_limit(&existing, size) {
        result["status"] = "failed".into();
        result["error"] = "This conversation is at its artifact limit.".into();
        return Ok(false);
    }
    let key = previous.map_or_else(|| format!("reply-{artifact_id}"), |f| f.key.clone());
    let name = previous.map_or_else(|| "reply.md".into(), |f| f.name.clone());
    let file = Deliverable {
        id: artifact_id.to_owned(),
        chat_id: scope.chat.clone(),
        message_id: None,
        version: artifacts::next_version(&existing, &key),
        key,
        name,
        title: item.title.clone(),
        group: previous.map(|f| f.group.clone()).unwrap_or_default(),
        kind: "markdown".into(),
        media_type: "text/plain; charset=utf-8".into(),
        size,
        digest: Some(hex::encode(Sha256::digest(item.text.as_bytes()))),
        created_at: now(),
        url: format!("/api/chats/{}/artifacts/{artifact_id}", scope.chat),
        preview_status: "none".into(),
        excerpt: artifacts::excerpt("markdown", item.text.as_bytes()),
        visibility: Some("private".into()),
        public_token: None,
        public_url: None,
        width: None,
        height: None,
        duration: None,
    };
    db.insert_artifact(&file)?;
    db.event(
        &scope.chat,
        &EventKind::Artifact,
        &file.title,
        Some(&serde_json::to_value(&file)?),
    )?;
    // A person's text now sits in this chat, where its agent reads artifacts as its own:
    // unless that person created the chat, it was reached (ADR-0075).
    crate::conversation_writers::record_entry(
        db,
        &scope.chat,
        &crate::conversation_writers::EntryWriter::Person(scope.actor.clone()),
    )?;
    result
        .as_object_mut()
        .expect("receipt item")
        .remove("error");
    result["status"] = "saved".into();
    result["id"] = artifact_id.into();
    result["version"] = file.version.into();
    result["url"] = file.url.into();
    Ok(true)
}

pub(super) async fn execute(s: &Service, scope: &Scope, token: &str) -> Result<Value> {
    let token = super::canonical_uuid(token)?;
    let auth = scope.clone();
    let key = token.clone();
    let items: Vec<Item> = s
        .store
        .read(move |db| {
            auth.check(db, true)?;
            let at = now();
            let record = receipt(db, &auth, &key)?;
            if !record.open_at(at) {
                return Ok(vec![]);
            }
            if record.policy != auth.config.revision || record.agent != auth.agent {
                return Err(scope_changed());
            }
            let Some(mut items) = db.kv_as_at::<Vec<Item>>(&payload_key(&auth, &key), at)? else {
                return Ok(vec![]);
            };
            validate(&mut items, &auth.config.policy)?;
            Ok(items)
        })
        .await?;
    let directory = s.config.data_dir.join("artifacts");
    for (index, item) in items.into_iter().enumerate() {
        let current = status(s, scope, &token, false).await?;
        if !matches!(
            current["status"].as_str(),
            Some("prepared" | "retryable" | "partial")
        ) {
            break;
        }
        if !unresolved(&current["results"][index]) {
            continue;
        }
        // The slow steps (write, fsync, permission recheck) run before the
        // shared publication gate, so other publications are not held behind
        // them. The bytes land under a fresh id that no metadata names yet.
        let file = stage(s, item.text.clone()).await?;
        scope.recheck(s, true).await?;
        let target_id = id();
        let path = directory.join(&target_id);
        let folder = directory.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            file.persist_noclobber(&path)
                .map_err(|e| Error::internal(e.error))?;
            if let Err(error) = std::fs::File::open(&folder).and_then(|dir| dir.sync_all()) {
                let _ = std::fs::remove_file(&path);
                return Err(error.into());
            }
            Ok(())
        })
        .await
        .map_err(Error::internal)??;
        let artifact_id = target_id.clone();
        let auth = scope.clone();
        let key = token.to_owned();
        // The gate covers only the metadata transaction: version numbers and
        // the receipt's open/unresolved state are read and written atomically
        // against the other publications and deletions of this installation.
        let committed = {
            let _guard = s.artifacts.commit.lock().await;
            s.store
                .transaction(move |db| {
                    auth.check(db, true)?;
                    let mut record = receipt(db, &auth, &key)?;
                    if !record.open() || !unresolved(&record.results[index]) {
                        return Ok(false);
                    }
                    let accepted = publish(db, &auth, &mut record, index, &item, &artifact_id)?;
                    record.save(db, &auth)?;
                    if accepted {
                        db.audit(
                            "reply.artifact.saved",
                            &json!({
                                "actor": auth.actor,
                                "chatId": auth.chat,
                                "receipt": key,
                                "artifactId": artifact_id,
                                "version": record.results[index]["version"],
                                "previousId": item.previous_id,
                            }),
                        )?;
                    }
                    Ok(accepted)
                })
                .await
        };
        match committed {
            Ok(true) => {}
            Ok(false) => discard(&directory, &target_id).await,
            Err(error) => {
                // An uncertain store outcome must not delete an accepted file.
                if matches!(s.store.artifact(&scope.chat, &target_id).await, Ok(None)) {
                    discard(&directory, &target_id).await;
                }
                return Err(error);
            }
        }
    }
    status(s, scope, &token, false).await
}

async fn discard(directory: &std::path::Path, id: &str) {
    if let Err(error) = tokio::fs::remove_file(directory.join(id)).await {
        tracing::warn!(%error, "Could not remove an unused reply artifact file");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt(statuses: &[&str]) -> Receipt {
        Receipt {
            token: "token".into(),
            actor: "owner".into(),
            chat_id: "chat".into(),
            agent: "agent".into(),
            policy: "policy".into(),
            prepared_at: now(),
            expires_at: now() + REVIEW_MS,
            bytes: 0,
            results: statuses.iter().map(|s| json!({ "status": s })).collect(),
        }
    }

    #[test]
    fn a_receipt_reports_partial_only_once_something_is_saved() {
        let status = |statuses: &[&str]| receipt(statuses).result().unwrap()["status"].clone();
        assert_eq!(status(&["pending"]), "prepared");
        assert_eq!(status(&["failed"]), "retryable");
        assert_eq!(status(&["failed", "pending"]), "retryable");
        assert_eq!(status(&["stale", "failed"]), "retryable");
        assert_eq!(status(&["saved", "failed"]), "partial");
        assert_eq!(status(&["saved", "stale"]), "partial");
        assert_eq!(status(&["stale"]), "failed");
        assert_eq!(status(&["saved"]), "completed");
        assert_eq!(status(&["saved", "cancelled"]), "partial-cancelled");
        assert_eq!(status(&["pending", "cancelled"]), "cancelled");
        let mut expired = receipt(&["saved", "failed"]);
        expired.expires_at = now() - 1;
        assert_eq!(expired.result().unwrap()["status"], "partial-expired");
        expired.results = vec![json!({ "status": "failed" })];
        assert_eq!(expired.result().unwrap()["status"], "expired");
    }
}
