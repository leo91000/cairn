//! Typed profiles with relational permissions. Snapshots are serialized only at
//! unconverted run, plugin and node boundaries.
use crate::store::columns;
use crate::{
    config::{id, now},
    error::Result,
    store::{Db, Store},
};
pub use cairn_contracts::{Agent, AgentId, AgentSettings};
use rusqlite::{OptionalExtension, params};
use serde_json::Value;

pub(crate) const SCHEMA: &str = "
CREATE TABLE agents(
 id TEXT PRIMARY KEY NOT NULL,
 name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 100),
 provider TEXT NOT NULL CHECK(provider IN ('codex','claude','opencode','antigravity','acp')),
 description TEXT NOT NULL CHECK(length(description)<=500),
 model TEXT NOT NULL CHECK(length(model)<=100),
 reasoning TEXT NOT NULL CHECK(length(reasoning)<=40),
 speed TEXT NOT NULL CHECK(length(speed)<=40),
 instructions TEXT NOT NULL CHECK(length(instructions)<=20000),
 timeout_minutes INTEGER NOT NULL CHECK(timeout_minutes BETWEEN 0 AND 720),
 revision TEXT NOT NULL CHECK(length(revision)>0),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 updated_at INTEGER NOT NULL,
 avatar_status TEXT CHECK(avatar_status IN ('generating','ready','failed')),
 avatar_revision TEXT,
 avatar_url TEXT,
 avatar_error TEXT,
 CHECK((avatar_status IS NULL AND avatar_revision IS NULL AND avatar_url IS NULL AND avatar_error IS NULL) OR (avatar_status IS NOT NULL AND avatar_revision IS NOT NULL))
);
CREATE INDEX agents_updated ON agents(updated_at DESC,id);
";

const COLUMNS: &str = "id,name,provider,description,model,reasoning,speed,instructions,timeout_minutes,revision,created_at,updated_at,avatar_status,avatar_revision,avatar_url,avatar_error, (SELECT json_extract(data,'$') FROM kv WHERE key='agent-followups:' || agents.id), (SELECT data FROM kv WHERE key='agent-fallback:' || agents.id)";

fn row(
    row: &rusqlite::Row<'_>,
    permissions: crate::agent_grants::Permissions,
) -> rusqlite::Result<Agent> {
    let identifier = columns::uuid(row, 0)?;
    let provider: String = row.get(2)?;
    let status: Option<String> = row.get(12)?;
    let crate::agent_grants::Permissions {
        access,
        exclusive_nodes,
        node_priorities,
        plugins,
    } = permissions;
    Ok(Agent {
        coding_agent_defaults: None,
        id: AgentId(identifier),
        settings: AgentSettings {
            name: row.get(1)?,
            provider: columns::decode(2, &serde_json::to_string(&provider).unwrap())?,
            description: row.get(3)?,
            model: row.get(4)?,
            reasoning: row.get(5)?,
            speed: row.get(6)?,
            instructions: row.get(7)?,
            timeout_minutes: row.get(8)?,
            followup_mode: row.get(16)?,
            fallback: row
                .get::<_, Option<String>>(17)?
                .map(|saved| columns::decode(17, &saved))
                .transpose()?,
            access,
            exclusive_nodes,
            node_priorities,
            plugins,
        },
        revision: row.get(9)?,
        created_at: row.get(10)?,
        avatar: match status {
            Some(status) => Some(cairn_contracts::AgentAvatar {
                status,
                revision: row.get(13)?,
                url: row.get(14)?,
                error: row.get(15)?,
            }),
            None => None,
        },
    })
}

