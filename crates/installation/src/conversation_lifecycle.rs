//! Conversation deletion is independent from execution status and task archival.
use crate::chats::storage::{Conversation, Message};
use crate::{
    chats::{MessageStatus, Question, QuestionStatus},
    config::now,
    error::{Error, Result, required},
    nodes::disk_capacity::PoolStamp,
    run_status::RunStatus,
    service::Service,
    store::Db,
    validation::{string_enum, text},
    worker::checkpoint::RunCheckpoint,
};
use cairn_contracts::{ConversationEnvironmentState as EnvironmentState, RunState};
use serde::{Deserialize, Serialize};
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

fn retention(db: &Db<'_>) -> Result<Retention> {
    db.conversation_retention()
}

fn cutoff(policy: &Retention) -> Option<i64> {
    (policy.inactivity_days > 0).then(|| now() - i64::from(policy.inactivity_days) * DAY)
}

/// Only work recorded by the current writer advances inactivity; reads do not count.
fn inactive_due(chat: &Conversation, cutoff: Option<i64>) -> bool {
    chat.lifecycle == Lifecycle::Active
        && chat.environment_state.is_none()
        && cutoff
            .zip(chat.last_activity_at)
            .is_some_and(|(cutoff, activity)| activity <= cutoff)
}

fn activity_for_retention(
    db: &Db<'_>,
    chat: &Conversation,
    cutoff: Option<i64>,
) -> Result<Option<i64>> {
    let Some(cutoff) = cutoff.filter(|_| inactive_due(chat, cutoff)) else {
        return Ok(None);
    };
    // Missions were outside conversation retention in v38. Preserve their
    // activity timestamp and let retention start at the upgrade instead.
    let retention_started_at: Option<i64> = db.0.query_row(
        "SELECT MAX(json_extract(origin,'$.retentionStartedAt'))
         FROM hook_rule_conversations WHERE chat_id=?1",
        [&chat.id],
        |row| row.get(0),
    )?;
    Ok(chat
        .last_activity_at
        .max(retention_started_at)
        .filter(|at| *at <= cutoff))
}

fn expiration_due(db: &Db<'_>, chat: &Conversation, cutoff: Option<i64>) -> Result<bool> {
    Ok(activity_for_retention(db, chat, cutoff)?.is_some())
}

pub use cairn_contracts::ConversationLifecycle as Lifecycle;

string_enum! {
    /// Conversation list filter accepted by `GET /api/chats?view=`.
    pub enum View {
        Active => "active",
        Trash => "trash",
    }
}

pub fn state(chat: &Value) -> &str {
    chat["lifecycle"]
        .as_str()
        .unwrap_or(Lifecycle::Active.as_str())
}

pub fn is_active(chat: &Value) -> bool {
    state(chat) == Lifecycle::Active.as_str()
}

fn in_trash(chat: &Value) -> bool {
    matches!(
        Lifecycle::parse(state(chat)),
        Some(Lifecycle::Trash | Lifecycle::Purging)
    )
}

pub fn require_active(chat: &Value) -> Result<()> {
    if !is_active(chat) {
        return Err(Error::conflict("This conversation has been deleted."));
    }
    Ok(())
}

pub fn require_active_run(db: &Db<'_>, run: &str) -> Result<()> {
    if let Some(chat) = db.conversation_for_run(run)?
        && chat.lifecycle != cairn_contracts::ConversationLifecycle::Active
    {
        return Err(Error::conflict("This conversation has been deleted."));
    }
    Ok(())
}

