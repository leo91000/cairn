//! Conversation deletion is immediate and irreversible (ADR-0041, ADR-0096): it hides
//! the conversation at once, and cleanup purges it once its agent has stopped.
use crate::chats::storage::{Conversation, Message};
use crate::{
    chats::{MessageStatus, Question, QuestionStatus},
    config::now,
    error::{Error, Result, required},
    run_status::RunStatus,
    service::Service,
    store::Db,
    validation::text,
};
use serde_json::{Value, json};

pub type StorageLock = crate::file_lock::Guard;

pub fn storage_lock(directory: &std::path::Path) -> Result<StorageLock> {
    crate::file_lock::exclusive(
        &directory.join("conversation-storage.lock"),
        "A conversation storage operation is in progress. Retry shortly.",
    )
}

pub const DAY: i64 = 86_400_000;
const PURGE_RETRY_MS: i64 = 60_000;

pub use cairn_contracts::ConversationRetention as Retention;

fn cutoff(policy: &Retention) -> Option<i64> {
    (policy.inactivity_days > 0).then(|| now() - i64::from(policy.inactivity_days) * DAY)
}

/// Only work recorded by the current writer advances inactivity; reads do not count.
fn inactive_due(chat: &Conversation, cutoff: Option<i64>) -> bool {
    chat.lifecycle == Lifecycle::Active
        && !chat.environment_expired
        && cutoff
            .zip(chat.last_activity_at)
            .is_some_and(|(cutoff, activity)| activity <= cutoff)
}

fn activity_for_retention(chat: &Conversation, cutoff: Option<i64>) -> Option<i64> {
    chat.last_activity_at.filter(|_| inactive_due(chat, cutoff))
}

pub use cairn_contracts::ConversationLifecycle as Lifecycle;

pub fn state(chat: &Value) -> &str {
    chat["lifecycle"]
        .as_str()
        .unwrap_or(Lifecycle::Active.as_str())
}

pub fn is_active(chat: &Value) -> bool {
    state(chat) == Lifecycle::Active.as_str()
}

pub fn require_active(chat: &Value) -> Result<()> {
    if !is_active(chat) {
        return Err(Error::conflict("This conversation has been deleted."));
    }
    Ok(())
}

pub fn require_active_run(db: &Db<'_>, chat_id: &str) -> Result<()> {
    if let Some(chat) = db.conversation(chat_id)?
        && chat.lifecycle != Lifecycle::Active
    {
        return Err(Error::conflict("This conversation has been deleted."));
    }
    Ok(())
}

fn run_is_active(run: Option<&Value>) -> bool {
    run.and_then(RunStatus::of)
        .is_some_and(RunStatus::is_active)
}

fn message_is_pending(message: &Message) -> bool {
    message.status == MessageStatus::Queued || message.status == MessageStatus::Sending
}

/// Cancels queued messages and open questions so nothing is delivered after deletion.
fn cancel_pending_input(
    db: &Db<'_>,
    messages: Vec<Message>,
    questions: Vec<Question>,
) -> Result<()> {
    for mut message in messages {
        if message_is_pending(&message) {
            message.status = MessageStatus::Cancelled;
            db.save_message(&message)?;
        }
    }
    for mut question in questions {
        if question.is_open() {
            question.status = QuestionStatus::Cancelled;
            question.blocking = false;
            db.save_question(&question)?;
        }
    }
    Ok(())
}

