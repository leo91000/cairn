//! Live contribution grants. Legacy `plugins` profiles project full access only;
//! selected contributions and credential suppliers are independent relations.
use crate::{
    error::{Error, Result, required},
    store::Db,
};
use cairn_contracts::{
    AgentPluginGrants, PluginContributionGrant, PluginContributionKind as Kind,
    PluginGrantAccess as Access, PluginInstanceGrant, PluginInstanceId, PluginResourceRef,
};
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeMap;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS plugin_contribution_grants(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 kind TEXT NOT NULL CHECK(kind IN ('tool','command','hook','runCredentials','instructions','condition','projectSource','skillSource')),
 name TEXT NOT NULL CHECK(length(name)<=200),
 PRIMARY KEY(agent_id,instance_id,kind,name)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS plugin_contribution_instances ON plugin_contribution_grants(instance_id,agent_id);
CREATE TABLE IF NOT EXISTS plugin_grant_resources(
 agent_id TEXT NOT NULL,
 instance_id TEXT NOT NULL,
 kind TEXT NOT NULL,
 name TEXT NOT NULL,
 resource_type TEXT NOT NULL CHECK(length(resource_type) BETWEEN 1 AND 40),
 resource_id TEXT NOT NULL CHECK(length(resource_id) BETWEEN 1 AND 200),
 PRIMARY KEY(agent_id,instance_id,kind,name,resource_type,resource_id),
 FOREIGN KEY(agent_id,instance_id,kind,name) REFERENCES plugin_contribution_grants(agent_id,instance_id,kind,name) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS plugin_credential_suppliers(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 plugin_id TEXT NOT NULL REFERENCES plugin_packages(id) ON DELETE CASCADE,
 instance_id TEXT REFERENCES plugin_instances(id) ON DELETE SET NULL,
 PRIMARY KEY(agent_id,plugin_id)
) WITHOUT ROWID;
";

impl Db<'_> {
    pub fn agent_plugin_grants(&self, agent: &str) -> Result<AgentPluginGrants> {
        let profile = required(self.agent(agent)?, "Agent not found")?;
        let mut grants = BTreeMap::<String, Access>::new();
        for id in &profile.settings.plugins {
            grants.insert(id.clone(), Access::Full);
        }
        let mut statement = self.0.prepare_cached("SELECT instance_id,kind,name FROM plugin_contribution_grants WHERE agent_id=? ORDER BY instance_id,kind,name")?;
        let rows = statement.query_map([agent], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (instance, kind, name) = row?;
            let kind: Kind = serde_json::from_value(serde_json::Value::String(kind))?;
            let resources = self.0.prepare_cached("SELECT resource_type,resource_id FROM plugin_grant_resources WHERE agent_id=? AND instance_id=? AND kind=? AND name=? ORDER BY resource_type,resource_id")?.query_map(params![agent,instance,kind.key(),name], |r| Ok(PluginResourceRef {resource_type:r.get(0)?,id:r.get(1)?}))?.collect::<rusqlite::Result<Vec<_>>>()?;
            if let Access::Selected { contributions } =
                grants.entry(instance).or_insert_with(|| Access::Selected {
                    contributions: Vec::new(),
                })
            {
                contributions.push(PluginContributionGrant {
                    kind,
                    name,
                    resources,
                });
            }
        }
        let grants = grants
            .into_iter()
            .map(|(id, access)| {
                Ok(PluginInstanceGrant {
                    instance_id: PluginInstanceId(
                        uuid::Uuid::parse_str(&id)
                            .map_err(|_| Error::bad("Invalid saved instance ID."))?,
                    ),
                    access,
                })
            })
            .collect::<Result<_>>()?;
        let suppliers = self.0.prepare_cached("SELECT instance_id FROM plugin_credential_suppliers WHERE agent_id=? AND instance_id IS NOT NULL ORDER BY plugin_id")?.query_map([agent], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(AgentPluginGrants {
            agent_id: profile.id,
            revision: profile.revision,
            grants,
            run_credential_instances: suppliers
                .into_iter()
                .map(|id| {
                    uuid::Uuid::parse_str(&id)
                        .map(PluginInstanceId)
                        .map_err(|_| Error::bad("Invalid saved supplier ID."))
                })
                .collect::<Result<_>>()?,
        })
    }

    pub(crate) fn plugin_contribution(
        &self,
        agent: &str,
        instance: &str,
        kind: Kind,
        name: &str,
    ) -> Result<Option<PluginContributionGrant>> {
        let full = self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM instance_grants WHERE agent_id=? AND instance_id=?)",
            params![agent, instance],
            |r| r.get::<_, bool>(0),
        )?;
        if full {
            return Ok(Some(PluginContributionGrant {
                kind,
                name: name.into(),
                resources: Vec::new(),
            }));
        }
        let present = self.0.query_row("SELECT EXISTS(SELECT 1 FROM plugin_contribution_grants WHERE agent_id=? AND instance_id=? AND kind=? AND name=?)", params![agent,instance,kind.key(),name], |r| r.get::<_,bool>(0))?;
        if !present {
            return Ok(None);
        }
        let resources = self.0.prepare_cached("SELECT resource_type,resource_id FROM plugin_grant_resources WHERE agent_id=? AND instance_id=? AND kind=? AND name=? ORDER BY resource_type,resource_id")?.query_map(params![agent,instance,kind.key(),name], |r| Ok(PluginResourceRef {resource_type:r.get(0)?,id:r.get(1)?}))?.collect::<rusqlite::Result<_>>()?;
        Ok(Some(PluginContributionGrant {
            kind,
            name: name.into(),
            resources,
        }))
    }

    pub(crate) fn has_plugin_grant(&self, agent: &str, instance: &str) -> Result<bool> {
        Ok(self.0.query_row("SELECT EXISTS(SELECT 1 FROM instance_grants WHERE agent_id=?1 AND instance_id=?2 UNION ALL SELECT 1 FROM plugin_contribution_grants WHERE agent_id=?1 AND instance_id=?2)", params![agent,instance], |r| r.get(0))?)
    }

    pub(crate) fn plugin_credential_supplier(
        &self,
        agent: &str,
        plugin: &str,
    ) -> Result<Option<String>> {
        Ok(self.0.query_row("SELECT instance_id FROM plugin_credential_suppliers WHERE agent_id=? AND plugin_id=?", params![agent,plugin], |r| r.get(0)).optional()?.flatten())
    }

    pub(crate) fn clear_plugin_credential_suppliers(&self, plugin: &str) -> Result<()> {
        self.0.execute(
            "UPDATE plugin_credential_suppliers SET instance_id=NULL WHERE plugin_id=?",
            [plugin],
        )?;
        Ok(())
    }

    /// Profile plugin ids are a compatibility projection of full grants, not a
    /// choice to provide run credentials. Only an explicit supplier edit or the
    /// one-time legacy migration may select a credential supplier.
    pub(crate) fn sync_full_plugin_grants(&self, agent: &str, instances: &[String]) -> Result<()> {
        for instance in instances {
            self.0.execute(
                "DELETE FROM plugin_contribution_grants WHERE agent_id=? AND instance_id=?",
                params![agent, instance],
            )?;
            let connection =
                required(self.plugin_instance(instance)?, "Plugin instance not found")?;
            // Persist a tombstone even when the approved package has no credentials
            // yet, so a future package update cannot select this instance implicitly.
            // INSERT OR IGNORE also preserves a supplier chosen through the grants API.
            self.0.execute(
                "INSERT OR IGNORE INTO plugin_credential_suppliers VALUES(?,?,NULL)",
                params![agent, connection.plugin_id],
            )?;
        }
        self.clear_ungranted_suppliers(agent)
    }

    /// A newly granted full instance in the setup wizard is an explicit owner
    /// choice when no supplier remains. Ordinary profile synchronization never
    /// uses this path and continues to preserve a revoked supplier's tombstone.
    pub(crate) fn choose_setup_credential_supplier(
        &self,
        agent: &str,
        instance: &str,
    ) -> Result<()> {
        if !self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM instance_grants WHERE agent_id=? AND instance_id=?)",
            params![agent, instance],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(Error::forbidden(
                "Setup credentials require a full instance grant.",
            ));
        }
        let connection = required(self.plugin_instance(instance)?, "Plugin instance not found")?;
        if self
            .plugin_credential_supplier(agent, &connection.plugin_id)?
            .is_some()
        {
            return Ok(());
        }
        let directory = self
            .0
            .path()
            .and_then(|path| std::path::Path::new(path).parent())
            .unwrap_or(std::path::Path::new(""));
        let package = super::registry::upgrade_package(self, directory, &connection.plugin_id)?;
        if package.manifest.run_credentials.is_some() {
            self.0.execute(
                "INSERT INTO plugin_credential_suppliers VALUES(?,?,?) ON CONFLICT(agent_id,plugin_id) DO UPDATE SET instance_id=excluded.instance_id WHERE plugin_credential_suppliers.instance_id IS NULL",
                params![agent, connection.plugin_id, instance],
            )?;
        }
        Ok(())
    }

    pub(crate) fn clear_ungranted_suppliers(&self, agent: &str) -> Result<()> {
        self.0.execute("UPDATE plugin_credential_suppliers SET instance_id=NULL WHERE agent_id=? AND instance_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM instance_grants g WHERE g.agent_id=plugin_credential_suppliers.agent_id AND g.instance_id=plugin_credential_suppliers.instance_id) AND NOT EXISTS(SELECT 1 FROM plugin_contribution_grants g WHERE g.agent_id=plugin_credential_suppliers.agent_id AND g.instance_id=plugin_credential_suppliers.instance_id AND kind='runCredentials' AND name='')", [agent])?;
        Ok(())
    }
}