pub fn in_view(chat: &Value, view: &str) -> bool {
    match View::parse(view) {
        Some(View::Active) => is_active(chat),
        Some(View::Trash) => in_trash(chat),
        None => false,
    }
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

/// Trashed conversations must not stay reachable through public artifact links.
fn unshare_artifacts(db: &Db<'_>, run: &str) -> Result<()> {
    db.unshare_artifacts(run)
}

/// Drops pending push notifications and MCP grants tied to the chat or its run.
fn revoke_chat_access(db: &Db<'_>, chat: &Value, id: &str) -> Result<()> {
    if let Some(run) = chat["runId"].as_str() {
        db.revoke_mcp_run(run)?;
    }
    for prefix in ["push-outbox:"] {
        for (key, value) in db.keys(prefix)? {
            let same_run = chat["runId"].is_string() && value["runId"] == chat["runId"];
            if value["chatId"] == id || same_run {
                db.delete(&key)?;
            }
        }
    }
    Ok(())
}

fn trash(db: &Db<'_>, id: &str, confirmed: bool) -> Result<(Value, Vec<String>)> {
    let mut chat = required(db.conversation(id)?, "Chat not found")?;
    if chat.lifecycle != cairn_contracts::ConversationLifecycle::Active {
        return Ok((serde_json::to_value(chat)?, Vec::new()));
    }
    let run = db.run(chat.run_id.as_deref().unwrap_or(""))?;
    let messages = db.conversation_messages(id)?;
    let questions = db.questions(id)?;
    let mut delegated_turns = Vec::new();
    let mut delegated_busy = false;
    let mut delegated_chats = Vec::new();
    for mut child in db.delegated_conversations(id)? {
        let run = child
            .run_id
            .as_deref()
            .map(|id| db.run(id))
            .transpose()?
            .flatten();
        let has_turn = run_is_active(run.as_ref()) || child.wakeup.is_some();
        if has_turn || crate::chats::continuation::has_pending_input(db, &child)? {
            delegated_busy = true;
            child.paused = true;
            child.cancelled_by_deletion = true;
            if has_turn && let Some(run_id) = &child.run_id {
                delegated_turns.push(run_id.clone());
            }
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
    }
    // Revoke child executions atomically with deletion, before dropping the
    // requester ceiling. Engine cancellation follows the committed transaction.
    for run_id in &delegated_turns {
        db.change_run(
            run_id,
            crate::runs::RunChanges {
                cancel_requested_at: Some(Some(now())),
                ..Default::default()
            },
        )?;
        db.revoke_mcp_run(run_id)?;
    }
    unshare_artifacts(db, chat.run_id.as_deref().unwrap_or(""))?;
    crate::conversation_sharing::revoke(db, &chat.id)?;
    db.delete(&format!("chat-title-pending:{id}"))?;
    if let Some(run) = run.filter(|run| run_is_active(Some(run))) {
        db.change_run(
            text(&run, "id"),
            crate::runs::RunChanges {
                cancel_requested_at: Some(Some(now())),
                ..Default::default()
            },
        )?;
    }
    chat.cancelled_by_deletion = busy;
    chat.wakeup = None;
    revoke_chat_access(db, &serde_json::to_value(&chat)?, id)?;
    chat.previous_lifecycle = Some(chat.lifecycle);
    chat.lifecycle = cairn_contracts::ConversationLifecycle::Trash;
    let trashed_at = now();
    chat.trashed_at = Some(trashed_at);
    chat.purge_at = Some(trashed_at);
    chat.paused = true;
    // Clients predating compact streams drop every saved conversation on this change.
    // Compact clients drop the copies of conversations that leave their list instead,
    // and follow `historyRevision`, which trashing leaves unchanged (see `live::read_page`).
    db.set(
        "conversation-cache-revision",
        &crate::config::id().into(),
        None,
    )?;
    db.audit("chat.trashed", &json!({ "id": id }))?;
    Ok((
        serde_json::to_value(db.save_conversation(&chat)?)?,
        delegated_turns,
    ))
}

fn restore(db: &Db<'_>, id: &str) -> Result<Value> {
    let mut chat = required(db.conversation(id)?, "Chat not found")?;
    if chat.lifecycle != cairn_contracts::ConversationLifecycle::Trash {
        return Err(Error::conflict("This conversation is not in the trash."));
    }
    if chat.purge_at.is_none_or(|at| at <= now()) {
        return Err(Error::new(410, "This conversation has expired."));
    }
    if run_is_active(db.run(chat.run_id.as_deref().unwrap_or(""))?.as_ref()) {
        return Err(Error::conflict("Wait for the agent to finish stopping."));
    }
    chat.lifecycle = cairn_contracts::ConversationLifecycle::Active;
    chat.trashed_at = None;
    chat.purge_at = None;
    chat.previous_lifecycle = None;
    chat.retry_after = None;
    chat.lifecycle_error = None;
    db.audit("chat.recovered", &json!({ "id": id }))?;
    Ok(serde_json::to_value(db.save_conversation(&chat)?)?)
}

impl Service {
    pub async fn conversation_retention(&self) -> Result<Value> {
        self.conversation_retention_authorized(|_| Ok(())).await
    }

    pub(crate) async fn conversation_retention_authorized<F>(&self, authorize: F) -> Result<Value>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        self.conversation_retention_live(crate::authorization::Authorization::once(authorize))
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
                Ok(serde_json::to_value(retention(db)?)?)
            })
            .await
    }

    pub async fn save_conversation_retention(&self, input: Value) -> Result<Value> {
        self.save_conversation_retention_authorized(input, |_| Ok(()))
            .await
    }

    pub(crate) async fn save_conversation_retention_authorized<F>(
        &self,
        input: Value,
        authorize: F,
    ) -> Result<Value>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        self.save_conversation_retention_live(
            input,
            crate::authorization::Authorization::once(authorize),
        )
        .await
    }

    pub(crate) async fn save_conversation_retention_live(
        &self,
        input: Value,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        authorize.recheck().await?;
        let policy: Retention = serde_json::from_value(input)
            .map_err(|_| Error::bad("Choose a whole number of days from 0 to 36500."))?;
        if policy.inactivity_days > 36500 {
            return Err(Error::bad("Choose a whole number of days from 0 to 36500."));
        }
        let result = self
            .store
            .transaction(move |db| {
                let value = serde_json::to_value(&policy)?;
                authorize.authorize(db)?;
                db.save_conversation_retention(&policy)?;
                db.audit("conversation.retention.updated", &value)?;
                Ok(value)
            })
            .await?;
        self.worker.notify_conversation_cleanup();
        Ok(result)
    }

    /// Conversations in `view`, with those `account` has not read since their agent finished.
    pub async fn chat_list_view(&self, view: &str, account: &str) -> Result<Vec<Value>> {
        if View::parse(view).is_none() {
            return Err(Error::bad("Choose active or trash."));
        }
        crate::reads::begin(self, account).await?;
        let (view, account) = (view.to_owned(), account.to_owned());
        self.store
            .read(move |db| {
                let mut chats = crate::chats::list_all(db)?
                    .into_iter()
                    .filter(|chat| in_view(chat, &view))
                    .collect::<Vec<_>>();
                crate::reads::Reads::load(db, &account)?.chats(db, &mut chats)?;
                Ok(chats)
            })
            .await
    }

    pub async fn chat_trash(&self, id: &str, confirmed: bool) -> Result<Value> {
        self.chat_trash_authorized(id, confirmed, |_| Ok(())).await
    }

    pub(crate) async fn chat_trash_authorized<F>(
        &self,
        id: &str,
        confirmed: bool,
        authorize: F,
    ) -> Result<Value>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        self.chat_trash_live(
            id,
            confirmed,
            crate::authorization::Authorization::once(authorize),
        )
        .await
    }

    pub(crate) async fn chat_trash_live(
        &self,
        id: &str,
        confirmed: bool,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        authorize.recheck().await?;
        crate::validation::uuid(id)?;
        let id = id.to_owned();
        let (result, mut cancel) = self
            .store
            .transaction(move |db| {
                authorize.authorize(db)?;
                trash(db, &id, confirmed)
            })
            .await?;
        self.accepted_jobs.revoke_chat(text(&result, "id"));
        if let Some(run) = result["runId"].as_str() {
            cancel.push(run.to_owned());
        }
        for run in cancel {
            match self.worker.cancel(self, &run).await {
                // Cleanup may have already removed a finished run after deletion committed.
                Err(error) if error.status != 404 && !error.is_conflict() => return Err(error),
                _ => {}
            }
        }
        self.worker.notify_conversation_cleanup();
        Ok(result)
    }

    pub async fn chat_restore(&self, id: &str) -> Result<Value> {
        self.chat_restore_authorized(id, |_| Ok(())).await
    }

    pub(crate) async fn chat_restore_authorized<F>(&self, id: &str, authorize: F) -> Result<Value>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        self.chat_restore_live(id, crate::authorization::Authorization::once(authorize))
            .await
    }

    pub(crate) async fn chat_restore_live(
        &self,
        id: &str,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        authorize.recheck().await?;
        let _process_lock = storage_lock(&self.config.data_dir)?;
        crate::validation::uuid(id)?;
        let _guard = self
            .conversation_storage_lock
            .try_lock()
            .map_err(|_| Error::conflict("A storage operation is in progress. Retry shortly."))?;
        let id = id.to_owned();
        self.store
            .transaction(move |db| {
                authorize.authorize(db)?;
                restore(db, &id)
            })
            .await
    }
}

