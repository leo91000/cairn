//! Hook rules, their immutable versions and the rights the current version uses.
use crate::store::columns;
use crate::{error::Result, store::Db};
use cairn_contracts::{HookRuleDefinition, HookRuleSource};
use rusqlite::{OptionalExtension, params};
use serde_json::Value;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS hook_rules(
 id TEXT PRIMARY KEY NOT NULL,
 creator_account_id TEXT NOT NULL CHECK(length(creator_account_id) BETWEEN 1 AND 100),
 creator_access_id TEXT CHECK(creator_access_id IS NULL OR length(creator_access_id) BETWEEN 1 AND 300),
 creator_owner INTEGER NOT NULL CHECK(creator_owner IN (0,1)),
 revision TEXT NOT NULL CHECK(length(revision) BETWEEN 1 AND 100),
 version INTEGER NOT NULL CHECK(version>=1),
 disabled_at INTEGER CHECK(disabled_at BETWEEN 0 AND 9007199254740991),
 emergency_paused_at INTEGER CHECK(emergency_paused_at BETWEEN 0 AND 9007199254740991),
 budget_exhausted_at INTEGER CHECK(budget_exhausted_at BETWEEN 0 AND 9007199254740991),
 budget_reason TEXT CHECK(budget_reason IS NULL OR length(budget_reason)<=500),
 membership_ended_at INTEGER CHECK(membership_ended_at BETWEEN 0 AND 9007199254740991),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS hook_rules_creator ON hook_rules(creator_account_id);
CREATE TABLE IF NOT EXISTS hook_rule_versions(
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 version INTEGER NOT NULL CHECK(version>=1),
 definition TEXT NOT NULL CHECK(json_valid(definition) AND json_type(definition)='object' AND length(CAST(definition AS BLOB))<=524288),
 saved_by TEXT NOT NULL CHECK(length(saved_by) BETWEEN 1 AND 100),
 source TEXT NOT NULL CHECK(source IN ('app','publicMcp','installationAgent','duplicate','template')),
 conversation_id TEXT CHECK(conversation_id IS NULL OR length(conversation_id) BETWEEN 1 AND 100),
 native_grant TEXT NOT NULL CHECK(json_valid(native_grant) AND json_type(native_grant)='object'),
 saved_at INTEGER NOT NULL CHECK(saved_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(rule_id,version)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS hook_rule_uses(
 rule_id TEXT NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 kind TEXT NOT NULL CHECK(kind IN ('executionAgent','startedAgent','hook','tool','cairnHook','clock')),
 agent_id TEXT NOT NULL,
 instance_id TEXT NOT NULL,
 name TEXT NOT NULL CHECK(length(name)<=200),
 PRIMARY KEY(rule_id,kind,agent_id,instance_id,name)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS hook_rule_uses_agent ON hook_rule_uses(agent_id,kind);
CREATE INDEX IF NOT EXISTS hook_rule_uses_instance ON hook_rule_uses(instance_id,kind);
CREATE TABLE IF NOT EXISTS hook_rule_schedules(
 rule_id TEXT PRIMARY KEY NOT NULL REFERENCES hook_rules(id) ON DELETE CASCADE,
 next_run INTEGER CHECK(next_run BETWEEN 0 AND 9007199254740991),
 last_scheduled_for INTEGER CHECK(last_scheduled_for BETWEEN 0 AND 9007199254740991),
 fired_at INTEGER CHECK(fired_at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS hook_rule_schedules_due ON hook_rule_schedules(next_run) WHERE next_run IS NOT NULL;
";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ScheduleRow {
    pub rule_id: String,
    pub next_run: Option<i64>,
    pub last_scheduled_for: Option<i64>,
    pub fired_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RuleRow {
    pub id: String,
    pub creator_account_id: String,
    /// The membership the rule belongs to; the owner's included when the Beacon knows it.
    pub creator_access_id: Option<String>,
    pub creator_owner: bool,
    pub revision: String,
    pub version: u32,
    pub disabled_at: Option<i64>,
    pub emergency_paused_at: Option<i64>,
    pub budget_exhausted_at: Option<i64>,
    pub budget_reason: Option<String>,
    pub membership_ended_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct VersionRow {
    pub rule_id: String,
    pub version: u32,
    pub definition: HookRuleDefinition,
    pub saved_by: String,
    pub source: HookRuleSource,
    pub conversation_id: Option<String>,
    /// The native provenance of the saving request (ADR-0050), never widened later.
    pub native_grant: Value,
    pub saved_at: i64,
}

impl VersionRow {
    pub(crate) fn native_authority(&self) -> bool {
        self.native_grant["nativeProvenanceUnknown"] == false
            && self.native_grant["nativeAuthorityNodes"]
                .as_array()
                .is_some_and(|nodes| !nodes.is_empty())
    }
}

/// A right the current version uses, kept to list rules and protect grants.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Use {
    pub kind: &'static str,
    pub agent_id: String,
    pub instance_id: String,
    pub name: String,
}

const COLUMNS: &str = "id,creator_account_id,creator_access_id,creator_owner,revision,version,disabled_at,emergency_paused_at,budget_exhausted_at,budget_reason,membership_ended_at,created_at,updated_at";

fn rule(row: &rusqlite::Row<'_>) -> rusqlite::Result<RuleRow> {
    Ok(RuleRow {
        id: row.get(0)?,
        creator_account_id: row.get(1)?,
        creator_access_id: row.get(2)?,
        creator_owner: row.get(3)?,
        revision: row.get(4)?,
        version: row.get(5)?,
        disabled_at: row.get(6)?,
        emergency_paused_at: row.get(7)?,
        budget_exhausted_at: row.get(8)?,
        budget_reason: row.get(9)?,
        membership_ended_at: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

fn source_key(source: HookRuleSource) -> &'static str {
    match source {
        HookRuleSource::App => "app",
        HookRuleSource::PublicMcp => "publicMcp",
        HookRuleSource::InstallationAgent => "installationAgent",
        HookRuleSource::Duplicate => "duplicate",
        HookRuleSource::Template => "template",
    }
}

fn version(row: &rusqlite::Row<'_>) -> rusqlite::Result<VersionRow> {
    let definition: String = row.get(2)?;
    let source: String = row.get(4)?;
    let native: String = row.get(6)?;
    Ok(VersionRow {
        rule_id: row.get(0)?,
        version: row.get(1)?,
        definition: columns::decode(2, &definition)?,
        saved_by: row.get(3)?,
        source: columns::decode_tag(4, source)?,
        conversation_id: row.get(5)?,
        native_grant: columns::decode(6, &native)?,
        saved_at: row.get(7)?,
    })
}

impl Db<'_> {
    pub(crate) fn hook_rule_identity_claimed(&self, id: &str) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(
               SELECT 1 FROM hook_rules WHERE id=?1
               UNION ALL
               SELECT 1 FROM hook_rule_conversations WHERE rule_id=?1
             )",
            [id],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn hook_rule(&self, id: &str) -> Result<Option<RuleRow>> {
        Ok(self
            .0
            .prepare_cached(&format!("SELECT {COLUMNS} FROM hook_rules WHERE id=?"))?
            .query_row([id], rule)
            .optional()?)
    }

    pub(crate) fn hook_rules(&self) -> Result<Vec<RuleRow>> {
        Ok(self
            .0
            .prepare_cached(&format!(
                "SELECT {COLUMNS} FROM hook_rules ORDER BY created_at,id"
            ))?
            .query_map([], rule)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn save_hook_rule(&self, row: &RuleRow) -> Result<()> {
        self.0
            .prepare_cached(&format!(
                "INSERT INTO hook_rules({COLUMNS}) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
                 ON CONFLICT(id) DO UPDATE SET creator_account_id=excluded.creator_account_id,creator_access_id=excluded.creator_access_id,creator_owner=excluded.creator_owner,revision=excluded.revision,version=excluded.version,disabled_at=excluded.disabled_at,emergency_paused_at=excluded.emergency_paused_at,budget_exhausted_at=excluded.budget_exhausted_at,budget_reason=excluded.budget_reason,membership_ended_at=excluded.membership_ended_at,created_at=excluded.created_at,updated_at=excluded.updated_at"
            ))?
            .execute(params![
                row.id,
                row.creator_account_id,
                row.creator_access_id,
                row.creator_owner,
                row.revision,
                row.version,
                row.disabled_at,
                row.emergency_paused_at,
                row.budget_exhausted_at,
                row.budget_reason,
                row.membership_ended_at,
                row.created_at,
                row.updated_at,
            ])?;
        Ok(())
    }

    pub(crate) fn delete_hook_rule(&self, id: &str) -> Result<()> {
        self.0
            .prepare_cached("DELETE FROM hook_rules WHERE id=?")?
            .execute([id])?;

        Ok(())
    }

    /// Work admitted under an earlier version still uses that version's targets.
    pub(crate) fn pending_rule_versions(&self, rule: &str) -> rusqlite::Result<Vec<u32>> {
        self.0
            .prepare_cached(
                "SELECT version FROM hook_rule_triggerings WHERE rule_id=?1 \
         AND status IN ('running','waiting','retrying') \
         UNION SELECT version FROM hook_rule_admissions WHERE rule_id=?1",
            )?
            .query_map([rule], |row| row.get::<_, u32>(0))?
            .collect()
    }

    pub(crate) fn hook_rule_version(
        &self,
        id: &str,
        number: u32,
    ) -> rusqlite::Result<Option<VersionRow>> {
        self
            .0
            .prepare_cached("SELECT rule_id,version,definition,saved_by,source,conversation_id,native_grant,saved_at FROM hook_rule_versions WHERE rule_id=? AND version=?")?
            .query_row(params![id, number], version)
            .optional()
    }

    pub(crate) fn hook_rule_versions(
        &self,
        id: &str,
        newest: u32,
    ) -> Result<(Vec<VersionRow>, Option<String>)> {
        // MCP encodes the JSON once as structured data and again as escaped text.
        // Reserve up to 3x the definition bytes plus metadata within 1 MiB.
        // Always return one complete version so execute can project a large one.
        const PAGE_BYTES: i64 = 300_000;
        const PAGE_VERSIONS: usize = 50;
        let mut statement = self.0.prepare_cached(
            "SELECT rule_id,version,definition,saved_by,source,conversation_id,native_grant,saved_at,
                    length(CAST(definition AS BLOB))
             FROM hook_rule_versions WHERE rule_id=? AND version<=? ORDER BY version DESC",
        )?;
        let mut rows = statement.query(params![id, newest])?;
        let mut versions = Vec::new();
        let mut bytes = 0;
        while let Some(row) = rows.next()? {
            bytes += row.get::<_, i64>(8)?;
            if versions.len() >= PAGE_VERSIONS || (!versions.is_empty() && bytes > PAGE_BYTES) {
                let next: u32 = row.get(1)?;
                return Ok((versions, Some(next.to_string())));
            }
            versions.push(version(row)?);
        }
        Ok((versions, None))
    }

    /// Versions are immutable: a new one never replaces an earlier number.
    pub(crate) fn insert_hook_rule_version(&self, row: &VersionRow, uses: &[Use]) -> Result<()> {
        self.0
            .prepare_cached("INSERT INTO hook_rule_versions VALUES(?1,?2,?3,?4,?5,?6,?7,?8)")?
            .execute(params![
                row.rule_id,
                row.version,
                serde_json::to_string(&row.definition)?,
                row.saved_by,
                source_key(row.source),
                row.conversation_id,
                serde_json::to_string(&row.native_grant)?,
                row.saved_at,
            ])?;
        self.0
            .prepare_cached("DELETE FROM hook_rule_uses WHERE rule_id=?")?
            .execute([&row.rule_id])?;
        for usage in uses {
            self.0
                .prepare_cached("INSERT OR IGNORE INTO hook_rule_uses VALUES(?1,?2,?3,?4,?5)")?
                .execute(params![
                    row.rule_id,
                    usage.kind,
                    usage.agent_id,
                    usage.instance_id,
                    usage.name,
                ])?;
        }
        Ok(())
    }

    /// Rules whose current version uses this agent or plugin instance.
    pub(crate) fn hook_rules_using(
        &self,
        agent: Option<&str>,
        instance: Option<&str>,
    ) -> Result<Vec<String>> {
        Ok(self
            .0
            .prepare_cached("SELECT id FROM hook_rules WHERE (?1 IS NULL OR id IN (SELECT rule_id FROM hook_rule_uses WHERE agent_id=?1 AND kind IN ('executionAgent','startedAgent'))) AND (?2 IS NULL OR id IN (SELECT rule_id FROM hook_rule_uses WHERE instance_id=?2 AND kind IN ('hook','tool'))) ORDER BY id")?
            .query_map(params![agent, instance], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Hooks and tools used on this execution agent by rules of current memberships.
    pub(crate) fn hook_rule_grant_uses(&self, agent: &str) -> Result<Vec<(String, Use)>> {
        Ok(self
            .0
            .prepare_cached("SELECT u.rule_id,u.kind,u.agent_id,u.instance_id,u.name,r.creator_account_id FROM hook_rule_uses u JOIN hook_rules r ON r.id=u.rule_id WHERE u.agent_id=? AND u.kind IN ('hook','tool') AND r.membership_ended_at IS NULL ORDER BY u.instance_id,u.kind,u.name")?
            .query_map([agent], |row| {
                let kind: String = row.get(1)?;
                Ok((
                    row.get::<_, String>(5)?,
                    Use {
                        kind: if kind == "hook" { "hook" } else { "tool" },
                        agent_id: row.get(2)?,
                        instance_id: row.get(3)?,
                        name: row.get(4)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn hook_rule_schedule(&self, rule_id: &str) -> Result<Option<ScheduleRow>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT rule_id,next_run,last_scheduled_for,fired_at FROM hook_rule_schedules WHERE rule_id=?",
            )?
            .query_row([rule_id], |row| {
                Ok(ScheduleRow {
                    rule_id: row.get(0)?,
                    next_run: row.get(1)?,
                    last_scheduled_for: row.get(2)?,
                    fired_at: row.get(3)?,
                })
            })
            .optional()?)
    }

    pub(crate) fn save_hook_rule_schedule(&self, row: &ScheduleRow) -> Result<()> {
        self.0
            .prepare_cached(
                "INSERT INTO hook_rule_schedules(rule_id,next_run,last_scheduled_for,fired_at) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(rule_id) DO UPDATE SET next_run=excluded.next_run,last_scheduled_for=excluded.last_scheduled_for,fired_at=excluded.fired_at",
            )?
            .execute(params![
                row.rule_id,
                row.next_run,
                row.last_scheduled_for,
                row.fired_at,
            ])?;
        Ok(())
    }

    pub(crate) fn delete_hook_rule_schedule(&self, rule_id: &str) -> Result<()> {
        self.0
            .prepare_cached("DELETE FROM hook_rule_schedules WHERE rule_id=?")?
            .execute([rule_id])?;
        Ok(())
    }

    pub(crate) fn due_clock_rules(&self, at: i64) -> Result<Vec<(String, i64)>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT rule_id,next_run FROM hook_rule_schedules
                 WHERE next_run<=? ORDER BY next_run,rule_id",
            )?
            .query_map([at], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }
}