fn declared(manifest: &cairn_plugin_api::Manifest, grant: &PluginContributionGrant) -> bool {
    match grant.kind {
        Kind::Tool => manifest.tool(&grant.name).is_some(),
        Kind::Command => manifest.command(&grant.name).is_some(),
        Kind::Hook => manifest.hook(&grant.name).is_some(),
        Kind::Condition => manifest.conditions.iter().any(|c| c.name == grant.name),
        Kind::ProjectSource => manifest.project_source(&grant.name).is_some(),
        Kind::SkillSource => manifest.skill_source(&grant.name).is_some(),
        Kind::RunCredentials => grant.name.is_empty() && manifest.run_credentials.is_some(),
        Kind::Instructions => grant.name.is_empty() && !manifest.instructions.trim().is_empty(),
    }
}

pub(crate) fn access_covers(current: &Access, proposed: &Access) -> bool {
    match (current, proposed) {
        (Access::Full, _) => true,
        (_, Access::Full) => false,
        (
            Access::Selected {
                contributions: current,
            },
            Access::Selected {
                contributions: proposed,
            },
        ) => proposed.iter().all(|next| {
            current.iter().any(|held| {
                held.kind == next.kind
                    && held.name == next.name
                    && resources_cover(&held.resources, &next.resources)
            })
        }),
    }
}

