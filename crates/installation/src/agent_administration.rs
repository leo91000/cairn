//! A bounded exception for installation executions, never a transport-level owner role.
use crate::{
    agent_grants::{covers, selection_covers},
    conversation_writers::Eligibility,
    error::{Error, Result, required},
    installation_mcp,
    service::Service,
    store::Db,
    validation::text,
};
use cairn_contracts::{Agent, AgentPluginGrants, AgentSettings};
use serde_json::Value;

// This restriction follows every directing input, including mixed-origin VMs
// that retain only one native parent. New chats record it before their first save.
pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS administrator_directed_chats(
 chat_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS administrator_instruction_digests(
 agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED,
 digest TEXT NOT NULL CHECK(length(digest)=64),
 PRIMARY KEY(agent_id,digest)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS administrator_skill_revisions(
 root TEXT NOT NULL,
 name TEXT NOT NULL,
 revision TEXT NOT NULL,
 PRIMARY KEY(root,name,revision)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS administrator_stdio_revisions(
 digest TEXT NOT NULL REFERENCES mcp_chat_grants(digest) ON DELETE CASCADE,
 server_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,
 revision INTEGER NOT NULL CHECK(revision>=0),
 PRIMARY KEY(digest,server_id)
) WITHOUT ROWID;
";

fn directed(db: &Db<'_>, chat: &str) -> Result<bool> {
    Ok(db
        .0
        .prepare_cached("SELECT 1 FROM administrator_directed_chats WHERE chat_id=?")?
        .exists([chat])?)
}

pub(crate) fn from_administrator(db: &Db<'_>, chat: &str) -> Result<bool> {
    if directed(db, chat)? {
        return Ok(true);
    }
    Ok(db.0.prepare_cached(
        "SELECT 1 FROM conversation_snapshots WHERE chat_id=? AND json_extract(snapshot,'$.agent.access.agentAdministration')=1",
    )?.exists([chat])?)
}

pub(crate) fn record_direction(
    db: &Db<'_>,
    chat: &str,
    source: &crate::native::policy::Origin,
) -> Result<()> {
    use crate::native::policy::Origin;
    let restricted = match source {
        Origin::Run(parent) | Origin::DelegatedTask(parent) if parent != chat => {
            from_administrator(db, parent)?
        }
        Origin::Stored(grant) => grant["administratorDirected"] == true,
        _ => false,
    };
    if restricted {
        mark_directed(db, chat)?;
    }
    Ok(())
}

pub(crate) fn inherit_history(db: &Db<'_>, source: &str, target: &str) -> Result<()> {
    if directed(db, source)? {
        mark_directed(db, target)?;
    }
    Ok(())
}

pub(crate) fn mark_directed(db: &Db<'_>, chat: &str) -> Result<()> {
    db.0.execute(
        "INSERT OR IGNORE INTO administrator_directed_chats VALUES(?)",
        [chat],
    )?;
    Ok(())
}

pub(crate) async fn requested(s: &Service, bearer: Option<&str>) -> Result<bool> {
    let Some(bearer) = bearer else {
        return Ok(false);
    };
    let run = installation_mcp::authorize(s, bearer).await?;
    Ok(run["snapshot"]["agent"]["access"]["agentAdministration"] == true)
}

/// A different resource ID can still be a reduction, for example a thread
/// inside a granted channel. Use the grant path only when the caller can
/// administer both sides. Otherwise let the plugin prove live ancestry.
/// The publication transaction independently rechecks every grant.
pub(crate) async fn can_grant_plugins(
    s: &Service,
    bearer: Option<&str>,
    input: &cairn_contracts::ReplaceAgentPluginGrantsInput,
) -> Result<bool> {
    let Some(token) = bearer.map(str::to_owned) else {
        return Ok(false);
    };
    let _authors = s.memberships.authors.lock().await;
    let eligibility = Eligibility::observe(s).await?;
    let input = input.clone();
    s.store
        .read(move |db| {
            let target = required(db.agent(&input.agent_id.to_string())?, "Agent not found")?;
            let check = Administrator::load(db, &token, &eligibility).and_then(|caller| {
                caller.check_target(db, &target)?;
                caller.check_plugins(&input.grants, &input.run_credential_instances)
            });
            match check {
                Ok(()) => Ok(true),
                Err(error) if error.status == 403 => Ok(false),
                Err(error) => Err(error),
            }
        })
        .await
}

/// Keep ordinary edits and reductions available without owner provenance.
/// The publication transaction repeats this test against the revision it writes.
pub(crate) fn expands(current: Option<&Agent>, next: &AgentSettings) -> bool {
    let before = current.map(|agent| &agent.settings);
    let mut ceiling = before.map_or_else(
        || cairn_contracts::AccessPolicy {
            projects: Some(Vec::new()),
            skills: Some(Vec::new()),
            mcps: Some(Vec::new()),
            nodes: Some(Vec::new()),
            ..Default::default()
        },
        |settings| settings.access.clone(),
    );
    let access = &next.access;
    ceiling
        .mcp_tools
        .retain(|id, _| access.mcps.as_ref().is_none_or(|ids| ids.contains(id)));
    !covers(&ceiling, access)
        || !selection_covers(ceiling.nodes.as_deref(), access.nodes.as_deref())
        || access.backend == "native" && before.is_none_or(|old| old.access.backend != "native")
        || next
            .plugins
            .iter()
            .any(|id| before.is_none_or(|old| !old.plugins.contains(id)))
        || next
            .exclusive_nodes
            .iter()
            .any(|id| before.is_none_or(|old| !old.exclusive_nodes.contains(id)))
}

fn denied() -> Error {
    Error::forbidden(
        "Agent administration requires a direct conversation written only by the owner and an unshared target within the calling agent's permissions.",
    )
}

/// An administrator cannot escape its restrictions by asking an ordinary
/// installation agent to edit a profile. Follow both kinds of directing edge
/// at publication, including mixed task and installation lineages.
pub(crate) fn check_parents(db: &Db<'_>, bearer: &str) -> Result<()> {
    let run = installation_mcp::authorize_in(db, bearer)?;
    let mut chat = text(&run, "chatId").to_owned();
    let mut seen = std::collections::HashSet::new();
    loop {
        if !seen.insert(chat.clone()) || directed(db, &chat)? {
            return Err(denied());
        }
        let directing = db.native_parent_run(&chat)?.map(|edge| edge.chat_id);
        let requester = db.lineage(&chat)?.map(|edge| edge.chat_id);
        if directing.is_some() && requester.is_some() && directing != requester {
            return Err(denied());
        }
        let Some(parent) = directing.or(requester) else {
            return Ok(());
        };
        // An ordinary VM can outlive a retired director. A restriction
        // written on the child survives even a complete parent purge.
        if from_administrator(db, &parent)? {
            return Err(denied());
        }
        let Some(run) = db.run(&parent)? else {
            return Ok(());
        };
        if db
            .agent(text(&run["snapshot"]["agent"], "id"))?
            .is_some_and(|profile| profile.settings.access.agent_administration == Some(true))
        {
            return Err(denied());
        }
        chat = parent;
    }
}

/// Reconstruct the principal from the execution grant at publication, after any
/// package, membership or node waits. The placed snapshot can be narrower than
/// today's profile. Live plugin grants and node reviews are checked separately.
pub(crate) struct Administrator {
    run: Value,
    current: Agent,
    frozen: AgentSettings,
    plugins: AgentPluginGrants,
    grant_digest: String,
    owner: String,
}

impl Administrator {
    pub(crate) fn load(db: &Db<'_>, bearer: &str, eligibility: &Eligibility) -> Result<Self> {
        let run = installation_mcp::authorize_in(db, bearer)?;
        let snapshot = &run["snapshot"]["agent"];
        let id = text(snapshot, "id");
        let current = required(db.agent(id)?, "Calling agent no longer exists.")?;
        let frozen = serde_json::from_value::<Agent>(snapshot.clone())?.settings;
        let person = eligibility.check(db, bearer).map_err(|_| denied())?;
        // Installation access was checked against both policies by authorize_in.
        // Never switch an in-flight turn between ordinary and native review modes.
        if current.settings.access.agent_administration != frozen.access.agent_administration
            || !run["nativeParentChatId"].is_null()
            || !person.owner
        {
            return Err(denied());
        }
        let plugins = db.agent_plugin_grants(id)?;
        Ok(Self {
            run,
            current,
            frozen,
            plugins,
            owner: person.account,
            grant_digest: crate::mcps::grant_key(bearer),
        })
    }

    pub(crate) fn check_target(&self, db: &Db<'_>, target: &Agent) -> Result<()> {
        self.check_identity(db, &target.id.to_string(), Some(&self.owner))?;
        self.check_settings(db, &target.settings, &[])?;
        let grants = db.agent_plugin_grants(&target.id.to_string())?;
        self.check_plugins(&grants.grants, &grants.run_credential_instances)
    }

    pub(crate) fn check_identity(
        &self,
        db: &Db<'_>,
        id: &str,
        rule_owner: Option<&str>,
    ) -> Result<()> {
        // Browser sessions are per identity. Even an administrator with its
        // own browser must not redirect an authenticated profile.
        let has_session = db.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_browser_profiles WHERE agent_id=?)",
            [id],
            |row| row.get::<_, bool>(0),
        )?;
        if self.current.id.to_string() == id
            || has_session
            || !db.agent_accounts(id)?.is_empty()
            || db
                .plugin_instances()?
                .iter()
                .any(|instance| instance.agent_id == id)
            || !crate::rules::other_agent_audience_names(db, id, rule_owner)?.is_empty()
        {
            return Err(denied());
        }
        for chat in db
            .conversations()?
            .iter()
            .filter(|chat| chat.agent_id == id)
        {
            // Member input can outlive access. A turn that has already
            // received it could use new plugin or exclusive grants immediately.
            let executing = db
                .run_state(&chat.id)?
                .is_some_and(|run| run.status.is_active() || run.recovery_pending);
            if executing
                || crate::worker::control::pending_continuation(db, &chat.id)?
                || db.has_open_questions(&chat.id)?
                || chat.requested_by.is_some()
                || chat.wakeup.is_some()
                || db.has_pending_messages(&chat.id)?
                || crate::chats::followups::has_scheduled(db, &chat.id)?
                || !crate::agent_access::chat_members(db, chat)?.is_empty()
            {
                return Err(denied());
            }
        }
        Ok(())
    }

    fn check_plugins(
        &self,
        grants: &[cairn_contracts::PluginInstanceGrant],
        suppliers: &[cairn_contracts::PluginInstanceId],
    ) -> Result<()> {
        if grants.iter().any(|grant| {
            !self.plugins.grants.iter().any(|held| {
                held.instance_id == grant.instance_id
                    && crate::plugins::grants::access_covers(&held.access, &grant.access)
            })
        }) || suppliers
            .iter()
            .any(|supplier| !self.plugins.run_credential_instances.contains(supplier))
        {
            return Err(denied());
        }
        Ok(())
    }

    fn check_mcps(&self, db: &Db<'_>, access: &cairn_contracts::AccessPolicy) -> Result<()> {
        if access.mcps.as_ref().is_some_and(Vec::is_empty) {
            return Ok(());
        }
        let grant = db.mcp_run_grant(&self.grant_digest)?.ok_or_else(denied)?;
        for server in db.mcp_servers()? {
            if access
                .mcps
                .as_ref()
                .is_some_and(|ids| !ids.contains(&server.id))
            {
                continue;
            }
            if !server.enabled {
                return Err(denied());
            }
            let tools = access.mcp_tools.get(&server.id);
            if server.is_http() {
                let held = grant.servers.get(&server.id).ok_or_else(denied)?;
                if held.revision != server.revision
                    || tools.is_some_and(|tools| tools.iter().any(|name| !held.allows(name)))
                {
                    return Err(denied());
                }
            } else {
                let revision = i64::try_from(server.revision).map_err(Error::internal)?;
                let issued = db.0.prepare_cached(
                    "SELECT 1 FROM administrator_stdio_revisions WHERE digest=? AND server_id=? AND revision=?",
                )?.exists(rusqlite::params![self.grant_digest, server.id, revision])?;
                if !issued
                    || tools.is_some_and(|tools| {
                        !selection_covers(server.enabled_tools.as_deref(), Some(tools))
                    })
                {
                    return Err(denied());
                }
            }
        }
        Ok(())
    }

    pub(crate) fn check_settings(
        &self,
        db: &Db<'_>,
        settings: &AgentSettings,
        reviews: &[String],
    ) -> Result<()> {
        let access = &settings.access;
        if access.agent_administration == Some(true)
            || !within(&self.current.settings, settings)
            || !within(&self.frozen, settings)
            || settings
                .plugins
                .iter()
                .any(|id| !self.current.settings.plugins.contains(id))
            || settings
                .exclusive_nodes
                .iter()
                .any(|id| !self.current.settings.exclusive_nodes.contains(id))
        {
            return Err(denied());
        }
        self.check_mcps(db, access)?;
        for instance in &settings.plugins {
            if !db
                .plugin_instance(instance)?
                .is_some_and(|instance| instance.enabled)
            {
                return Err(denied());
            }
        }
        if access.backend == "firecracker" {
            return if reviews.is_empty() {
                Ok(())
            } else {
                Err(denied())
            };
        }

        // A wildcard is not a review of future native machines. Only an
        // explicitly selected, currently applied generation can be passed on.
        let nodes = access.nodes.as_ref().ok_or_else(denied)?;
        let mut administrative = Vec::new();
        for id in nodes {
            if id == crate::nodes::LOCAL_NODE_ID {
                continue;
            }
            let node = required(db.node_boundary(id)?, "Node not found")?;
            if !crate::native::policy::node_native(&node) {
                continue;
            }
            if !crate::native::policy::allows(db, &self.run, &node)? {
                return Err(denied());
            }
            if crate::nodes::native_mode::administrator(&node) {
                administrative.push(id);
            }
        }
        if reviews.iter().any(|id| !administrative.contains(&id)) {
            return Err(denied());
        }
        Ok(())
    }
}

fn within(held: &AgentSettings, proposed: &AgentSettings) -> bool {
    let mut ceiling = held.access.clone();
    let access = &proposed.access;
    // Dropping an MCP also drops its tool selection. An omitted selection
    // on a retained MCP would instead authorize every tool, including future ones.
    ceiling
        .mcp_tools
        .retain(|id, _| access.mcps.as_ref().is_none_or(|ids| ids.contains(id)));
    covers(&ceiling, access) && selection_covers(ceiling.nodes.as_deref(), access.nodes.as_deref())
}

/// Alternate management writes can replace instructions, move conversations
/// or remove the profile (and hence its owner-only grants). Guard the typed
/// destination identities, including both sides of a merge, at publication.
pub(crate) async fn guard_edit(
    s: &Service,
    authorization: crate::authorization::Authorization,
    bearer: Option<String>,
    targets: Vec<cairn_contracts::AgentId>,
) -> Result<crate::authorization::Authorization> {
    let mut authorization = authorization;
    let eligibility = if requested(s, bearer.as_deref()).await? {
        let _authors = s.memberships.authors.lock().await;
        let observed = std::sync::Arc::new(Eligibility::observe(s).await?);
        let expected = observed.clone();
        authorization = authorization.with_live_recheck(move |service| {
            let expected = expected.clone();
            Box::pin(async move { expected.recheck_owner(service).await })
        })?;
        Some(observed)
    } else {
        None
    };
    Ok(authorization.with_guard(move |db| {
        if let Some(bearer) = &bearer {
            check_parents(db, bearer)?;
        }
        let admin = match (&bearer, &eligibility) {
            (Some(token), Some(observed)) => Some(Administrator::load(db, token, observed)?),
            _ => None,
        };
        // An installation-wide coding configuration can affect every profile.
        let profiles = if targets.is_empty() {
            db.agents()?
        } else {
            targets
                .iter()
                .map(|id| required(db.agent(&id.to_string())?, "Agent not found"))
                .collect::<Result<Vec<_>>>()?
        };
        for profile in profiles {
            if profile.settings.access.agent_administration == Some(true) {
                return Err(Error::forbidden(
                    "Only the owner can change an agent administrator.",
                ));
            }
            if let Some(admin) = &admin {
                admin.check_target(db, &profile)?;
            }
        }
        Ok(())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use crate::{agent_fixture::AgentFixture, config::id, plugin_grant_fixture};

    async fn manager_bearer(f: &plugin_grant_fixture::Fixture, plugins: Value) -> String {
        let s = &f.s;
        let manager = s
            .agent_fixture(
                json!({
                    "name": "Manager",
                    "access": { "installation": true, "agentAdministration": true },
                    "plugins": plugins,
                }),
                None,
            )
            .await
            .unwrap();
        crate::native::policy::CALLER
            .scope(Some("fixture-owner".into()), async {
                let chat = s
                    .chat_create(json!({"agentId": manager["id"]}))
                    .await
                    .unwrap();
                let chat = text(&chat, "id");
                s.chat_send(chat, json!({"id": id(), "text": "Configure an agent."}))
                    .await
                    .unwrap();
                plugin_grant_fixture::running_conversation(s, chat).await
            })
            .await
    }

    #[tokio::test]
    async fn a_profile_cannot_grant_an_instance_changed_while_waiting_for_publication() {
        let f = plugin_grant_fixture::Fixture::new().await;
        let bearer = manager_bearer(&f, json!([f.instance])).await;
        let live = installation_mcp::management_authorization(&f.s, Some(&bearer))
            .await
            .unwrap();
        let publication = f.s.plugins.package_publication.lock().await;
        let service = f.s.clone();
        let target = id();
        let input = serde_json::from_value(json!({
            "creationId": target,
            "settings": {
                "name": "Private",
                "access": { "mcpTools": {} },
                "plugins": [f.instance],
                "exclusiveNodes": [],
            },
            "review": {},
        }))
        .unwrap();
        let save = tokio::spawn(async move {
            service
                .save_profile_live(
                    crate::agents::SaveProfile::Create(input),
                    crate::service::AgentEditor::Installation,
                    crate::conversation_writers::EntryWriter::Agent,
                    live,
                )
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while f.s.memberships.authors.try_lock().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        f.marker("changed").await;
        drop(publication);
        let error = save.await.unwrap().unwrap_err();
        assert_eq!(error.status, 409, "{error}");
        assert!(f.s.store.agent(&target).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn detachment_during_a_human_grant_prevents_publication() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let f = plugin_grant_fixture::Fixture::new().await;
        let target = id();
        let input = serde_json::from_value(json!({
            "creationId": target,
            "settings": {
                "name": "Manager",
                "access": { "mcpTools": {}, "installation": true, "agentAdministration": true },
                "plugins": [],
                "exclusiveNodes": [],
            },
            "review": {},
        }))
        .unwrap();
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let signal = entered.clone();
        let resume = release.clone();
        let checks = AtomicUsize::new(0);
        let live = crate::capabilities::plugin_packages::Authority::default().with_recheck_guard(
            move |_| {
                let pause = checks.fetch_add(1, Ordering::SeqCst) == 1;
                let signal = signal.clone();
                let resume = resume.clone();
                Box::pin(async move {
                    if pause {
                        signal.notify_one();
                        resume.notified().await;
                    }
                    Ok(())
                })
            },
        );
        let authorization = crate::authorization::Authorization::live(&f.s, live);
        let service = f.s.clone();
        let save = tokio::spawn(async move {
            service
                .save_profile_live(
                    crate::agents::SaveProfile::Create(input),
                    crate::service::AgentEditor::Owner,
                    crate::conversation_writers::EntryWriter::Person("fixture-owner".into()),
                    authorization,
                )
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), entered.notified())
            .await
            .unwrap();
        tokio::fs::remove_file(f.s.config.data_dir.join("installation-relay/identity.json"))
            .await
            .unwrap();
        release.notify_one();
        assert_eq!(save.await.unwrap().unwrap_err().status, 403);
        assert!(f.s.store.agent(&target).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn detachment_while_merge_waits_for_the_worker_revokes_the_edit() {
        let f = plugin_grant_fixture::Fixture::new().await;
        let s = &f.s;
        let source = s
            .agent_fixture(json!({"name":"Source"}), None)
            .await
            .unwrap();
        let target = s
            .agent_fixture(json!({"name":"Target"}), None)
            .await
            .unwrap();
        let command = cairn_contracts::MergeAgentsInput {
            source_id: serde_json::from_value(source["id"].clone()).unwrap(),
            target_id: serde_json::from_value(target["id"].clone()).unwrap(),
            confirm: true,
        };
        let bearer = manager_bearer(&f, json!([])).await;
        let live = installation_mcp::management_authorization(s, Some(&bearer))
            .await
            .unwrap();
        let guarded = guard_edit(
            s,
            live,
            Some(bearer),
            vec![command.source_id, command.target_id],
        )
        .await
        .unwrap();
        guarded.recheck().await.unwrap();

        let worker = s.worker.active.lock().await;
        let service = s.clone();
        let merge = tokio::spawn(async move {
            service
                .memberships
                .merge_agents_live(&service, command, guarded, None)
                .await
        });
        // The merge holds the author lock when it waits for worker admission.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while s.memberships.authors.try_lock().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        tokio::fs::remove_file(s.config.data_dir.join("installation-relay/identity.json"))
            .await
            .unwrap();
        drop(worker);

        let error = merge.await.unwrap().unwrap_err();
        assert_eq!(error.status, 403);
        assert!(s.store.agent(text(&source, "id")).await.unwrap().is_some());
    }

    #[test]
    fn omitted_tool_filters_widen_retained_connections_but_not_removed_ones() {
        let held: AgentSettings = serde_json::from_value(json!({
            "name": "Manager",
            "access": {
                "mcps": ["one", "two"],
                "mcpTools": { "one": ["read"], "two": [] },
                "sandbox": "read-only",
            },
            "exclusiveNodes": [],
            "plugins": [],
        }))
        .unwrap();
        let mut next = held.clone();
        next.access.mcps = Some(vec!["one".into()]);
        next.access.mcp_tools.remove("two");
        assert!(within(&held, &next));
        next.access.mcp_tools.clear();
        assert!(!within(&held, &next));
        next.access
            .mcp_tools
            .insert("one".into(), vec!["write".into()]);
        assert!(!within(&held, &next));
        next.access.mcp_tools.insert("one".into(), vec![]);
        assert!(within(&held, &next));
        for (field, value) in [
            ("installation", true.into()),
            ("browser", true.into()),
            ("delegation", true.into()),
            ("sandbox", "workspace-write".into()),
            ("mcps", Value::Null),
            ("nodes", Value::Null),
        ] {
            let mut attempted = serde_json::to_value(&next).unwrap();
            attempted["access"][field] = value;
            assert!(
                !within(&held, &serde_json::from_value(attempted).unwrap()),
                "{field}"
            );
        }
    }
}