fn purge_due(chat: &Conversation) -> bool {
    chat.retry_after.unwrap_or(0) <= now()
        && chat.lifecycle != Lifecycle::Active
        && chat.purge_at.unwrap_or(i64::MAX) <= now()
}

fn mark_purging(db: &Db<'_>, id: &str) -> Result<Option<Conversation>> {
    let Some(mut current) = db.conversation(id)? else {
        return Ok(None);
    };
    let run = db.run(current.run_id.as_deref().unwrap_or(""))?;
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
    run: Option<&RunState>,
    cutoff: Option<i64>,
) -> Result<bool> {
    let run_id = chat.run_id.as_deref().unwrap_or("");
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
        && !crate::environment_expiration::pending(db, run_id)?
        && !crate::chats::coding_agent::pending_for_run(db, run_id)?)
}

/// Returns the last activity only for an inactive, still-local conversation.
pub(crate) fn pressure_victim(
    db: &Db<'_>,
    run_id: &str,
    node: &str,
    sampled_at: i64,
) -> Result<Option<i64>> {
    let Some(chat) = db.conversation_for_run(run_id)? else {
        return Ok(None);
    };
    let cutoff = Some(sampled_at);
    let Some(activity) = activity_for_retention(db, &chat, cutoff)? else {
        return Ok(None);
    };
    let Some(run) = db.run_state(run_id)? else {
        return Ok(None);
    };
    if db.run_placement(run_id)?.node_id.as_deref() != Some(node)
        || !environment_idle(db, &chat, Some(&run), cutoff)?
    {
        return Ok(None);
    }
    // A stopped turn can still offer an explicit resume from its saved work.
    if run.status.is_resumable()
        && run.workspace_cleaned_at.is_none()
        && !chat.cancelled_by_deletion
        && !chat.session_restart_requested
        && let Some(current) = db.run(run_id)?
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
    let cutoff = cutoff(&retention(db)?);
    if !expiration_due(db, &chat, cutoff)? {
        return Ok(false);
    }
    let run_id = chat.run_id.as_deref().unwrap_or("");
    let run = db.run_state(run_id)?;
    if !environment_idle(db, &chat, run.as_ref(), cutoff)? {
        return Ok(false);
    }
    if run.is_none() {
        chat.environment_state = Some(EnvironmentState::Expired);
        chat.environment_expired_at = Some(now());
        db.save_conversation(&chat)?;
        return Ok(true);
    }
    crate::environment_expiration::request_in(
        db,
        run_id,
        &crate::environment_expiration::Expiration::new(
            cairn_contracts::EnvironmentExpirationCause::Inactivity,
        ),
        false,
    )?;
    Ok(true)
}

impl Service {
    pub async fn cleanup_conversations(&self) -> Result<()> {
        let _process_lock = match storage_lock(&self.config.data_dir) {
            Ok(lock) => lock,
            Err(error) if error.is_conflict() => return Ok(()),
            Err(error) => return Err(error),
        };
        let Ok(_guard) = self.conversation_storage_lock.try_lock() else {
            return Ok(());
        };
        let mut chats = self
            .store
            .read(|db| {
                let cutoff = cutoff(&retention(db)?);
                let mut due = Vec::new();
                for chat in db.conversations()? {
                    if purge_due(&chat) || expiration_due(db, &chat, cutoff)? {
                        due.push(chat);
                    }
                }
                Ok(due)
            })
            .await?;
        chats.sort_by_key(|chat| chat.retry_after.unwrap_or(0));
        let mut expired = false;
        for chat in &chats {
            // Preparation can create run files before execution is registered as active.
            let preparation = self
                .worker
                .run_preparation_lock(chat.run_id.as_deref().unwrap_or(""))
                .await;
            let Ok(_preparation) = preparation.try_lock_owned() else {
                continue;
            };
            // Terminal status precedes final checkpoint publication and resource release.
            let active = self.worker.active.lock().await;
            if active.contains_key(chat.run_id.as_deref().unwrap_or("")) {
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
                    expired = true;
                    break;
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
            break;
        }
        if expired {
            self.worker.notify_retirement();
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
                    if let Some(run) = &current.run_id {
                        crate::environment_expiration::defer_purge_releases(db, run)?;
                    }
                }
                Ok(())
            })
            .await
    }
}

/// A restoration keeps the historical offer lifetime, even after an intervening
/// success. A retained native workspace can also outlive a Codex session lookup
/// failure that left no session identifier to resume.
pub(crate) fn can_request_new_session(
    db: &Db<'_>,
    chat: &crate::chats::Conversation,
    run: Option<&Value>,
) -> Result<bool> {
    Ok(session_restart(db, chat, run)?.is_some())
}

pub(crate) fn has_retained_session_restart(
    db: &Db<'_>,
    chat: &Conversation,
    run: Option<&Value>,
) -> Result<bool> {
    let Some(run) = active_session_restart_run(chat, run) else {
        return Ok(false);
    };
    Ok(retained_session_restart(db, run)?.is_some())
}

/// Reply polling can wait briefly for the first conclusive inventory.
pub(crate) fn retained_session_verification_pending(
    db: &Db<'_>,
    chat: &Conversation,
    run: &Value,
) -> Result<bool> {
    Ok(retained_session_inventory_resolution(db, chat, run)?.is_none())
}

enum RetainedInventoryResolution {
    Unneeded,
    WorkspaceAbsent { captured_at: i64, stamp: PoolStamp },
}

fn retained_session_inventory_resolution(
    db: &Db<'_>,
    chat: &Conversation,
    run: &Value,
) -> Result<Option<RetainedInventoryResolution>> {
    use RetainedInventoryResolution::*;

    let Some(run) = active_session_restart_run(chat, Some(run)) else {
        return Ok(Some(Unneeded));
    };
    if retained_codex_restart_candidate(db, run)?.is_none()
        || run["storage"]["waitingFor"] == "integrity"
    {
        return Ok(Some(Unneeded));
    }
    let Some(node) = db.node_boundary(crate::nodes::owner_node(run))? else {
        return Ok(Some(Unneeded));
    };
    if node["revoked"] == true {
        return Ok(Some(Unneeded));
    }
    Ok(
        crate::nodes::disk_capacity::retained_inventory_resolution(db, &node, run)?
            .map(|(captured_at, stamp)| WorkspaceAbsent { captured_at, stamp }),
    )
}

// Allow several native heartbeats after the first queued request arrives.
const RETAINED_PLUGIN_INVENTORY_WAIT_MS: i64 = 60_000;