// No resource ancestry is inferred from names or picker results. Exact references
// suffice for the synchronous ceiling; effect authorization resolves live ancestry.
fn resources_cover(current: &[PluginResourceRef], proposed: &[PluginResourceRef]) -> bool {
    current.is_empty()
        || current
            .iter()
            .map(|r| &r.resource_type)
            .collect::<std::collections::BTreeSet<_>>()
            .iter()
            .all(|kind| {
                let mut selected = proposed
                    .iter()
                    .filter(|r| &r.resource_type == *kind)
                    .peekable();
                selected.peek().is_some()
                    && selected.all(|next| {
                        current.iter().any(|held| {
                            held.resource_type == next.resource_type && held.id == next.id
                        })
                    })
            })
}

/// Rules are read in the same publication transaction.
/// An agent never reduces a grant that a rule of a current account uses on this agent,
/// whatever the rule's state. In an eligible conversation, the rules of its own person
/// are no longer protected; those of every other current account stay protected.
pub(crate) fn protect_rule_uses(
    db: &Db<'_>,
    agent: &str,
    person: Option<&str>,
    after: &cairn_contracts::ReplaceAgentPluginGrantsInput,
) -> Result<()> {
    // Rule state and budget never lift the protection; only an ended membership does.
    for usage in crate::rules::grant_uses(db, agent, person)? {
        let proposed = after
            .grants
            .iter()
            .find(|g| g.instance_id == usage.instance_id);
        let used = Access::Selected {
            contributions: vec![usage.contribution],
        };
        if proposed.is_none_or(|proposed| !access_covers(&proposed.access, &used)) {
            return Err(Error::forbidden(
                "An agent cannot reduce a grant used by another account's rule, or by any account's rule outside an eligible conversation.",
            ));
        }
    }
    Ok(())
}