pub(crate) fn remove_pending_notifications(db: &Db<'_>, chat: &str, run: &str) -> Result<()> {
    for prefix in ["push-outbox:", "turn-notice:"] {
        for (key, value) in db.keys(prefix)? {
            if value["chatId"] == chat || value["runId"] == run {
                db.delete(&key)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn delete(db: &Db<'_>, id: &str, confirmed: bool) -> Result<(Value, Vec<String>)> {
    let mut chat = required(db.conversation(id)?, "Chat not found")?;
    if chat.lifecycle != Lifecycle::Active {
        return Ok((serde_json::to_value(chat)?, Vec::new()));
    }
    let run = db.run(&chat.id)?;
    let messages = db.conversation_messages(id)?;
    let questions = db.questions(id)?;
    let mut delegated_turns = Vec::new();
    let mut delegated_busy = false;
    let mut delegated_chats = Vec::new();
    let mut delegated_ids = Vec::new();
    for child_id in crate::delegation::tree::descendants(db, id)? {
        let Some(mut child) = db
            .conversation(&child_id)?
            .filter(|c| c.lifecycle == Lifecycle::Active)
        else {
            continue;
        };
        delegated_ids.push(child.id.clone());
        let run = db.run(&child.id)?;
        let has_turn = run_is_active(run.as_ref())
            || child.wakeup.is_some()
            || run
                .as_ref()
                .is_some_and(|run| run["recoveryPending"] == true)
            || crate::worker::checkpoint::RunCheckpoint::load_in(db, &child.id)?
                .is_some_and(|saved| saved.held_environment.is_some());
        if has_turn
            || crate::worker::control::pending_continuation(db, &child.id)?
            || crate::chats::followups::has_scheduled(db, &child.id)?
            || db.has_pending_messages(&child.id)?
        {
            delegated_busy = true;
            crate::chats::hold_queued_answers(db, &child.id)?;
            child.paused = true;
            child.cancelled_by_deletion = true;
            if has_turn && run.is_some() {
                delegated_turns.push(child.id.clone());
            }
            crate::worker::control::cancel_automatic_continuation(db, &child.id)?;
            child.wakeup = None;
            crate::chats::continuation::clear_takeover(db, &child.id)?;
        }
        // A fresh turn may use the child's own agent after requester deletion.
        // Keep native provenance and permanent ineligibility to write rules.
        let direct = child
            .requested_by
            .as_ref()
            .is_some_and(|parent| parent.chat_id == id);
        if direct {
            // An orphaned trial can start a fresh turn with its own grants. Never
            // let pending comparison input run with those wider permissions.
            if crate::delegation::comparison::trial(db, &child.id)? {
                let questions = db.questions(&child.id)?;
                delegated_busy |= questions.iter().any(Question::is_open);
                cancel_pending_input(db, db.conversation_messages(&child.id)?, questions)?;
                db.delete(&crate::delegation::comparison::trial_key(&child.id))?;
            }
            db.delete(&crate::delegation::comparison::result_key(&child.id))?;
            child.requested_by = None;
            db.set(
                &crate::delegation::tree::key(&child.id),
                &json!({"formerTask": true}),
                None,
            )?;
        }
        if direct || child.cancelled_by_deletion {
            delegated_chats.push(child);
        }
    }
    let busy = run_is_active(run.as_ref())
        || chat.wakeup.is_some()
        || messages.iter().any(message_is_pending)
        || questions.iter().any(Question::is_open)
        || delegated_busy;
    if busy && !confirmed {
        return Err(Error::conflict(
            "Confirm deletion to stop the agent and cancel pending messages and questions.",
        ));
    }
    cancel_pending_input(db, messages, questions)?;
    for child in delegated_chats {
        db.save_conversation(&child)?;
        if child.requested_by.is_none() {
            crate::chats::github::detached(db, &child.id)?;
        }
    }
    // Even idle, an active goal could start turns again later. Pausing it can save the
    // conversation, so it follows the saves above.
    for child in delegated_ids {
        crate::chats::goals::pause(db, &child)?;
    }
    // Revoke child executions atomically with deletion, before dropping the
    // requester ceiling. Engine cancellation follows the committed transaction.
    for run_id in &delegated_turns {
        db.change_run(
            run_id,
            crate::runs::RunChanges::cancel_requested_at(Some(now())),
        )?;
        db.revoke_mcp_run(run_id)?;
    }
    // Deleted conversations must not stay reachable through public artifact links.
    db.unshare_artifacts(&chat.id)?;
    crate::conversation_sharing::revoke(db, &chat.id)?;
    db.delete(&format!("chat-title-pending:{id}"))?;
    if let Some(run) = run.filter(|run| run_is_active(Some(run))) {
        db.change_run(
            text(&run, "chatId"),
            crate::runs::RunChanges::cancel_requested_at(Some(now())),
        )?;
    }
    chat.cancelled_by_deletion = busy;
    chat.wakeup = None;
    crate::chats::continuation::clear_takeover(db, &chat.id)?;
    db.revoke_mcp_run(id)?;
    remove_pending_notifications(db, id, id)?;
    crate::chats::followups::clear(db, id)?;
    crate::chats::github::clear(db, id)?;
    chat.lifecycle = Lifecycle::Deleted;
    chat.paused = true;
    db.audit("chat.deleted", &json!({ "id": id }))?;
    Ok((
        serde_json::to_value(db.save_conversation(&chat)?)?,
        delegated_turns,
    ))
}

impl Service {
    pub async fn conversation_retention(&self) -> Result<Value> {
        self.conversation_retention_live(crate::authorization::Authorization::default())
            .await
    }

    pub(crate) async fn conversation_retention_live(
        &self,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        authorize.recheck().await?;
        self.store
            .read(move |db| {
                authorize.authorize(db)?;
                Ok(serde_json::to_value(db.conversation_retention()?)?)
            })
            .await
    }

    pub async fn save_conversation_retention(&self, input: Value) -> Result<Value> {
        self.save_conversation_retention_live(input, crate::authorization::Authorization::default())
            .await
    }

    pub(crate) async fn save_conversation_retention_live(
        &self,
        input: Value,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        authorize.recheck().await?;
        let input: cairn_contracts::SetConversationRetentionInput = serde_json::from_value(input)
            .map_err(|_| {
            Error::bad(
                "Specify whole numbers for inactivity days and the disk reserve (0 to 65535 GiB).",
            )
        })?;
        input.validate().map_err(Error::bad)?;
        let result = self
            .store
            .transaction(move |db| {
                authorize.authorize(db)?;
                let mut policy = db.conversation_retention()?;
                policy.inactivity_days = input.inactivity_days;
                if let Some(gib) = input.native_reserve_gi_b.or_else(|| {
                    input
                        .native_start_reserve
                        .map(|starts| u16::from(starts) * 8)
                }) {
                    policy.native_reserve_gi_b = Some(gib);
                }
                db.save_conversation_retention(&policy)?;
                let value = serde_json::to_value(&policy)?;
                db.audit("conversation.retention.updated", &value)?;
                Ok(value)
            })
            .await?;
        self.worker.notify_conversation_cleanup();
        Ok(result)
    }

    /// Active conversations, with those `account` has not read since their agent finished.
    pub async fn active_chat_list(&self, account: &str) -> Result<Vec<Value>> {
        crate::reads::begin(self, account).await?;
        let account = account.to_owned();
        self.store
            .read_snapshot(move |db| {
                let mut chats = crate::chats::list_all(db)?
                    .into_iter()
                    .filter(is_active)
                    .collect::<Vec<_>>();
                crate::reads::Reads::load(db, &account)?.chats(db, &mut chats)?;
                Ok(chats)
            })
            .await
    }

    pub async fn chat_delete(&self, id: &str, confirmed: bool) -> Result<Value> {
        self.chat_delete_live(
            id,
            confirmed,
            crate::authorization::Authorization::default(),
        )
        .await
    }

    pub(crate) async fn chat_delete_live(
        &self,
        id: &str,
        confirmed: bool,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        crate::validation::uuid(id)?;
        self.worker
            .commit_chat_stop(
                self,
                id,
                authorize,
                crate::worker::control::ChatStop::Delete { confirmed },
            )
            .await
    }
}

fn purge_due(chat: &Conversation) -> bool {
    chat.lifecycle != Lifecycle::Active && chat.retry_after.unwrap_or(0) <= now()
}

fn mark_purging(db: &Db<'_>, id: &str) -> Result<Option<Conversation>> {
    let Some(mut current) = db.conversation(id)? else {
        return Ok(None);
    };
    let run = db.run(&current.id)?;
    if run_is_active(run.as_ref()) || !purge_due(&current) {
        return Ok(None);
    }
    current.lifecycle = Lifecycle::Purging;
    if let Some(run) = &run {
        crate::conversation_deletion::fence_purge_nodes(db, run)?;
    }
    Ok(Some(db.save_conversation(&current)?))
}

fn environment_idle(
    db: &Db<'_>,
    chat: &Conversation,
    run: Option<&cairn_contracts::ExecutionState>,
    cutoff: Option<i64>,
) -> Result<bool> {
    let run_busy = run.is_some_and(|run| {
        run.status.is_active()
            || run.recovery_pending
            || run
                .finished_at
                .zip(cutoff)
                .is_some_and(|(finished, cutoff)| finished > cutoff)
    });
    Ok(!run_busy
        && chat.wakeup.is_none()
        && !db.has_pending_messages(&chat.id)?
        && !db.has_open_questions(&chat.id)?
        && !crate::environment_expiration::pending(db, &chat.id)?
        && !crate::chats::coding_agent::pending_for_run(db, &chat.id)?)
}

/// Returns the last activity only for an inactive, still-local conversation.
pub(crate) fn pressure_victim(
    db: &Db<'_>,
    chat_id: &str,
    node: &str,
    sampled_at: i64,
) -> Result<Option<i64>> {
    let Some(chat) = db.conversation(chat_id)? else {
        return Ok(None);
    };
    let cutoff = Some(sampled_at);
    let Some(activity) = activity_for_retention(&chat, cutoff) else {
        return Ok(None);
    };
    let Some(run) = db.run_state(chat_id)? else {
        return Ok(None);
    };
    if db.run_placement(chat_id)?.node_id.as_deref() != Some(node)
        || !environment_idle(db, &chat, Some(&run), cutoff)?
    {
        return Ok(None);
    }
    // A stopped turn can still offer an explicit resume from its saved work.
    if run.status.is_resumable()
        && !chat.cancelled_by_deletion
        && let Some(current) = db.run(chat_id)?
        && crate::worker::control::has_saved_work_resume(db, &current, &run)?
    {
        return Ok(None);
    }
    Ok(Some(activity).max(run.finished_at))
}

/// Expires an inactive environment in this transaction. Its physical retirement
/// continues in the background without blocking the next message.
fn expire_inactive(db: &Db<'_>, id: &str) -> Result<bool> {
    let Some(mut chat) = db.conversation(id)? else {
        return Ok(false);
    };
    let cutoff = cutoff(&db.conversation_retention()?);
    if !inactive_due(&chat, cutoff) {
        return Ok(false);
    }
    let run = db.run_state(&chat.id)?;
    if !environment_idle(db, &chat, run.as_ref(), cutoff)? {
        return Ok(false);
    }
    if run.is_none() {
        chat.environment_expired = true;
        chat.environment_expired_at = Some(now());
        db.save_conversation(&chat)?;
        return Ok(true);
    }
    crate::environment_expiration::request_in(
        db,
        &chat.id,
        &crate::environment_expiration::Expiration::new(
            cairn_contracts::EnvironmentExpirationCause::Inactivity,
        ),
        false,
    )?;
    Ok(true)
}

impl Service {
    pub async fn cleanup_conversations(&self) -> Result<()> {
        self.cleanup_conversation_pass(false).await
    }

    pub(crate) async fn cleanup_conversation_pass(&self, reserve_first: bool) -> Result<()> {
        let _process_lock = match storage_lock(&self.config.data_dir) {
            Ok(lock) => lock,
            Err(error) if error.is_conflict() => return Ok(()),
            Err(error) => return Err(error),
        };
        let Ok(_guard) = self.conversation_storage_lock.try_lock() else {
            return Ok(());
        };
        // Also finish deletions whose request ended after the metadata commit.
        if let Err(error) = crate::artifacts::deletion::recover(self).await {
            tracing::warn!(%error, "artifact cleanup recovery failed");
        }

        // Detached disks need no inactivity policy. Register them before
        // reserve planning can expire any recoverable workspace.
        let local = !self.config.runner_url.is_empty();
        if self
            .store
            .transaction(move |db| {
                let nodes = db.nodes_boundary()?;
                crate::nodes::queue_stale_disks(
                    db,
                    nodes
                        .iter()
                        .filter(|node| local || node["id"] != crate::nodes::LOCAL_NODE_ID),
                    &db.list("node-volumes")?,
                    &db.attempts()?,
                )
            })
            .await?
        {
            self.worker.notify_retirement();
        }

        let (mut chats, reserve_enabled) = self
            .store
            .read(|db| {
                let policy = db.conversation_retention()?;
                let cutoff = cutoff(&policy);
                let reserve =
                    cutoff.is_some() && policy.native_reserve_gi_b.unwrap_or_default() > 0;
                let mut due = Vec::new();
                for chat in db.conversations()? {
                    if purge_due(&chat) || inactive_due(&chat, cutoff) {
                        due.push(chat);
                    }
                }
                Ok((due, reserve))
            })
            .await?;
        chats.sort_by_key(|chat| chat.retry_after.unwrap_or(0));
        if reserve_enabled
            && reserve_first
            && crate::nodes::placement::headroom::maintain(self).await?
        {
            return Ok(());
        }
        for chat in &chats {
            // Preparation can create execution files before execution is registered as active.
            let preparation = self.worker.run_preparation_lock(&chat.id).await;
            let Ok(_preparation) = preparation.try_lock_owned() else {
                continue;
            };
            // Terminal status precedes final checkpoint publication and resource release.
            let active = self.worker.active.lock().await;
            if active.contains_key(&chat.id) {
                continue;
            }
            let id = chat.id.clone();
            let claim = id.clone();
            let claim = self
                .store
                .transaction(move |db| {
                    if let Some(chat) = mark_purging(db, &claim)? {
                        return Ok((Some(chat), false));
                    }
                    Ok((None, expire_inactive(db, &claim)?))
                })
                .await?;
            drop(active);
            let chat = match claim {
                (Some(chat), _) => chat,
                (None, true) => {
                    self.worker.notify_retirement();
                    return Ok(());
                }
                (None, false) => continue,
            };
            if let Err(error) =
                crate::conversation_deletion::purge(self, serde_json::to_value(chat)?).await
            {
                self.record_cleanup_failure(id, error).await?;
                self.worker.notify();
            }
            // One deletion per pass bounds cleanup load, including backlog.
            return Ok(());
        }
        if reserve_enabled && !reserve_first {
            crate::nodes::placement::headroom::maintain(self).await?;
        }
        Ok(())
    }

    async fn record_cleanup_failure(&self, id: String, error: Error) -> Result<()> {
        self.store
            .transaction(move |db| {
                if let Some(mut current) = db.conversation(&id)? {
                    current.lifecycle_error = Some(error.message);
                    current.retry_after = Some(now() + PURGE_RETRY_MS);
                    db.save_conversation(&current)?;
                    if db.run_state(&current.id)?.is_some() {
                        crate::nodes::capacity_release::defer_purge_releases(db, &current.id)?;
                    }
                }
                Ok(())
            })
            .await
    }
}

#[cfg(test)]
use crate::run_fixture::DbRunFixture;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn requester_deletion_commits_invalidation_of_a_delegated_wait() {
        use crate::config::MAIN_AGENT_ID;

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let parent = crate::config::id();
                let child = crate::config::id();
                let time = now();
                db.save_conversation_boundary(&json!({ "id": parent }))?;
                db.save_conversation_boundary(&json!({
                    "id": child, "agentId": MAIN_AGENT_ID,
                    "wakeup": {
                        "id": "wake", "messageId": "turn", "reason": "Wait", "seconds": 1,
                        "createdAt": time - 800_000, "wakeAt": time - 799_000,
                    },
                }))?;
                let active = db.add_run_fixture(&json!({
                    "chatId": child, "status": "running", "createdAt": time - 900_000,
                    "chatExecution": { "messageId": "turn", "text": "Finish the job" },
                    "snapshot": { "agent": { "id": MAIN_AGENT_ID, "provider": "codex" } },
                }))?;
                db.save_agent(&serde_json::from_value(
                    active["snapshot"]["agent"].clone(),
                )?)?;
                db.save_lineage(
                    &child,
                    Some(&cairn_contracts::ConversationRequester {
                        chat_id: parent.clone(),
                        request_id: None,
                    }),
                )?;
                crate::worker::control::resume_chat_wait_in(
                    db,
                    &child,
                    "wake",
                    &std::collections::HashSet::from([child.clone()]),
                )?;

                // Inspect the deletion transaction without running its worker signals.
                let (_, delegated) = delete(db, &parent, true)?;
                assert_eq!(delegated.as_slice(), std::slice::from_ref(&child));
                let chat = db.conversation(&child)?.unwrap();
                assert!(chat.cancelled_by_deletion);
                assert!(chat.paused);
                assert!(chat.wakeup.is_none());
                let stopped = db.run(&child)?.unwrap();
                assert!(stopped["cancelRequestedAt"].is_number());
                assert!(!crate::chats::continuation::preserves_queue(
                    db, &chat, &stopped
                )?);
                Ok(())
            })
            .await
            .unwrap();
    }

    fn inactive_due(value: &Value, cutoff: Option<i64>) -> bool {
        let mut value = value.clone();
        value["id"] = "fixture".into();
        super::inactive_due(&serde_json::from_value(value).unwrap(), cutoff)
    }

    #[tokio::test]
    async fn claiming_a_purge_fences_every_known_node_before_cleanup() {
        use crate::node_fixture::DbNodeFixture;
        use crate::nodes::capacity_release::{ScheduledRetirement, scheduled_retirement};

        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let (chat, run, nodes) = service.store.transaction(|db| {
            let chat = crate::config::id();
            let run = chat.clone();
            db.save_conversation_boundary(&json!({
                "id": chat, "lifecycle": "deleted",
            }))?;
            db.add_run_fixture(
                &json!({"chatId": chat, "createdAt": 0, "status": "succeeded"}),
            )?;
            let nodes = [crate::config::id(), crate::config::id()];
            for node in &nodes {
                db.put_node_fixture(&json!({"id": node, "capabilities": {"backend": "native"}}))?;
                db.put("node-volumes", &json!({
                    "id": format!("{run}:{node}"), "runId": run, "nodeId": node, "materialized": true,
                }))?;
            }
            assert_eq!(mark_purging(db, &chat)?.unwrap().lifecycle, Lifecycle::Purging);
            for node in &nodes {
                assert_eq!(scheduled_retirement(db, node)?, ScheduledRetirement::Pending);
                let volume = db.get("node-volumes", &format!("{run}:{node}"))?.unwrap();
                assert_eq!(volume["runId"], run);
                assert_eq!(volume["materialized"], true);
            }
            assert_eq!(scheduled_retirement(db, "unrelated")?, ScheduledRetirement::Clear);
            Ok((chat, run, nodes))
        }).await.unwrap();
        service
            .record_cleanup_failure(chat, Error::unavailable("Synthetic node refusal"))
            .await
            .unwrap();
        service
            .store
            .read(move |db| {
                let pending = crate::nodes::capacity_release::pending_purge_nodes(db, &run)?;
                assert_eq!(pending.len(), nodes.len());
                for node in &nodes {
                    assert!(pending.contains(node));
                    assert_eq!(
                        scheduled_retirement(db, node)?,
                        ScheduledRetirement::Deferred
                    );
                }
                Ok(())
            })
            .await
            .unwrap();
        service.shutdown.cancel();
    }

    #[test]
    fn inactivity_boundary_is_inclusive_and_missing_timestamps_are_preserved() {
        let chat = json!({ "lastActivityAt": 100, "updatedAt": 1 });
        assert!(!inactive_due(&chat, Some(99)));
        assert!(inactive_due(&chat, Some(100)));
        assert!(!inactive_due(&chat, None));
        assert!(!inactive_due(&json!({}), Some(100)));
        assert!(!inactive_due(
            &json!({ "lifecycle": "deleted", "updatedAt": 1 }),
            Some(100)
        ));
        assert!(!inactive_due(&json!({ "createdAt": 1 }), Some(100)));
    }

    #[tokio::test]
    async fn pressure_preserves_a_stopped_turn_with_a_saved_resume() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let node = crate::config::id();
                let chat = crate::config::id();
                let run = chat.clone();
                let sampled = now();
                let activity = sampled - DAY;
                db.save_conversation_boundary(&json!({
                    "id": chat, "lastActivityAt": activity,
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": chat, "status": "failed",
                    "resumeAvailable": true, "sessionId": "saved-session",
                    "createdAt": activity, "finishedAt": activity,
                }))?;
                db.update_run_placement(
                    &run,
                    crate::nodes::run_placement::PlacementChanges {
                        node_id: Some(Some(node.clone())),
                        ..Default::default()
                    },
                )?;
                assert_eq!(pressure_victim(db, &run, &node, sampled)?, Some(activity));

                crate::worker::checkpoint::RunCheckpoint::from_value(json!({
                    "prepared": {"backend": "native", "isolated": true},
                }))?
                .store_in(db, &run)?;
                for status in [
                    RunStatus::Failed,
                    RunStatus::Interrupted,
                    RunStatus::Cancelled,
                ] {
                    db.change_run(&run, crate::runs::RunChanges::status(status))?;
                    assert_eq!(pressure_victim(db, &run, &node, sampled)?, None);
                }
                db.change_run(&run, crate::runs::RunChanges::status(RunStatus::Succeeded))?;
                assert_eq!(pressure_victim(db, &run, &node, sampled)?, Some(activity));

                // A provider restart can retain an initialized workspace while
                // clearing the previous session and its resume flag.
                db.change_run(
                    &run,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Failed),
                        resume_available: Some(false),
                        session_id: Some(None),
                        boundary: Some(json!({"chatExecution":{"messageId":crate::config::id()}})),
                        ..Default::default()
                    },
                )?;
                let mut checkpoint = crate::worker::checkpoint::RunCheckpoint::from_value(json!({
                    "launched": false, "workspaceInitialized": true,
                    "prepared": {"backend":"native","isolated":true},
                }))?;
                checkpoint.store_in(db, &run)?;
                assert_eq!(pressure_victim(db, &run, &node, sampled)?, None);
                checkpoint.launched = Some(true);
                checkpoint.store_in(db, &run)?;
                assert_eq!(pressure_victim(db, &run, &node, sampled)?, Some(activity));
                checkpoint.launched = Some(false);
                checkpoint.store_in(db, &run)?;
                assert_eq!(
                    crate::worker::control::requeue(db, &run, None, None, None, None)?["status"],
                    "queued",
                );
                Ok(())
            })
            .await
            .unwrap();
    }
}
