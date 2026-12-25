//! Current conversation SQL. Waits/questions and native provenance have explicit owning boundaries.
use crate::store::columns;
use crate::{
    config::{id, now},
    error::{Error, Result},
    store::{Db, Store},
};
use cairn_contracts::{
    ChatAttachment, ChatMessage, ConversationLifecycle, ConversationRequester, MessageMode,
    MessageStatus,
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub lifecycle: ConversationLifecycle,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub last_activity_at: Option<i64>,
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub retry_after: Option<i64>,
    #[serde(default)]
    pub lifecycle_error: Option<String>,
    #[serde(default)]
    pub cancelled_by_deletion: bool,
    #[serde(default)]
    pub agent_name: Option<String>,
    #[serde(default)]
    pub project_name: Option<String>,
    #[serde(default)]
    pub requested_by: Option<ConversationRequester>,
    #[serde(default)]
    pub wakeup: Option<cairn_contracts::ChatWakeup>,
    #[serde(default)]
    pub native_principals: Option<Vec<String>>,
    #[serde(default)]
    pub native_authority_nodes: Option<Vec<String>>,
    #[serde(default)]
    pub native_parent_chat_id: Option<String>,
    #[serde(default)]
    pub native_parent_access: Option<String>,
    #[serde(default)]
    pub native_provenance_unknown: Option<bool>,
    #[serde(default)]
    pub native_plugin_grants: Option<Vec<crate::plugins::connections::NativePluginGrant>>,
    #[serde(default)]
    pub environment_expired: bool,
    #[serde(default)]
    pub environment_expired_at: Option<i64>,
    #[serde(default)]
    pub environment_error: Option<String>,
    #[serde(default)]
    pub environment_retry_after: Option<i64>,
}

/// Private answer material is reconstructed from the questionnaire tables.
/// Public message views never expose this delivery representation.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    #[serde(flatten)]
    pub content: ChatMessage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<std::collections::BTreeMap<String, MessageAnswer>>,
}

pub use cairn_contracts::QuestionAnswer as MessageAnswer;

impl std::ops::Deref for Message {
    type Target = ChatMessage;

    fn deref(&self) -> &Self::Target {
        &self.content
    }
}

impl std::ops::DerefMut for Message {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.content
    }
}