pub(crate) struct RuleGrantUse {
    pub instance_id: PluginInstanceId,
    pub contribution: PluginContributionGrant,
}

struct ResourceReduction {
    instance: String,
    agent: String,
    snapshot: super::grant_authorization::Snapshot,
    held: PluginContributionGrant,
    proposed: Vec<PluginResourceRef>,
}

impl ResourceReduction {
    async fn recheck(
        &self,
        s: &crate::service::Service,
        package: &super::registry::Package,
        instance: &super::connections::Connection,
        authority: &crate::capabilities::plugin_packages::Authority,
    ) -> Result<()> {
        super::grant_authorization::resource_set_covered(
            s,
            &super::grant_authorization::ResourceAuthorization {
                package,
                instance,
                agent: &self.agent,
                snapshot: self.snapshot.clone(),
                preparation: Some(authority.clone()),
            },
            &self.held,
            &self.proposed,
        )
        .await
    }
}

pub(crate) async fn replace(
    s: &crate::service::Service,
    input: cairn_contracts::ReplaceAgentPluginGrantsInput,
    authority: crate::capabilities::plugin_packages::Authority,
    installation: bool,
    writer: crate::conversation_writers::EntryWriter,
) -> Result<AgentPluginGrants> {
    use std::collections::BTreeSet;
    let id = input.agent_id.to_string();
    if input.grants.len() > 100 || input.run_credential_instances.len() > 100 {
        return Err(Error::bad("Select at most 100 plugin instances."));
    }
    let target = id.clone();
    let before = s
        .store
        .read(move |db| db.agent_plugin_grants(&target))
        .await?;
    if before.revision != input.revision {
        return Err(Error::conflict(
            "This agent changed. Reload it before saving.",
        ));
    }
    let mut instances = BTreeSet::new();
    let mut packages = BTreeMap::new();
    for grant in &input.grants {
        if !instances.insert(grant.instance_id.to_string()) {
            return Err(Error::bad("Select each instance once."));
        }
        let instance = required(
            s.store
                .plugin_instance(&grant.instance_id.to_string())
                .await?,
            "Plugin instance not found",
        )?;
        let package = match super::registry::active(s, &instance.plugin_id).await {
            Ok(package) => Some(package),
            Err(error) => {
                let retained = before
                    .grants
                    .iter()
                    .find(|held| held.instance_id == grant.instance_id)
                    .is_some_and(|held| {
                        held.access == grant.access
                            || matches!(held.access, Access::Selected { .. })
                                && access_covers(&held.access, &grant.access)
                    });
                if !retained {
                    return Err(error);
                }
                None
            }
        };
        if package
            .as_ref()
            .is_some_and(|package| package.manifest.agent_access.is_none())
        {
            return Err(Error::bad(
                "This plugin does not grant agent contributions.",
            ));
        }
        if let Access::Selected { contributions } = &grant.access {
            if contributions.is_empty() || contributions.len() > 500 {
                return Err(Error::bad("Select between 1 and 500 contributions."));
            }
            let mut seen = BTreeSet::new();
            for contribution in contributions {
                if !seen.insert((contribution.kind, &contribution.name))
                    || package
                        .as_ref()
                        .is_some_and(|package| !declared(&package.manifest, contribution))
                    || contribution.resources.len() > 100
                {
                    return Err(Error::bad("Choose distinct declared contributions."));
                }
                if !contribution.resources.is_empty()
                    && !matches!(contribution.kind, Kind::Tool | Kind::Command | Kind::Hook)
                {
                    return Err(Error::bad(
                        "Only tools, commands and hooks accept resource restrictions.",
                    ));
                }
                let mut resources = BTreeSet::new();
                for resource in &contribution.resources {
                    if package.as_ref().is_some_and(|package| {
                        package
                            .manifest
                            .resource_type(&resource.resource_type)
                            .is_none()
                    }) || resource.id.is_empty()
                        || resource.id.len() > 200
                        || resource.id.chars().any(char::is_control)
                        || !resources.insert((&resource.resource_type, &resource.id))
                    {
                        return Err(Error::bad("Choose distinct resources of declared types."));
                    }
                }
            }
        }
        packages.insert(instance.id.clone(), (instance, package));
    }
    let mut suppliers = BTreeSet::new();
    for supplier in &input.run_credential_instances {
        let (instance, package) = packages
            .get(&supplier.to_string())
            .ok_or_else(|| Error::bad("A credential supplier needs an instance grant."))?;
        let grant = input
            .grants
            .iter()
            .find(|g| g.instance_id == *supplier)
            .unwrap();
        let permits = matches!(&grant.access, Access::Full)
            || matches!(&grant.access, Access::Selected { contributions } if contributions.iter().any(|c| c.kind == Kind::RunCredentials));
        if !permits
            || match package {
                Some(package) => package.manifest.run_credentials.is_none(),
                None => !before.run_credential_instances.contains(supplier),
            }
            || !suppliers.insert(instance.plugin_id.clone())
        {
            return Err(Error::bad(
                "Explicitly choose one authorized credential supplier per package.",
            ));
        }
    }
    // Selecting run credentials is itself the explicit supplier choice.
    for grant in &input.grants {
        if matches!(&grant.access, Access::Selected { contributions } if contributions.iter().any(|c| c.kind == Kind::RunCredentials))
            && !input.run_credential_instances.contains(&grant.instance_id)
        {
            return Err(Error::bad(
                "Choose the supplying instance for run credentials.",
            ));
        }
    }
    let may_expand = input
        .run_credential_instances
        .iter()
        .any(|id| !before.run_credential_instances.contains(id))
        || input.grants.iter().any(|next| {
            !before.grants.iter().any(|held| {
                held.instance_id == next.instance_id && access_covers(&held.access, &next.access)
            })
        });
    let administrating = installation
        && (crate::agent_administration::requested(s, authority.bearer.as_deref()).await?
            || may_expand
                && crate::agent_administration::can_grant_plugins(
                    s,
                    authority.bearer.as_deref(),
                    &input,
                )
                .await?);
    let writer = if administrating {
        crate::conversation_writers::EntryWriter::AdministeringAgent
    } else {
        writer
    };
    let reduce_only = installation && !administrating;
    let mut reduction_snapshots = Vec::new();
    let mut resource_reductions = Vec::new();
    if reduce_only {
        if input
            .run_credential_instances
            .iter()
            .any(|id| !before.run_credential_instances.contains(id))
        {
            return Err(Error::forbidden(
                "Installation agents cannot choose another credential supplier.",
            ));
        }
        for next in &input.grants {
            let held = before
                .grants
                .iter()
                .find(|held| held.instance_id == next.instance_id)
                .ok_or_else(|| {
                    Error::forbidden("Installation agents cannot grant another instance.")
                })?;
            if access_covers(&held.access, &next.access) {
                continue;
            }
            let (
                Access::Selected {
                    contributions: current,
                },
                Access::Selected {
                    contributions: proposed,
                },
            ) = (&held.access, &next.access)
            else {
                return Err(Error::forbidden(
                    "Installation agents cannot widen plugin access.",
                ));
            };
            let bearer = authority
                .bearer
                .as_deref()
                .ok_or_else(|| Error::forbidden("A calling execution is required."))?;
            let caller = crate::installation_mcp::authorize(s, bearer).await?;
            let caller_agent = crate::validation::text(&caller["snapshot"]["agent"], "id");
            let (instance, package) = &packages[&next.instance_id.to_string()];
            let package = package.as_ref().ok_or_else(|| {
                Error::conflict("Activate this package before comparing resource ancestry.")
            })?;
            let snapshot = super::grant_authorization::Snapshot::capture_installation(
                s,
                caller_agent,
                bearer,
                package,
            )
            .await?;
            for next in proposed {
                let held = current
                    .iter()
                    .find(|held| held.kind == next.kind && held.name == next.name)
                    .ok_or_else(|| {
                        Error::forbidden("Installation agents cannot add a contribution.")
                    })?;
                let reduction = ResourceReduction {
                    instance: instance.id.clone(),
                    agent: caller_agent.to_owned(),
                    snapshot: snapshot.clone(),
                    held: held.clone(),
                    proposed: next.resources.clone(),
                };
                reduction.recheck(s, package, instance, &authority).await?;
                resource_reductions.push(reduction);
            }
            reduction_snapshots.push(snapshot);
        }
    }
    authority.recheck(s).await?;
    // The person of an eligible conversation, observed before publication is held.
    let bearer = authority.bearer.clone();
    let authors = match &bearer {
        Some(_) if installation => Some(s.memberships.authors.lock().await),
        _ => None,
    };
    let eligibility = match &authors {
        Some(_) => Some(crate::conversation_writers::Eligibility::observe(s).await?),
        None => None,
    };
    let _publication = s.plugins.package_publication.lock().await;
    for (_, package) in packages.values() {
        let Some(package) = package else {
            continue;
        };
        if super::registry::active(s, &package.manifest.id)
            .await?
            .digest
            != package.digest
        {
            return Err(Error::conflict(
                "The plugin package changed. Retry the grant change.",
            ));
        }
    }
    authority.recheck(s).await?;
    if administrating && let Some(observed) = &eligibility {
        observed.recheck_owner(s).await?;
    }
    // External ancestry may change while publication waits without changing a
    // local revision. A reduction must still fit under the previous roots now.
    for reduction in &resource_reductions {
        let (instance, package) = &packages[&reduction.instance];
        let package = package.as_ref().ok_or_else(|| {
            Error::conflict("Activate this package before comparing resource ancestry.")
        })?;
        reduction.recheck(s, package, instance, &authority).await?;
    }
    s.store
        .transaction(move |db| {
            authority.authorize(db)?;
            let plugin_instruction_digests =
                crate::conversation_writers::plugin_instruction_digests(db)?;
            let before = db.agent_plugin_grants(&id)?;

            if before.revision != input.revision {
                return Err(Error::conflict("This agent changed. Reload it before saving."));
            }

            for (instance, package) in packages.values() {
                super::connections::check_revision(db, instance)?;
                if administrating && (!instance.enabled || package.is_none()) {
                    return Err(Error::forbidden("Only active plugin instances can be granted by an agent administrator."));
                }
            }

            let mut agent = required(db.agent(&id)?, "Agent not found")?;
            if let Some(bearer) = &bearer {
                crate::agent_administration::check_parents(db, bearer)?;
            }
            let administrator = if administrating {
                let caller = crate::agent_administration::Administrator::load(
                    db, bearer.as_deref().ok_or_else(|| Error::forbidden("Missing execution."))?,
                    eligibility.as_ref().ok_or_else(|| Error::forbidden("Missing conversation."))?,
                )?;
                caller.check_target(db, &agent)?;
                Some(caller)
            } else {
                None
            };
            if installation {
                for snapshot in &reduction_snapshots {
                    snapshot.authorize(db)?;
                }
                // Any doubt about the conversation keeps every account's rules protected.
                let person = match (&eligibility, bearer.as_deref()) {
                    (Some(eligibility), Some(bearer)) => eligibility.check(db, bearer).ok().map(|eligible| eligible.account),
                    _ => None,
                };
                protect_rule_uses(db, &id, person.as_deref(), &input)?;
            }

            agent.settings.plugins = input.grants.iter()
                .filter(|grant| matches!(grant.access, Access::Full))
                .map(|grant| grant.instance_id.to_string()).collect();
            agent.revision = crate::config::id();
            db.save_agent(&agent)?;

            db.0.execute("DELETE FROM plugin_contribution_grants WHERE agent_id=?", [&id])?;
            for grant in &input.grants {
                if let Access::Selected { contributions } = &grant.access {
                    let instance = grant.instance_id.to_string();
                    for contribution in contributions {
                        db.0.execute(
                            "INSERT INTO plugin_contribution_grants VALUES(?,?,?,?)",
                            params![id, instance, contribution.kind.key(), contribution.name],
                        )?;
                        for resource in &contribution.resources {
                            db.0.execute(
                                "INSERT INTO plugin_grant_resources VALUES(?,?,?,?,?,?)",
                                params![
                                    id, instance, contribution.kind.key(), contribution.name,
                                    resource.resource_type, resource.id,
                                ],
                            )?;
                        }
                    }
                }
            }

            crate::conversation_writers::record_plugin_instruction_changes(
                db,
                &plugin_instruction_digests,
                &writer,
            )?;

            db.0.execute("UPDATE plugin_credential_suppliers SET instance_id=NULL WHERE agent_id=?", [&id])?;
            for grant in &input.grants {
                let (instance, _) = &packages[&grant.instance_id.to_string()];
                db.0.execute(
                    "INSERT OR IGNORE INTO plugin_credential_suppliers VALUES(?,?,NULL)",
                    params![id, instance.plugin_id],
                )?;
            }
            for supplier in &input.run_credential_instances {
                let (instance, _) = &packages[&supplier.to_string()];
                db.0.execute(
                    "INSERT INTO plugin_credential_suppliers VALUES(?,?,?) ON CONFLICT(agent_id,plugin_id) DO UPDATE SET instance_id=excluded.instance_id",
                    params![id, instance.plugin_id, instance.id],
                )?;
            }

            if let Some(caller) = administrator {
                caller.check_target(db, &agent)?;
            }
            db.audit("agent.plugin_grants.changed", &serde_json::json!({ "agentId": id }))?;
            db.agent_plugin_grants(&id)
        })
        .await
}