fn queued_plugin_inventory_key(chat_id: &str) -> String {
    format!("plugin-retained-inventory:{chat_id}")
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct PendingPluginInventory {
    run_id: String,
    finished_at: Option<i64>,
    #[serde(default)]
    deadline_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolved_inventory_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolved_inventory_stamp: Option<PoolStamp>,
    message_ids: Vec<String>,
}

impl PendingPluginInventory {
    fn matches(&self, run: &Value) -> bool {
        run["id"] == self.run_id && run["finishedAt"].as_i64() == self.finished_at
    }

    fn resolved_for_current_storage(
        &self,
        db: &Db<'_>,
        run: &Value,
        current: Option<&RetainedInventoryResolution>,
    ) -> Result<bool> {
        if self.resolved_inventory_at.is_none() {
            return Ok(false);
        }
        match current {
            Some(RetainedInventoryResolution::Unneeded) => Ok(true),
            Some(RetainedInventoryResolution::WorkspaceAbsent { .. }) => {
                crate::nodes::storage::inventory_follows_storage_probe(
                    db,
                    run,
                    self.resolved_inventory_stamp.as_ref(),
                )
            }
            None => Ok(false),
        }
    }

    fn has_pending_messages(&self, db: &Db<'_>, chat_id: &str) -> Result<bool> {
        for id in &self.message_ids {
            if db
                .conversation_message(chat_id, id)?
                .as_ref()
                .is_some_and(message_is_pending)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn pending_plugin_inventory(db: &Db<'_>, chat_id: &str) -> Result<Option<PendingPluginInventory>> {
    db.kv(&queued_plugin_inventory_key(chat_id))?
        .map(serde_json::from_value)
        .transpose()
        .map_err(Into::into)
}

fn save_pending_plugin_inventory(
    db: &Db<'_>,
    chat_id: &str,
    wait: &PendingPluginInventory,
) -> Result<()> {
    db.set(
        &queued_plugin_inventory_key(chat_id),
        &serde_json::to_value(wait)?,
        None,
    )
}

pub(crate) fn record_queued_plugin_inventory_wait(
    db: &Db<'_>,
    chat_id: &str,
    run: &Value,
    message_id: &str,
) -> Result<bool> {
    let time = now();
    let mut deadline_at = time.saturating_add(RETAINED_PLUGIN_INVENTORY_WAIT_MS);
    let mut message_ids = Vec::new();
    if let Some(wait) = pending_plugin_inventory(db, chat_id)?.filter(|wait| wait.matches(run)) {
        for id in wait.message_ids {
            if db
                .conversation_message(chat_id, &id)?
                .is_some_and(|message| {
                    matches!(
                        message.status,
                        MessageStatus::Queued | MessageStatus::Sending
                    )
                })
            {
                deadline_at = wait.deadline_at;
                if id != message_id {
                    message_ids.push(id);
                }
            }
        }
    }
    message_ids.push(message_id.to_owned());
    let wait = PendingPluginInventory {
        run_id: text(run, "id").to_owned(),
        finished_at: run["finishedAt"].as_i64(),
        deadline_at,
        resolved_inventory_at: None,
        resolved_inventory_stamp: None,
        message_ids,
    };
    save_pending_plugin_inventory(db, chat_id, &wait)?;
    Ok(deadline_at <= time)
}

pub(crate) fn queued_plugin_inventory_deadline(
    db: &Db<'_>,
    chat_id: &str,
    run: &Value,
    message_id: &str,
) -> Result<Option<i64>> {
    Ok(pending_plugin_inventory(db, chat_id)?
        .filter(|wait| wait.matches(run) && wait.message_ids.iter().any(|id| id == message_id))
        .map(|wait| wait.deadline_at))
}

pub(crate) fn queued_plugin_inventory_wait_open(
    db: &Db<'_>,
    chat_id: &str,
    run: &Value,
    message_id: &str,
) -> Result<bool> {
    let time = now();
    if let Some(deadline) = queued_plugin_inventory_deadline(db, chat_id, run, message_id)? {
        return Ok(deadline > time);
    }
    // A reply admitted before the failure has no inventory wait record yet.
    Ok(run["finishedAt"].as_i64().is_some_and(|at| {
        (0..RETAINED_PLUGIN_INVENTORY_WAIT_MS).contains(&time.saturating_sub(at))
    }))
}

pub(crate) fn queued_plugin_inventory_pause(
    db: &Db<'_>,
    chat: &Conversation,
    run: &Value,
) -> Result<bool> {
    let Some(wait) = pending_plugin_inventory(db, &chat.id)?
        .filter(|wait| wait.matches(run) && wait.deadline_at <= now())
    else {
        return Ok(false);
    };
    // Keep an existing pause or a wait whose timely evidence was lost.
    if !chat.paused
        && wait.resolved_inventory_at.is_some()
        && let Some(current) = retained_session_inventory_resolution(db, chat, run)?
        && wait.resolved_for_current_storage(db, run, Some(&current))?
    {
        return Ok(false);
    }
    wait.has_pending_messages(db, &chat.id)
}

pub(crate) fn clear_queued_plugin_inventory_wait(db: &Db<'_>, chat_id: &str) -> Result<()> {
    db.delete(&queued_plugin_inventory_key(chat_id))
}

pub(crate) fn resume_queued_plugin_inventory(
    db: &Db<'_>,
    chat_id: &str,
    run: &Value,
) -> Result<bool> {
    let Some(wait) = pending_plugin_inventory(db, chat_id)? else {
        return Ok(false);
    };
    clear_queued_plugin_inventory_wait(db, chat_id)?;
    Ok(wait.matches(run))
}

pub(crate) fn continue_plugin_queue_with_new_input(db: &Db<'_>, chat: &Conversation) -> Result<()> {
    let Some(wait) = pending_plugin_inventory(db, &chat.id)? else {
        return Ok(());
    };
    let run = db.run(chat.run_id.as_deref().unwrap_or_default())?;
    let Some(run) = active_session_restart_run(chat, run.as_ref()).filter(|run| wait.matches(run))
    else {
        return Ok(());
    };
    if chat.environment_state.is_some() || crate::chats::turn_held(db, &chat.id, run)? {
        return Ok(());
    }
    if queued_plugin_inventory_pause(db, chat, run)? {
        // Sending during a missed timeout must preserve the same pause as a
        // scheduler that already observed it.
        crate::chats::pause_in(db, &chat.id, true)?;
        return Ok(());
    }

    clear_queued_plugin_inventory_wait(db, &chat.id)?;
    db.set_retained_plugin_offer_pause(&chat.id, run, false)
}

/// A pending or conclusive inventory can govern newly queued plugin input across settlement.
pub(crate) fn apply_queued_plugin_inventory_pause(
    db: &Db<'_>,
    chat: &Conversation,
    run: &Value,
    ended_at: i64,
    messages: &[Message],
) -> Result<bool> {
    let Some(first) = messages.first() else {
        return Ok(false);
    };
    let wait = pending_plugin_inventory(db, &chat.id)?.filter(|wait| wait.matches(run));
    let Some(ended_at) = wait
        .as_ref()
        .map(|_| ended_at)
        .or_else(|| run["finishedAt"].as_i64())
    else {
        return Ok(false);
    };
    if !messages.iter().all(|message| {
        message.status == MessageStatus::Queued
            && message.created_at > ended_at
            && wait
                .as_ref()
                .is_none_or(|wait| wait.message_ids.contains(&message.id))
    }) {
        return Ok(false);
    }
    let admission = queued_plugin_inventory_admission(db, chat, &first.id, false)?;
    // Settlement may run after a person already released this exact queue.
    Ok(admission != QueuedPluginInventory::Ready
        || db.retained_plugin_offer_pause(&chat.id, run)? == Some(false))
}

#[derive(PartialEq, Eq)]
pub(crate) enum QueuedPluginInventory {
    Hold,
    Ready,
    WorkspaceAbsent,
}

fn requires_retained_workspace(db: &Db<'_>, run: &Value) -> Result<bool> {
    Ok(run["freshSessionWorkspaceNode"].is_string()
        || run["freshSessionWorkspaceAttempt"].is_string()
        || crate::worker::checkpoint::RunCheckpoint::load_in(db, text(run, "id"))?.is_some_and(
            |checkpoint| {
                checkpoint.required_native_workspace_node.is_some()
                    || checkpoint.required_native_workspace_attempt.is_some()
            },
        ))
}

pub(crate) fn required_retained_workspace_absent(
    db: &Db<'_>,
    chat: &Conversation,
    run: &Value,
) -> Result<bool> {
    Ok(matches!(
        retained_session_inventory_resolution(db, chat, run)?,
        Some(RetainedInventoryResolution::WorkspaceAbsent { .. })
    ) && requires_retained_workspace(db, run)?)
}

fn absent_workspace_admission(
    db: &Db<'_>,
    chat: &Conversation,
    run: &Value,
    input_eligible: bool,
) -> Result<QueuedPluginInventory> {
    use QueuedPluginInventory::*;

    if requires_retained_workspace(db, run)? {
        // A verified absence cannot release an explicit requirement.
        crate::chats::pause_in(db, &chat.id, true)?;
        return Ok(Hold);
    }
    Ok(if input_eligible {
        WorkspaceAbsent
    } else {
        Ready
    })
}

fn selects_another_provider(message: &Message) -> bool {
    use crate::provider::Provider;

    Provider::parse(&message.provider).is_ok_and(|provider| provider != Provider::Codex)
}

fn queued_followup(
    db: &Db<'_>,
    chat: &Conversation,
    run: &Value,
    message_id: &str,
) -> Result<Option<Message>> {
    if run["chatExecution"]["messageId"].as_str() == Some(message_id) {
        return Ok(None);
    }
    Ok(db
        .conversation_message(&chat.id, message_id)?
        .filter(|message| message.status == MessageStatus::Queued && message.question_id.is_none()))
}

fn queued_admission_without_wait(
    db: &Db<'_>,
    chat: &Conversation,
    message_id: &str,
    plugin_conversation: bool,
    starting_turn: bool,
) -> Result<QueuedPluginInventory> {
    use QueuedPluginInventory::{Hold, Ready, WorkspaceAbsent};

    let Some(run_id) = chat.run_id.as_deref() else {
        return Ok(Ready);
    };
    if !plugin_conversation
        && db
            .run_state(run_id)?
            .is_none_or(|state| !state.status.is_resumable() || state.session_id.is_some())
    {
        return Ok(Ready);
    }
    let Some(run) = db.run(run_id)? else {
        return Ok(Ready);
    };
    let Some(message) = queued_followup(db, chat, &run, message_id)? else {
        return Ok(Ready);
    };
    if !plugin_conversation && selects_another_provider(&message) {
        return Ok(Ready);
    }
    let replay_refused = RunCheckpoint::retained_codex_replay_refused_in(db, &run)?;
    let needs_workspace_proof = replay_refused
        || (retained_codex_restart_candidate(db, &run)?.is_some()
            && requires_retained_workspace(db, &run)?);
    if !needs_workspace_proof
        && (!plugin_conversation
            || !run["finishedAt"]
                .as_i64()
                .is_some_and(|finished_at| message.created_at > finished_at))
    {
        return Ok(Ready);
    }
    // Input after Stop can precede final settlement. A queue release still
    // needs workspace evidence for a launched turn without a saved session.
    let Some(resolution) = retained_session_inventory_resolution(db, chat, &run)? else {
        let human_release = db.retained_plugin_offer_pause(&chat.id, &run)? == Some(false)
            || crate::conversation_writers::person(db, &chat.id, message_id)?.is_some();
        if human_release && !needs_workspace_proof {
            return Ok(Ready);
        }
        if retained_session_restart(db, &run)?.is_some() {
            pause_for_retained_plugin_offer(db, chat, &run)?;
        } else {
            // A complete scan at submission may be gone before first selection.
            record_queued_plugin_inventory_wait(db, &chat.id, &run, message_id)?;
        }
        return Ok(Hold);
    };
    if let RetainedInventoryResolution::WorkspaceAbsent { captured_at, stamp } = resolution {
        let admission = absent_workspace_admission(db, chat, &run, replay_refused)?;
        if admission == WorkspaceAbsent && !starting_turn {
            // Snapshot preparation is asynchronous. Keep the evidence that
            // selected this message until the launch transaction rechecks it.
            save_pending_plugin_inventory(
                db,
                &chat.id,
                &PendingPluginInventory {
                    run_id: run_id.to_owned(),
                    finished_at: run["finishedAt"].as_i64(),
                    deadline_at: now().saturating_add(RETAINED_PLUGIN_INVENTORY_WAIT_MS),
                    resolved_inventory_at: Some(captured_at),
                    resolved_inventory_stamp: Some(stamp),
                    message_ids: vec![message_id.to_owned()],
                },
            )?;
        }
        return Ok(admission);
    }
    Ok(Ready)
}

fn pause_for_retained_plugin_offer(db: &Db<'_>, chat: &Conversation, run: &Value) -> Result<()> {
    crate::chats::pause_in(db, &chat.id, true)?;
    db.set_retained_plugin_offer_pause(&chat.id, run, true)?;
    clear_queued_plugin_inventory_wait(db, &chat.id)
}

/// Keep the stopped turn intact until the inventory wait settles. A verified
/// workspace turns the temporary wait into the ordinary explicit restart pause.
pub(crate) fn queued_plugin_inventory_admission(
    db: &Db<'_>,
    chat: &Conversation,
    message_id: &str,
    starting_turn: bool,
) -> Result<QueuedPluginInventory> {
    use QueuedPluginInventory::*;

    let plugin_conversation = db
        .kv(&format!("plugin-conversation:{}", chat.id))?
        .is_some();
    let Some(mut wait) = pending_plugin_inventory(db, &chat.id)? else {
        return queued_admission_without_wait(
            db,
            chat,
            message_id,
            plugin_conversation,
            starting_turn,
        );
    };
    // A person can select a different provider while their input is waiting.
    if !plugin_conversation
        && db
            .conversation_message(&chat.id, message_id)?
            .as_ref()
            .is_some_and(selects_another_provider)
    {
        if starting_turn {
            clear_queued_plugin_inventory_wait(db, &chat.id)?;
        }
        return Ok(Ready);
    }
    let tracked = wait.message_ids.iter().any(|id| id == message_id);
    let run = db.run(chat.run_id.as_deref().unwrap_or_default())?;
    if !run.as_ref().is_some_and(|run| wait.matches(run))
        || !tracked && !wait.has_pending_messages(db, &chat.id)?
    {
        clear_queued_plugin_inventory_wait(db, &chat.id)?;
        return queued_admission_without_wait(
            db,
            chat,
            message_id,
            plugin_conversation,
            starting_turn,
        );
    }
    let mut admission = Ready;
    if let Some(run) = active_session_restart_run(chat, run.as_ref()) {
        if retained_session_restart(db, run)?.is_some() {
            pause_for_retained_plugin_offer(db, chat, run)?;
            return Ok(Hold);
        }
        let resolution = retained_session_inventory_resolution(db, chat, run)?;
        if !wait.resolved_for_current_storage(db, run, resolution.as_ref())?
            && wait.resolved_inventory_at.take().is_some()
        {
            wait.resolved_inventory_stamp = None;
            save_pending_plugin_inventory(db, &chat.id, &wait)?;
        }
        let expired = wait.resolved_inventory_at.is_none() && wait.deadline_at <= now();
        if expired || resolution.is_none() {
            if expired && !chat.paused {
                // Publish a missed timeout before considering the late result.
                crate::chats::pause_in(db, &chat.id, true)?;
            }
            return Ok(Hold);
        }
        if !starting_turn && wait.resolved_inventory_at.is_none() {
            // Carry the timely decision through snapshot preparation. The
            // launch transaction still checks that inventory is conclusive.
            match resolution.as_ref() {
                Some(RetainedInventoryResolution::Unneeded) => {
                    wait.resolved_inventory_at = Some(now());
                }
                Some(RetainedInventoryResolution::WorkspaceAbsent { captured_at, stamp }) => {
                    wait.resolved_inventory_at = Some(*captured_at);
                    wait.resolved_inventory_stamp = Some(stamp.clone());
                }
                None => {}
            }
            save_pending_plugin_inventory(db, &chat.id, &wait)?;
        }
        if matches!(
            resolution,
            Some(RetainedInventoryResolution::WorkspaceAbsent { .. })
        ) {
            // Inventory identifies the stopped workspace. An earlier FIFO input
            // can use the refreshed proof even when a later input opened the wait.
            let eligible = tracked
                || (RunCheckpoint::retained_codex_replay_refused_in(db, run)?
                    && queued_followup(db, chat, run, message_id)?.is_some());
            admission = absent_workspace_admission(db, chat, run, eligible)?;
            if admission == Hold {
                return Ok(Hold);
            }
        }
    }
    if starting_turn {
        clear_queued_plugin_inventory_wait(db, &chat.id)?;
    }
    Ok(admission)
}

enum SessionRestart {
    Restored,
    Retained { node: String, attempt: String },
}

fn active_session_restart_run<'run>(
    chat: &Conversation,
    run: Option<&'run Value>,
) -> Option<&'run Value> {
    run.filter(|_| chat.lifecycle == Lifecycle::Active && !chat.session_restart_requested)
}

fn session_restart(
    db: &Db<'_>,
    chat: &Conversation,
    run: Option<&Value>,
) -> Result<Option<SessionRestart>> {
    let Some(run) = active_session_restart_run(chat, run) else {
        return Ok(None);
    };
    if !run["restoredAt"].is_null()
        && matches!(
            RunStatus::of(run),
            Some(RunStatus::Failed | RunStatus::Interrupted)
        )
    {
        return Ok(Some(SessionRestart::Restored));
    }
    let restart = retained_session_restart(db, run)?;
    if restart.is_some() && db.has_pending_messages(&chat.id)? && !crate::chats::settled(db, run)? {
        return Ok(None);
    }
    Ok(restart)
}

fn retained_session_restart(db: &Db<'_>, run: &Value) -> Result<Option<SessionRestart>> {
    if run["recoveryPending"] == true || run["storage"]["waitingFor"] == "integrity" {
        return Ok(None);
    }
    let Some(candidate) = retained_codex_restart_candidate(db, run)? else {
        return Ok(None);
    };
    let node_id = crate::nodes::owner_node(run);
    let Some(node) = db.node_boundary(node_id)? else {
        return Ok(None);
    };
    let attempt = crate::nodes::disk_capacity::retained_workspace_attempt(db, &node, run)?.filter(
        |attempt| match &candidate {
            RetainedRestartCandidate::Current => true,
            RetainedRestartCandidate::Guarded(expected) => attempt == expected,
        },
    );
    Ok(attempt.map(|attempt| SessionRestart::Retained {
        node: node_id.to_owned(),
        attempt,
    }))
}

// Persisted when a native controller interruption left no confirmed session.
// An explicit restart still requires verified retained workspace evidence.
pub(crate) const UNCONFIRMED_RETAINED_INPUT: &str =
    "The saved Codex session is unavailable. Send a new message to continue.";

const NATIVE_SESSION_UNCONFIRMED: &str = "Native controller interrupted execution. Working files were preserved, but no resumable agent session was confirmed.";

fn retained_codex_workspace_candidate(run: &Value) -> bool {
    matches!(
        RunStatus::of(run),
        Some(RunStatus::Failed | RunStatus::Interrupted | RunStatus::Cancelled)
    ) && run["snapshot"]["agent"]["provider"] == "codex"
        && run["sessionId"].is_null()
        && run["executionBackend"] == "native"
        && crate::nodes::owner_node(run) != crate::nodes::LOCAL_NODE_ID
        && run["restoredAt"].is_null()
        && run["environmentState"].is_null()
        && run["workspaceCleanedAt"].is_null()
}

pub(crate) fn retained_codex_session_lookup_failed(run: &Value) -> bool {
    retained_codex_workspace_candidate(run)
        && run["status"] == RunStatus::Failed
        && matches!(
            run["error"].as_str(),
            Some(
                crate::coding_agent::SAVED_CODEX_SESSION_UNAVAILABLE
                    | crate::coding_agent::SAVED_CODEX_SESSION_UNVERIFIED
                    | NATIVE_SESSION_UNCONFIRMED
            )
        )
}

enum RetainedRestartCandidate {
    Current,
    Guarded(String),
}

fn guarded_codex_restart_attempt<'a>(run: &Value, saved: &'a RunCheckpoint) -> Option<&'a str> {
    let attempt = saved.retained_native_start_attempt.as_deref()?;
    // This attempt might have taken ownership after the prior confirmation.
    // Its last confirmed predecessor cannot authorize a different input.
    (saved.runner_id() == Some(attempt)
        && saved.required_native_workspace_node.as_deref() == Some(crate::nodes::owner_node(run))
        && saved.required_native_workspace_attempt.is_some()
        && saved.retained_codex_replay_refused(run))
    .then_some(attempt)
}