pub(crate) const SCHEMA: &str = "
CREATE TABLE conversation_retention(singleton INTEGER PRIMARY KEY CHECK(singleton=1),inactivity_days INTEGER NOT NULL CHECK(inactivity_days BETWEEN 0 AND 36500));
CREATE TABLE conversations(
    id TEXT PRIMARY KEY NOT NULL,
    slug TEXT NOT NULL UNIQUE CHECK(length(slug)>0),
    title TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    live_agent_id TEXT REFERENCES agents(id) ON DELETE SET NULL CHECK(live_agent_id=agent_id),
    project_id TEXT,
    live_project_id TEXT REFERENCES projects(id) ON DELETE SET NULL CHECK(live_project_id=project_id),
    paused INTEGER NOT NULL CHECK(paused IN (0,1)),
    lifecycle TEXT NOT NULL CHECK(lifecycle IN ('active','deleted','purging')),
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
    updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
    last_activity_at INTEGER CHECK(last_activity_at BETWEEN 0 AND 9007199254740991),
    revision TEXT NOT NULL CHECK(length(revision)>0),
    retry_after INTEGER CHECK(retry_after BETWEEN 0 AND 9007199254740991),
    lifecycle_error TEXT,
    cancelled_by_deletion INTEGER NOT NULL CHECK(cancelled_by_deletion IN (0,1)),
    agent_name TEXT,
    project_name TEXT,
    native_principals TEXT CHECK(native_principals IS NULL OR json_valid(native_principals)),
    native_authority_nodes TEXT CHECK(native_authority_nodes IS NULL OR json_valid(native_authority_nodes)),
    native_parent_chat_id TEXT,
    native_parent_access TEXT,
    native_provenance_unknown INTEGER CHECK(native_provenance_unknown IN (0,1)),
    native_plugin_grants TEXT CHECK(native_plugin_grants IS NULL OR json_valid(native_plugin_grants)),
    environment_expired INTEGER NOT NULL CHECK(environment_expired IN (0,1)),
    environment_expired_at INTEGER CHECK(environment_expired_at BETWEEN 0 AND 9007199254740991),
    environment_error TEXT,
    environment_retry_after INTEGER CHECK(environment_retry_after BETWEEN 0 AND 9007199254740991),
    persisted_at INTEGER NOT NULL
);
CREATE INDEX conversations_live_agent ON conversations(live_agent_id) WHERE live_agent_id IS NOT NULL;
CREATE INDEX conversations_live_project ON conversations(live_project_id) WHERE live_project_id IS NOT NULL;
CREATE INDEX conversations_updated ON conversations(persisted_at DESC,id);
CREATE TABLE chat_messages(
    id TEXT PRIMARY KEY NOT NULL,
    chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    revision TEXT NOT NULL CHECK(length(revision)>0),
    text TEXT NOT NULL,
    provider TEXT NOT NULL CHECK(provider IN ('','codex','claude','opencode','antigravity')),
    model TEXT NOT NULL,
    reasoning TEXT NOT NULL,
    speed TEXT NOT NULL,
    mode TEXT NOT NULL CHECK(mode IN ('queue','steer')),
    status TEXT NOT NULL CHECK(status IN ('queued','sending','delivered','cancelled')),
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
    question_id TEXT,
    plan INTEGER NOT NULL DEFAULT 0 CHECK(plan IN (0,1))
);
CREATE INDEX chat_messages_chat ON chat_messages(chat_id,created_at);
CREATE INDEX chat_messages_pending ON chat_messages(chat_id,status,created_at);
CREATE TABLE message_attachments(
    message_id TEXT NOT NULL REFERENCES chat_messages(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 7),
    attachment_id TEXT NOT NULL,
    chat_id TEXT NOT NULL,
    name TEXT NOT NULL,
    size INTEGER NOT NULL CHECK(size BETWEEN 0 AND 41943040),
    media_type TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('image','file')),
    width INTEGER CHECK(width>0),
    height INTEGER CHECK(height>0),
    digest TEXT NOT NULL,
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
    PRIMARY KEY(message_id,position),
    UNIQUE(message_id,attachment_id)
) WITHOUT ROWID;
";

const COLUMNS: &str = "id,slug,title,agent_id,project_id,paused,lifecycle,created_at,updated_at,last_activity_at,revision,retry_after,lifecycle_error,cancelled_by_deletion,agent_name,project_name,NULL,NULL,native_principals,native_authority_nodes,native_parent_chat_id,native_parent_access,native_provenance_unknown,native_plugin_grants,environment_expired,environment_expired_at,environment_error,environment_retry_after";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
    Ok(Conversation {
        id: r.get(0)?,
        slug: r.get(1)?,
        title: r.get(2)?,
        agent_id: r.get(3)?,
        project_id: r.get(4)?,
        paused: r.get(5)?,
        lifecycle: decode_enum(r, 6)?.unwrap_or_default(),
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
        last_activity_at: r.get(9)?,
        revision: r.get(10)?,
        retry_after: r.get(11)?,
        lifecycle_error: r.get(12)?,
        cancelled_by_deletion: r.get(13)?,
        agent_name: r.get(14)?,
        project_name: r.get(15)?,
        requested_by: columns::optional_json(r, 16)?,
        wakeup: columns::optional_json(r, 17)?,
        native_principals: columns::optional_json(r, 18)?,
        native_authority_nodes: columns::optional_json(r, 19)?,
        native_parent_chat_id: r.get(20)?,
        native_parent_access: r.get(21)?,
        native_provenance_unknown: r.get(22)?,
        native_plugin_grants: columns::optional_json(r, 23)?,
        environment_expired: r.get(24)?,
        environment_expired_at: r.get(25)?,
        environment_error: r.get(26)?,
        environment_retry_after: r.get(27)?,
    })
}