/// Local half of delegated authorization. Resource ancestry needs asynchronous
/// host resolution; callers must also run `check_coverage` before acting.
pub(crate) fn contribution_ceiling_in(db: &Db<'_>, requester: &str, target: &str) -> Result<bool> {
    if requester == target {
        return Ok(true);
    }
    let current = db.agent_plugin_grants(requester)?;
    let proposed = db.agent_plugin_grants(target)?;
    Ok(proposed.grants.iter().all(|next| {
        current.grants.iter().any(|held| {
            if held.instance_id != next.instance_id {
                return false;
            }
            match (&held.access, &next.access) {
                (Access::Full, _) => true,
                (_, Access::Full) => false,
                (
                    Access::Selected {
                        contributions: current,
                    },
                    Access::Selected {
                        contributions: proposed,
                    },
                ) => proposed.iter().all(|next| {
                    current.iter().any(|held| {
                        held.kind == next.kind
                            && held.name == next.name
                            && (held.resources.is_empty() || !next.resources.is_empty())
                    })
                }),
            }
        })
    }) && proposed
        .run_credential_instances
        .iter()
        .all(|id| current.run_credential_instances.contains(id)))
}

/// The local identities behind a resolved semantic ceiling. Retain this proof
/// through every suspension and recheck it in the effect/publication transaction.
#[derive(Clone)]
pub(crate) struct Coverage {
    profiles: [(String, String); 2],
    resolved: Vec<(
        super::connections::Connection,
        super::grant_authorization::Snapshot,
    )>,
}