pub(crate) fn guarded_codex_restart_pending(
    db: &Db<'_>,
    chat: &Conversation,
    run: Option<&Value>,
) -> Result<bool> {
    let Some(run) =
        active_session_restart_run(chat, run).filter(|run| retained_codex_workspace_candidate(run))
    else {
        return Ok(false);
    };
    let saved = RunCheckpoint::load_in(db, text(run, "id"))?;
    Ok(saved.is_some_and(|saved| guarded_codex_restart_attempt(run, &saved).is_some()))
}

fn retained_codex_restart_candidate(
    db: &Db<'_>,
    run: &Value,
) -> Result<Option<RetainedRestartCandidate>> {
    if !retained_codex_workspace_candidate(run) {
        return Ok(None);
    }
    let saved = RunCheckpoint::load_in(db, text(run, "id"))?;
    if let Some(attempt) = saved
        .as_ref()
        .and_then(|saved| guarded_codex_restart_attempt(run, saved))
    {
        return Ok(Some(RetainedRestartCandidate::Guarded(attempt.to_owned())));
    }
    let rejected = saved.is_some_and(|saved| {
        saved.required_native_workspace_node.as_deref() == Some(crate::nodes::owner_node(run))
            && saved.required_native_workspace_attempt.is_some()
            && saved.start_rejected == Some(true)
            && saved.retained_workspace_refused == Some(true)
    });
    Ok((retained_codex_session_lookup_failed(run) || rejected)
        .then_some(RetainedRestartCandidate::Current))
}