fn decode_enum(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Option<ConversationLifecycle>> {
    let value: Option<String> = r.get(i)?;
    value
        .map(|value| {
            ConversationLifecycle::parse(&value).ok_or_else(|| {
                rusqlite::Error::InvalidColumnType(
                    i,
                    "lifecycle".into(),
                    rusqlite::types::Type::Text,
                )
            })
        })
        .transpose()
}

const NATIVE_RESERVE_GIB: &str = "conversation-retention:native-reserve-gib";
const NATIVE_START_RESERVE: &str = "conversation-retention:native-start-reserve";

impl Db<'_> {
    pub fn conversation_retention(&self) -> Result<cairn_contracts::ConversationRetention> {
        // Read both settings in one snapshot, including before the first GiB save.
        let (days, gib, starts): (Option<u32>, Option<String>, Option<String>) = self
            .0
            .prepare_cached(
                "SELECT (SELECT inactivity_days FROM conversation_retention WHERE singleton=1),
                    (SELECT data FROM kv WHERE key=?1),
                    (SELECT data FROM kv WHERE key=?2)",
            )?
            .query_row([NATIVE_RESERVE_GIB, NATIVE_START_RESERVE], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
        let defaults = cairn_contracts::ConversationRetention::default();
        let reserve = match (gib, starts) {
            (Some(value), _) => Some(serde_json::from_str(&value)?),
            (None, Some(value)) => Some(u16::from(serde_json::from_str::<u8>(&value)?) * 8),
            (None, None) => defaults.native_reserve_gi_b,
        };
        Ok(cairn_contracts::ConversationRetention {
            inactivity_days: days.unwrap_or(defaults.inactivity_days),
            native_reserve_gi_b: reserve,
        })
    }

    pub fn save_conversation_retention(
        &self,
        policy: &cairn_contracts::ConversationRetention,
    ) -> Result<()> {
        if policy.inactivity_days > 36500 {
            return Err(Error::bad("Choose a whole number of days from 0 to 36500."));
        }
        self.0.prepare_cached("INSERT INTO conversation_retention VALUES(1,?) ON CONFLICT(singleton) DO UPDATE SET inactivity_days=excluded.inactivity_days")?.execute([policy.inactivity_days])?;
        self.set_as(
            NATIVE_RESERVE_GIB,
            &policy.native_reserve_gi_b.unwrap_or_default(),
            None,
        )
    }

    pub fn conversation(&self, id: &str) -> Result<Option<Conversation>> {
        self.read_consistent(|db| {
            let mut record =
                db.0.prepare_cached(&format!("SELECT {COLUMNS} FROM conversations WHERE id=?"))?
                    .query_row([id], row)
                    .optional()?;
            if let Some(record) = &mut record {
                record.requested_by = db.lineage(id)?;
                record.wakeup = db.wakeup(id)?;
            }
            Ok(record)
        })
    }

    pub fn conversations(&self) -> Result<Vec<Conversation>> {
        self.ordered_conversations("ORDER BY persisted_at DESC,id", [])
    }

    /// Skip only empty or successful chats with no work. Keep all wakeups for
    /// pruning, side questions even during deletion, and every other execution
    /// for steering or settlement. This snapshot only selects candidates. The
    /// scheduler rechecks admission and later commits are visible next tick.
    /// Messages enter the scheduler's queue in this order: first come, first served.
    pub(super) fn chat_tick_candidates(
        &self,
        side_open: &std::collections::HashSet<String>,
    ) -> Result<Vec<Conversation>> {
        self.ordered_conversations(
            "WHERE id IN (SELECT value FROM json_each(?1))
                OR id IN (SELECT chat_id FROM durable_wakeups)
                OR id IN (SELECT chat_id FROM conversation_goals WHERE status='active')
                OR EXISTS (SELECT 1 FROM conversation_executions
                           WHERE chat_id=conversations.id AND status!='succeeded')
                OR EXISTS (SELECT 1 FROM chat_messages
                           WHERE chat_id=conversations.id AND status IN ('queued','sending'))
             ORDER BY (SELECT min(created_at) FROM chat_messages
                       WHERE chat_id=conversations.id AND status IN ('queued','sending')),
                      persisted_at DESC,id",
            [serde_json::to_string(side_open)?],
        )
    }

    fn ordered_conversations(
        &self,
        selection: &'static str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<Conversation>> {
        self.read_consistent(|db| {
            let mut records =
                db.0.prepare_cached(&format!("SELECT {COLUMNS} FROM conversations {selection}"))?
                    .query_map(params, row)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
            if records.is_empty() {
                return Ok(records);
            }

            let mut wakeups = db.wakeups(None)?;
            let mut lineages = db.lineages()?;
            for record in &mut records {
                record.wakeup = wakeups.remove(&record.id);
                record.requested_by = lineages.remove(&record.id);
            }
            Ok(records)
        })
    }

    pub fn delegated_conversations(&self, requester: &str) -> Result<Vec<Conversation>> {
        self.read_consistent(|db| {
            let mut records = db.0.prepare_cached(&format!("SELECT {COLUMNS} FROM conversations JOIN conversation_lineage l ON l.chat_id=conversations.id WHERE l.requester_chat_id=? ORDER BY persisted_at DESC,id"))?.query_map([requester],row)?.collect::<rusqlite::Result<Vec<_>>>()?;
            let mut wakeups = db.wakeups(None)?;
            let mut lineages = db.lineages()?;
            for record in &mut records {
                record.wakeup = wakeups.remove(&record.id);
                record.requested_by = lineages.remove(&record.id);
            }
            Ok(records)
        })
    }

    pub fn chat_id_for_slug(&self, slug: &str) -> Result<Option<String>> {
        Ok(self
            .0
            .prepare_cached("SELECT id FROM conversations WHERE slug=?")?
            .query_row([slug], |r| r.get(0))
            .optional()?)
    }

    fn new_conversation_slug(&self) -> Result<String> {
        loop {
            let slug = cairn_protocol::slugs::readable(uuid::Uuid::new_v4().as_bytes());
            let used: bool = self.0.query_row(
                "SELECT EXISTS(SELECT 1 FROM conversations WHERE slug=?)",
                [&slug],
                |r| r.get(0),
            )?;
            if !used {
                return Ok(slug);
            }
        }
    }

    pub fn save_conversation(&self, conversation: &Conversation) -> Result<Conversation> {
        self.write_tracked(|db| db.savepoint(|| db.write_conversation(conversation)))
    }

    fn write_conversation(&self, conversation: &Conversation) -> Result<Conversation> {
        let mut c = conversation.clone();
        let current = self.conversation(&c.id)?;
        if let Some(current) = &current {
            if current.revision != c.revision {
                return Err(Error::conflict(
                    "This conversation changed. Reload before saving.",
                ));
            }
            c.slug.clone_from(&current.slug);
        } else {
            c.slug = self.new_conversation_slug()?;
        }
        c.revision = id();
        self.0.prepare_cached("INSERT INTO conversations(id,slug,title,agent_id,project_id,paused,lifecycle,created_at,updated_at,last_activity_at,revision,retry_after,lifecycle_error,cancelled_by_deletion,agent_name,project_name,native_principals,native_authority_nodes,native_parent_chat_id,native_parent_access,native_provenance_unknown,native_plugin_grants,environment_expired,environment_expired_at,environment_error,environment_retry_after,persisted_at,live_agent_id,live_project_id) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,(SELECT id FROM agents WHERE id=?),(SELECT id FROM projects WHERE id=?)) ON CONFLICT(id) DO UPDATE SET slug=excluded.slug,title=excluded.title,agent_id=excluded.agent_id,project_id=excluded.project_id,paused=excluded.paused,lifecycle=excluded.lifecycle,created_at=excluded.created_at,updated_at=excluded.updated_at,last_activity_at=excluded.last_activity_at,revision=excluded.revision,retry_after=excluded.retry_after,lifecycle_error=excluded.lifecycle_error,cancelled_by_deletion=excluded.cancelled_by_deletion,agent_name=excluded.agent_name,project_name=excluded.project_name,native_principals=excluded.native_principals,native_authority_nodes=excluded.native_authority_nodes,native_parent_chat_id=excluded.native_parent_chat_id,native_parent_access=excluded.native_parent_access,native_provenance_unknown=excluded.native_provenance_unknown,native_plugin_grants=excluded.native_plugin_grants,environment_expired=excluded.environment_expired,environment_expired_at=excluded.environment_expired_at,environment_error=excluded.environment_error,environment_retry_after=excluded.environment_retry_after,persisted_at=excluded.persisted_at,live_agent_id=excluded.live_agent_id,live_project_id=excluded.live_project_id")?.execute(params![
            c.id,
            c.slug,
            c.title,
            c.agent_id,
            c.project_id,
            c.paused,
            c.lifecycle.as_str(),
            c.created_at,
            c.updated_at,
            c.last_activity_at,
            c.revision,
            c.retry_after,
            c.lifecycle_error,
            c.cancelled_by_deletion,
            c.agent_name,
            c.project_name,
            c.native_principals.as_ref().map(serde_json::to_string).transpose()?,
            c.native_authority_nodes.as_ref().map(serde_json::to_string).transpose()?,
            c.native_parent_chat_id,
            c.native_parent_access,
            c.native_provenance_unknown,
            c.native_plugin_grants.as_ref().map(serde_json::to_string).transpose()?,
            c.environment_expired,
            c.environment_expired_at,
            c.environment_error,
            c.environment_retry_after,
            now(), c.agent_id, c.project_id
        ])?;
        self.save_lineage(&c.id, c.requested_by.as_ref())?;
        self.save_wakeup(&c.id, c.wakeup.as_ref())?;
        if current.as_ref().is_none_or(|previous| {
            previous.paused != c.paused
                || previous.lifecycle != c.lifecycle
                || previous.requested_by.is_some() != c.requested_by.is_some()
                || previous.wakeup.is_some() != c.wakeup.is_some()
                || previous.environment_expired != c.environment_expired
        }) {
            crate::waits::mark_dependency_changed(self, &c.id)?;
        }
        Ok(c)
    }

    pub(crate) fn rename_conversation_title(&self, id_value: &str, title: &str) -> Result<()> {
        self.0
            .prepare_cached("UPDATE conversations SET title=?,revision=? WHERE id=?")?
            .execute(params![title, id(), id_value])?;
        Ok(())
    }

    pub fn remove_conversation(&self, id: &str) -> Result<()> {
        self.0
            .prepare_cached("DELETE FROM conversations WHERE id=?")?
            .execute([id])?;
        Ok(())
    }

    // Temporary adapters for callers owned by A8-A11/A16/A18. They never read records.
    pub fn conversation_boundary(&self, id: &str) -> Result<Option<Value>> {
        self.conversation(id)?
            .map(serde_json::to_value)
            .transpose()
            .map_err(Into::into)
    }

    pub fn conversations_boundary(&self) -> Result<Vec<Value>> {
        self.conversations()?
            .into_iter()
            .map(|c| Ok(serde_json::to_value(c)?))
            .collect()
    }

    pub fn save_conversation_boundary(&self, value: &Value) -> Result<Value> {
        Ok(serde_json::to_value(self.save_conversation(
            &serde_json::from_value(value.clone())?,
        )?)?)
    }

    pub fn conversation_messages(&self, chat: &str) -> Result<Vec<Message>> {
        self.load_messages(chat, None, false)
    }

    pub fn conversation_message(&self, chat: &str, id: &str) -> Result<Option<Message>> {
        Ok(self.load_messages(chat, Some(id), false)?.pop())
    }

    pub(crate) fn resolved_delivery_ids(
        &self,
        chat: &str,
    ) -> Result<std::collections::BTreeSet<String>> {
        let mut query = self.0.prepare_cached(
            "SELECT id FROM chat_messages WHERE chat_id=?1 AND status='cancelled'
             AND EXISTS (SELECT 1 FROM kv WHERE key='delivery-resolved:'||chat_messages.id)",
        )?;
        Ok(query
            .query_map([chat], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn undelivered_messages(&self, chat: &str) -> Result<Vec<Value>> {
        self.load_messages(chat, None, true)?
            .into_iter()
            .map(|message| Ok(serde_json::to_value(message)?))
            .collect()
    }

    fn load_messages(
        &self,
        chat: &str,
        message: Option<&str>,
        undelivered: bool,
    ) -> Result<Vec<Message>> {
        self.read_consistent(|db| {
            let filter = if message.is_some() {
                "chat_id=?1 AND id=?2"
            } else if undelivered {
                "chat_id=?1 AND ?2 IS NULL AND status!='delivered'"
            } else {
                "chat_id=?1 AND ?2 IS NULL"
            };
            // A message a failed or stopped turn returned names the person it went back to.
            let mut statement = db.0.prepare_cached(&format!("SELECT id,chat_id,revision,text,provider,model,reasoning,speed,mode,status,created_at,question_id,NULL,plan,CASE WHEN status='cancelled' THEN (SELECT json_extract(data,'$') FROM kv WHERE key='message-returned:'||chat_messages.id) END,
                CASE WHEN status='cancelled' THEN (SELECT json_extract(data,'$') FROM kv WHERE key='message-approval:'||chat_messages.id) END
                FROM chat_messages WHERE {filter} ORDER BY created_at,rowid"))?;
            let rows = statement
                .query_map(params![chat, message], |r| {
                    let text: String = r.get(3)?;
                    let status = MessageStatus::parse(&r.get::<_, String>(9)?).unwrap();
                    let requires_plan_approval = status == MessageStatus::Cancelled
                        && r.get::<_, Option<bool>>(15)?.unwrap_or_else(|| super::implementation_prompt(&text));
                    Ok((
                        ChatMessage {
                            id: r.get(0)?,
                            chat_id: r.get(1)?,
                            revision: r.get(2)?,
                            text,
                            requires_plan_approval,
                            provider: r.get(4)?,
                            model: r.get(5)?,
                            reasoning: r.get(6)?,
                            speed: r.get(7)?,
                            mode: MessageMode::parse(&r.get::<_, String>(8)?).unwrap(),
                            status,
                            created_at: r.get(10)?,
                            question_id: r.get(11)?,
                            attachments: Vec::new(),
                            plan: r.get(13)?,
                            returned_to: r.get(14)?,
                        },
                        columns::optional_json::<std::collections::BTreeMap<String, MessageAnswer>>(r, 12)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            // One ordered relation read for the entire conversation, avoiding N+1 per message.
            let mut attachments = std::collections::HashMap::<String, Vec<ChatAttachment>>::new();
            let attachment_filter = if message.is_some() {
                "m.chat_id=?1 AND a.message_id=?2"
            } else if undelivered {
                "m.chat_id=?1 AND ?2 IS NULL AND m.status!='delivered'"
            } else {
                "m.chat_id=?1 AND ?2 IS NULL"
            };
            let mut statement = db.0.prepare_cached(&format!("SELECT a.message_id,a.attachment_id,a.chat_id,a.name,a.size,a.media_type,a.kind,a.width,a.height,a.digest,a.created_at FROM message_attachments a JOIN chat_messages m ON m.id=a.message_id WHERE {attachment_filter} ORDER BY a.message_id,a.position"))?;
            for item in statement.query_map(params![chat, message], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    ChatAttachment {
                        id: r.get(1)?,
                        chat_id: r.get(2)?,
                        name: r.get(3)?,
                        size: r.get::<_, i64>(4)? as u64,
                        media_type: r.get(5)?,
                        kind: r.get(6)?,
                        width: r.get(7)?,
                        height: r.get(8)?,
                        digest: r.get(9)?,
                        created_at: r.get(10)?,
                    },
                ))
            })? {
                let (message, attachment) = item?;
                attachments.entry(message).or_default().push(attachment);
            }
            let (mut answers, mut deliveries) = db.message_answers(chat, message)?;
            Ok(rows
                .into_iter()
                .map(|(mut content, _)| {
                    let answers = answers.remove(&content.id);
                    if let Some(text) = deliveries.remove(&content.id) {
                        content.text = text;
                    }
                    content.attachments = attachments.remove(&content.id).unwrap_or_default();
                    Message { content, answers }
                })
                .collect())
        })
    }

    /// When the newest message still waiting to be sent was written.
    pub(crate) fn last_pending_message_at(&self, chat: &str) -> Result<Option<i64>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT max(created_at) FROM chat_messages
                 WHERE chat_id=? AND status IN ('queued','sending')",
            )?
            .query_row([chat], |row| row.get(0))?)
    }

    /// Whether the conversation has a message waiting to be sent, read from the pending index.
    pub(crate) fn has_pending_messages(&self, chat: &str) -> Result<bool> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT 1 FROM chat_messages WHERE chat_id=? AND status IN ('queued','sending') LIMIT 1",
            )?
            .exists([chat])?)
    }

    pub fn messages(&self, chat: &str) -> Result<Vec<Value>> {
        self.conversation_messages(chat)?
            .into_iter()
            .map(|m| Ok(serde_json::to_value(m)?))
            .collect()
    }

    pub fn put_message(&self, value: &Value) -> Result<Value> {
        Ok(serde_json::to_value(
            self.save_message(&serde_json::from_value(value.clone())?)?,
        )?)
    }

    pub fn save_message(&self, message: &Message) -> Result<Message> {
        self.write_tracked(|db| db.savepoint(|| db.write_message(message)))
    }

    fn write_message(&self, message: &Message) -> Result<Message> {
        let mut m = message.clone();
        let pending_before = self.has_pending_messages(&m.chat_id)?;
        m.revision = id();
        self.0.prepare_cached("INSERT INTO chat_messages(id,chat_id,revision,text,provider,model,reasoning,speed,mode,status,created_at,question_id,plan) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET revision=excluded.revision,text=excluded.text,provider=excluded.provider,model=excluded.model,reasoning=excluded.reasoning,speed=excluded.speed,mode=excluded.mode,status=excluded.status,question_id=excluded.question_id,plan=excluded.plan")?.execute(params![m.id,m.chat_id,m.revision,if m.answers.is_some() {"Questionnaire response"} else {&m.text},m.provider,m.model,m.reasoning,m.speed,m.mode.as_str(),m.status.as_str(),m.created_at,m.question_id,m.plan])?;
        self.save_message_answers(&m.id, m.answers.as_ref(), &m.text)?;
        self.0
            .prepare_cached("DELETE FROM message_attachments WHERE message_id=?")?
            .execute([&m.id])?;
        let mut statement = self
            .0
            .prepare_cached("INSERT INTO message_attachments VALUES(?,?,?,?,?,?,?,?,?,?,?,?)")?;
        for (position, a) in m.attachments.iter().enumerate() {
            statement.execute(params![
                m.id,
                position as i64,
                a.id,
                a.chat_id,
                a.name,
                i64::try_from(a.size)
                    .map_err(|_| Error::bad("Attachment size exceeds the wire range."))?,
                a.media_type,
                a.kind,
                a.width,
                a.height,
                a.digest,
                a.created_at
            ])?;
        }
        self.refresh_dependency_after_queue_change(&m.chat_id, pending_before)?;
        Ok(m)
    }

    pub(crate) fn refresh_dependency_after_queue_change(
        &self,
        chat_id: &str,
        pending_before: bool,
    ) -> Result<()> {
        if pending_before != self.has_pending_messages(chat_id)? {
            crate::waits::mark_dependency_changed(self, chat_id)?;
        }
        Ok(())
    }
}

impl Store {
    pub async fn conversations(&self) -> Result<Vec<Conversation>> {
        self.read(|db| db.conversations()).await
    }

    pub async fn conversation_boundary(&self, id: &str) -> Result<Option<Value>> {
        let id = id.to_owned();
        self.read(move |db| db.conversation_boundary(&id)).await
    }

    pub async fn conversations_boundary(&self) -> Result<Vec<Value>> {
        self.read(|db| db.conversations_boundary()).await
    }

    pub async fn save_conversation_boundary(&self, value: Value) -> Result<Value> {
        let value = value.clone();
        self.transaction(move |db| db.save_conversation_boundary(&value))
            .await
    }
}
