//! Saved views and decisions never alter an agent message. Private views and the
//! explicitly published text use disjoint scopes. Each write and receipt commits
//! together, including the revision check and, for installation runs and accounts,
//! the actor's final local grant check (public grants are checked before the write).
use crate::{
    capabilities::ResumeContext,
    config::now,
    error::{Error, Result},
    service::Service,
    store::Db,
    validation::{encoded_size, text},
};
use cairn_contracts::ConversationLifecycle;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::sync::Arc;

#[cfg(test)]
mod tests;

const DAY: i64 = 86_400_000;
const LIMIT: usize = 16;
/// One shared view with its discussion. A full discussion stops only itself.
const VIEW_BUDGET: usize = 24 * 1024;
// The shared decision has its own room, so comments never block a person's decision:
// 4000 characters of at most 4 bytes each, with its actor.
const DECISION_BUDGET: usize = 17 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    draft: String,
    values: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(
    tag = "op",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Change {
    Save {
        source: String,
        #[serde(default)]
        values: Map<String, Value>,
        #[serde(default)]
        scenarios: Vec<Scenario>,
        #[serde(default)]
        note: String,
        #[serde(default)]
        anchor: String,
        #[serde(default)]
        pinned: bool,
        days: Option<u32>,
    },
    Delete {},
    Publish {
        text: String,
        #[serde(default)]
        anchor: String,
        days: Option<u32>,
        /// The block revision the excerpt discusses, so readers see when the block changed.
        #[serde(default)]
        block_revision: String,
    },
    Revoke {},
    Comment {
        text: String,
        #[serde(default)]
        anchor: String,
    },
    Resolve {
        comment_id: String,
    },
    Decide {
        text: String,
        /// The block revision the person decided on.
        #[serde(default)]
        block_revision: String,
    },
}

struct Mutation {
    request_id: String,
    block_id: String,
    expected: u64,
    digest: String,
    change: Change,
}

fn plain(value: &str, max: usize, required: bool) -> Result<()> {
    if required && value.trim().is_empty()
        || value.chars().count() > max
        || value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
    {
        return Err(Error::bad(format!(
            "Supply plain text of at most {max} characters."
        )));
    }
    Ok(())
}

fn request_id(raw: &str) -> Result<String> {
    uuid::Uuid::parse_str(raw)
        .map(|id| id.to_string())
        .map_err(|_| Error::bad("Supply a UUID request or comment ID."))
}

impl Mutation {
    fn parse(mut args: Value) -> Result<Self> {
        let request_id = request_id(text(&args, "requestId"))?;
        let expected = args["expectedRevision"]
            .as_u64()
            .ok_or_else(|| Error::bad("Supply expectedRevision, zero for a new view."))?;
        let block_id = text(&args, "blockId").to_owned();
        if !block_id.starts_with(|c: char| c.is_ascii_lowercase())
            || block_id.len() > 40
            || !block_id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            return Err(Error::bad("Use a short interactive block ID."));
        }
        // A retention the client could not read is an error, never the default.
        if args.get("days").is_some_and(Value::is_null) {
            return Err(Error::bad(
                "Supply days as a whole number, or leave it out.",
            ));
        }
        let object = args
            .as_object_mut()
            .ok_or_else(|| Error::bad("Supply an object."))?;
        // Canonicalize UUID fields before hashing so uppercase/lowercase retries match.
        object.insert("requestId".into(), Value::String(request_id.clone()));
        if object.get("op").and_then(Value::as_str) == Some("resolve")
            && let Some(comment) = object.get("commentId").and_then(Value::as_str)
        {
            let canonical = self::request_id(comment)?;
            object.insert("commentId".into(), Value::String(canonical));
        }
        let digest = crate::auth::digest(&serde_json::to_string(&args)?);
        let object = args
            .as_object_mut()
            .ok_or_else(|| Error::bad("Supply an object."))?;
        for key in ["requestId", "blockId", "expectedRevision"] {
            object.remove(key);
        }
        let change = serde_json::from_value(args)
            .map_err(|_| Error::bad("Use only the documented fields for this notebook command."))?;
        Ok(Self {
            request_id,
            block_id,
            expected,
            digest,
            change,
        })
    }

    // Do interpreter work off the database writer. The source must already be a
    // snapshot, so this check cannot fetch resources on behalf of the caller.
    async fn validate(&self) -> Result<()> {
        match &self.change {
            Change::Save {
                source,
                values,
                scenarios,
                note,
                anchor,
                days,
                ..
            } => {
                if !matches!(days, None | Some(1..=90)) || scenarios.len() > 3 {
                    return Err(Error::bad(
                        "Save for 1–90 days with at most three scenarios.",
                    ));
                }
                plain(note, 20_000, false)?;
                plain(anchor, 512, false)?;
                for held in std::iter::once(values).chain(scenarios.iter().map(|s| &s.values)) {
                    let result =
                        super::render(json!({ "source": source, "values": held }), None).await?;
                    if result["preview"]["id"] != self.block_id || !result["markdown"].is_string() {
                        return Err(Error::bad(
                            "Use a valid interactive snapshot matching blockId and compatible edits.",
                        ));
                    }
                }
            }
            Change::Publish {
                text,
                anchor,
                days,
                block_revision,
            } => {
                plain(text, 4000, true)?;
                plain(anchor, 512, false)?;
                plain(block_revision, 128, false)?;
                if !matches!(days, None | Some(1..=30)) {
                    return Err(Error::bad("Share for 1–30 days."));
                }
            }
            Change::Comment { text, anchor } => {
                plain(text, 4000, true)?;
                plain(anchor, 512, false)?;
            }
            Change::Decide {
                text,
                block_revision,
            } => {
                plain(text, 4000, true)?;
                plain(block_revision, 128, false)?;
            }
            Change::Resolve { comment_id } => {
                request_id(comment_id)?;
            }
            Change::Delete {} | Change::Revoke {} => {}
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Comment {
    id: String,
    actor: String,
    anchor: String,
    text: String,
    source_revision: u64,
    resolved: bool,
}

#[derive(Serialize, Deserialize)]
struct Decision {
    actor: String,
    text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Publication {
    block_id: String,
    author: String,
    revision: u64,
    source_revision: u64,
    text: String,
    anchor: String,
    updated_at: i64,
    expires_at: i64,
    comments: Vec<Comment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decision: Option<Decision>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    block_revision: String,
}

fn prefix(chat: &str) -> String {
    format!("reply-notebook:{chat}:")
}

/// Include already expired rows and content-free replay markers in physical purge.
/// The agent of a deleted conversation also loses its private views in other chats;
/// the views it shared stay with the discussions they belong to.
pub(crate) fn forget(db: &Db<'_>, chat: &str) -> Result<()> {
    let start = prefix(chat);
    db.0.execute(
        "DELETE FROM kv WHERE key >= ?1 AND key < ?2",
        rusqlite::params![start, format!("{start}\u{10ffff}")],
    )?;
    let agent = crate::auth::digest(&format!("agent:{chat}"));
    db.0.execute(
        "DELETE FROM kv WHERE key >= 'reply-notebook:' AND key < 'reply-notebook;' \
         AND (instr(key, ?1) > 0 OR instr(key, ?2) > 0)",
        rusqlite::params![format!(":private:{agent}:"), format!(":receipt:{agent}:")],
    )?;
    Ok(())
}

struct Notebook {
    chat: String,
    actor: String,
    account_key: String,
    member: bool,
    // The installation owner may withdraw any publication and resolve any comment.
    moderator: bool,
    // A member who may not use the chat's agent reads the discussion but writes nothing.
    writable: bool,
}

impl Notebook {
    fn new(chat: &str, actor: &str, member: bool) -> Self {
        Self {
            chat: chat.to_owned(),
            actor: actor.to_owned(),
            account_key: crate::auth::digest(actor),
            member,
            moderator: false,
            writable: true,
        }
    }

    /// Every reader of an active chat lists its views and removes their own; other writes
    /// need its agent's access.
    fn authorize(&mut self, db: &Db<'_>, context: &ResumeContext, write: bool) -> Result<()> {
        if !db
            .conversation(&self.chat)?
            .is_some_and(|chat| chat.lifecycle == ConversationLifecycle::Active)
        {
            return Err(Error::not_found("Conversation unavailable."));
        }
        match context {
            ResumeContext::Installation(bearer) => {
                let run = crate::installation_mcp::authorize_in(db, bearer)?;
                if self.actor != format!("agent:{}", text(&run, "chatId")) {
                    return Err(Error::forbidden("The execution changed."));
                }
            }
            ResumeContext::Human(account) if *account != self.actor => {
                return Err(Error::forbidden("The active account changed."));
            }
            _ => {}
        }
        if self.member {
            let access = crate::agent_access::authorize_member_chat_in(db, &self.actor, &self.chat);
            self.writable = access.is_ok();
            if write {
                access?;
            }
        }
        Ok(())
    }

    fn private(&self) -> String {
        format!("{}private:{}:", prefix(&self.chat), self.account_key)
    }

    fn shared(&self) -> String {
        format!("{}shared:", prefix(&self.chat))
    }

    fn list(&self, db: &Db<'_>) -> Result<Value> {
        let rows = |prefix: &str, budget: usize| -> Result<Vec<Value>> {
            let entries = db.keys(prefix)?;
            if entries.len() > LIMIT || encoded_size(&entries)? > budget {
                return Err(Error::too_large(
                    "Remove a saved view or shorten its contents.",
                ));
            }
            Ok(entries.into_iter().map(|(_, item)| item).collect())
        };
        let private = rows(&self.private(), 192 * 1024)?;
        // Each view fits its own budget; the margin covers the storage keys.
        let shared = rows(
            &self.shared(),
            LIMIT * (VIEW_BUDGET + DECISION_BUDGET + 1024),
        )?;
        Ok(json!({
            "actor": self.actor,
            "writable": self.writable,
            "private": private,
            "shared": shared,
        }))
    }

    /// The receipt of a request already applied, with the current views. A retry after a
    /// lost response learns the outcome even if the workspace switch was turned off since.
    fn replay(&self, db: &Db<'_>, mutation: &Mutation) -> Result<Option<Value>> {
        let marker = format!(
            "{}receipt:{}:{}",
            prefix(&self.chat),
            self.account_key,
            mutation.request_id
        );
        let Some(previous) = db.kv(&marker)? else {
            return Ok(None);
        };
        if previous["digest"] != mutation.digest {
            return Err(Error::conflict(
                "That request ID was used with different content.",
            ));
        }
        // Never replay an old payload after deletion, expiry or revocation.
        let mut view = self.list(db)?;
        view["receipt"] = json!({
            "requestId": mutation.request_id,
            "revision": previous["revision"],
            "replayed": true,
        });
        Ok(Some(view))
    }

    fn apply(&self, db: &Db<'_>, mutation: Mutation) -> Result<Value> {
        if let Some(view) = self.replay(db, &mutation)? {
            return Ok(view);
        }
        let Mutation {
            request_id,
            block_id,
            expected,
            digest,
            change,
        } = mutation;
        let root = prefix(&self.chat);
        let marker = format!("{root}receipt:{}:{request_id}", self.account_key);

        let namespace = match &change {
            Change::Save { .. } | Change::Delete {} => self.private(),
            _ => self.shared(),
        };
        let key = format!("{namespace}{block_id}");
        let time = now();
        let current = db.kv_as_at::<Value>(&key, time)?;
        // Removing a view that expired or is already gone is done, whatever revision the
        // reader listed: there is nothing to change and no conflict to resolve.
        // Record the replay marker so a retry after a lost response replays revision 0.
        if current.is_none() && matches!(change, Change::Delete {} | Change::Revoke {}) {
            db.set(
                &marker,
                &json!({
                    "digest": digest,
                    "revision": 0,
                }),
                Some(time + 7 * DAY),
            )?;
            let mut view = self.list(db)?;
            view["receipt"] = json!({
                "requestId": request_id,
                "revision": 0,
                "replayed": false,
            });
            return Ok(view);
        }
        let actual = current
            .as_ref()
            .and_then(|v| v["revision"].as_u64())
            .unwrap_or(0);
        if expected != actual {
            return Err(Error::conflict(
                "This view changed. Reload and review before saving.",
            ));
        }

        // Survives deleting and recreating a block, including within a single millisecond.
        let clock = format!("{root}revision");
        let revision = (time as u64).max(db.kv_as::<u64>(&clock)?.unwrap_or(0) + 1);
        match change {
            Change::Save {
                source,
                values,
                scenarios,
                note,
                anchor,
                pinned,
                days,
            } => {
                let expires_at = time + i64::from(days.unwrap_or(30)) * DAY;
                let saved = json!({
                    "blockId": block_id,
                    "revision": revision,
                    "source": source,
                    "values": values,
                    "scenarios": scenarios,
                    "note": note,
                    "anchor": anchor,
                    "pinned": pinned,
                    "updatedAt": time,
                    "expiresAt": expires_at,
                });
                db.set(&key, &saved, Some(expires_at))?;
            }
            Change::Delete {} => db.delete(&key)?,
            shared => {
                let existing = current
                    .map(serde_json::from_value::<Publication>)
                    .transpose()?;
                // Only a new publication takes a slot; other changes of a missing view are 404.
                if existing.is_none()
                    && matches!(shared, Change::Publish { .. })
                    && db.keys(&self.shared())?.len() >= LIMIT
                {
                    return Err(Error::too_large(
                        "This chat already has 16 shared views. Their authors or the installation \
                         owner can revoke one.",
                    ));
                }
                if let Some(mut item) =
                    self.publish(existing, shared, block_id, &request_id, revision, time)?
                {
                    let decision = item.decision.take();
                    let full = encoded_size(&item)? > VIEW_BUDGET;
                    item.decision = decision;
                    if full {
                        return Err(Error::too_large(
                            "This discussion is full. Resolve and revoke it, or shorten the text.",
                        ));
                    }
                    db.set_as(&key, &item, Some(item.expires_at))?;
                } else {
                    db.delete(&key)?;
                }
            }
        }
        let mut view = self.list(db)?;
        db.set_as(&clock, &revision, None)?;
        db.set(
            &marker,
            &json!({ "digest": digest, "revision": revision }),
            // Long enough to reconcile a lost response; bounded under autosave.
            Some(time + 7 * DAY),
        )?;
        view["receipt"] = json!({
            "requestId": request_id,
            "revision": revision,
            "replayed": false,
        });
        Ok(view)
    }

    fn publish(
        &self,
        existing: Option<Publication>,
        change: Change,
        block_id: String,
        request_id: &str,
        revision: u64,
        time: i64,
    ) -> Result<Option<Publication>> {
        let author_only = || {
            Error::forbidden(
                "Only the author, or the installation owner for a revocation, can change this view.",
            )
        };
        if let Change::Publish {
            text,
            anchor,
            days,
            block_revision,
        } = change
        {
            let mut expires_at = time + i64::from(days.unwrap_or(7)) * DAY;
            let mut comments = Vec::new();
            if let Some(item) = existing {
                if item.author != self.actor {
                    return Err(author_only());
                }
                comments = item.comments;
                if !comments.is_empty() {
                    expires_at = expires_at.min(item.expires_at);
                }
            }
            return Ok(Some(Publication {
                block_id,
                author: self.actor.clone(),
                revision,
                source_revision: revision,
                text,
                anchor,
                updated_at: time,
                expires_at,
                comments,
                decision: None,
                block_revision,
            }));
        }

        let mut item = existing.ok_or_else(|| Error::not_found("Shared view unavailable."))?;
        match change {
            Change::Revoke {} => {
                if item.author != self.actor && !self.moderator {
                    return Err(author_only());
                }
                return Ok(None);
            }
            Change::Comment { text, anchor } => {
                if item.comments.len() >= 32 {
                    return Err(Error::too_large("Use at most 32 comments per view."));
                }
                if item.comments.iter().any(|c| c.id == request_id) {
                    return Err(Error::conflict("Choose another comment ID."));
                }
                item.comments.push(Comment {
                    id: request_id.to_owned(),
                    actor: self.actor.clone(),
                    anchor,
                    text,
                    source_revision: item.source_revision,
                    resolved: false,
                });
            }
            Change::Resolve { comment_id } => {
                let comment_id = self::request_id(&comment_id)?;
                let comment = item
                    .comments
                    .iter_mut()
                    .find(|c| c.id == comment_id)
                    .ok_or_else(|| Error::not_found("Comment unavailable."))?;
                if self.actor != item.author && self.actor != comment.actor && !self.moderator {
                    return Err(Error::forbidden(
                        "Only the comment or view author, or the installation owner, can resolve it.",
                    ));
                }
                comment.resolved = true;
            }
            Change::Decide {
                text,
                block_revision,
            } => {
                if item.decision.is_some() {
                    return Err(Error::conflict("This revision already has a decision."));
                }
                // A decision is on the recommendation the excerpt discussed, not a later one.
                if !item.block_revision.is_empty() && block_revision != item.block_revision {
                    return Err(Error::conflict(
                        "The block changed since this view was shared. Its author can \
                         republish it for a decision on the current version.",
                    ));
                }
                item.decision = Some(Decision {
                    actor: self.actor.clone(),
                    text,
                });
            }
            _ => unreachable!("private views are handled separately"),
        }
        item.revision = revision;
        item.updated_at = time;
        Ok(Some(item))
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn invoke(
    s: &Arc<Service>,
    context: ResumeContext,
    actor: &str,
    chat: &str,
    args: Value,
    manage: bool,
    member: bool,
    caller: Option<String>,
) -> Result<Value> {
    if actor.is_empty()
        || (actor.starts_with("agent:") != matches!(context, ResumeContext::Installation(_)))
    {
        return Err(Error::forbidden("A verified notebook actor is required."));
    }
    let mut book = Notebook::new(chat, actor, member);
    // The installation owner moderates in the apps and through their own public grant,
    // which acts for their account. Agents and members never moderate.
    book.moderator = !member && !matches!(context, ResumeContext::Installation(_));
    let change = if manage {
        let mutation = Mutation::parse(args)?;
        // A shared decision records a person's choice. Agent output is never consent.
        if matches!(mutation.change, Change::Decide { .. })
            && !matches!(context, ResumeContext::Human(_))
        {
            return Err(
                Error::forbidden("Only a person can record the shared decision in Cairn.")
                    .unliftable(),
            );
        }
        mutation.validate().await?;
        Some(mutation)
    } else {
        if args != json!({ "op": "list" }) {
            return Err(Error::bad("Use list to read saved views."));
        }
        None
    };

    // The response includes the refreshed list even on mutation.
    if let ResumeContext::Public(scopes, digest) = &context {
        let credential = digest
            .as_deref()
            .ok_or_else(|| Error::unauthorized("Supply a current grant."))?;
        if !scopes.iter().any(|scope| scope == "read")
            || (manage && !scopes.iter().any(|scope| scope == "manage"))
        {
            return Err(Error::forbidden(
                "This workspace requires read scope, and manage for writes.",
            ));
        }
        crate::relay::authorize_read_mcp(s, credential).await?;
        if manage {
            crate::relay::authorize_plugin_mcp_scope(s, credential, "manage").await?;
        }
    }
    if let Some(change) = change {
        let removal = matches!(change.change, Change::Delete {} | Change::Revoke {});
        s.store
            .transaction(move |db| {
                // Removing one's own view or publication needs no access to the agent.
                book.authorize(db, &context, !removal)?;
                // A blocked agent learns nothing, not even whether a requestId exists.
                crate::interactive_reply::operations::admit_in(
                    db,
                    caller.as_deref(),
                    false,
                    false,
                )?;
                let replay = book.replay(db, &change)?;
                // A replay writes nothing new, so it still succeeds when the switch is off.
                crate::interactive_reply::operations::admit_in(
                    db,
                    caller.as_deref(),
                    replay.is_none(),
                    removal,
                )?;
                match replay {
                    Some(view) => Ok(view),
                    None => book.apply(db, change),
                }
            })
            .await
    } else {
        if member {
            crate::agent_access::confirm_memberships(s).await;
        }
        s.store
            .read_snapshot(move |db| {
                book.authorize(db, &context, false)?;
                crate::interactive_reply::operations::admit_in(
                    db,
                    caller.as_deref(),
                    false,
                    false,
                )?;
                book.list(db)
            })
            .await
    }
}