pub(crate) fn request_new_session(db: &Db<'_>, id: &str) -> Result<Value> {
    let mut chat = required(db.conversation(id)?, "Chat not found")?;
    if chat.lifecycle != cairn_contracts::ConversationLifecycle::Active {
        return Err(Error::conflict("This conversation has been deleted."));
    }
    let run = required(
        db.run(chat.run_id.as_deref().unwrap_or(""))?,
        "Run not found",
    )?;
    // A confirmation retried after a lost response keeps the already recorded intention.
    if chat.session_restart_requested {
        return Ok(serde_json::to_value(chat)?);
    }

    let (required_node, required_attempt) = match session_restart(db, &chat, Some(&run))? {
        Some(SessionRestart::Retained { node, attempt }) => (Some(node), Some(attempt)),
        Some(SessionRestart::Restored) => (None, None),
        None => {
            return Err(Error::conflict(
                "This conversation cannot start a fresh session with its retained files.",
            ));
        }
    };
    db.change_run(
        text(&run, "id"),
        crate::runs::RunChanges {
            session_id: Some(None),
            resume_available: Some(false),
            boundary: Some(json!({
                "freshSessionWorkspaceNode": required_node,
                "freshSessionWorkspaceAttempt": required_attempt,
            })),
            ..Default::default()
        },
    )?;
    chat.session_restart_requested = true;
    chat.wakeup = None;
    chat.paused = true;
    let saved = db.save_conversation(&chat)?;
    if required_node.is_some() {
        let confirmed = required(db.run(text(&run, "id"))?, "Run not found")?;
        crate::chats::settle_unconfirmed_retained_input(db, id, &confirmed)?;
    }
    // A person asked for a new session: rules wait until they resume it.
    Ok(serde_json::to_value(saved)?)
}

