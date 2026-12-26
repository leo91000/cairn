//! Conversation keys and the conversation actions of hook rules (ADR-0075, « Clé de
//! conversation », « Valeurs mémorisées », « Conversations démarrées » and « Autorité
//! des règles »).
//!
//! A key belongs to the creator of the rule that bound it: the same key of two creators
//! names two conversations. Every action reaches an existing conversation only by its
//! key, needs its creator's current access to that conversation's agent, and runs in
//! the transaction that records it, so no conversation effect is ever ambiguous. A
//! conversation a rule started records its creator and the external origin; agents
//! never write rules there.
use super::*;
use crate::{
    chats::Conversation, native::policy::Origin, rules::validation::Creator, validation::text,
};
use cairn_contracts::{AgentId, QuestionAnswer, QuestionAnswerInput, QuestionStatus};
use std::collections::BTreeMap;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS hook_rule_conversations(
 chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 creator_account_id TEXT NOT NULL CHECK(length(creator_account_id) BETWEEN 1 AND 100),
 key TEXT CHECK(key IS NULL OR length(key) BETWEEN 1 AND 200),
 agent_id TEXT NOT NULL,
 rule_id TEXT NOT NULL,
 author TEXT CHECK(author IS NULL OR length(author) BETWEEN 1 AND 200),
 origin TEXT NOT NULL CHECK(json_valid(origin) AND json_type(origin)='object'),
 cursor INTEGER NOT NULL DEFAULT 0 CHECK(cursor>=0),
 watch TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(watch) AND json_type(watch)='object' AND length(watch)<=65536),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 UNIQUE(creator_account_id,key)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS hook_rule_conversations_rule ON hook_rule_conversations(rule_id);
