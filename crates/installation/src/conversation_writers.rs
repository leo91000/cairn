//! Who writes each entry of a conversation, and the instructions and skills its agent
//! follows (ADR-0075, « Autorité des règles » and « Sans migration »).
//!
//! An agent with installation access writes hook rules only for the person of a
//! conversation that this person alone has written, from its creation, on the web,
//! Android or the public MCP. Every check fails closed: a conversation qualifies only
//! when each of its messages carries a matching attestation of that person, so a write
//! path that forgets to record its writer leaves the conversation ineligible. Anything
//! written before this record existed never qualifies.
use crate::{
    chats::{Conversation, Message},
    config::now,
    error::{Error, Result, required},
    native::policy::Origin,
    service::Service,
    store::Db,
    validation::text,
};
use cairn_protocol::TaskAuthorPolicy;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn public_account() -> Option<String> {
    crate::auth::public_account().or_else(crate::native::policy::caller)
}

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS conversation_writers(
 chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 account_id TEXT CHECK(account_id IS NULL OR length(account_id) BETWEEN 1 AND 100),
 agent_id TEXT NOT NULL,
 plugin_instructions TEXT NOT NULL,
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 instruction_tainted INTEGER NOT NULL DEFAULT 0 CHECK(instruction_tainted IN (0,1)),
 reached_at INTEGER CHECK(reached_at BETWEEN 0 AND 9007199254740991),
 reached_by TEXT CHECK(reached_by IN ('person','rule','agent','unknown')),
 reached_account_id TEXT CHECK(reached_account_id IS NULL OR length(reached_account_id) BETWEEN 1 AND 100),
 reached_rule_id TEXT CHECK(reached_rule_id IS NULL OR length(reached_rule_id) BETWEEN 1 AND 100),
 CHECK((reached_by IS 'person')=(reached_account_id IS NOT NULL)),
 CHECK((reached_by IS 'rule')=(reached_rule_id IS NOT NULL))
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS conversation_writers_agent ON conversation_writers(agent_id);
CREATE TABLE IF NOT EXISTS conversation_entry_writers(
 message_id TEXT PRIMARY KEY NOT NULL REFERENCES chat_messages(id) ON DELETE CASCADE,
 chat_id TEXT NOT NULL,
 digest TEXT NOT NULL CHECK(length(digest)=64),
 writer TEXT NOT NULL CHECK(writer IN ('person','rule','agent','unknown')),
 account_id TEXT,
 rule_id TEXT
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS conversation_entry_writers_chat ON conversation_entry_writers(chat_id);
CREATE TABLE IF NOT EXISTS conversation_turn_entries(
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 message_id TEXT NOT NULL,
 grant_digest TEXT,
 instruction_source TEXT NOT NULL CHECK(json_valid(instruction_source)),
 PRIMARY KEY(chat_id,message_id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS conversation_skill_sources(
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 scope TEXT NOT NULL,
 name TEXT NOT NULL,
 path TEXT NOT NULL,
 revision TEXT NOT NULL,
 writer_key INTEGER NOT NULL,
 PRIMARY KEY(chat_id,scope,name,path,revision)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS agent_instruction_writers(
 key INTEGER PRIMARY KEY,
 agent_id TEXT NOT NULL,
 digest TEXT NOT NULL CHECK(length(digest)=64),
 writer TEXT NOT NULL CHECK(writer IN ('person','rule','agent','unknown')),
 account_id TEXT,
 written_at INTEGER NOT NULL CHECK(written_at BETWEEN 0 AND 9007199254740991)
);
CREATE INDEX IF NOT EXISTS agent_instruction_writers_agent ON agent_instruction_writers(agent_id,key);
CREATE TABLE IF NOT EXISTS native_instruction_writers(
 key INTEGER PRIMARY KEY,
 scope TEXT NOT NULL,
 provider TEXT NOT NULL,
 digest TEXT NOT NULL CHECK(length(digest)=64),
 writer TEXT NOT NULL CHECK(writer IN ('person','rule','agent','unknown')),
 account_id TEXT,
 written_at INTEGER NOT NULL CHECK(written_at BETWEEN 0 AND 9007199254740991)
);
CREATE INDEX IF NOT EXISTS native_instruction_writers_scope ON native_instruction_writers(scope,provider,key);
CREATE TABLE IF NOT EXISTS skill_writers(
 key INTEGER PRIMARY KEY,
 scope TEXT NOT NULL,
 root TEXT,
 name TEXT NOT NULL,
 revision TEXT NOT NULL,
 writer TEXT NOT NULL CHECK(writer IN ('person','rule','agent','unknown')),
 account_id TEXT,
 written_at INTEGER NOT NULL CHECK(written_at BETWEEN 0 AND 9007199254740991)
);
CREATE INDEX IF NOT EXISTS skill_writers_scope_name ON skill_writers(scope,name,key);
CREATE INDEX IF NOT EXISTS skill_writers_root_name ON skill_writers(root,name,key);
";

/// Who wrote an entry of a conversation, an agent's instructions or a skill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EntryWriter {
    /// A person, from the web, Android or the public MCP they authorized.
    Person(String),
    /// A hook rule, which acts for its creator but is not that person.
    Rule(String),
    /// An agent, `cairn_installation` or a delegated task included.
    Agent,
    /// Still recorded as an agent writer, with an additional restriction
    /// on any conversation that later follows these instructions.
    AdministeringAgent,
    /// Recheck the directing conversation when an asynchronous skill import publishes.
    SkillWriter(String),
    /// Anything Cairn cannot attribute.
    Unknown,
}

impl EntryWriter {
    /// The writer of a request whose native origin is known. Only an authenticated person
    /// is a person. Public MCP members have verified provenance without native authority.
    pub(crate) fn of(origin: &Origin) -> Self {
        match origin {
            Origin::Human(account) | Origin::PublicAccount(account) => {
                Self::Person(account.clone())
            }
            Origin::Run(_) | Origin::DelegatedTask(_) => Self::Agent,
            Origin::Unknown => Self::Unknown,
            Origin::Plugin(_) | Origin::Stored(_) => Self::Unknown,
        }
    }

    /// The writer of a capability call.
    pub(crate) fn of_context(context: &crate::capabilities::ResumeContext) -> Self {
        match context {
            crate::capabilities::ResumeContext::Human(account) => Self::Person(account.clone()),
            // The public MCP acts for its verified authorizing account.
            crate::capabilities::ResumeContext::Public(..) => {
                public_account().map_or(Self::Unknown, Self::Person)
            }
            crate::capabilities::ResumeContext::Installation(_) => Self::Agent,
        }
    }

    fn columns(&self) -> (&'static str, Option<&str>, Option<&str>) {
        match self {
            Self::Person(account) => ("person", Some(account), None),
            Self::Rule(rule) => ("rule", None, Some(rule)),
            Self::Agent | Self::AdministeringAgent | Self::SkillWriter(_) => ("agent", None, None),
            Self::Unknown => ("unknown", None, None),
        }
    }
}

fn remember_administrator_input(
    db: &Db<'_>,
    agent: &str,
    body: &str,
    writer: &EntryWriter,
) -> Result<()> {
    if !body.is_empty() && matches!(writer, EntryWriter::AdministeringAgent) {
        db.0.execute(
            "INSERT OR IGNORE INTO administrator_instruction_digests VALUES(?,?)",
            params![agent, digest(body.as_bytes())],
        )?;
    }
    Ok(())
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// What a person wrote in a message. Delivery state changes it never.
pub(crate) fn entry_digest(message: &Message) -> Result<String> {
    let attachments: Vec<_> = message
        .attachments
        .iter()
        .map(|attachment| json!([attachment.id, attachment.digest]))
        .collect();
    let content = json!({
        "text": message.text,
        "answers": message.answers,
        "attachments": attachments,
        "questionId": message.question_id,
        "mode": message.mode,
        "plan": message.plan,
        "provider": message.provider,
        "model": message.model,
        "reasoning": message.reasoning,
        "speed": message.speed,
    });
    Ok(digest(&serde_json::to_vec(&content)?))
}

/// The plugin instructions an agent follows: which instances grant them, and the
/// package versions those instances run.
fn plugin_instructions(db: &Db<'_>, agent: &str) -> Result<String> {
    let Some(profile) = db.agent(agent)? else {
        return Ok(String::new());
    };
    let mut instances = profile.settings.plugins.clone();
    let selected: Vec<String> = db
        .0
        .prepare_cached("SELECT instance_id FROM plugin_contribution_grants WHERE agent_id=? AND kind='instructions'")?
        .query_map([agent], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    instances.extend(selected);
    instances.sort();
    instances.dedup();
    let mut granted = Vec::new();
    for instance in instances {
        let package: Option<(String, bool, Option<String>, Option<String>)> = db
            .0
            .prepare_cached("SELECT i.plugin_id,i.enabled,p.active_version,v.digest FROM plugin_instances i LEFT JOIN plugin_packages p ON p.id=i.plugin_id LEFT JOIN plugin_versions v ON v.plugin_id=p.id AND v.version=p.active_version WHERE i.id=?")?
            .query_row([&instance], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
            .optional()?;
        granted.push(json!([instance, package]));
    }
    if granted.is_empty() {
        return Ok(String::new());
    }
    Ok(digest(&serde_json::to_vec(&granted)?))
}

/// Snapshots effective plugin instructions before a grant, instance or package change.
pub(crate) fn plugin_instruction_digests(db: &Db<'_>) -> Result<BTreeMap<String, String>> {
    db.agents()?
        .into_iter()
        .map(|agent| {
            let id = agent.id.to_string();
            Ok((id.clone(), plugin_instructions(db, &id)?))
        })
        .collect()
}

/// Records same-person plugin instruction changes and taints every other conversation,
/// even if the changed state is later restored.
pub(crate) fn record_plugin_instruction_changes(
    db: &Db<'_>,
    before: &BTreeMap<String, String>,
    writer: &EntryWriter,
) -> Result<()> {
    let after = plugin_instruction_digests(db)?;
    for (agent, previous) in before {
        if after.get(agent) == Some(previous) {
            continue;
        }
        let current = after.get(agent).cloned().unwrap_or_default();
        let conversations = db
            .0
            .prepare_cached("SELECT chat_id,account_id FROM conversation_writers WHERE agent_id=? AND reached_at IS NULL")?
            .query_map([agent], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (conversation, account) in conversations {
            match writer {
                EntryWriter::Person(person) if account.as_deref() == Some(person.as_str()) => {
                    db.0
                        .prepare_cached("UPDATE conversation_writers SET plugin_instructions=? WHERE chat_id=? AND reached_at IS NULL")?
                        .execute(params![current, conversation])?;
                }
                _ => record_entry(db, &conversation, writer)?,
            }
        }
    }
    Ok(())
}

/// Records who created a conversation. Only a person may later make it eligible.
pub(crate) fn record_creation(
    db: &Db<'_>,
    chat: &Conversation,
    writer: &EntryWriter,
) -> Result<()> {
    let account = match writer {
        EntryWriter::Person(account) => Some(account.as_str()),
        _ => None,
    };
    let reached = account.is_none().then(|| writer.columns().0);
    let reached_rule_id = reached
        .filter(|kind| *kind == "rule")
        .and_then(|_| writer.columns().2);
    db.0.prepare_cached(
        "INSERT INTO conversation_writers(chat_id,account_id,agent_id,plugin_instructions,created_at,reached_at,reached_by,reached_account_id,reached_rule_id) VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(chat_id) DO NOTHING",
    )?
    .execute(params![
        chat.id,
        account,
        chat.agent_id,
        plugin_instructions(db, &chat.agent_id)?,
        now(),
        reached.map(|_| now()),
        reached,
        Option::<&str>::None,
        reached_rule_id,
    ])?;
    Ok(())
}

/// Marks a conversation as reached by a writer. Anyone other than the person who
/// created it makes it ineligible for good. The rule engine calls this for each
/// conversation a rule starts, steers, answers or otherwise reaches.
pub(crate) fn record_entry(db: &Db<'_>, conversation: &str, writer: &EntryWriter) -> Result<()> {
    let creator: Option<Option<String>> =
        db.0.prepare_cached("SELECT account_id FROM conversation_writers WHERE chat_id=?")?
            .query_row([conversation], |row| row.get(0))
            .optional()?;
    let Some(creator) = creator else {
        // Unrecorded conversations never qualify; there is nothing to mark.
        return Ok(());
    };
    if let (Some(creator), EntryWriter::Person(account)) = (&creator, writer)
        && creator == account
    {
        return Ok(());
    }
    let (kind, account, rule) = writer.columns();
    db.0.prepare_cached(
        "UPDATE conversation_writers SET reached_at=?,reached_by=?,reached_account_id=?,reached_rule_id=? WHERE chat_id=? AND reached_at IS NULL",
    )?
    .execute(params![now(), kind, account, rule, conversation])?;
    Ok(())
}

/// The person who wrote a message as it is now stored, if a person did.
pub(crate) fn person(db: &Db<'_>, conversation: &str, message: &str) -> Result<Option<String>> {
    Ok(db
        .0
        .prepare_cached(
            "SELECT account_id FROM conversation_entry_writers WHERE message_id=? AND chat_id=? AND writer='person'",
        )?
        .query_row(params![message, conversation], |row| {
            row.get::<_, Option<String>>(0)
        })
        .optional()?
        .flatten())
}

/// Preserve any unattested prior revision before a person edits or removes it.
/// Replacing the current attestation must never erase an unrecorded entry.
pub(crate) fn record_message_before_change(db: &Db<'_>, message: &Message) -> Result<()> {
    let attested: Option<String> =
        db.0.prepare_cached(
            "SELECT digest FROM conversation_entry_writers WHERE message_id=? AND chat_id=?",
        )?
        .query_row(params![message.id, message.chat_id], |row| row.get(0))
        .optional()?;
    if attested.as_deref() != Some(entry_digest(message)?.as_str()) {
        record_entry(db, &message.chat_id, &EntryWriter::Unknown)?;
    }
    Ok(())
}

/// Attests who wrote a message as it is now stored: sent, edited or answered.
pub(crate) fn record_message(
    db: &Db<'_>,
    conversation: &str,
    message: &str,
    writer: &EntryWriter,
) -> Result<()> {
    let stored = required(
        db.conversation_message(conversation, message)?,
        "Message not found",
    )?;
    let (kind, account, rule) = writer.columns();
    db.0.prepare_cached("INSERT INTO conversation_entry_writers VALUES(?,?,?,?,?,?) ON CONFLICT(message_id) DO UPDATE SET chat_id=excluded.chat_id,digest=excluded.digest,writer=excluded.writer,account_id=excluded.account_id,rule_id=excluded.rule_id")?
        .execute(params![message, conversation, entry_digest(&stored)?, kind, account, rule])?;
    record_entry(db, conversation, writer)
}

/// A message starts a turn of the conversation's run. A message requeued after an
/// interrupted turn keeps its first launch: delivering it again is a recovery.
pub(crate) fn record_turn(db: &Db<'_>, run: &str, message: &str) -> Result<()> {
    let chat: String = db.0.query_row(
        "SELECT chat_id FROM chat_messages WHERE id=?",
        [message],
        |row| row.get(0),
    )?;
    record_followed(db, run, message, &chat)
}

/// A wakeup or an engine switch freezes instructions and skills again without a new
/// entry. They join the conversation's permanent history under a key that no launch
/// grant binds, so such a turn still never qualifies.
pub(crate) fn record_relaunch(db: &Db<'_>, run: &str, chat: &str) -> Result<()> {
    record_followed(db, run, &format!("relaunch:{}", crate::config::id()), chat)
}

fn record_followed(db: &Db<'_>, run: &str, entry: &str, chat: &str) -> Result<()> {
    let stored = required(db.run(run)?, "Run not found")?;
    let provider = crate::provider::Provider::of_run(&stored)?;
    let agent = text(&stored["snapshot"]["agent"], "id");
    let (_, expected) = crate::coding_agent_configuration::instruction_source(db, provider, agent)?;
    let followed = text(&stored["snapshot"]["agent"], "instructions");
    let mut sources = Vec::new();
    for (source, body) in
        crate::coding_agent_configuration::instruction_sources(db, provider, agent)?
    {
        let attested = body.is_empty()
            || check_instruction_source(db, &source, &body, "", i64::MAX, true).is_ok();
        sources.push(FrozenInstructions {
            source,
            digest: digest(body.as_bytes()),
            attested,
        });
    }
    if expected != followed {
        sources.push(FrozenInstructions {
            source: InstructionSource::Unknown,
            digest: digest(followed.as_bytes()),
            attested: false,
        });
    }
    let frozen = FrozenInstructionSet {
        followed_digest: digest(followed.as_bytes()),
        sources,
    };
    for source in &frozen.sources {
        if db
            .0
            .prepare_cached(
                "SELECT 1 FROM administrator_instruction_digests WHERE agent_id=? AND digest=?",
            )?
            .exists(params![agent, source.digest])?
        {
            crate::agent_administration::mark_directed(db, chat)?;
            break;
        }
    }
    if frozen.sources.iter().any(|source| !source.attested) {
        db.0.execute(
            "UPDATE conversation_writers SET instruction_tainted=1 WHERE chat_id=? AND instruction_tainted=0",
            [chat],
        )?;
    }
    db.0.prepare_cached(
        "INSERT INTO conversation_turn_entries(chat_id,message_id,grant_digest,instruction_source) VALUES(?,?,NULL,?) ON CONFLICT(chat_id,message_id) DO NOTHING",
    )?.execute(params![chat,entry,serde_json::to_string(&frozen)?])?;
    for skill in stored["snapshot"]["skills"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let path = Path::new(text(skill, "path"));
        if let Some(root) = path.parent().and_then(Path::parent) {
            inherit_skill_direction(
                db,
                chat,
                &root.to_string_lossy(),
                text(skill, "name"),
                text(skill, "bundle"),
            )?;
        }
        db.0.execute(
            "INSERT OR IGNORE INTO conversation_skill_sources VALUES(?,?,?,?,?,(SELECT coalesce(max(key),0) FROM skill_writers))",
            params![chat,"",text(skill,"name"),text(skill,"path"),text(skill,"bundle")],
        )?;
    }
    Ok(())
}

/// A skill read becomes part of the conversation even when no launch snapshot
/// selected it. Unrecorded or agent-written content closes the conversation now.
pub(crate) async fn record_skill_read(
    s: &Service,
    bearer: &str,
    scope: &str,
    name: &str,
    revision: &str,
    catalog: &crate::skills::repository::Catalog,
) -> Result<()> {
    // A Git commit has no attested Cairn writer, even if a local bundle
    // once had identical bytes. Never resolve a checkout for a Git read.
    let (root, revision) = match catalog.repository_root(scope) {
        Some(root) => (root, ""),
        None => (
            s.skills
                .root(catalog.project.as_deref())
                .await?
                .to_string_lossy()
                .into_owned(),
            revision,
        ),
    };
    let path = Path::new(&root)
        .join(name)
        .join("SKILL.md")
        .to_string_lossy()
        .into_owned();
    let (bearer, scope, name, revision) = (
        bearer.to_owned(),
        scope.to_owned(),
        name.to_owned(),
        revision.to_owned(),
    );
    s.store
        .transaction(move |db| {
            let run = crate::installation_mcp::authorize_in(db, &bearer)?;
            let Some(chat) = db.conversation(text(&run, "chatId"))? else {
                return Ok(());
            };
            inherit_skill_direction(db, &chat.id, &root, &name, &revision)?;
            let history = skill_writes(db, &scope, &name, &root)?;
            if revision.is_empty()
                || history.iter().any(|write| write.writer != "person")
                || !history.iter().any(|write| write.digest == revision)
            {
                record_entry(db, &chat.id, &EntryWriter::Agent)?;
            }
            db.0.execute(
                "INSERT OR IGNORE INTO conversation_skill_sources VALUES(?,?,?,?,?,(SELECT coalesce(max(key),0) FROM skill_writers))",
                params![chat.id, scope, name, path, revision],
            )?;
            Ok(())
        })
        .await
}

/// Binds the first launch grant of a turn that a message started. A relaunch of the
/// same turn (a resume or a recovery) gets another grant, which no entry launched.
pub(crate) fn bind_launch(
    db: &Db<'_>,
    grant: &str,
    run: &str,
    message: Option<&str>,
) -> Result<()> {
    let Some(message) = message else {
        return Ok(());
    };
    db.0.prepare_cached(
        "UPDATE conversation_turn_entries SET grant_digest=? WHERE chat_id=? AND message_id=? AND grant_digest IS NULL",
    )?
    .execute(params![grant, run, message])?;
    Ok(())
}

/// Records who wrote an agent's instructions when they change. A change that no
/// recorded write explains is attributed to no one first.
pub(crate) fn record_instructions(
    db: &Db<'_>,
    agent: &str,
    before: &str,
    after: &str,
    writer: &EntryWriter,
) -> Result<()> {
    if before == after {
        return Ok(());
    }
    remember_administrator_input(db, agent, after, writer)?;
    let latest: Option<String> = db
        .0
        .prepare_cached("SELECT digest FROM agent_instruction_writers WHERE agent_id=? ORDER BY key DESC LIMIT 1")?
        .query_row([agent], |row| row.get(0))
        .optional()?;
    let previous = digest(before.as_bytes());
    let unrecorded = latest.as_ref().is_some_and(|latest| *latest != previous)
        || latest.is_none() && !before.is_empty();
    if unrecorded {
        insert_instructions(db, agent, &previous, &EntryWriter::Unknown)?;
    }
    insert_instructions(db, agent, &digest(after.as_bytes()), writer)?;
    let reached =
        db.0.prepare_cached(
            "SELECT chat_id FROM conversation_writers WHERE agent_id=? AND reached_at IS NULL",
        )?
        .query_map([agent], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for chat in reached {
        if unrecorded {
            record_entry(db, &chat, &EntryWriter::Unknown)?;
        }
        record_entry(db, &chat, writer)?;
    }
    Ok(())
}

fn insert_instructions(db: &Db<'_>, agent: &str, digest: &str, writer: &EntryWriter) -> Result<()> {
    let (kind, account, _) = writer.columns();
    db.0.prepare_cached("INSERT INTO agent_instruction_writers(agent_id,digest,writer,account_id,written_at) VALUES(?,?,?,?,?)")?
        .execute(params![agent, digest, kind, account, now()])?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum InstructionSource {
    Profile { agent: String },
    Native { scope: String, provider: String },
    Empty,
    Unknown,
}

#[derive(Serialize, Deserialize)]
struct FrozenInstructions {
    source: InstructionSource,
    digest: String,
    attested: bool,
}

#[derive(Serialize, Deserialize)]
struct FrozenInstructionSet {
    followed_digest: String,
    sources: Vec<FrozenInstructions>,
}

/// Native documents have their own authors: inherited instructions cannot borrow
/// the provenance of identical text once written in an agent profile.
pub(crate) fn record_native_instructions(
    db: &Db<'_>,
    scope: &str,
    provider: &str,
    before: &str,
    after: &str,
    writer: &EntryWriter,
) -> Result<()> {
    if before == after {
        return Ok(());
    }
    remember_administrator_input(db, scope, after, writer)?;
    let latest: Option<String> = db.0.query_row(
        "SELECT digest FROM native_instruction_writers WHERE scope=? AND provider=? ORDER BY key DESC LIMIT 1",
        params![scope, provider], |row| row.get(0),
    ).optional()?;
    let previous = digest(before.as_bytes());
    let unrecorded = latest.as_ref().is_some_and(|latest| *latest != previous)
        || latest.is_none() && !before.is_empty();
    let insert = |written: &str, author: &EntryWriter| -> Result<()> {
        let (kind, account, _) = author.columns();
        db.0.execute(
            "INSERT INTO native_instruction_writers(scope,provider,digest,writer,account_id,written_at) VALUES(?,?,?,?,?,?)",
            params![scope, provider, written, kind, account, now()],
        )?;
        Ok(())
    };
    if unrecorded {
        insert(&previous, &EntryWriter::Unknown)?;
    }
    insert(&digest(after.as_bytes()), writer)?;
    let reached = db.0.prepare_cached(
        "SELECT DISTINCT turns.chat_id FROM conversation_turn_entries AS turns, json_each(turns.instruction_source,'$.sources') AS source
         WHERE json_extract(source.value,'$.source.kind')='native'
         AND json_extract(source.value,'$.source.scope')=?
         AND json_extract(source.value,'$.source.provider')=?",
    )?.query_map(params![scope, provider], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for chat in reached {
        if unrecorded {
            record_entry(db, &chat, &EntryWriter::Unknown)?;
        }
        record_entry(db, &chat, writer)?;
    }
    Ok(())
}

/// Records who wrote a skill revision through Cairn's skill tools. A skill imported
/// from a source counts as written by whoever imported it.
#[cfg(test)]
fn record_skill(
    db: &Db<'_>,
    scope: &str,
    name: &str,
    revision: &str,
    writer: &EntryWriter,
) -> Result<()> {
    let root: Option<Option<String>> =
        db.0.query_row(
            "SELECT root FROM skill_writers WHERE scope=? AND name=? ORDER BY key DESC LIMIT 1",
            params![scope, name],
            |row| row.get(0),
        )
        .optional()?;
    record_skill_at(db, scope, name, revision, root.flatten().as_deref(), writer)
}

fn inherit_skill_direction(
    db: &Db<'_>,
    chat: &str,
    root: &str,
    name: &str,
    revision: &str,
) -> Result<()> {
    if db
        .0
        .prepare_cached(
            "SELECT 1 FROM administrator_skill_revisions WHERE root=? AND name=? AND revision=?",
        )?
        .exists(params![root, name, revision])?
    {
        crate::agent_administration::mark_directed(db, chat)?;
    }
    Ok(())
}

fn record_skill_at(
    db: &Db<'_>,
    scope: &str,
    name: &str,
    revision: &str,
    root: Option<&str>,
    writer: &EntryWriter,
) -> Result<()> {
    if let Some(root) = root
        && !revision.is_empty()
    {
        let restricted = match writer {
            EntryWriter::AdministeringAgent => true,
            EntryWriter::SkillWriter(chat) => {
                crate::agent_administration::from_administrator(db, chat)?
            }
            _ => false,
        };
        if restricted {
            db.0.execute(
                "INSERT OR IGNORE INTO administrator_skill_revisions VALUES(?,?,?)",
                params![root, name, revision],
            )?;
        }
    }
    let (kind, account, _) = writer.columns();
    db.0.prepare_cached("INSERT INTO skill_writers(scope,name,revision,root,writer,account_id,written_at) VALUES(?,?,?,?,?,?,?)")?
        .execute(params![scope,name,revision,root,kind,account,now()])?;
    Ok(())
}

/// Before any writer changes a skill, records the intent: a write whose revision is
/// never recorded still marks the skill as theirs.
pub(crate) async fn record_skill_intent(
    s: &Service,
    scope: &str,
    name: &str,
    project: Option<&Path>,
    writer: &EntryWriter,
) -> Result<()> {
    let root = s.skills.root(project).await?.to_string_lossy().into_owned();
    let previous = match tokio::fs::symlink_metadata(Path::new(&root).join(name)).await {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        _ => Some(
            s.skills
                .bundle(scope, name, project)
                .await
                .ok()
                .map(|bundle| text(&bundle, "revision").to_owned())
                .unwrap_or_default(),
        ),
    };
    let (scope, name, writer) = (scope.to_owned(), name.to_owned(), writer.clone());
    s.store
        .transaction(move |db| {
            if let Some(previous) = previous {
                let history = skill_writes(db, &scope, &name, &root)?;
                if previous.is_empty() || !history.iter().any(|write| write.digest == previous) {
                    record_skill_at(
                        db,
                        &scope,
                        &name,
                        &previous,
                        Some(&root),
                        &EntryWriter::Unknown,
                    )?;
                }
            }
            record_skill_at(db, &scope, &name, "", Some(&root), &writer)
        })
        .await
}

/// Attests the exact staged revision and canonical directory in the transaction
/// that publishes it. Never reread a bundle after releasing its publication lock.
pub(crate) fn record_skill_publication<'a>(
    mut publication: crate::skills::bundle::Authorization<'a>,
    scope: &str,
    writer: &EntryWriter,
) -> crate::skills::bundle::Authorization<'a> {
    let (scope, writer) = (scope.to_owned(), writer.clone());
    let authorize = publication.authorize;
    publication.authorize = Box::new(move |db, saved, directory| {
        authorize(db, saved, directory)?;
        let root = directory
            .parent()
            .ok_or_else(|| Error::bad("Missing skill root."))?;
        let name = directory
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| Error::bad("Missing skill name."))?;
        record_skill_at(
            db,
            &scope,
            name,
            &saved.revision,
            Some(&root.to_string_lossy()),
            &writer,
        )
    });
    publication
}

/// The person an agent writes rules for, in an eligible conversation.
#[derive(Clone, Debug)]
pub(crate) struct Eligible {
    pub account: String,
    pub owner: bool,
    pub access_id: Option<String>,
    pub conversation: String,
}

/// What eligibility needs from outside the database, observed before a write
/// transaction that checks it again.
pub(crate) struct Eligibility {
    policy: Option<TaskAuthorPolicy>,
    global_skills: Option<PathBuf>,
    project_skills: BTreeMap<PathBuf, Option<String>>,
}

impl Eligibility {
    /// Callers hold `s.memberships.authors`.
    pub(crate) async fn observe(s: &Service) -> Result<Self> {
        let policy = s.memberships.observe(s).await?;
        let global_skills = tokio::fs::canonicalize(&s.config.home)
            .await
            .ok()
            .map(|home| home.join(".agents").join("skills"));
        let mut project_skills = BTreeMap::new();
        for project in s.store.projects().await? {
            if let Ok(workspace) = crate::skills::workspace(
                Path::new(&project.settings.path),
                &s.config.workspace_roots,
            )
            .await
            {
                let root = workspace.join(".agents").join("skills");
                let scope = project.id.to_string();
                project_skills
                    .entry(root)
                    .and_modify(|current: &mut Option<String>| {
                        if current.as_deref() != Some(scope.as_str()) {
                            *current = None;
                        }
                    })
                    .or_insert(Some(scope));
            }
        }
        Ok(Self {
            policy,
            global_skills,
            project_skills,
        })
    }

    /// A prepared administration decision must still belong to the same
    /// ownership generation after waits, even if the run itself is still live.
    pub(crate) async fn recheck_owner(&self, s: &Service) -> Result<()> {
        let changed = || {
            Error::forbidden("The installation owner's access changed during agent administration.")
        };
        let expected = &self.policy.as_ref().ok_or_else(changed)?.owner;
        let current = crate::relay::task_author_policy(s)
            .await?
            .ok_or_else(changed)?
            .owner;
        if current.account_id != expected.account_id || current.access_id != expected.access_id {
            return Err(changed());
        }
        Ok(())
    }

    /// Whether the run holding this bearer may write rules, and for whom.
    pub(crate) fn check(&self, db: &Db<'_>, bearer: &str) -> Result<Eligible> {
        let run = crate::installation_mcp::authorize_in(db, bearer)?;
        let grant = crate::mcps::grant_key(bearer);
        eligible_run(db, &run, &grant, self)
    }
}

fn refused(reason: &str) -> Error {
    Error::forbidden(format!(
        "An agent writes rules only for the person of a conversation that this person alone has written, from its start. {reason}"
    ))
}

struct InstructionWrite {
    digest: String,
    writer: String,
    account: Option<String>,
    written_at: i64,
}

impl InstructionWrite {
    fn by(&self, account: &str) -> bool {
        self.writer == "person" && self.account.as_deref() == Some(account)
    }
}

fn writes(db: &Db<'_>, sql: &str, key: &str) -> Result<Vec<InstructionWrite>> {
    Ok(db
        .0
        .prepare_cached(sql)?
        .query_map([key], |row| {
            Ok(InstructionWrite {
                digest: row.get(0)?,
                writer: row.get(1)?,
                account: row.get(2)?,
                written_at: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn skill_writes(db: &Db<'_>, scope: &str, name: &str, root: &str) -> Result<Vec<InstructionWrite>> {
    Ok(db
        .0
        .prepare_cached("SELECT revision,writer,account_id,written_at FROM skill_writers WHERE name=? AND (scope=? OR root=?) ORDER BY key")?
        .query_map(params![name, scope, root], |row| {
            Ok(InstructionWrite {
                digest: row.get(0)?,
                writer: row.get(1)?,
                account: row.get(2)?,
                written_at: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// How a conversation started, and whether another writer reached it since.
struct Creation {
    person: Option<String>,
    agent: String,
    plugins: String,
    created_at: i64,
    reached_at: Option<i64>,
}

fn eligible_run(
    db: &Db<'_>,
    run: &Value,
    grant: &str,
    eligibility: &Eligibility,
) -> Result<Eligible> {
    // Delegated conversations never qualify.
    let chat_id = text(run, "chatId");
    if db
        .kv(&crate::delegation::tree::key(chat_id))?
        .is_some_and(|entry| entry["formerTask"] == true)
    {
        return Err(refused("Delegated tasks cannot write rules."));
    }
    let chat = db
        .conversation(chat_id)?
        .filter(|chat| chat.requested_by.is_none())
        .ok_or_else(|| refused("This execution is not a conversation."))?;

    let created = db
        .0
        .prepare_cached("SELECT account_id,agent_id,plugin_instructions,created_at,reached_at FROM conversation_writers WHERE chat_id=?")?
        .query_row([&chat.id], |row| {
            Ok(Creation {
                person: row.get(0)?,
                agent: row.get(1)?,
                plugins: row.get(2)?,
                created_at: row.get(3)?,
                reached_at: row.get(4)?,
            })
        })
        .optional()?;
    let Some(Creation {
        person: Some(person),
        agent,
        plugins,
        created_at,
        reached_at,
    }) = created
    else {
        return Err(refused(
            "Cairn did not record that a person started this conversation.",
        ));
    };
    if reached_at.is_some() {
        return Err(refused("Another writer reached this conversation."));
    }
    // A conversation moved to another agent never qualifies again.
    if chat.agent_id != agent || text(&run["snapshot"]["agent"], "id") != agent {
        return Err(refused("This conversation moved to another agent."));
    }

    // Every entry is attested to the person, as it is stored now.
    for message in db.conversation_messages(&chat.id)? {
        let attested: Option<(String, String, Option<String>)> = db
            .0
            .prepare_cached("SELECT digest,writer,account_id FROM conversation_entry_writers WHERE message_id=? AND chat_id=?")?
            .query_row(params![message.id, chat.id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .optional()?;
        let by_person = attested.is_some_and(|(digest, writer, account)| {
            writer == "person"
                && account.as_deref() == Some(person.as_str())
                && entry_digest(&message).is_ok_and(|current| current == digest)
        });
        if !by_person {
            return Err(refused(
                "A message of this conversation was not written by its person.",
            ));
        }
    }

    // The turn was launched by the person's entry, not resumed, woken or recovered.
    let launched_by = run["chatExecution"]["messageId"].as_str().unwrap_or("");
    let bound: Option<Option<String>> =
        db.0.prepare_cached(
            "SELECT grant_digest FROM conversation_turn_entries WHERE chat_id=? AND message_id=?",
        )?
        .query_row(params![chat_id, launched_by], |row| row.get(0))
        .optional()?;
    let launched = bound.flatten().is_some_and(|bound| bound == grant)
        && run["chatExecution"]["operation"].is_null()
        && db.conversation_message(&chat.id, launched_by)?.is_some();
    if !launched {
        return Err(refused("This person's message did not launch this turn."));
    }

    // The person is still the owner, or a member with access to the agent.
    let policy = eligibility
        .policy
        .as_ref()
        .ok_or_else(|| refused("The installation has no confirmed accounts."))?;
    let membership = policy
        .grant(&person)
        .ok_or_else(|| refused("This person no longer has access to the installation."))?;
    let owner = policy.owner.account_id == person;
    if !owner && !db.member_uses_agent(&person, &agent)? {
        return Err(refused("This person no longer has access to this agent."));
    }

    instructions_written_by(db, run, &agent, &person, created_at)?;
    skills_written_by(db, run, &person, created_at, eligibility)?;
    // Plugin instructions count as written by the owner who granted them. A change
    // must advance the recorded baseline for this person; a missed write path fails closed.
    if plugin_instructions(db, &agent)? != plugins {
        return Err(refused(
            "Cairn did not record who changed this agent's plugin instructions since the conversation started.",
        ));
    }

    Ok(Eligible {
        account: person,
        owner,
        access_id: Some(membership.access_id.clone()),
        conversation: chat.id,
    })
}

/// The agent's instructions were written by a person, never by an agent, and only the
/// person changed them since the conversation started.
fn instructions_written_by(
    db: &Db<'_>,
    run: &Value,
    agent: &str,
    person: &str,
    since: i64,
) -> Result<()> {
    let provider = crate::provider::Provider::of_run(run)?;
    for (source, body) in
        crate::coding_agent_configuration::instruction_sources(db, provider, agent)?
    {
        check_instruction_source(db, &source, &body, person, since, true)?;
    }
    let encoded: String = db.0.query_row(
        "SELECT instruction_source FROM conversation_turn_entries WHERE chat_id=? AND message_id=?",
        params![
            text(run, "chatId"),
            text(&run["chatExecution"], "messageId")
        ],
        |row| row.get(0),
    )?;
    let current: FrozenInstructionSet = serde_json::from_str(&encoded)?;
    if current.followed_digest != digest(text(&run["snapshot"]["agent"], "instructions").as_bytes())
    {
        return Err(refused(
            "Cairn did not record the instructions this turn follows.",
        ));
    }
    let chat = required(
        db.conversation(text(run, "chatId"))?,
        "Conversation not found",
    )?;
    let tainted: bool = db.0.query_row(
        "SELECT instruction_tainted FROM conversation_writers WHERE chat_id=?",
        [&chat.id],
        |row| row.get(0),
    )?;
    if tainted {
        return Err(refused(
            "An earlier turn followed instructions without a recorded human writer.",
        ));
    }
    let earlier = db
        .0
        .prepare_cached("SELECT instruction_source FROM conversation_turn_entries WHERE chat_id=?")?
        .query_map([chat.id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut checked = BTreeSet::new();
    for encoded in earlier {
        let frozen: FrozenInstructionSet = serde_json::from_str(&encoded)?;
        for source in &frozen.sources {
            if checked.insert(serde_json::to_string(source)?) {
                check_instruction_digest(db, source, person, since, false)?;
            }
        }
    }
    Ok(())
}

fn check_instruction_source(
    db: &Db<'_>,
    source: &InstructionSource,
    instructions: &str,
    person: &str,
    since: i64,
    current: bool,
) -> Result<()> {
    check_instruction_digest(
        db,
        &FrozenInstructions {
            source: source.clone(),
            digest: digest(instructions.as_bytes()),
            attested: true,
        },
        person,
        since,
        current,
    )
}

fn check_instruction_digest(
    db: &Db<'_>,
    frozen: &FrozenInstructions,
    person: &str,
    since: i64,
    current: bool,
) -> Result<()> {
    if !frozen.attested {
        return Err(refused(
            "Cairn did not record the source of this turn's instructions.",
        ));
    }
    let empty = frozen.digest == digest(b"");
    let history = match &frozen.source {
        InstructionSource::Profile { agent } => writes(db,
            "SELECT digest,writer,account_id,written_at FROM agent_instruction_writers WHERE agent_id=? ORDER BY key", agent)?,
        InstructionSource::Native { scope, provider } => db.0.prepare_cached(
            "SELECT digest,writer,account_id,written_at FROM native_instruction_writers WHERE scope=? AND provider=? ORDER BY key",
        )?.query_map(params![scope,provider],|row| Ok(InstructionWrite {
            digest:row.get(0)?,writer:row.get(1)?,account:row.get(2)?,written_at:row.get(3)?,
        }))?.collect::<rusqlite::Result<Vec<_>>>()?,
        InstructionSource::Empty if empty => return Ok(()),
        InstructionSource::Empty | InstructionSource::Unknown => return Err(refused("Cairn did not record the source of this turn's instructions.")),
    };
    if history
        .iter()
        .any(|write| write.written_at >= since && !write.by(person))
    {
        return Err(refused(
            "Someone else changed this agent's instructions since the conversation started.",
        ));
    }
    if current
        && history
            .last()
            .is_some_and(|write| write.digest != frozen.digest)
    {
        return Err(refused(
            "Cairn did not record who wrote this agent's instructions.",
        ));
    }
    if empty {
        return Ok(());
    }
    if history
        .iter()
        .any(|write| matches!(write.writer.as_str(), "agent" | "rule"))
    {
        return Err(refused("This agent follows instructions an agent wrote."));
    }
    if history.iter().any(|write| write.writer != "person") {
        return Err(refused(
            "Cairn did not record who wrote this agent's instructions.",
        ));
    }
    if !history
        .iter()
        .any(|write| write.digest == frozen.digest && write.writer == "person")
    {
        return Err(refused(
            "Cairn did not record who wrote this agent's instructions.",
        ));
    }
    Ok(())
}

/// The skills this turn follows were written by people through Cairn, never by an
/// agent at any time, and only the person changed them since the conversation started.
fn skills_written_by(
    db: &Db<'_>,
    run: &Value,
    person: &str,
    since: i64,
    eligibility: &Eligibility,
) -> Result<()> {
    let skills = run["snapshot"]["skills"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut skills = skills;
    if let Some(chat) = db.conversation(text(run, "chatId"))? {
        skills.extend(
            db.0.prepare_cached(
                "SELECT scope,name,path,revision,writer_key FROM conversation_skill_sources WHERE chat_id=?",
            )?
            .query_map([chat.id], |row| {
                Ok(json!({
                    "scope": row.get::<_, String>(0)?,
                    "name": row.get::<_, String>(1)?,
                    "path": row.get::<_, String>(2)?,
                    "bundle": row.get::<_, String>(3)?,
                    "writerKey": row.get::<_, i64>(4)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?,
        );
    }
    let mut run_projects = BTreeSet::new();
    for project in run["snapshot"]["projects"].as_array().into_iter().flatten() {
        let id = text(project, "id");
        if !id.is_empty() {
            run_projects.insert(id.to_owned());
        }
    }
    if run["snapshot"]["project"].is_object() {
        let id = text(&run["snapshot"]["project"], "id");
        if !id.is_empty() {
            run_projects.insert(id.to_owned());
        }
    }
    for skill in &skills {
        let name = text(skill, "name");
        let explicit_scope = text(skill, "scope");
        let skill_root = Path::new(text(skill, "path"))
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| {
                refused(&format!(
                    "Cairn did not record the scope of the skill {name}."
                ))
            })?;
        let inferred = if eligibility.global_skills.as_deref() == Some(skill_root) {
            (!eligibility.project_skills.contains_key(skill_root)).then_some("global")
        } else {
            eligibility
                .project_skills
                .get(skill_root)
                .and_then(|scope| scope.as_deref())
        };
        let scope = inferred
            .filter(|scope| {
                if explicit_scope.is_empty() {
                    *scope == "global" || run_projects.contains(*scope)
                } else {
                    *scope == explicit_scope
                }
            })
            .ok_or_else(|| {
                refused(&format!(
                    "Cairn did not record the scope of the skill {name}."
                ))
            })?;
        let revision = text(skill, "bundle");
        let history = skill_writes(db, scope, name, &skill_root.to_string_lossy())?;
        if history
            .iter()
            .any(|write| write.written_at >= since && !write.by(person))
        {
            return Err(refused(&format!(
                "Someone else changed the skill {name} since the conversation started."
            )));
        }
        if history
            .iter()
            .any(|write| matches!(write.writer.as_str(), "agent" | "rule"))
        {
            return Err(refused(&format!(
                "This agent follows the skill {name}, which an agent wrote."
            )));
        }
        if history.iter().any(|write| write.writer != "person") {
            return Err(refused(&format!(
                "Cairn did not record who wrote the skill {name}."
            )));
        }
        let writer_key = skill["writerKey"].as_i64().unwrap_or(i64::MAX);
        let recorded: bool = db.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM skill_writers WHERE name=? AND (scope=? OR root=?) AND revision=? AND writer='person' AND key<=?)",
            params![name,scope,skill_root.to_string_lossy(),revision,writer_key], |row| row.get(0),
        )?;
        if !recorded || revision.is_empty() {
            return Err(refused(&format!(
                "Cairn did not record who wrote the skill {name}."
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[tokio::test]
    async fn public_account_provenance_never_confers_native_authority() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let origin = Origin::PublicAccount("member".into());
        assert!(!origin.known());
        assert_eq!(
            EntryWriter::of(&origin),
            EntryWriter::Person("member".into())
        );
        store
            .read(move |db| {
                let native = crate::native::policy::provenance(db, &origin)?;
                assert_eq!(native["nativeProvenanceUnknown"], true);
                assert_eq!(native["nativePrincipals"], json!([]));
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn deleting_an_agent_never_erases_its_instruction_writer_history() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let id = crate::config::MAIN_AGENT_ID;
                let settings = serde_json::from_value(json!({
                    "name": "Main",
                    "access": cairn_contracts::AccessPolicy::default(),
                    "exclusiveNodes": [],
                    "plugins": [],
                }))?;
                let agent = crate::agents::new_agent(
                    settings,
                    Some(cairn_contracts::AgentId(uuid::Uuid::parse_str(id).unwrap())),
                );
                db.save_agent(&agent)?;
                record_instructions(db, id, "", "Agent instructions", &EntryWriter::Agent)?;
                db.0.execute("DELETE FROM agents WHERE id=?", [id])?;
                db.save_agent(&agent)?;
                record_instructions(
                    db,
                    id,
                    "",
                    "Human replacement",
                    &EntryWriter::Person("person".into()),
                )?;
                let error = check_instruction_source(
                    db,
                    &InstructionSource::Profile { agent: id.into() },
                    "Human replacement",
                    "person",
                    i64::MAX,
                    true,
                )
                .unwrap_err();
                assert!(
                    error
                        .message
                        .contains("follows instructions an agent wrote")
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    fn conversation(db: &Db<'_>, id: &str, writer: &EntryWriter) -> Conversation {
        db.save_conversation_boundary(&json!({
            "id": id,
            "agentId": crate::config::MAIN_AGENT_ID,
        }))
        .unwrap();
        let chat = db.conversation(id).unwrap().unwrap();
        record_creation(db, &chat, writer).unwrap();
        chat
    }

    fn reached(db: &Db<'_>, id: &str) -> Option<String> {
        db.0.query_row(
            "SELECT reached_by FROM conversation_writers WHERE chat_id=?",
            [id],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn reached_account(db: &Db<'_>, id: &str) -> Option<String> {
        db.0.query_row(
            "SELECT reached_account_id FROM conversation_writers WHERE chat_id=?",
            [id],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn reached_rule(db: &Db<'_>, id: &str) -> Option<String> {
        db.0.query_row(
            "SELECT reached_rule_id FROM conversation_writers WHERE chat_id=?",
            [id],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn plugin_baseline(db: &Db<'_>, id: &str) -> String {
        db.0.query_row(
            "SELECT plugin_instructions FROM conversation_writers WHERE chat_id=?",
            [id],
            |row| row.get(0),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn only_the_person_who_started_a_conversation_keeps_it_unreached() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let person = EntryWriter::Person("person".into());
                conversation(db, "mine", &person);
                record_entry(db, "mine", &person)?;
                assert_eq!(reached(db, "mine"), None);

                // A rule, an agent or another person reaches it for good.
                for (id, writer) in [
                    ("rule", EntryWriter::Rule("rule-id".into())),
                    ("agent", EntryWriter::Agent),
                    ("other", EntryWriter::Person("other".into())),
                    ("unknown", EntryWriter::Unknown),
                ] {
                    conversation(db, id, &person);
                    record_entry(db, id, &writer)?;
                    record_entry(db, id, &person)?;
                    assert_eq!(reached(db, id).as_deref(), Some(writer.columns().0));
                    assert_eq!(
                        reached_account(db, id),
                        match &writer {
                            EntryWriter::Person(account) => Some(account.clone()),
                            _ => None,
                        }
                    );
                    assert_eq!(
                        reached_rule(db, id),
                        match &writer {
                            EntryWriter::Rule(rule) => Some(rule.clone()),
                            _ => None,
                        }
                    );
                }

                // Created by anyone but a person, it starts reached.
                conversation(db, "started-by-agent", &EntryWriter::Agent);
                assert_eq!(reached(db, "started-by-agent").as_deref(), Some("agent"));

                conversation(db, "started-by-rule", &EntryWriter::Rule("rule-id".into()));
                assert_eq!(reached(db, "started-by-rule").as_deref(), Some("rule"));
                assert_eq!(
                    reached_rule(db, "started-by-rule").as_deref(),
                    Some("rule-id")
                );

                // A conversation Cairn never recorded stays unrecorded.
                db.save_conversation_boundary(&json!({
                    "id": "before",
                    "agentId": crate::config::MAIN_AGENT_ID,
                }))?;
                record_entry(db, "before", &EntryWriter::Agent)?;
                let recorded: bool = db.0.query_row(
                    "SELECT EXISTS(SELECT 1 FROM conversation_writers WHERE chat_id='before')",
                    [],
                    |row| row.get(0),
                )?;
                assert!(!recorded);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn plugin_instruction_changes_taint_only_conversations_of_other_people() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                conversation(db, "owner-chat", &EntryWriter::Person("owner".into()));
                conversation(db, "member-chat", &EntryWriter::Person("member".into()));
                db.0.execute(
                    "UPDATE conversation_writers SET plugin_instructions='previous'",
                    [],
                )?;
                let before = BTreeMap::from([(
                    crate::config::MAIN_AGENT_ID.to_owned(),
                    "previous".to_owned(),
                )]);
                let original_member_baseline = plugin_baseline(db, "member-chat");

                record_plugin_instruction_changes(
                    db,
                    &before,
                    &EntryWriter::Person("owner".into()),
                )?;
                assert_eq!(reached(db, "owner-chat"), None);
                assert_eq!(reached(db, "member-chat").as_deref(), Some("person"));
                assert_eq!(
                    plugin_baseline(db, "owner-chat"),
                    plugin_instructions(db, crate::config::MAIN_AGENT_ID)?
                );
                assert_eq!(plugin_baseline(db, "member-chat"), original_member_baseline);

                // Restoring an earlier instruction set cannot erase the taint.
                let before_restore = BTreeMap::from([(
                    crate::config::MAIN_AGENT_ID.to_owned(),
                    "restored".to_owned(),
                )]);
                record_plugin_instruction_changes(
                    db,
                    &before_restore,
                    &EntryWriter::Person("owner".into()),
                )?;
                assert_eq!(reached(db, "member-chat").as_deref(), Some("person"));
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_unexplained_instruction_change_is_attributed_to_no_one() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let agent = crate::config::MAIN_AGENT_ID;
                let settings = serde_json::from_value(json!({
                    "name": "Main",
                    "access": cairn_contracts::AccessPolicy::default(),
                    "exclusiveNodes": [],
                    "plugins": [],
                }))?;
                db.save_agent(&crate::agents::new_agent(
                    settings,
                    Some(cairn_contracts::AgentId(uuid::Uuid::parse_str(agent).unwrap())),
                ))?;
                let person = EntryWriter::Person("person".into());
                record_instructions(db, agent, "", "First", &person)?;
                record_instructions(db, agent, "First", "First", &EntryWriter::Agent)?;
                // Something changed "First" into "Second" without a record.
                record_instructions(db, agent, "Second", "Third", &person)?;
                let history = writes(
                    db,
                    "SELECT digest,writer,account_id,written_at FROM agent_instruction_writers WHERE agent_id=? ORDER BY key",
                    agent,
                )?;
                let writers: Vec<_> = history
                    .iter()
                    .map(|write| (write.digest.clone(), write.writer.as_str()))
                    .collect();
                assert_eq!(
                    writers,
                    [
                        (digest(b"First"), "person"),
                        (digest(b"Second"), "unknown"),
                        (digest(b"Third"), "person"),
                    ]
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn skills_qualify_only_when_people_wrote_them_through_cairn() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let eligibility = Eligibility {
            policy: None,
            global_skills: Some(PathBuf::from("/home/cairn/.agents/skills")),
            project_skills: BTreeMap::from([
                (
                    PathBuf::from("/workspace/project-id/.agents/skills"),
                    Some("project-id".into()),
                ),
                (
                    PathBuf::from("/workspace/project/.agents/skills"),
                    Some("project".into()),
                ),
            ]),
        };
        let run = |name: &str, path: &str, project: Option<&str>| {
            let projects = project
                .map(|id| vec![json!({ "id": id })])
                .unwrap_or_default();
            json!({ "snapshot": { "skills": [{
                "name": name,
                "bundle": format!("{name}-revision"),
                "path": path,
            }], "projects": projects } })
        };
        store
            .transaction(move |db| {
                let since = now();
                let person = EntryWriter::Person("person".into());
                // Unrecorded skills never qualify, regardless of their scope.
                assert!(
                    skills_written_by(
                        db,
                        &run("global", "/home/cairn/.agents/skills/global/SKILL.md", None),
                        "person",
                        since,
                        &eligibility
                    )
                    .is_err()
                );
                assert!(
                    skills_written_by(
                        db,
                        &run(
                            "repository",
                            "/workspace/project-id/.agents/skills/repository/SKILL.md",
                            Some("project-id")
                        ),
                        "person",
                        since,
                        &eligibility
                    )
                    .is_err()
                );

                record_skill(db, "global", "global", "global-revision", &person)?;
                assert!(
                    skills_written_by(
                        db,
                        &run("global", "/home/cairn/.agents/skills/global/SKILL.md", None),
                        "person",
                        since,
                        &eligibility
                    )
                    .is_ok()
                );

                record_skill(
                    db,
                    "project-id",
                    "project-person",
                    "project-person-revision",
                    &person,
                )?;
                assert!(
                    skills_written_by(
                        db,
                        &run(
                            "project-person",
                            "/workspace/project-id/.agents/skills/project-person/SKILL.md",
                            Some("project-id")
                        ),
                        "person",
                        since,
                        &eligibility
                    )
                    .is_ok()
                );

                // A skill outside the run's project set cannot borrow that project's writer record.
                assert!(
                    skills_written_by(
                        db,
                        &run(
                            "project-person",
                            "/workspace/project-id/.agents/skills/project-person/SKILL.md",
                            None
                        ),
                        "person",
                        since,
                        &eligibility
                    )
                    .is_err()
                );

                // Same-name, same-revision skills in separate scopes do not share history.
                record_skill(db, "global", "same-name", "same-name-revision", &person)?;
                assert!(
                    skills_written_by(
                        db,
                        &run(
                            "same-name",
                            "/workspace/project-id/.agents/skills/same-name/SKILL.md",
                            Some("project-id")
                        ),
                        "person",
                        since,
                        &eligibility
                    )
                    .is_err()
                );

                // Written by an agent, at any time, whatever its scope.
                record_skill(
                    db,
                    "project",
                    "written",
                    "written-revision",
                    &EntryWriter::Agent,
                )?;
                assert!(
                    skills_written_by(
                        db,
                        &run(
                            "written",
                            "/workspace/project/.agents/skills/written/SKILL.md",
                            Some("project")
                        ),
                        "person",
                        0,
                        &eligibility
                    )
                    .is_err()
                );

                // An agent's intent to write marks the skill even without a revision.
                record_skill(db, "global", "intended", "", &EntryWriter::Agent)?;
                record_skill(db, "global", "intended", "intended-revision", &person)?;
                assert!(
                    skills_written_by(
                        db,
                        &run(
                            "intended",
                            "/home/cairn/.agents/skills/intended/SKILL.md",
                            None
                        ),
                        "person",
                        0,
                        &eligibility
                    )
                    .is_err()
                );

                // A different person's write intent closes the conversation even if
                // the attempted write never acquired a revision.
                record_skill(
                    db,
                    "global",
                    "intent-other",
                    "",
                    &EntryWriter::Person("other".into()),
                )?;
                record_skill(
                    db,
                    "global",
                    "intent-other",
                    "intent-other-revision",
                    &person,
                )?;
                assert!(
                    skills_written_by(
                        db,
                        &run(
                            "intent-other",
                            "/home/cairn/.agents/skills/intent-other/SKILL.md",
                            None
                        ),
                        "person",
                        since,
                        &eligibility
                    )
                    .is_err()
                );

                // Dynamic reads must prove their scope from the canonical directory too.
                let mut wrong_scope = run(
                    "project-person",
                    "/workspace/project-id/.agents/skills/project-person/SKILL.md",
                    None,
                );
                wrong_scope["snapshot"]["skills"][0]["scope"] = "another-project".into();
                assert!(
                    skills_written_by(db, &wrong_scope, "person", since, &eligibility)
                        .unwrap_err()
                        .message
                        .contains("scope")
                );

                // A deleted project alias cannot hide who wrote the same physical skill.
                record_skill_at(
                    db,
                    "deleted-alias",
                    "project-person",
                    "project-person-revision",
                    Some("/workspace/project-id/.agents/skills"),
                    &EntryWriter::Agent,
                )?;
                assert!(
                    skills_written_by(
                        db,
                        &run(
                            "project-person",
                            "/workspace/project-id/.agents/skills/project-person/SKILL.md",
                            Some("project-id")
                        ),
                        "person",
                        since,
                        &eligibility
                    )
                    .unwrap_err()
                    .message
                    .contains("Someone else changed")
                );

                // Changed by someone else since the conversation started.
                record_skill(
                    db,
                    "global",
                    "global",
                    "global-revision",
                    &EntryWriter::Person("other".into()),
                )?;
                assert!(
                    skills_written_by(
                        db,
                        &run("global", "/home/cairn/.agents/skills/global/SKILL.md", None),
                        "person",
                        since,
                        &eligibility
                    )
                    .is_err()
                );
                Ok(())
            })
            .await
            .unwrap();
    }
}