impl Service {
    pub async fn chat_new_session(&self, id: &str, confirmed: bool) -> Result<Value> {
        self.chat_new_session_authorized(id, confirmed, |_| Ok(()))
            .await
    }

    pub(crate) async fn chat_new_session_authorized<F>(
        &self,
        id: &str,
        confirmed: bool,
        authorize: F,
    ) -> Result<Value>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        self.chat_new_session_live(
            id,
            confirmed,
            crate::authorization::Authorization::once(authorize),
        )
        .await
    }

    pub(crate) async fn chat_new_session_live(
        &self,
        id: &str,
        confirmed: bool,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        authorize.recheck().await?;
        if !confirmed {
            return Err(Error::conflict(
                "Confirm starting a fresh agent session using the preserved history and files.",
            ));
        }
        let id = id.to_owned();
        self.store
            .transaction(move |db| {
                authorize.authorize(db)?;
                request_new_session(db, &id)
            })
            .await
    }
}

#[cfg(test)]
use crate::run_fixture::DbRunFixture;

#[cfg(test)]
mod tests {
    use super::*;

    fn inactive_due(value: &Value, cutoff: Option<i64>) -> bool {
        let mut value = value.clone();
        value["id"] = "fixture".into();
        super::inactive_due(&serde_json::from_value(value).unwrap(), cutoff)
    }