impl Db<'_> {
    pub fn agents(&self) -> Result<Vec<Agent>> {
        self.snapshot(|db| {
            let mut permissions = db.agent_permission_sets()?;
            let mut agents: Vec<Agent> =
                db.0.prepare_cached(&format!(
                    "SELECT {COLUMNS} FROM agents ORDER BY updated_at DESC,id"
                ))?
                .query_map([], |value| {
                    let id: String = value.get(0)?;
                    let grants = permissions
                        .remove(&id)
                        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
                    row(value, grants)
                })?
                .collect::<rusqlite::Result<_>>()?;
            crate::coding_agent_configuration::attach_defaults(db, &mut agents)?;
            Ok(agents)
        })
    }

    pub fn agent(&self, id: &str) -> Result<Option<Agent>> {
        self.snapshot(|db| {
            let mut agent =
                db.0.prepare_cached(&format!("SELECT {COLUMNS} FROM agents WHERE id=?"))?
                    .query_row([id], |value| row(value, db.agent_permissions(id)?))
                    .optional()?;
            if let Some(agent) = &mut agent {
                crate::coding_agent_configuration::attach_defaults(
                    db,
                    std::slice::from_mut(agent),
                )?;
            }
            Ok(agent)
        })
    }

    pub fn save_agent(&self, agent: &Agent) -> Result<Agent> {
        self.write_atomic(|db| {
            let settings = &agent.settings;
            let provider = serde_json::to_value(settings.provider)?;
            let avatar = agent.avatar.as_ref();
            db.0.prepare_cached("INSERT INTO agents VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)
ON CONFLICT(id) DO UPDATE SET name=excluded.name,provider=excluded.provider,description=excluded.description,model=excluded.model,reasoning=excluded.reasoning,speed=excluded.speed,instructions=excluded.instructions,timeout_minutes=excluded.timeout_minutes,revision=excluded.revision,created_at=excluded.created_at,updated_at=excluded.updated_at,avatar_status=excluded.avatar_status,avatar_revision=excluded.avatar_revision,avatar_url=excluded.avatar_url,avatar_error=excluded.avatar_error")?.execute(params![
                agent.id.to_string(), settings.name, provider.as_str().unwrap(), settings.description, settings.model, settings.reasoning, settings.speed, settings.instructions, settings.timeout_minutes,
                agent.revision, agent.created_at, now(),
                avatar.map(|a| &a.status), avatar.map(|a| &a.revision), avatar.and_then(|a| a.url.as_ref()), avatar.and_then(|a| a.error.as_ref())
            ])?;
            let key = format!("agent-followups:{}", agent.id);
            if let Some(mode) = &settings.followup_mode {
                db.set_as(&key, mode, None)?;
            } else {
                db.delete(&key)?;
            }
            let key = format!("agent-fallback:{}", agent.id);
            if let Some(fallback) = &settings.fallback {
                db.set_as(&key, fallback, None)?;
            } else {
                db.delete(&key)?;
            }
            db.save_permissions(agent)?;
            Ok(agent.clone())
        })
    }

    pub fn remove_agent(&self, id: &str) -> Result<()> {
        crate::secret_handoff::remove_agent(self, id)?;
        self.0
            .prepare_cached("DELETE FROM agents WHERE id=?")?
            .execute([id])?;
        self.delete(&format!("agent-followups:{id}"))?;
        self.delete(&format!("agent-fallback:{id}"))?;
        self.audit("agents.deleted", &serde_json::json!({ "id": id }))
    }

    /// A3/unconverted run, plugin, native-admission and node boundaries only.
    pub fn agent_snapshot(&self, id: &str) -> Result<Option<Value>> {
        self.agent(id)?
            .map(serde_json::to_value)
            .transpose()
            .map_err(Into::into)
    }

    pub fn agent_snapshots(&self) -> Result<Vec<Value>> {
        self.agents()?
            .into_iter()
            .map(|agent| Ok(serde_json::to_value(agent)?))
            .collect()
    }
}

impl Store {
    pub async fn agents(&self) -> Result<Vec<Agent>> {
        self.read(|db| db.agents()).await
    }

    pub async fn agent(&self, id: &str) -> Result<Option<Agent>> {
        let id = id.to_owned();
        self.read(move |db| db.agent(&id)).await
    }

    pub async fn agent_snapshot(&self, id: &str) -> Result<Option<Value>> {
        let id = id.to_owned();
        self.read(move |db| db.agent_snapshot(&id)).await
    }

    pub async fn agent_snapshots(&self) -> Result<Vec<Value>> {
        self.read(|db| db.agent_snapshots()).await
    }
}

pub fn new_agent(settings: AgentSettings, agent_id: Option<AgentId>) -> Agent {
    Agent {
        coding_agent_defaults: None,
        id: agent_id.unwrap_or_else(|| AgentId(uuid::Uuid::new_v4())),
        settings,
        revision: id(),
        created_at: now(),
        avatar: None,
    }
}

/// Exactly one complete create or revision-guarded replacement.
pub(crate) enum SaveProfile {
    Create(cairn_contracts::CreateAgentInput),
    Replace(cairn_contracts::ReplaceAgentInput),
}
