//! A negative lookup only. A matching client ID always takes the full replay path.
//! Start from an empty thread or a complete, stable item scan. The adapter
//! supplies subsequent client IDs via turn/start or turn/steer. No item pages
//! are reused.
//! Never extend that chain across an uncertain steer or a recovery.
use super::{Chat, Result, Value, json, text};
use serde::{Deserialize, Serialize};

// Retained environments keep each admitted plan for idempotence. Bound
// cumulative copies of prior UUIDs across a long series of turns.
const MAX_IDS: usize = 512;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Receipts {
    pub(crate) thread_id: String,
    turns_digest: String,
    revision: String,
    digest: String,
}

fn digest(ids: &[String]) -> Result<String> {
    Ok(blake3::hash(&serde_json::to_vec(ids)?).to_hex().to_string())
}

impl Receipts {
    pub(crate) fn bounded(&self) -> bool {
        [
            &self.thread_id,
            &self.turns_digest,
            &self.revision,
            &self.digest,
        ]
        .iter()
        .all(|s| !s.is_empty() && s.len() <= 256)
    }

    /// The adapter cannot settle anything via this hint. Reconstruct the exact
    /// set from durable deliveries, including steering. A lost acknowledgement,
    /// operational notice, wake or provider handoff can make the sets differ.
    pub(crate) fn confirm(self, db: &crate::store::Db<'_>, chat: &str) -> Result<Option<Value>> {
        let mut delivered = db.0.prepare_cached(
            "SELECT id FROM chat_messages WHERE chat_id=? AND status='delivered' ORDER BY id LIMIT ?",
        )?;
        let ids = delivered
            .query_map(rusqlite::params![chat, (MAX_IDS + 1) as i64], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        if ids.is_empty() || ids.len() > MAX_IDS || digest(&ids)? != self.digest {
            return Ok(None);
        }
        Ok(Some(json!({
            "snapshot": self,
            "ids": ids,
        })))
    }
}

pub(super) fn latest(thread: &str) -> Value {
    json!({
        "threadId": thread,
        "limit": 1,
        "itemsView": "notLoaded",
        "sortDirection": "desc",
    })
}

fn completed_turns(turns: &[Value]) -> Option<Vec<String>> {
    if turns.is_empty() || turns.len() > MAX_IDS {
        return None;
    }
    turns
        .iter()
        .rev()
        .map(|turn| {
            let id = text(turn, "id");
            (turn["status"] == "completed" && !id.is_empty()).then(|| id.to_owned())
        })
        .collect()
}

impl Chat<'_> {
    /// After restart or eviction, use the full scan for this turn. Only seed
    /// the next one if the revision also survived reading every item page.
    pub(super) async fn seed_receipts(&mut self, revision: &Value, turns: &[Value]) {
        if let Some(ordered) = completed_turns(turns)
            && let Some(page) = self.session.rpc.receipt_header(latest(&self.thread)).await
            && page["itemsRevision"] == *revision
        {
            self.receipt_turns = Some(ordered);
        }
    }

    pub(super) async fn offer_receipts(&mut self, turns: &[String]) -> Result<()> {
        if self.seen.is_empty()
            || self.seen.len() > MAX_IDS
            || self.seen.iter().any(|id| id.len() > 64)
        {
            return Ok(());
        }
        // This optional read must never hold completion for the normal RPC timeout.
        let Some(page) = self.session.rpc.receipt_header(latest(&self.thread)).await else {
            return Ok(());
        };
        let last = &page["data"][0];
        if last["id"] != self.turn || last["status"] != "completed" {
            return Ok(());
        }

        let mut ids: Vec<_> = self.seen.iter().cloned().collect();
        ids.sort_unstable();
        let receipts = Receipts {
            thread_id: self.thread.clone(),
            turns_digest: digest(turns)?,
            revision: text(&page, "itemsRevision").to_owned(),
            digest: digest(&ids)?,
        };
        if receipts.bounded() {
            self.send(json!({
                "type": "chat.codex.receipts",
                "receipts": receipts,
            }))
            .await?;
        }
        Ok(())
    }

    pub(super) fn restore_receipts(
        &mut self,
        plan: &Value,
        resumed: &Value,
        turns: &[Value],
    ) -> Result<bool> {
        let prior = &plan["codexReceipts"];
        let Ok(snapshot) = serde_json::from_value::<Receipts>(prior["snapshot"].clone()) else {
            return Ok(false);
        };
        let Ok(ids) = serde_json::from_value::<Vec<String>>(prior["ids"].clone()) else {
            return Ok(false);
        };
        let message = text(&plan["execution"], "messageId");
        if !snapshot.bounded()
            || snapshot.thread_id != self.thread
            || plan["sessionId"] != self.thread
            || resumed["itemsRevision"] != snapshot.revision
            || ids.is_empty()
            || ids.len() > MAX_IDS
            || digest(&ids)? != snapshot.digest
            || message.is_empty()
            || ids.iter().any(|id| id == message)
        {
            return Ok(false);
        }

        // The normal header scan verified the persisted item revision on
        // every page. Require the exact ordered sequence of completed turns too.
        let Some(ordered) = completed_turns(turns) else {
            return Ok(false);
        };
        if digest(&ordered)? != snapshot.turns_digest {
            return Ok(false);
        }

        self.receipt_turns = Some(ordered);
        self.seen.extend(ids);
        Ok(true)
    }
}