    #[tokio::test]
    async fn claiming_a_purge_fences_every_known_node_before_cleanup() {
        use crate::environment_expiration::{ScheduledRetirement, scheduled_retirement};
        use crate::node_fixture::DbNodeFixture;

        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let (chat, run, nodes) = service.store.transaction(|db| {
            let run = crate::config::id();
            let chat = crate::config::id();
            db.add_run_fixture(
                &json!({"id": run, "taskId": chat, "createdAt": 0, "status": "succeeded"}),
                None,
            )?;
            db.save_conversation_boundary(&json!({
                "id": chat, "runId": run, "lifecycle": "trash", "purgeAt": now() - 1,
            }))?;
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
                let pending = crate::environment_expiration::pending_purge_nodes(db, &run)?;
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

    #[tokio::test]
    async fn fresh_session_intent_survives_a_live_checkpoint_persist() {
        use crate::{
            store::Store,
            worker::checkpoint::{Checkpoint, RunCheckpoint},
        };

        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.add_run_fixture(
                    &json!({
                        "id": "run",
                        "taskId": "chat",
                        "createdAt": 0,
                        "status": "failed",
                        "sessionId": "old-native",
                        "restoredAt": 10,
                    }),
                    None,
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let state = RunCheckpoint::from_value(json!({
            "launched": true,
            "completed": true,
            "controllerRecoveries": 2,
            "prepared": { "workspace": "preserved" },
        }))
        .unwrap();
        let checkpoint = Checkpoint::new(store.clone(), "run".into(), state);
        checkpoint.persist().await.unwrap();
        let before = store.checkpoint_boundary("run").await.unwrap();
        store
            .transaction(|db| {
                db.save_conversation_boundary(&json!({
                    "id": "chat",
                    "runId": "run",
                    "wakeup": crate::run_fixture::complete_wakeup_fixture(&json!({ "wakeAt": 100 })),
                }))?;
                request_new_session(db, "chat")
            })
            .await
            .unwrap();
        assert_eq!(store.checkpoint_boundary("run").await.unwrap(), before);

        // Force the old worker's late write with the real checkpoint owner.
        // This is an isolated non-VM interleaving, not production frequency evidence.
        checkpoint.persist().await.unwrap();
        let chat = store.conversation_boundary("chat").await.unwrap().unwrap();
        assert_eq!(chat["sessionRestartRequested"], true);
        assert_eq!(chat["paused"], true);
        assert!(chat["wakeup"].is_null());
        let run = store.run("run").await.unwrap();
        assert!(run["sessionId"].is_null());
        assert_eq!(run["resumeAvailable"], false);
    }

    #[test]
    fn inactivity_boundary_is_inclusive_and_missing_timestamps_are_preserved() {
        let chat = json!({ "lastActivityAt": 100, "updatedAt": 1 });
        assert!(!inactive_due(&chat, Some(99)));
        assert!(inactive_due(&chat, Some(100)));
        assert!(!inactive_due(&chat, None));
        assert!(!inactive_due(&json!({}), Some(100)));
        assert!(!inactive_due(
            &json!({ "lifecycle": "trash", "updatedAt": 1 }),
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
                let run = crate::config::id();
                let chat = crate::config::id();
                let sampled = now();
                let activity = sampled - DAY;
                db.add_run_fixture(
                    &json!({
                        "id": run, "taskId": chat, "trigger": "chat", "status": "failed",
                        "resumeAvailable": true, "sessionId": "saved-session",
                        "createdAt": activity, "finishedAt": activity,
                    }),
                    None,
                )?;
                db.update_run_placement(
                    &run,
                    crate::nodes::run_placement::PlacementChanges {
                        node_id: Some(Some(node.clone())),
                        ..Default::default()
                    },
                )?;
                db.save_conversation_boundary(&json!({
                    "id": chat, "runId": run, "lastActivityAt": activity,
                }))?;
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
                    db.change_run(
                        &run,
                        crate::runs::RunChanges {
                            status: Some(status),
                            ..Default::default()
                        },
                    )?;
                    assert_eq!(pressure_victim(db, &run, &node, sampled)?, None);
                }
                db.change_run(
                    &run,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Succeeded),
                        ..Default::default()
                    },
                )?;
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

    #[tokio::test]
    async fn pressure_ranks_a_migrated_mission_from_the_upgrade() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store.transaction(|db| {
            let node = crate::config::id();
            let upgrade = now();
            let mut runs = Vec::new();
            for days in [8, 2] {
                let run = crate::config::id();
                let chat = crate::config::id();
                let activity = upgrade - days * DAY;
                db.add_run_fixture(
                    &json!({
                        "id": run, "taskId": chat, "status": "succeeded",
                        "createdAt": activity, "finishedAt": activity,
                    }),
                    None,
                )?;
                db.update_run_placement(
                    &run,
                    crate::nodes::run_placement::PlacementChanges {
                        node_id: Some(Some(node.clone())),
                        ..Default::default()
                    },
                )?;
                db.save_conversation_boundary(&json!({
                    "id": chat, "runId": run, "lastActivityAt": activity,
                }))?;
                if days == 8 {
                    db.0.execute(
                        "INSERT INTO hook_rule_conversations(chat_id,creator_account_id,agent_id,rule_id,origin,created_at)
                         VALUES(?1,'fixture-owner',?2,?3,?4,?5)",
                        rusqlite::params![chat, crate::config::MAIN_AGENT_ID, crate::config::id(),
                            json!({ "retentionStartedAt": upgrade }).to_string(), activity],
                    )?;
                }
                runs.push(run);
            }
            assert_eq!(pressure_victim(db, &runs[0], &node, upgrade - 1)?, None);
            assert_eq!(pressure_victim(db, &runs[0], &node, upgrade)?, Some(upgrade));
            assert_eq!(pressure_victim(db, &runs[1], &node, upgrade)?, Some(upgrade - 2 * DAY));
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn inactivity_for_a_migrated_mission_starts_at_the_upgrade() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store.transaction(|db| {
            let chat = crate::config::id();
            let upgrade = now();
            let activity = upgrade - 8 * DAY;
            db.save_conversation_boundary(&json!({ "id": chat, "lastActivityAt": activity }))?;
            db.0.execute(
                "INSERT INTO hook_rule_conversations(chat_id,creator_account_id,agent_id,rule_id,origin,created_at)
                 VALUES(?1,'fixture-owner',?2,?3,?4,?5)",
                rusqlite::params![chat, crate::config::MAIN_AGENT_ID, crate::config::id(),
                    json!({ "retentionStartedAt": upgrade }).to_string(), activity],
            )?;
            assert!(!expire_inactive(db, &chat)?);
            assert_eq!(db.conversation(&chat)?.unwrap().last_activity_at, Some(activity));
            db.0.execute(
                "UPDATE hook_rule_conversations SET origin=json_set(origin,'$.retentionStartedAt',?2) WHERE chat_id=?1",
                rusqlite::params![chat, activity],
            )?;
            assert!(expire_inactive(db, &chat)?);
            Ok(())
        }).await.unwrap();
    }
}