impl Coverage {
    pub(crate) fn authorize(&self, db: &Db<'_>) -> Result<()> {
        for (agent, revision) in &self.profiles {
            if required(db.agent(agent)?, "Agent not found")?.revision != *revision {
                return Err(
                    Error::conflict("Plugin grants changed during coverage resolution.")
                        .with_stale_agent_revision(),
                );
            }
        }
        for (instance, snapshot) in &self.resolved {
            super::connections::check_revision(db, instance)?;
            snapshot.authorize(db)?;
        }
        Ok(())
    }
}

/// Resolve selected resource roots afresh, retaining the profile, instance and
/// package identities that make that ancestry authoritative.
pub(crate) fn check_coverage_authorized<'a>(
    s: &'a crate::service::Service,
    requester: &'a str,
    target: &'a str,
    authority: Option<crate::capabilities::plugin_packages::Authority>,
) -> futures_util::future::BoxFuture<'a, Result<Coverage>> {
    // Resource resolution itself checks live authorization. Erase the future
    // at this boundary to keep that cycle out of the caller's future type.
    Box::pin(async move {
        tokio::time::timeout(
            std::time::Duration::from_secs(40),
            check_coverage_inner(s, requester, target, authority),
        )
        .await
        .map_err(|_| Error::unavailable("Resource coverage could not be resolved in time."))?
    })
}