CREATE TABLE IF NOT EXISTS hook_rule_conversation_values(
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 40),
 value TEXT NOT NULL CHECK(json_valid(value) AND length(CAST(value AS BLOB))<=65536),
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(chat_id,name)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS hook_rule_conversation_deliveries(
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 deduplication_key TEXT NOT NULL CHECK(length(deduplication_key) BETWEEN 1 AND 200),
 delivered_at INTEGER NOT NULL CHECK(delivered_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(chat_id,deduplication_key)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS hook_rule_turn_origins(
 message_id TEXT PRIMARY KEY NOT NULL,
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 origin TEXT NOT NULL CHECK(json_valid(origin) AND json_type(origin)='object'),
 depth INTEGER NOT NULL CHECK(depth BETWEEN 0 AND 8)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS hook_rule_turn_origins_chat ON hook_rule_turn_origins(chat_id);
CREATE TABLE IF NOT EXISTS hook_rule_chain_depths(
 chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 depth INTEGER NOT NULL CHECK(depth BETWEEN 0 AND 8),
 active_depth INTEGER CHECK(active_depth IS NULL OR active_depth BETWEEN 0 AND 8)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS hook_rule_reported_questions(
 question_id TEXT PRIMARY KEY NOT NULL REFERENCES chat_questions(id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS hook_rule_question_order(
 question_id TEXT PRIMARY KEY NOT NULL REFERENCES chat_questions(id) ON DELETE CASCADE,
 event_cursor INTEGER NOT NULL CHECK(event_cursor>=0)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS hook_rule_author_triggerings(
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 author TEXT NOT NULL CHECK(length(author) BETWEEN 1 AND 200),
 triggering_id TEXT NOT NULL,
 at INTEGER NOT NULL CHECK(at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(rule_id,author,triggering_id)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS hook_rule_author_triggerings_at ON hook_rule_author_triggerings(at);
CREATE TABLE IF NOT EXISTS hook_rule_conversation_counts(
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 triggering_id TEXT NOT NULL,
 position INTEGER NOT NULL CHECK(position>=0),
 counted_at INTEGER NOT NULL CHECK(counted_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(rule_id,triggering_id,position)
) WITHOUT ROWID;
";

/// Links Cairn follows in one chain: a rule's conversation action causes a Cairn hook
/// that triggers a rule, whose conversation action causes another, and so on. A plugin
/// event starts a chain at zero; a person's input starts a new one.
pub(crate) const MAX_CHAIN_DEPTH: u32 = 8;
/// Bytes of the values rules remember on one conversation.
pub(crate) const MAX_CONVERSATION_VALUES_BYTES: usize = 256 * 1024;
/// A conversation key, an author and a remembered name are bounded texts.
const MAX_KEY_CHARS: usize = 200;
/// Deduplication keys remembered per conversation, newest first.
const MAX_DELIVERIES: u32 = 100;
/// Distinct authors one triggering's quota conditions may record.
const MAX_QUOTA_AUTHORS: usize = 20;

/// How deep in a chain a triggering stands. Only Cairn writes the `cairn` field of a
/// triggering's event; a plugin's payload lives under `payload` and cannot set it.
pub(super) fn chain_depth(event: &Json) -> u32 {
    event["cairn"]["depth"]
        .as_u64()
        .map_or(0, |depth| u32::try_from(depth).unwrap_or(u32::MAX))
}

/// A conversation key evaluated from a rule value.
pub(crate) fn key(value: &Json) -> std::result::Result<String, String> {
    match value.as_str() {
        Some(key)
            if !key.is_empty()
                && key.chars().count() <= MAX_KEY_CHARS
                && !key.chars().any(char::is_control) =>
        {
            Ok(key.to_owned())
        }
        _ => Err(format!(
            "A conversation key is text of 1 to {MAX_KEY_CHARS} characters."
        )),
    }
}

/// A deduplication key evaluated from a rule value: text, or a number.
pub(crate) fn deduplication_key(value: &Json) -> std::result::Result<String, String> {
    let text = match value {
        Json::Number(number) => number.to_string(),
        other => other.as_str().unwrap_or_default().to_owned(),
    };
    if text.is_empty() || text.chars().count() > MAX_KEY_CHARS || text.chars().any(char::is_control)
    {
        return Err(format!(
            "A deduplication key is text of 1 to {MAX_KEY_CHARS} characters."
        ));
    }
    Ok(text)
}

/// An external author: text, or a number read from the payload. Null means none.
pub(crate) fn author(value: &Json) -> std::result::Result<Option<String>, String> {
    let author = match value {
        Json::Null => return Ok(None),
        Json::String(author) => author.clone(),
        Json::Number(number) => number.to_string(),
        _ => return Err("An author is text or a number.".into()),
    };
    if author.is_empty()
        || author.chars().count() > MAX_KEY_CHARS
        || author.chars().any(char::is_control)
    {
        return Err(format!(
            "An author is text of 1 to {MAX_KEY_CHARS} characters."
        ));
    }
    Ok(Some(author))
}

/// The conversation bound to a key of a creator, while it can be reached: not deleted,
/// and still with the agent it was started with (a merge detaches it).
struct Bound {
    chat: String,
    agent: String,
    author: Option<String>,
}

fn bound(db: &Db<'_>, creator: &str, key: &str) -> Result<Option<Bound>> {
    Ok(db
        .0
        .prepare_cached(
            "SELECT k.chat_id,k.agent_id,k.author FROM hook_rule_conversations k \
             JOIN conversations c ON c.id=k.chat_id WHERE k.creator_account_id=?1 AND k.key=?2 \
             AND c.lifecycle='active' AND c.agent_id=k.agent_id",
        )?
        .query_row(params![creator, key], |row| {
            Ok(Bound {
                chat: row.get(0)?,
                agent: row.get(1)?,
                author: row.get(2)?,
            })
        })
        .optional()?)
}

/// What a predicate about a key reads: whether a conversation is bound, and who
/// started it.
pub(super) fn bound_author(
    db: &Db<'_>,
    creator: &str,
    key: &str,
) -> Result<Option<Option<String>>> {
    Ok(bound(db, creator, key)?.map(|bound| bound.author))
}

/// How many other triggerings of a rule an author caused within a window.
pub(super) fn author_triggerings(
    db: &Db<'_>,
    rule: &str,
    author: &str,
    since: i64,
    except: &str,
) -> Result<u32> {
    let count: i64 = db.0.query_row(
        "SELECT count(*) FROM hook_rule_author_triggerings \
         WHERE rule_id=?1 AND author=?2 AND at>?3 AND triggering_id<>?4",
        params![rule, author, since, except],
        |row| row.get(0),
    )?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// Why a triggering that examined these authors may not act.
pub(super) fn too_many_authors(cursor: &Cursor) -> Option<String> {
    (cursor.authors.len() > MAX_QUOTA_AUTHORS).then(|| {
        format!(
            "Quota conditions examined more than {MAX_QUOTA_AUTHORS} authors in one triggering."
        )
    })
}

/// Attributes an acting triggering to the authors its quota conditions examined.
pub(super) fn record_authors(db: &Db<'_>, t: &Triggering) -> Result<()> {
    if let Some(problem) = too_many_authors(&t.cursor) {
        return Err(Error::bad(problem));
    }

    for author in &t.cursor.authors {
        db.0.prepare_cached(
            "INSERT OR IGNORE INTO hook_rule_author_triggerings VALUES(?1,?2,?3,?4)",
        )?
        .execute(params![t.rule_id, author, t.id, now()])?;
    }
    Ok(())
}

/// Who wrote an entry, as Cairn hooks report it.
pub(super) fn origin_of(origin: &Origin) -> Json {
    match origin {
        Origin::Human(account) | Origin::PublicAccount(account) => {
            json!({ "kind": "person", "accountId": account })
        }
        // `cairn_installation` acts within its run; delegated tasks are agents.
        Origin::Run(_) => json!({ "kind": "installation" }),
        Origin::DelegatedTask(_) => json!({ "kind": "agent" }),
        Origin::Plugin(_) | Origin::Stored(_) | Origin::Unknown => json!({ "kind": "unknown" }),
    }
}

/// Records who wrote an entry of a rule's conversation, so that the Cairn hooks
/// of the turn it starts report it. Unkeyed rule conversations retain their depth
/// too: their agent can write to another conversation through installation access.
///
/// Only a person's entry starts a new chain. Any other entry stays in the chain of the conversation, and of the
/// run that caused it: an agent's delegated task, or `cairn_installation`.
pub(crate) fn record_input(db: &Db<'_>, chat: &str, message: &str, origin: &Origin) -> Result<()> {
    record_input_at_depth(db, chat, message, origin, origin_depth(db, origin)?)
}

pub(crate) fn record_input_at_depth(
    db: &Db<'_>,
    chat: &str,
    message: &str,
    origin: &Origin,
    causing: u32,
) -> Result<()> {
    let person = matches!(origin, Origin::Human(_) | Origin::PublicAccount(_));
    let (depth, tracked): (u32, bool) = db.0.query_row(
        "SELECT CASE WHEN ?2 THEN 0 ELSE max( \
           coalesce((SELECT depth FROM hook_rule_chain_depths WHERE chat_id=?1),0), \
           coalesce((SELECT active_depth FROM hook_rule_chain_depths WHERE chat_id=?1), \
                    (SELECT json_extract(watch,'$.depth') FROM hook_rule_conversations WHERE chat_id=?1),0), \
           ?3) END, \
         EXISTS(SELECT 1 FROM hook_rule_chain_depths WHERE chat_id=?1) OR \
         EXISTS(SELECT 1 FROM hook_rule_conversations WHERE chat_id=?1)",
        params![chat,person,causing], |row| Ok((row.get(0)?,row.get(1)?)),
    )?;
    // Ordinary conversations outside a rule chain need no rule metadata. A
    // delegated or installation-created conversation inherits the source depth
    // even if it has no rule key and consequently no asynchronous watcher.
    if tracked || depth > 0 {
        if !tracked {
            // A chain can first reach an already working ordinary chat. Its
            // current turn is still at zero until this new input is delivered.
            let has_execution: bool = db.0.query_row(
                "SELECT EXISTS(SELECT 1 FROM conversation_executions WHERE chat_id=?)",
                [chat],
                |row| row.get(0),
            )?;
            if has_execution {
                db.0.execute(
                    "INSERT INTO hook_rule_chain_depths(chat_id,depth,active_depth) VALUES(?1,?2,0) \
                     ON CONFLICT(chat_id) DO UPDATE SET depth=excluded.depth",
                    params![chat, depth],
                )?;
            } else {
                record_depth(db, chat, depth)?;
            }
        } else {
            record_depth(db, chat, depth)?;
        }
        db.0.execute(
            "INSERT INTO hook_rule_turn_origins(message_id,chat_id,origin,depth) VALUES(?1,?2,?3,?4) \
             ON CONFLICT(message_id) DO UPDATE SET origin=excluded.origin,depth=excluded.depth",
            params![message,chat,origin_of(origin).to_string(),depth],
        )?;
    }
    Ok(())
}

/// The source's depth for a conversation execution or delegated task.
pub(super) fn source_depth(db: &Db<'_>, chat_id: Option<&str>) -> Result<u32> {
    let Some(chat) = chat_id else {
        return Ok(0);
    };
    Ok(db.0.query_row(
        "SELECT coalesce( \
           (SELECT active_depth FROM hook_rule_chain_depths WHERE chat_id=?1), \
           max( \
             coalesce((SELECT depth FROM hook_rule_chain_depths WHERE chat_id=?1),0), \
             coalesce((SELECT json_extract(watch,'$.depth') FROM hook_rule_conversations WHERE chat_id=?1),0)))",
        [chat],
        |row| row.get(0),
    )?)
}

pub(crate) fn origin_depth(db: &Db<'_>, origin: &Origin) -> Result<u32> {
    match origin {
        Origin::Run(run) | Origin::DelegatedTask(run) => source_depth(db, Some(run)),
        _ => Ok(0),
    }
}

/// The first active conversation with a turn that can progress (ADR-0094).
/// Mirror next_queued: a pause holds ordinary input and Stop also holds answers
/// already queued. Neither cancels a real execution, wakeup or continuation here.
pub(super) fn working_conversation(db: &Db<'_>, rule_id: &str) -> Result<Option<String>> {
    find_working(db, rule_id, None)
}

pub(super) fn find_working(
    db: &Db<'_>,
    rule_id: &str,
    chat: Option<&str>,
) -> Result<Option<String>> {
    let sql = "SELECT c.id, (
            EXISTS(SELECT 1 FROM conversation_executions r WHERE r.chat_id = c.id
                AND r.status IN ('queued','running','waiting')
                AND json_extract(r.boundary,'$.chatExecution.operation') IS NOT 'compact')
            OR (c.paused=0 AND EXISTS(SELECT 1 FROM chat_messages m WHERE m.chat_id=c.id
                AND m.status IN ('queued','sending')))
            OR EXISTS(SELECT 1 FROM durable_wakeups w WHERE w.chat_id = c.id)
            OR EXISTS(SELECT 1 FROM conversation_engine_switches s WHERE s.chat_id=c.id
                AND s.is_current=1 AND s.pending=1
                AND (s.current_expires_at IS NULL OR s.current_expires_at>?2))
            OR EXISTS(SELECT 1 FROM records p WHERE p.id=c.id AND p.kind='environment-expirations'
                AND json_extract(p.data,'$.continueTurn')=1
                AND coalesce(json_extract(p.data,'$.cancelled'),0)=0
                AND json_extract(p.data,'$.environment.chatExecution.operation') IS NOT 'compact')
         ) AS working
         FROM hook_rule_conversations h JOIN conversations c ON c.id=h.chat_id
         WHERE h.rule_id=?1 AND (?3 IS NULL OR c.id=?3) AND c.lifecycle='active'
           AND (working OR (c.paused=1 AND EXISTS(SELECT 1 FROM chat_messages m
                WHERE m.chat_id=c.id AND m.status IN ('queued','sending') AND m.question_id IS NOT NULL)))
         ORDER BY h.created_at,h.chat_id";
    let mut statement = db.0.prepare_cached(sql)?;
    let mut rows = statement.query(params![rule_id, now(), chat])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        if row.get::<_, bool>(1)? || crate::chats::paused_answer_runnable(db, &id)? {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// The rule that started this conversation, if any (ADR-0094).
pub(crate) fn origin_rule_for_chat(
    db: &Db<'_>,
    chat_id: &str,
) -> Result<Option<cairn_contracts::ChatRuleOrigin>> {
    let row: Option<(String, String)> =
        db.0.prepare_cached("SELECT rule_id,origin FROM hook_rule_conversations WHERE chat_id=?")?
            .query_row([chat_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
    let Some((rule_id, origin_json)) = row else {
        return Ok(None);
    };
    let Ok(uuid) = uuid::Uuid::parse_str(&rule_id) else {
        return Ok(None);
    };
    let origin: Json = serde_json::from_str(&origin_json).unwrap_or_default();
    let rule_name = if let Some(name) = origin["ruleName"].as_str().filter(|name| !name.is_empty())
    {
        name.to_owned()
    } else {
        match db.hook_rule(&rule_id)? {
            Some(rule) => db
                .hook_rule_version(&rule.id, rule.version)?
                .map_or_else(|| "Deleted rule".into(), |version| version.definition.name),
            None => "Deleted rule".into(),
        }
    };
    let schedule = origin["schedule"].as_bool().unwrap_or(false);
    Ok(Some(cairn_contracts::ChatRuleOrigin {
        rule_id: cairn_contracts::HookRuleId(uuid),
        rule_name,
        schedule,
    }))
}

/// Every chat turn in a chain freezes its active cause at launch, independently
/// of queued input and asynchronous hook observation.
pub(crate) fn begin_chat_turn(
    db: &Db<'_>,
    chat: &str,
    run: &str,
    message: Option<&str>,
    previous_turn: Option<&Json>,
) -> Result<()> {
    let input: Option<(String, u32)> = if let Some(message) = message {
        db.0.query_row(
            "SELECT origin,depth FROM hook_rule_turn_origins WHERE chat_id=?1 AND message_id=?2",
            params![chat, message],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
    } else {
        None
    };
    let previous =
        db.0.query_row(
            "SELECT max(coalesce(d.depth,0),coalesce(json_extract(k.watch,'$.depth'),0)) \
         FROM conversations c \
         LEFT JOIN hook_rule_chain_depths d ON d.chat_id=c.id \
         LEFT JOIN hook_rule_conversations k ON k.chat_id=c.id WHERE c.id=? \
         AND (d.chat_id IS NOT NULL OR k.chat_id IS NOT NULL)",
            [chat],
            |row| row.get::<_, u32>(0),
        )
        .optional()?;
    let Some(depth) = input.as_ref().map(|(_, depth)| *depth).or(previous) else {
        return Ok(());
    };
    db.0.execute(
        "INSERT INTO hook_rule_chain_depths(chat_id,depth,active_depth) VALUES(?1,?2,?2) \
         ON CONFLICT(chat_id) DO UPDATE SET active_depth=excluded.active_depth",
        params![chat, depth],
    )?;
    if let Some(message) = message
        && db.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM hook_rule_conversations WHERE chat_id=? AND key IS NOT NULL)",
            [chat],
            |row| row.get::<_, bool>(0),
        )?
    {
        let origin = input
            .as_ref()
            .map(|(origin, _)| serde_json::from_str::<Json>(origin))
            .transpose()?
            .unwrap_or_else(|| json!({ "kind": "unknown" }));
        // Admission can fail before the worker delivers any input. Record its
        // immutable cause in the same ordered stream as delivery and completion.
        db.event(
            run,
            &cairn_contracts::EventKind::Status,
            "Starting a turn",
            Some(&json!({
                "hookRuleTurn": {
                    "messageId": message,
                    "origin": origin,
                    "depth": depth,
                },
                "hookRulePreviousTurn": previous_turn,
            })),
        )?;
    }
    Ok(())
}

/// Explicit recovery reuses the run and its chain without a new user input.
/// It still needs an ordered admission before provider startup can fail again.
pub(crate) fn resume_context(
    db: &Db<'_>,
    chat_id: &str,
    previous_turn: &Json,
) -> Result<Option<Json>> {
    let Some(chat) = db.conversation(chat_id)? else {
        return Ok(None);
    };
    let keyed: bool = db.0.query_row(
        "SELECT EXISTS(SELECT 1 FROM hook_rule_conversations WHERE chat_id=? AND key IS NOT NULL)",
        [&chat.id],
        |row| row.get(0),
    )?;
    if !keyed {
        return Ok(None);
    }
    if db
        .run(chat_id)?
        .as_ref()
        .is_some_and(crate::chats::is_compaction)
    {
        // Retrying context maintenance is still not a conversation turn.
        return Ok(None);
    }
    let depth = source_depth(db, Some(chat_id))?;
    Ok(Some(json!({
        "hookRuleTurn": {
            "origin": { "kind": "resume" },
            "depth": depth,
        },
        "hookRulePreviousTurn": previous_turn,
    })))
}

/// Steering or answering can join an already working turn. Such delivery
/// extends its active cause; a queued human message resets it only in
/// begin_chat_turn, rather than retroactively changing the preceding turn.
pub(crate) fn delivered_input(db: &Db<'_>, chat: &str, _run: &str, message: &str) -> Result<()> {
    if let Some(depth) =
        db.0.query_row(
            "SELECT depth FROM hook_rule_turn_origins WHERE chat_id=?1 AND message_id=?2",
            params![chat, message],
            |row| row.get::<_, u32>(0),
        )
        .optional()?
    {
        extend_chain_depth(db, chat, depth)?;
    }
    Ok(())
}

fn extend_chain_depth(db: &Db<'_>, chat: &str, depth: u32) -> Result<()> {
    db.0.execute(
        "INSERT INTO hook_rule_chain_depths(chat_id,depth,active_depth) VALUES(?1,?2,?2) \
         ON CONFLICT(chat_id) DO UPDATE SET depth=max(depth,excluded.depth),active_depth=max(coalesce(active_depth,0),excluded.active_depth)",
        params![chat, depth],
    )?;
    Ok(())
}

/// The watcher may not have observed a queued message yet. Keep the input
/// frontier in its write transaction, independently of event observation.
fn record_depth(db: &Db<'_>, chat: &str, depth: u32) -> Result<()> {
    db.0.execute(
        "INSERT INTO hook_rule_chain_depths(chat_id,depth) VALUES(?1,?2) \
         ON CONFLICT(chat_id) DO UPDATE SET depth=excluded.depth",
        params![chat, depth],
    )?;
    Ok(())
}

/// A rule wrote this entry, one link further in its chain.
fn record_rule_input(
    db: &Db<'_>,
    chat: &str,
    message: &str,
    rule: &RuleRow,
    depth: u32,
) -> Result<()> {
    crate::conversation_writers::record_message(
        db,
        chat,
        message,
        &crate::conversation_writers::EntryWriter::Rule(rule.id.clone()),
    )?;
    let origin = json!({ "kind": "rule", "ruleId": rule.id, "accountId": rule.creator_account_id });
    db.0.prepare_cached(
        "INSERT INTO hook_rule_turn_origins(message_id,chat_id,origin,depth) VALUES(?1,?2,?3,?4) \
         ON CONFLICT(message_id) DO UPDATE SET origin=excluded.origin,depth=excluded.depth",
    )?
    .execute(params![message, chat, origin.to_string(), depth])?;
    record_depth(db, chat, depth)?;
    Ok(())
}

/// A merge moves conversations to another agent: their keys no longer reach them, and
/// what rules remembered on them goes with the keys.
pub(crate) fn detach(db: &Db<'_>, chat: &str) -> Result<()> {
    db.0.execute(
        "UPDATE hook_rule_conversations SET key=NULL,watch='{}' WHERE chat_id=?",
        [chat],
    )?;
    db.0.execute(
        "DELETE FROM hook_rule_conversation_values WHERE chat_id=?",
        [chat],
    )?;
    db.0.execute("DELETE FROM hook_rule_turn_origins WHERE chat_id=?", [chat])?;
    db.0.execute(
        "DELETE FROM hook_rule_conversation_deliveries WHERE chat_id=?",
        [chat],
    )?;
    Ok(())
}

/// The agents of the conversations bound to a creator's keys, which a rule that steers
/// or answers by key may direct.
pub(crate) fn keyed_agents(db: &Db<'_>, creator: &str) -> Result<Vec<String>> {
    Ok(db
        .0
        .prepare_cached(
            "SELECT DISTINCT k.agent_id FROM hook_rule_conversations k JOIN conversations c ON c.id=k.chat_id \
             WHERE k.creator_account_id=? AND k.key IS NOT NULL AND c.lifecycle='active' ORDER BY k.agent_id",
        )?
        .query_map([creator], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

/// The values rules remembered on a conversation.
pub(super) fn values(db: &Db<'_>, chat: &str) -> Result<Map<String, Json>> {
    let mut values = Map::new();
    let mut statement = db.0.prepare_cached(
        "SELECT name,value FROM hook_rule_conversation_values WHERE chat_id=? ORDER BY name",
    )?;
    for row in statement.query_map([chat], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })? {
        let (name, value) = row?;
        values.insert(name, serde_json::from_str(&value)?);
    }
    Ok(values)
}

/// The native authority a rule's action carries: the authority saved with its version,
/// narrowed to the nodes where its creator still holds native authority (ADR-0050).
fn native_origin(db: &Db<'_>, row: &RuleRow, version: &VersionRow) -> Result<Origin> {
    let mut grant = version.native_grant.clone();
    if grant["nativeProvenanceUnknown"] != false {
        return Ok(Origin::Stored(json!({
            "nativeProvenanceUnknown": true,
            "administratorDirected": grant["administratorDirected"] == true,
        })));
    }
    let current =
        crate::native::policy::provenance(db, &Origin::Human(row.creator_account_id.clone()))?;
    let held = current["nativeAuthorityNodes"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let nodes: Vec<Json> = grant["nativeAuthorityNodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|node| held.contains(node))
        .cloned()
        .collect();
    grant["nativeAuthorityNodes"] = nodes.into();
    Ok(Origin::Stored(grant))
}

/// An action that resolves a native agent or conversation needs both the authority
/// saved with the rule's version and its creator's current native authority.
fn require_native(
    db: &Db<'_>,
    version: &VersionRow,
    agent: &Json,
    origin: &Origin,
    node_id: Option<&str>,
) -> Result<()> {
    if !crate::native::policy::native(agent) {
        return Ok(());
    }
    if !version.native_authority() {
        return Err(Error::forbidden(
            "This rule version was saved without native authority, so it cannot reach a native agent or conversation. Its creator can save it again from the app.",
        ));
    }
    crate::native::policy::authorize_origin_on_node(db, agent, origin, node_id)
        .map(|_| ())
        .map_err(|_| {
            Error::forbidden(
                "Its creator no longer holds native authority for this agent, so the rule cannot reach it.",
            )
        })
}

/// A conversation keeps its run's environment until explicitly migrated. A later
/// profile edit cannot turn an existing native environment into a VM for the
/// authority check, even for actions which do not send a new message.
fn conversation_environment(db: &Db<'_>, chat: &Conversation) -> Result<(Json, Option<String>)> {
    let mut agent = db.agent_snapshot(&chat.agent_id)?.unwrap_or_default();
    let run = db.run(&chat.id)?;
    if let Some(backend @ ("native" | "firecracker")) = run
        .as_ref()
        .and_then(|run| run["snapshot"]["agent"]["access"]["backend"].as_str())
    {
        agent["access"]["backend"] = backend.into();
    }
    let node = run
        .as_ref()
        .and_then(|run| run["nodeId"].as_str())
        .map(str::to_owned);
    Ok((agent, node))
}

/// Everything an action on a key-bound conversation needs, checked in its transaction.
struct Reached {
    chat: Conversation,
    origin: Origin,
}

fn reach(db: &Db<'_>, row: &RuleRow, version: &VersionRow, key: &str) -> Result<Reached> {
    let bound = bound(db, &row.creator_account_id, key)?
        .ok_or_else(|| Error::not_found(format!("No conversation is bound to the key {key}.")))?;
    let creator = Creator {
        account: row.creator_account_id.clone(),
        owner: row.creator_owner,
    };
    if !creator.uses_agent(db, &bound.agent)? {
        return Err(Error::forbidden(
            "Its creator no longer has access to the agent of this conversation.",
        ));
    }
    let chat = crate::chats::conversation(db, &bound.chat)?;
    crate::conversation_writers::record_entry(
        db,
        &chat.id,
        &crate::conversation_writers::EntryWriter::Rule(row.id.clone()),
    )?;
    let origin = native_origin(db, row, version)?;
    let (agent, node) = conversation_environment(db, &chat)?;
    require_native(db, version, &agent, &origin, node.as_deref())?;
    Ok(Reached { chat, origin })
}

fn require_depth(depth: u32) -> Result<()> {
    if depth > MAX_CHAIN_DEPTH {
        return Err(Error::conflict(format!(
            "This chain of rules reached its maximum depth: Cairn follows at most {MAX_CHAIN_DEPTH} conversation actions caused by its own hooks."
        )));
    }
    Ok(())
}

/// What one conversation action needs from its triggering.
pub(super) struct Acting<'a> {
    pub row: &'a RuleRow,
    pub version: &'a VersionRow,
    pub event: &'a Json,
    /// The chain depth of the hooks this action causes.
    pub depth: u32,
    /// Runs this process executes, read under the worker's lock when cancelling.
    pub executing: &'a HashSet<String>,
}

pub(super) fn text_input(input: &Json, field: &str, what: &str) -> Result<String> {
    let value = input[field]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| Error::bad(format!("The {what} is empty.")))?;
    if value.chars().count() > 50_000 {
        return Err(Error::bad(format!(
            "The {what} has more than 50,000 characters."
        )));
    }
    Ok(value.to_owned())
}

/// Starts a conversation for the creator, optionally bound to a key. A bound key fails,
/// unless the action steers that conversation instead (`ifBound: steer`). Steering that
/// way holds, without failing, a conversation that waits for a person: one paused, or
/// whose last turn failed. Nothing is sent and its deduplication key stays unused, so a
/// later event delivers it once a person resumes the conversation.
fn start(
    db: &Db<'_>,
    acting: &Acting<'_>,
    agent: &AgentId,
    project: Option<&cairn_contracts::ProjectId>,
    input: &Json,
) -> Result<Json> {
    require_depth(acting.depth)?;
    let (row, version) = (acting.row, acting.version);
    let key = input["key"].as_str().map(str::to_owned);
    let deduplication = input["deduplicationKey"].as_str();
    if let Some(key) = &key
        && input["ifBound"] == "steer"
        && bound(db, &row.creator_account_id, key)?.is_some()
    {
        let prompt = text_input(input, "prompt", "prompt")?;
        if let Some((chat, reason)) = held(db, row, version, acting.depth, key)? {
            return Ok(json!({
                "conversationId": chat, "key": key, "started": false,
                "held": true, "reason": reason,
            }));
        }
        let reached = reach(db, row, version, key)?;
        let mut sent = deliver(db, acting, reached, &prompt)?;
        if let Some(deduplication) = deduplication {
            record_delivery(db, text(&sent, "conversationId"), deduplication)?;
        }
        sent["key"] = key.as_str().into();
        sent["started"] = false.into();
        return Ok(sent);
    }
    let agent = agent.to_string();
    let creator = Creator {
        account: row.creator_account_id.clone(),
        owner: row.creator_owner,
    };
    if !creator.uses_agent(db, &agent)? {
        return Err(Error::forbidden(
            "Its creator no longer has access to the agent this action starts.",
        ));
    }
    let profile = required(db.agent_snapshot(&agent)?, "The agent no longer exists.")?;
    let origin = native_origin(db, row, version)?;
    require_native(db, version, &profile, &origin, None)?;
    let prompt = text_input(input, "prompt", "prompt")?;
    if let Some(key) = &key {
        if bound(db, &row.creator_account_id, key)?.is_some() {
            return Err(Error::conflict(format!(
                "The key {key} is already bound to a conversation. Steer it instead."
            )));
        }
        // A key whose conversation was deleted or merged away is free again, and what
        // it delivered is forgotten with it.
        db.0.execute(
            "DELETE FROM hook_rule_conversation_deliveries WHERE chat_id IN \
             (SELECT chat_id FROM hook_rule_conversations WHERE creator_account_id=?1 AND key=?2)",
            params![row.creator_account_id, key],
        )?;
        db.0.execute(
            "UPDATE hook_rule_conversations SET key=NULL WHERE creator_account_id=?1 AND key=?2",
            params![row.creator_account_id, key],
        )?;
    }
    let author = input["author"].as_str().map(str::to_owned);

    let chat = crate::chats::create_as_writer(
        db,
        json!({ "agentId": agent, "projectId": project }),
        &origin,
        &crate::conversation_writers::EntryWriter::Rule(row.id.clone()),
    )?;
    let chat = text(&chat, "id").to_owned();
    let external = json!({
        "hook": acting.event["hook"],
        "instanceId": acting.event["instanceId"],
        "eventId": acting.event["id"],
        "author": author,
        "ruleName": version.definition.name,
        "schedule": matches!(version.definition.trigger, cairn_contracts::HookRuleTrigger::Clock { .. }),
    });
    db.0.execute(
        "INSERT INTO hook_rule_conversations(chat_id,creator_account_id,key,agent_id,rule_id,author,origin,created_at) \
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![chat, row.creator_account_id, key, agent, row.id, author, external.to_string(), now()],
    )?;
    let message = id();
    crate::chats::send_as_in(db, &chat, json!({ "id": message, "text": prompt }), &origin)?;
    record_rule_input(db, &chat, &message, row, acting.depth)?;
    if let (Some(deduplication), Some(_)) = (deduplication, &key) {
        record_delivery(db, &chat, deduplication)?;
    }
    db.audit(
        "hook_rule.conversation_started",
        &json!({ "ruleId": row.id, "chatId": chat, "key": key }),
    )?;
    Ok(json!({ "conversationId": chat, "messageId": message, "key": key, "started": true }))
}

/// Remembers that the conversation received a deduplication key, keeping the newest.
fn record_delivery(db: &Db<'_>, chat: &str, deduplication: &str) -> Result<()> {
    db.0.prepare_cached(
        "INSERT INTO hook_rule_conversation_deliveries VALUES(?1,?2,?3) \
         ON CONFLICT(chat_id,deduplication_key) DO UPDATE SET delivered_at=excluded.delivered_at",
    )?
    .execute(params![chat, deduplication, now()])?;
    db.0.prepare_cached(
        "DELETE FROM hook_rule_conversation_deliveries WHERE chat_id=?1 AND deduplication_key NOT IN \
         (SELECT deduplication_key FROM hook_rule_conversation_deliveries WHERE chat_id=?1 \
          ORDER BY delivered_at DESC,deduplication_key DESC LIMIT ?2)",
    )?
    .execute(params![chat, MAX_DELIVERIES])?;
    Ok(())
}

/// Whether a start that steers would hold its bound conversation, which waits for a
/// person: nothing is sent, so the conversation cap is not used. When reaching that
/// conversation would be refused, the action proceeds and fails as usual.
pub(super) fn holds(
    db: &Db<'_>,
    row: &RuleRow,
    version: &VersionRow,
    depth: u32,
    action: &RuleAction,
    input: &Json,
) -> Result<bool> {
    let RuleAction::StartAgent { .. } = action else {
        return Ok(false);
    };
    let Some(key) = input["key"]
        .as_str()
        .filter(|_| input["ifBound"] == "steer")
    else {
        return Ok(false);
    };
    Ok(held(db, row, version, depth, key)?.is_some())
}

/// The conversation bound to a key, and why, when it waits for a person and the rule
/// could otherwise reach it. Holding it reaches nothing.
fn held(
    db: &Db<'_>,
    row: &RuleRow,
    version: &VersionRow,
    depth: u32,
    key: &str,
) -> Result<Option<(String, &'static str)>> {
    let Some(bound) = bound(db, &row.creator_account_id, key)? else {
        return Ok(None);
    };
    let Some(chat) = quietly_reachable(db, row, version, depth, &bound)? else {
        return Ok(None);
    };
    Ok(waiting_for_person(db, &chat)?.map(|reason| (bound.chat, reason)))
}

/// The bound conversation when every check of reaching it passes, without recording
/// anything: an action that then sends nothing (a held conversation, a repeated
/// deduplication key) still refuses whatever reaching it would refuse, by proceeding
/// to the effect, which fails.
fn quietly_reachable(
    db: &Db<'_>,
    row: &RuleRow,
    version: &VersionRow,
    depth: u32,
    bound: &Bound,
) -> Result<Option<Conversation>> {
    let creator = Creator {
        account: row.creator_account_id.clone(),
        owner: row.creator_owner,
    };
    if depth > MAX_CHAIN_DEPTH || !creator.uses_agent(db, &bound.agent)? {
        return Ok(None);
    }
    let chat = crate::chats::conversation(db, &bound.chat)?;
    let origin = native_origin(db, row, version)?;
    let (agent, node) = conversation_environment(db, &chat)?;
    if require_native(db, version, &agent, &origin, node.as_deref()).is_err() {
        return Ok(None);
    }
    Ok(Some(chat))
}

fn delivered(db: &Db<'_>, chat: &str, deduplication: &str) -> Result<bool> {
    Ok(db.0.query_row(
        "SELECT EXISTS(SELECT 1 FROM hook_rule_conversation_deliveries WHERE chat_id=?1 AND deduplication_key=?2)",
        params![chat, deduplication],
        |row| row.get(0),
    )?)
}

/// The result of a start whose deduplication key the conversation of its key already
/// received: nothing is sent and the conversation cap is not used. When reaching that
/// conversation would be refused, the action proceeds and fails as usual.
pub(super) fn duplicate(
    db: &Db<'_>,
    row: &RuleRow,
    version: &VersionRow,
    depth: u32,
    action: &RuleAction,
    input: &Json,
) -> Result<Option<Json>> {
    let RuleAction::StartAgent { .. } = action else {
        return Ok(None);
    };
    let (Some(key), Some(deduplication)) =
        (input["key"].as_str(), input["deduplicationKey"].as_str())
    else {
        return Ok(None);
    };
    let Some(bound) = bound(db, &row.creator_account_id, key)? else {
        return Ok(None);
    };
    if quietly_reachable(db, row, version, depth, &bound)?.is_none() {
        return Ok(None);
    }
    Ok(delivered(db, &bound.chat, deduplication)?.then(
        || json!({ "conversationId": bound.chat, "key": key, "started": false, "duplicate": true }),
    ))
}

/// A failed turn no longer pauses the conversation; rules still wait until its next turn
/// starts, which a person does by writing or resuming. A stop or cancellation pauses it,
/// which the pause checks cover.
fn require_person_after_failure(db: &Db<'_>, chat: &Conversation) -> Result<()> {
    if last_turn_failed(db, chat)? {
        return Err(Error::conflict(
            "This conversation's last turn failed. Rules can continue it once its next turn starts.",
        ));
    }
    Ok(())
}

/// Why a conversation waits for a person before rules can write to it, if it does.
fn waiting_for_person(db: &Db<'_>, chat: &Conversation) -> Result<Option<&'static str>> {
    Ok(if chat.paused {
        Some("paused")
    } else if last_turn_failed(db, chat)? {
        Some("lastTurnFailed")
    } else {
        None
    })
}

fn last_turn_failed(db: &Db<'_>, chat: &Conversation) -> Result<bool> {
    Ok(db.run_state(&chat.id)?.is_some_and(|run| {
        matches!(
            run.status,
            crate::run_status::RunStatus::Failed | crate::run_status::RunStatus::Interrupted
        )
    }))
}

/// Sends a message to the conversation of a key, which Cairn delivers after its current
/// turn, as for a person who writes again. Only a person can resume a paused conversation.
fn steer(db: &Db<'_>, acting: &Acting<'_>, input: &Json) -> Result<Json> {
    require_depth(acting.depth)?;
    let key = text_input(input, "key", "conversation key")?;
    let message = text_input(input, "message", "message")?;
    send(db, acting, &key, &message)
}

/// Queues a message for the conversation of a key, with every check of steering.
fn send(db: &Db<'_>, acting: &Acting<'_>, key: &str, message: &str) -> Result<Json> {
    let reached = reach(db, acting.row, acting.version, key)?;
    deliver(db, acting, reached, message)
}

/// Queues a message for a reached conversation, unless it waits for a person.
fn deliver(db: &Db<'_>, acting: &Acting<'_>, reached: Reached, message: &str) -> Result<Json> {
    let Reached { chat, origin } = reached;
    if chat.paused {
        return Err(Error::conflict(
            "This conversation is paused. Rules can steer it again once a person resumes it.",
        ));
    }
    require_person_after_failure(db, &chat)?;
    let id = id();
    crate::chats::send_as_in(db, &chat.id, json!({ "id": id, "text": message }), &origin)?;
    record_rule_input(db, &chat.id, &id, acting.row, acting.depth)?;
    Ok(json!({ "conversationId": chat.id, "messageId": id }))
}

/// Stops the current turn of the conversation of a key, like Stop in Cairn. Its end
/// hook belongs to the rule's chain.
fn cancel(
    db: &Db<'_>,
    acting: &Acting<'_>,
    input: &Json,
    stopped: &mut Vec<String>,
) -> Result<Json> {
    require_depth(acting.depth)?;
    let key = text_input(input, "key", "conversation key")?;
    let Reached { chat, .. } = reach(db, acting.row, acting.version, &key)?;
    let state = db.run_state(&chat.id)?;
    let held = crate::worker::control::executing_background_work(
        db,
        &chat.id,
        acting.executing.contains(&chat.id),
    )?;
    let active = state.is_some_and(|state| state.status.is_active()) || held;
    let record_stop = |id: &str| -> Result<()> {
        extend_chain_depth(db, id, acting.depth)?;
        // The observer may still be replaying an earlier turn. Persist the cause in
        // the ordered stream before Stop can emit a synchronous terminal status.
        db.event(
            id,
            &cairn_contracts::EventKind::Status,
            "Stop requested by a rule",
            Some(&json!({ "hookRuleDepth": acting.depth, "ruleId": acting.row.id })),
        )?;
        Ok(())
    };
    *stopped =
        crate::worker::control::stop_descendants_in(db, &chat.id, acting.executing, record_stop)?;
    if !active {
        // The worker may have stopped before an environment retirement or
        // engine switch resumes it. Cancel those retained continuations too;
        // the conversation stays open to later steering.
        crate::worker::control::cancel_automatic_continuation(db, &chat.id)?;
        crate::chats::continuation::cancel_for_run(db, &chat.id)?;
        // An active goal would schedule its next turn again.
        crate::chats::goals::pause(db, &chat.id)?;
        return Ok(json!({ "conversationId": chat.id, "cancelled": false }));
    }
    record_stop(&chat.id)?;
    stopped.push(chat.id.clone());
    crate::worker::control::stop_chat_in(db, &chat.id, acting.executing)?;
    Ok(json!({ "conversationId": chat.id, "cancelled": true }))
}

/// Builds the answer to every field of a question from a text, or from an object by
/// field identifier whose entries are texts or `{selected, comment}`.
fn answers(
    question: &cairn_contracts::ChatQuestion,
    answer: &Json,
) -> Result<BTreeMap<String, QuestionAnswer>> {
    let mut answers = BTreeMap::new();
    for field in &question.fields {
        let value = match answer {
            Json::String(_) => answer,
            Json::Object(fields) => fields.get(&field.id).ok_or_else(|| {
                Error::bad(format!(
                    "The answer has no entry for the field {}.",
                    field.id
                ))
            })?,
            _ => return Err(Error::bad("An answer is a text, or an object by field.")),
        };
        let answer = match value {
            Json::String(comment) => QuestionAnswer {
                selected: Vec::new(),
                comment: comment.clone(),
            },
            Json::Object(_) => serde_json::from_value(value.clone()).map_err(|_| {
                Error::bad(format!(
                    "The answer to {} is a text or {{selected, comment}}.",
                    field.id
                ))
            })?,
            _ => {
                return Err(Error::bad(format!(
                    "The answer to {} is a text or {{selected, comment}}.",
                    field.id
                )));
            }
        };
        answers.insert(field.id.clone(), answer);
    }
    Ok(answers)
}

/// The oldest pending question of a conversation, with its checked answer.
fn pending_answer(
    db: &Db<'_>,
    chat: &str,
    answer: &Json,
) -> Result<(cairn_contracts::ChatQuestion, QuestionAnswerInput)> {
    let question = db
        .questions(chat)?
        .into_iter()
        .filter(|question| question.status == QuestionStatus::Pending)
        .min_by_key(|question| (question.created_at, question.id.clone()))
        .ok_or_else(|| Error::not_found("The conversation has no pending question."))?;
    let mut reply = QuestionAnswerInput {
        id: id(),
        answers: answers(&question, answer)?,
    };
    reply.validate().map_err(Error::bad)?;
    Ok((question, reply))
}

/// Answers the oldest pending question of the conversation of a key.
fn answer(db: &Db<'_>, acting: &Acting<'_>, input: &Json) -> Result<Json> {
    require_depth(acting.depth)?;
    let key = text_input(input, "key", "conversation key")?;
    let Reached { chat, origin, .. } = reach(db, acting.row, acting.version, &key)?;
    if chat.paused {
        return Err(Error::conflict(
            "This conversation is paused. Rules can answer it again once a person resumes it.",
        ));
    }
    require_person_after_failure(db, &chat)?;
    let (question, reply) = pending_answer(db, &chat.id, &input["answer"])?;
    crate::chats::questions::answer(db, &chat.id, &question.id, &reply, &origin)?;
    record_rule_input(db, &chat.id, &reply.id, acting.row, acting.depth)?;
    Ok(json!({ "conversationId": chat.id, "questionId": question.id, "messageId": reply.id }))
}

/// A value as a conversation keeps it, however much room is left.
pub(super) fn encoded_value(value: &Json) -> Result<String> {
    let encoded = value.to_string();
    if encoded.len() > 65_536 {
        return Err(Error::bad("A remembered value has at most 64 KiB."));
    }

    Ok(encoded)
}

/// A value as a conversation keeps it, within what it may hold. `written` gives the size of
/// those a trial supposes it already keeps.
fn storable(
    db: &Db<'_>,
    chat: &str,
    name: &str,
    value: &Json,
    written: &BTreeMap<String, usize>,
) -> Result<String> {
    let encoded = encoded_value(value)?;
    let mut others: i64 = db.0.query_row(
        "SELECT coalesce(sum(length(CAST(value AS BLOB))),0) FROM hook_rule_conversation_values WHERE chat_id=?1 AND name<>?2",
        params![chat, name],
        |row| row.get(0),
    )?;
    for (other, bytes) in written.iter().filter(|(other, _)| *other != name) {
        let replaced: i64 = db.0.query_row(
            "SELECT coalesce(sum(length(CAST(value AS BLOB))),0) FROM hook_rule_conversation_values WHERE chat_id=?1 AND name=?2",
            params![chat, other],
            |row| row.get(0),
        )?;
        others += *bytes as i64 - replaced;
    }
    if others as usize + encoded.len() > MAX_CONVERSATION_VALUES_BYTES {
        return Err(Error::bad(
            "The values remembered on this conversation exceed 256 KiB.",
        ));
    }
    Ok(encoded)
}

/// Remembers a value on the conversation of a key, shared by the rules that reach it.
fn store(db: &Db<'_>, acting: &Acting<'_>, name: &str, input: &Json) -> Result<Json> {
    let key = text_input(input, "key", "conversation key")?;
    let Reached { chat, .. } = reach(db, acting.row, acting.version, &key)?;
    let value = input["value"].clone();
    let encoded = storable(db, &chat.id, name, &value, &BTreeMap::new())?;
    db.0.prepare_cached(
        "INSERT INTO hook_rule_conversation_values VALUES(?1,?2,?3,?4) \
         ON CONFLICT(chat_id,name) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
    )?
    .execute(params![chat.id, name, encoded, now()])?;
    Ok(value)
}

/// Runs one conversation action in the caller's transaction.
pub(super) fn effect(
    stopped: &mut Vec<String>,
    db: &Db<'_>,
    acting: &Acting<'_>,
    action: &RuleAction,
    input: &Json,
) -> Result<Json> {
    match action {
        RuleAction::StartAgent {
            agent_id,
            project_id,
            ..
        } => start(db, acting, agent_id, project_id.as_ref(), input),
        RuleAction::SteerConversation { .. } => steer(db, acting, input),
        RuleAction::CancelConversation { .. } => cancel(db, acting, input, stopped),
        RuleAction::AnswerQuestion { .. } => answer(db, acting, input),
        RuleAction::StoreValue { name, .. } => store(db, acting, name, input),
        _ => Err(Error::internal("Not a conversation action.")),
    }
}

/// A value that a trial supposes remembered on the conversation of a key.
#[derive(Clone)]
pub(super) struct Stored {
    pub key: String,
    pub name: String,
    pub bytes: usize,
}

/// The checks of an action that depend on no conversation: how long its chain is, and
/// whether it names one.
pub(super) fn admissible(depth: u32, action: &RuleAction, input: &Json) -> Result<()> {
    if !matches!(action, RuleAction::StoreValue { .. }) {
        require_depth(depth)?;
    }
    if !matches!(action, RuleAction::StartAgent { .. }) {
        text_input(input, "key", "conversation key")?;
    }
    Ok(())
}

/// What an action would meet in the conversations as they are, without reaching any: the
/// error it would fail with, or the result of a start that would send nothing. `None` when
/// nothing here stops it. `stored` are the values that earlier actions would have remembered
/// on conversations.
pub(super) fn foreseen(
    db: &Db<'_>,
    creator: &Creator,
    action: &RuleAction,
    input: &Json,
    stored: &[Stored],
) -> Result<Option<Json>> {
    let start = matches!(action, RuleAction::StartAgent { .. });
    // A start takes any key its rule may give, as `start` reads it.
    let key = match input["key"].as_str() {
        Some(key) if start => key.to_owned(),
        None if start => return Ok(None),
        _ => text_input(input, "key", "conversation key")?,
    };
    let Some(bound) = bound(db, &creator.account, &key)? else {
        return if start {
            Ok(None)
        } else {
            Err(Error::not_found(format!(
                "No conversation is bound to the key {key}."
            )))
        };
    };
    if !creator.uses_agent(db, &bound.agent)? {
        return Err(Error::forbidden(
            "Its creator no longer has access to the agent of this conversation.",
        ));
    }
    let chat = crate::chats::conversation(db, &bound.chat)?;
    let waiting = waiting_for_person(db, &chat)?;

    match action {
        RuleAction::StartAgent { .. } => {
            if let Some(deduplication) = input["deduplicationKey"].as_str()
                && delivered(db, &chat.id, deduplication)?
            {
                return Ok(Some(json!({
                    "conversationId": chat.id, "key": key, "started": false, "duplicate": true,
                })));
            }
            if input["ifBound"] != "steer" {
                return Err(Error::conflict(format!(
                    "The key {key} is already bound to a conversation. Steer it instead."
                )));
            }
            Ok(waiting.map(|reason| {
                json!({
                    "conversationId": chat.id, "key": key, "started": false,
                    "held": true, "reason": reason,
                })
            }))
        }
        RuleAction::SteerConversation { .. } | RuleAction::AnswerQuestion { .. }
            if waiting.is_some() =>
        {
            Err(Error::conflict(
                "This conversation waits for a person: it is paused, or its last turn failed.",
            ))
        }
        RuleAction::AnswerQuestion { .. } => {
            let (question, reply) = pending_answer(db, &chat.id, &input["answer"])?;
            crate::chats::questions::validate_answers(&question, &reply)?;
            Ok(None)
        }
        RuleAction::StoreValue { name, .. } => {
            let mut written = BTreeMap::new();
            for earlier in stored {
                if self::bound(db, &creator.account, &earlier.key)?
                    .is_some_and(|other| other.chat == chat.id)
                {
                    written.insert(earlier.name.clone(), earlier.bytes);
                }
            }
            storable(db, &chat.id, name, &input["value"], &written).map(|_| None)
        }
        _ => Ok(None),
    }
}

/// Whether an action starts or steers a conversation, which the hourly conversation cap
/// meters.
pub(super) fn meters(action: &RuleAction) -> bool {
    matches!(
        action,
        RuleAction::StartAgent { .. } | RuleAction::SteerConversation { .. }
    )
}

/// Before a conversation is started or steered: the rule's hourly conversation cap.
pub(super) fn count_conversation(db: &Db<'_>, row: &RuleRow, version: &VersionRow) -> Result<bool> {
    let cap = i64::from(version.definition.limits.conversations_per_hour);
    let used: i64 = db.0.query_row(
        "SELECT count(*) FROM hook_rule_conversation_counts WHERE rule_id=?1 AND counted_at>?2",
        params![row.id, now() - 3_600_000],
        |row| row.get(0),
    )?;
    if used >= cap {
        exhaust(
            db,
            row,
            &format!(
                "More than {cap} conversations were started or steered within an hour. Its creator or the owner can resume it."
            ),
        )?;
        return Ok(false);
    }
    Ok(true)
}

pub(super) fn record_conversation(db: &Db<'_>, t: &Triggering, position: u32) -> Result<()> {
    db.0.execute(
        "INSERT OR IGNORE INTO hook_rule_conversation_counts VALUES(?1,?2,?3,?4)",
        params![t.rule_id, t.id, position, now()],
    )?;
    Ok(())
}

/// Refreshes the native authority observation a conversation action checks, before its
/// transaction.
pub(super) async fn prepare(
    s: &Service,
    row: &RuleRow,
    action: &RuleAction,
    input: &Json,
) -> Result<()> {
    if let RuleAction::StartAgent { agent_id, .. } = action {
        if let Some(snapshot) = s.store.agent_snapshot(&agent_id.to_string()).await? {
            crate::native::policy::refresh_for(s, &snapshot).await?;
        }
        if input["ifBound"] != "steer" {
            return Ok(());
        }
    }
    let Ok(key) = key(&input["key"]) else {
        return Ok(());
    };
    let creator = row.creator_account_id.clone();
    let chat = s
        .store
        .read(move |db| Ok(bound(db, &creator, &key)?.map(|bound| bound.chat)))
        .await?;
    if let Some(chat) = chat {
        crate::native::policy::refresh_chat(s, &chat).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_fixture::DbRunFixture;

    #[tokio::test]
    async fn a_failed_answer_held_by_settlement_only_blocks_again_after_resume() {
        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        service.store.transaction(|db| {
            let (chat, rule, answer) = (id(), id(), id());
            db.save_conversation_boundary(&json!({ "id": chat }))?;
            db.0.execute(
                "INSERT INTO hook_rule_conversations(chat_id,creator_account_id,agent_id,rule_id,origin,created_at)
                 VALUES(?1,'fixture-owner',?2,?3,'{}',1)",
                params![chat, crate::config::MAIN_AGENT_ID, rule],
            )?;
            let run = db.add_run_fixture(&json!({
                "chatId": chat, "status": "failed", "createdAt": 1, "finishedAt": 3,
                "chatExecution": { "messageId": answer, "text": "Answer", "attachments": [], "recovery": false },
            }))?;
            db.save_message(&serde_json::from_value(json!({
                "id": answer, "chatId": chat, "text": "Answer", "questionId": "question",
                "createdAt": 2, "status": "sending", "mode": "queue",
            }))?)?;
            crate::chats::settle_turn(db, &chat, &run)?;
            assert!(crate::chats::conversation(db, &chat)?.paused);
            assert!(working_conversation(db, &rule)?.is_none());

            crate::chats::pause_in(db, &chat, false)?;
            assert_eq!(working_conversation(db, &rule)?, Some(chat));
            Ok(())
        }).await.unwrap();
        service.shutdown.cancel();
    }

    #[tokio::test]
    async fn overlap_counts_real_turns_and_retirements_but_not_standalone_compaction() {
        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        service.store.transaction(|db| {
            let (chat, rule) = (id(), id());
            db.save_conversation_boundary(&json!({ "id": chat }))?;
            db.add_run_fixture(&json!({
                "chatId": chat, "status": "cancelled",
                "createdAt": 1, "finishedAt": 2,
            }))?;
            db.0.execute(
                "INSERT INTO hook_rule_conversations(chat_id,creator_account_id,agent_id,rule_id,origin,created_at)
                 VALUES(?1,'fixture-owner',?2,?3,'{}',1)",
                params![chat, crate::config::MAIN_AGENT_ID, rule],
            )?;
            assert!(working_conversation(db, &rule)?.is_none());
            let queued = id();
            db.save_message(&serde_json::from_value(json!({
                "id": queued, "chatId": chat, "text": "Later",
                "createdAt": now(), "status": "queued", "mode": "queue",
            }))?)?;
            assert!(working_conversation(db, &rule)?.is_some());
            db.0.execute("UPDATE conversations SET paused=1,environment_expired=1 WHERE id=?", [&chat])?;
            assert!(working_conversation(db, &rule)?.is_none(), "paused queue held after expiry");

            db.0.execute(
                "INSERT INTO durable_wakeups(chat_id,id,reason,seconds,created_at,wake_at)
                 VALUES(?1,'wake','resume',60,1,60001)", [&chat],
            )?;
            assert!(working_conversation(db, &rule)?.is_some());
            db.0.execute("DELETE FROM durable_wakeups WHERE chat_id=?", [&chat])?;
            db.0.execute(
                "INSERT INTO conversation_engine_switches(chat_id,request_id,turn_id,provider,model,pending,receipt_expires_at,is_current,revision)
                 VALUES(?1,'switch','turn','codex','model',1,?2,1,'rev')", params![chat, now()+60000],
            )?;
            assert!(working_conversation(db, &rule)?.is_some());
            db.0.execute("UPDATE conversation_engine_switches SET pending=0 WHERE chat_id=?", [&chat])?;
            assert!(working_conversation(db, &rule)?.is_none());

            db.0.execute("UPDATE chat_messages SET question_id='answer' WHERE id=?", [&queued])?;
            assert!(working_conversation(db, &rule)?.is_some());
            crate::worker::control::stop_chat_in(db, &chat, &HashSet::new())?;
            assert!(working_conversation(db, &rule)?.is_none());
            crate::chats::pause_in(db, &chat, false)?;
            assert!(working_conversation(db, &rule)?.is_some());
            db.0.execute("DELETE FROM chat_messages WHERE id=?", [&queued])?;

            let mut retirement = json!({
                "id": chat,
                "runId": chat,
                "expiredAt": 2,
                "cause": "node-change",
                "continueTurn": true,
            });
            db.put(crate::environment_expiration::PENDING, &retirement)?;
            assert!(working_conversation(db, &rule)?.is_some());
            retirement["cancelled"] = true.into();
            db.put(crate::environment_expiration::PENDING, &retirement)?;
            assert!(working_conversation(db, &rule)?.is_none());

            retirement["cancelled"] = false.into();
            retirement["environment"] = json!({ "chatExecution": { "operation": "compact" } });
            db.put(crate::environment_expiration::PENDING, &retirement)?;
            assert!(working_conversation(db, &rule)?.is_none());

            db.change_run(&chat, crate::runs::RunChanges {
                status: Some(crate::run_status::RunStatus::Running),
                boundary: Some(json!({ "chatExecution": { "operation": "compact" } })),
                ..Default::default()
            })?;
            assert!(working_conversation(db, &rule)?.is_none());

            db.save_message(&serde_json::from_value(json!({
                "id": id(), "chatId": chat, "text": "Follow up after maintenance.",
                "createdAt": now(), "status": "queued", "mode": "queue",
            }))?)?;
            assert!(working_conversation(db, &rule)?.is_some());

            db.0.execute("UPDATE conversations SET paused=1,environment_expired=0 WHERE id=?", [&chat])?;
            assert!(working_conversation(db, &rule)?.is_none());
            db.0.execute("UPDATE chat_messages SET question_id='fresh' WHERE chat_id=?", [&chat])?;
            assert_eq!(working_conversation(db, &rule)?, Some(chat));
            Ok(())
        }).await.unwrap();
        service.shutdown.cancel();
    }
}