async fn check_coverage_inner(
    s: &crate::service::Service,
    requester: &str,
    target: &str,
    authority: Option<crate::capabilities::plugin_packages::Authority>,
) -> Result<Coverage> {
    if let Some(authority) = &authority {
        authority.recheck(s).await?;
    }
    let (requester, target) = (requester.to_owned(), target.to_owned());
    let (left, right) = (requester.clone(), target.clone());
    let (current, proposed) = s
        .store
        .read(move |db| {
            if !contribution_ceiling_in(db, &left, &right)? {
                return Err(Error::forbidden(
                    "The requesting agent does not cover the delegated plugin contributions.",
                ));
            }
            Ok((
                db.agent_plugin_grants(&left)?,
                db.agent_plugin_grants(&right)?,
            ))
        })
        .await?;
    let (left, right) = (requester.clone(), target.clone());
    let expected = (current.revision.clone(), proposed.revision.clone());
    let mut authority = Some(authority.unwrap_or_default().with_guard(move |db| {
        if required(db.agent(&left)?, "Requesting agent not found")?.revision != expected.0
            || required(db.agent(&right)?, "Agent not found")?.revision != expected.1
        {
            return Err(Error::forbidden(
                "Plugin grants changed during resource coverage resolution.",
            )
            .with_stale_agent_revision());
        }
        Ok(())
    }));
    let mut resolved = Vec::new();
    if requester != target {
        for next in &proposed.grants {
            let held = current
                .grants
                .iter()
                .find(|held| held.instance_id == next.instance_id)
                .ok_or_else(|| Error::forbidden("Plugin instance not covered."))?;
            if let (
                Access::Selected {
                    contributions: current,
                },
                Access::Selected {
                    contributions: proposed,
                },
            ) = (&held.access, &next.access)
            {
                let instance = required(
                    s.store
                        .plugin_instance(&next.instance_id.to_string())
                        .await?,
                    "Plugin instance not found",
                )?;
                let package = super::registry::active(s, &instance.plugin_id).await?;
                let (reader, snapshot) = if let Some(bearer) = authority
                    .as_ref()
                    .and_then(|authority| authority.bearer.as_deref())
                {
                    let caller = crate::installation_mcp::authorize(s, bearer).await?;
                    let agent =
                        crate::validation::text(&caller["snapshot"]["agent"], "id").to_owned();
                    let snapshot = super::grant_authorization::Snapshot::capture_installation(
                        s, &agent, bearer, &package,
                    )
                    .await?;
                    (agent, snapshot)
                } else {
                    let snapshot = super::grant_authorization::Snapshot::capture(
                        s, &requester, None, &package,
                    )
                    .await?;
                    (requester.clone(), snapshot)
                };
                let expected = (instance.clone(), snapshot.clone());
                authority = Some(authority.take().unwrap_or_default().with_guard(move |db| {
                    super::connections::check_revision(db, &expected.0)?;
                    expected.1.authorize(db)
                }));
                resolved.push((instance.clone(), snapshot.clone()));
                for next in proposed {
                    let held = current
                        .iter()
                        .find(|held| held.kind == next.kind && held.name == next.name)
                        .ok_or_else(|| Error::forbidden("Plugin contribution not covered."))?;
                    super::grant_authorization::resource_set_covered(
                        s,
                        &super::grant_authorization::ResourceAuthorization {
                            package: &package,
                            instance: &instance,
                            agent: &reader,
                            snapshot: snapshot.clone(),
                            preparation: authority.clone(),
                        },
                        held,
                        &next.resources,
                    )
                    .await?;
                }
            }
        }
    }
    let coverage = Coverage {
        profiles: [(requester, current.revision), (target, proposed.revision)],
        resolved,
    };
    if let Some(authority) = &authority {
        authority.recheck(s).await?;
    }
    let expected = coverage.clone();
    s.store.read(move |db| expected.authorize(db)).await?;
    Ok(coverage)
}

#[cfg(test)]
#[path = "grants_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "grants_reduction_tests.rs"]
mod reduction_tests;
