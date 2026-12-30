use crate::{
    config::{Config, MAIN_AGENT_ID, now},
    error::{Error, Result, required},
    run_status::RunStatus,
    skills::{Skills, repository},
    store::{Db, Store, merge},
    validation::text,
    vault::Vault,
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct Service {
    pub(crate) dictations: Arc<crate::dictation::Clips>,
    pub(crate) accepted_jobs: Arc<crate::authorization::Jobs>,
    pub(crate) comparison_preparations:
        Arc<crate::delegation::comparison_base::preparations::Preparations>,
    pub(crate) wait_checks: Arc<crate::chats::continuation::WaitChecks>,
    pub(crate) node_move_operations: Arc<crate::nodes::move_operations::Operations>,
    pub memberships: Arc<crate::memberships::Memberships>,
    pub node_maintenance_tasks: Arc<tokio::sync::Mutex<std::collections::HashSet<String>>>,
    pub node_lease_deadlines:
        Arc<tokio::sync::Mutex<std::collections::HashMap<String, tokio::time::Instant>>>,
    pub started: tokio::time::Instant,
    pub(crate) native_authority_refresh: Arc<tokio::sync::Mutex<()>>,
    pub node_storage_operation: Arc<crate::nodes::coordination::Coordination>,
    pub node_transport: Arc<crate::nodes::transport::Transport>,
    pub avatars: Arc<crate::agent_avatars::AgentAvatars>,
    pub browser_profiles: Arc<crate::browser_profiles::BrowserProfiles>,
    pub artifacts: Arc<crate::artifacts::Artifacts>,
    pub worker: Arc<crate::worker::Worker>,
    pub mcps: Arc<crate::mcps::Mcps>,
    pub code_mode: Arc<crate::mcp_server::code_mode::CodeMode>,
    pub projects: Arc<crate::project_workspaces::Projects>,
    pub(crate) archive_requests: Arc<crate::project_archives::Requests>,
    pub plugins: Arc<crate::plugins::Plugins>,
    pub rules: Arc<crate::rules::engine::Engine>,
    pub accounts: Arc<crate::accounts::Accounts>,
    pub models: Arc<crate::models::Models>,
    pub opencode: Arc<crate::opencode::Catalog>,
    pub antigravity: Arc<crate::antigravity::Catalog>,
    pub conversation_storage_lock: Arc<tokio::sync::Mutex<()>>,
    pub attachments: Arc<crate::attachments::Attachments>,
    pub conversation_lists: Arc<crate::live::ConversationLists>,
    pub config: Config,
    pub store: Store,
    pub vault: Vault,
    pub skills: Skills,
    pub(crate) skill_repositories: Arc<repository::Cache>,
    pub http: reqwest::Client,
    pub shutdown: CancellationToken,
}

struct SkillSelection {
    items: Vec<Value>,
    empty_repositories: Vec<String>,
    proofs: Vec<crate::capabilities::plugin_packages::Authority>,
}

impl Service {
    pub async fn new(config: Config) -> Result<Arc<Self>> {
        if config.worker_enabled && config.runner_url.is_empty() && !cfg!(debug_assertions) {
            return Err(Error::bad(
                "Release execution requires the Firecracker runner. Set RUNNER_URL; \
                    shared host execution is available only in development.",
            ));
        }
        let store = Store::open(&config.data_dir)?;
        store
            .transaction(|db| {
                crate::nodes::capacity_release::restore_interrupted_deletion_fences(db)
            })
            .await?;
        let vault = Vault::new(store.clone(), &config.data_dir)?;
        let service = Arc::new(Self {
            dictations: Arc::default(),
            accepted_jobs: Arc::default(),
            comparison_preparations: Arc::default(),
            wait_checks: Arc::default(),
            node_move_operations: Arc::default(),
            memberships: Arc::default(),
            node_maintenance_tasks: Arc::default(),
            node_lease_deadlines: Arc::default(),
            started: tokio::time::Instant::now(),
            native_authority_refresh: Arc::default(),
            node_storage_operation: Arc::default(),
            node_transport: Arc::default(),
            avatars: Arc::default(),
            browser_profiles: Arc::default(),
            artifacts: Arc::default(),
            worker: Arc::default(),
            mcps: Arc::default(),
            code_mode: Arc::default(),
            projects: Arc::default(),
            archive_requests: Arc::default(),
            plugins: Arc::default(),
            rules: Arc::default(),
            accounts: Arc::default(),
            models: Arc::default(),
            opencode: Arc::default(),
            antigravity: Arc::default(),
            conversation_storage_lock: Arc::default(),
            attachments: Arc::default(),
            conversation_lists: Arc::default(),
            skill_repositories: Arc::default(),
            skills: Skills {
                config: config.clone(),
                mutations: Arc::default(),
            },
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(20))
                .build()
                .map_err(Error::internal)?,
            config,
            store,
            vault,
            shutdown: CancellationToken::new(),
        });
        service.bootstrap_main_agent().await?;
        service.avatars.recover(&service).await?;
        service.reconcile_attachments().await?;
        crate::delegation::snapshot::recover(&service).await?;
        tokio::spawn(crate::artifacts::preview::recover(service.clone()));
        tokio::spawn(crate::browser_profiles::sweep_orphaned_profiles(
            service.clone(),
        ));
        Ok(service)
    }

    async fn bootstrap_main_agent(&self) -> Result<()> {
        if self.store.agent(MAIN_AGENT_ID).await?.is_none() {
            let settings: cairn_contracts::AgentSettings = serde_json::from_value(json!({
                "name": "Main agent",
                "exclusiveNodes": [], "plugins": [], "access": cairn_contracts::AccessPolicy::default(),
                "description": "Your default agent, with access to every registered project, skill, and shared connection."
            }))?;
            let agent = crate::agents::new_agent(
                settings,
                Some(cairn_contracts::AgentId(
                    uuid::Uuid::parse_str(MAIN_AGENT_ID).unwrap(),
                )),
            );
            self.store
                .transaction(move |db| {
                    db.save_agent(&agent)?;
                    Ok(())
                })
                .await?;
        }
        Ok(())
    }

    pub async fn agent_snapshot(&self, id: &str) -> Result<Value> {
        required(self.store.agent_snapshot(id).await?, "Agent not found")
    }

    pub async fn conversation_boundary(&self, id: &str) -> Result<Value> {
        required(
            self.store.conversation_boundary(id).await?,
            "Chat not found",
        )
    }

    pub async fn get(&self, kind: &str, id: &str) -> Result<Value> {
        required(self.store.get(kind, id).await?, "Record not found")
    }

    #[cfg(test)]
    pub(crate) async fn save_profile<F>(
        self: &Arc<Self>,
        command: crate::agents::SaveProfile,
        editor: AgentEditor,
        authorize: F,
    ) -> Result<cairn_contracts::Agent>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        self.save_profile_live(
            command,
            editor,
            crate::conversation_writers::EntryWriter::Unknown,
            crate::authorization::Authorization::once(authorize),
        )
        .await
    }

    pub(crate) async fn save_profile_live(
        self: &Arc<Self>,
        command: crate::agents::SaveProfile,
        editor: AgentEditor,
        writer: crate::conversation_writers::EntryWriter,
        authorize: crate::authorization::Authorization,
    ) -> Result<cairn_contracts::Agent> {
        authorize.recheck().await?;
        let (mut agent, expected, creation_id, review) = match command {
            crate::agents::SaveProfile::Create(input) => (
                crate::agents::new_agent(input.settings, input.creation_id),
                None,
                input.creation_id,
                input.review,
            ),
            crate::agents::SaveProfile::Replace(input) => (
                crate::agents::new_agent(input.settings, Some(input.agent_id)),
                Some(input.revision),
                None,
                input.review,
            ),
        };
        agent.settings.validate().map_err(Error::bad)?;
        review.validate().map_err(Error::bad)?;
        // Bind human changes of the administrator role to the current
        // ownership generation before asynchronous profile preparation.
        let owner_decision = if editor == AgentEditor::Owner
            && (agent.settings.access.agent_administration == Some(true)
                || expected.is_some()
                    && self
                        .store
                        .agent(&agent.id.to_string())
                        .await?
                        .is_some_and(|profile| {
                            profile.settings.access.agent_administration == Some(true)
                        })) {
            let crate::conversation_writers::EntryWriter::Person(account) = &writer else {
                return Err(Error::forbidden(
                    "A verified owner is required to change an agent administrator.",
                ));
            };
            Some(crate::capabilities::plugin_packages::Authority::human(self, account).await?)
        } else {
            None
        };
        if creation_id.is_some_and(|id| id.0.get_version() != Some(uuid::Version::Random)) {
            return Err(Error::bad("creationId must be a random UUID"));
        }
        let snapshot = serde_json::to_value(&agent)?;
        let validation_agent = agent.clone();
        self.store
            .read(move |db| {
                crate::coding_agent_configuration::validate_profile(db, &validation_agent)
            })
            .await?;
        validate_profile(&agent)?;
        // File-backed skills are prepared before the publication transaction.
        self.require_access_targets(&agent.settings.access).await?;
        let bearer = authorize.installation_bearer().map(str::to_owned);
        let native_administrator =
            crate::agent_administration::requested(self, bearer.as_deref()).await?;
        let administrating = native_administrator
            || if bearer.is_some() {
                let current = self.store.agent(&agent.id.to_string()).await?;
                crate::agent_administration::expands(current.as_ref(), &agent.settings)
            } else {
                false
            };
        let writer = if administrating {
            crate::conversation_writers::EntryWriter::AdministeringAgent
        } else {
            writer
        };
        if editor == AgentEditor::Installation
            && (!review.reapprove_delegations.is_empty()
                || !native_administrator && !review.native_node_reviews.is_empty())
        {
            return Err(Error::forbidden(
                "Only the installation owner can approve native nodes or plugin delegations.",
            ));
        }
        for connection in &review.reapprove_delegations {
            let connection = crate::plugins::connections::load(self, connection).await?;
            crate::plugins::connections::ensure_owner(self, &connection).await?;
        }
        let prepared = self.instances_accepting_agents(&snapshot).await?;
        let accepts_agents = prepared
            .iter()
            .map(|(instance, _)| instance.id.clone())
            .collect::<Vec<_>>();
        let creating = expected.is_none();
        let owner_review =
            editor == AgentEditor::Owner && crate::nodes::native_mode::owner().is_some();
        let reapproved = !review.reapprove_delegations.is_empty();
        let origin = crate::native::policy::origin();
        if reapproved || administrating {
            crate::native::policy::refresh_for(self, &snapshot).await?;
        }
        authorize.recheck().await?;
        let portrait_authorization = if creating {
            Some(authorize.clone().accepted().await?)
        } else {
            None
        };
        let authors = if administrating {
            Some(self.memberships.authors.lock().await)
        } else {
            None
        };
        let eligibility = if administrating {
            Some(crate::conversation_writers::Eligibility::observe(self).await?)
        } else {
            None
        };
        let publication = if administrating && !prepared.is_empty() {
            let publication = self.plugins.package_publication.lock().await;
            for (instance, digest) in &prepared {
                if crate::plugins::registry::active(self, &instance.plugin_id)
                    .await?
                    .digest
                    != *digest
                {
                    return Err(Error::conflict(
                        "Plugin package changed. Reload the agent and retry.",
                    ));
                }
            }
            Some(publication)
        } else {
            None
        };
        authorize.recheck().await?;
        if let Some(observed) = &eligibility {
            observed.recheck_owner(self).await?;
        }
        if let Some(owner) = &owner_decision {
            owner.recheck(self).await?;
        }
        let (agent, created) = self.store.transaction(move |db| {
            authorize.authorize(db)?;
            if let Some(bearer) = &bearer {
                crate::agent_administration::check_parents(db, bearer)?;
            }
            let current = db.agent(&agent.id.to_string())?;
            if creating {
                if let Some(current) = &current {
                    if creation_id.is_some() { return Ok((current.clone(), false)); }
                    return Err(Error::conflict("Agent already exists."));
                }
                if db.0.query_row("SELECT EXISTS(SELECT 1 FROM records WHERE id=? UNION ALL SELECT 1 FROM projects WHERE id=? UNION ALL SELECT 1 FROM conversations WHERE id=?)", rusqlite::params![agent.id.to_string(), agent.id.to_string(), agent.id.to_string()], |row| row.get::<_, bool>(0))? {
                    return Err(Error::conflict("This creation identity belongs to a different resource."));
                }
            } else {
                let current = required(current.as_ref(), "Agent no longer exists")?;
                if expected.as_deref() != Some(current.revision.as_str()) {
                    return Err(Error::conflict("This agent was changed elsewhere. Reload it before saving."));
                }
                agent.created_at = current.created_at;
            }
            let previous_mode = current.as_ref().and_then(|profile| profile.settings.followup_mode.as_deref());
            let mode = agent.settings.followup_mode.as_deref().or(previous_mode);
            // An installation agent cannot turn its own confirmation requirement off.
            if bearer.is_some() && matches!(
                (previous_mode, mode),
                (Some("disabled"), Some("ask" | "autonomous")) | (Some("ask"), Some("autonomous"))
            ) {
                return Err(Error::forbidden("An agent cannot increase follow-up autonomy."));
            }
            agent.settings.followup_mode = mode.map(str::to_owned);
            keep_fallback(db, &agent.id.to_string(), &mut agent.settings, current.as_ref())?;

            let previous = current.as_ref().and_then(|profile| profile.settings.access.agent_administration);
            let requested = agent.settings.access.agent_administration.or(previous).filter(|enabled| *enabled);
            if editor != AgentEditor::Owner && (requested.is_some() || previous.is_some()) {
                return Err(Error::forbidden("Only the owner can grant, revoke or edit an agent administrator."));
            }
            if requested.is_some() && !agent.settings.access.installation {
                return Err(Error::bad("Agent administration requires installation management. Turn off agent administration explicitly to remove both permissions."));
            }
            if previous == Some(true) && requested.is_none() {
                // A later re-grant must not resurrect the old execution's authority.
                db.0.execute(
                    "UPDATE mcp_chat_grants SET installation=0 WHERE chat_id IN (SELECT id FROM conversations WHERE agent_id=?)",
                    [agent.id.to_string()],
                )?;
            }
            agent.settings.access.agent_administration = requested;

            if let (Some(bearer), Some(eligibility)) = (&bearer, &eligibility) {
                let caller = crate::agent_administration::Administrator::load(db, bearer, eligibility)?;
                for (instance, _) in &prepared {
                    crate::plugins::connections::check_revision(db, instance)?;
                }
                if let Some(current) = &current {
                    caller.check_target(db, current)?;
                    if current.settings.plugins.iter().any(|id| !agent.settings.plugins.contains(id)) {
                        return Err(Error::forbidden("Use replace_agent_plugin_grants to remove plugin access."));
                    }
                } else {
                    // A deleted UUID can still be referenced by a conversation or rule.
                    caller.check_identity(db, &agent.id.to_string(), None)?;
                }
                caller.check_settings(db, &agent.settings, &review.native_node_reviews)?;
            } else if editor == AgentEditor::Installation {
                if crate::agent_administration::expands(current.as_ref(), &agent.settings) {
                    return Err(Error::forbidden("Expanding agent permissions requires a direct installation conversation with the owner."));
                }
                let previous_plugins = current.as_ref().map(|a| a.settings.plugins.as_slice()).unwrap_or_default();
                let previous_exclusive = current.as_ref().map(|a| a.settings.exclusive_nodes.as_slice()).unwrap_or_default();
                // Owner-managed live grants remain authoritative; profile replacement
                // never revokes them through an installation agent.
                agent.settings.plugins = previous_plugins.to_vec();
                agent.settings.exclusive_nodes = previous_exclusive.to_vec();
                agent.settings.validate().map_err(Error::bad)?;
            }
            crate::coding_agent_configuration::validate_profile(db, &agent)?;
            crate::agent_grants::validate(db, &agent, &accepts_agents)?;
            let before = current.as_ref().map(|profile| profile.settings.instructions.clone()).unwrap_or_default();
            let followed_before = current.as_ref()
                .map(|profile| crate::coding_agent_configuration::followed_sources(db, &profile.id.to_string()))
                .transpose()?;
            let fallback_before = current.as_ref().and_then(|profile| fallback_agent(&profile.settings));
            let plugin_instruction_digests =
                crate::conversation_writers::plugin_instruction_digests(db)?;
            let agent = crate::agent_grants::save_profile(db, agent, owner_review || native_administrator, &review.native_node_reviews, &writer)?;
            let agent_id = agent.id.to_string();
            crate::conversation_writers::record_instructions(db, &agent_id, &before, &agent.settings.instructions, &writer)?;
            // An engine change can move conversations from the profile to a native
            // document without changing any text: whoever saved the profile reached them.
            // A fallback on another coding agent does so later, when nobody asks for the move.
            let fallback = fallback_agent(&agent.settings);
            let falls_elsewhere = fallback.is_some() && fallback != fallback_before;
            if let Some(before) = followed_before
                && (falls_elsewhere
                    || before != crate::coding_agent_configuration::followed_sources(db, &agent_id)?)
            {
                for chat in db.conversations()?.into_iter().filter(|chat| chat.agent_id == agent_id) {
                    crate::conversation_writers::record_entry(db, &chat.id, &writer)?;
                }
            }
            crate::conversation_writers::record_plugin_instruction_changes(
                db,
                &plugin_instruction_digests,
                &writer,
            )?;
            for connection in &review.reapprove_delegations {
                crate::plugins::connections::reapprove(db, connection, &agent, &origin)?;
            }
            Ok((agent, creating))
        }).await?;
        drop(publication);
        drop(authors);
        if reapproved {
            self.plugins.changed.notify_one();
        }
        if created && self.avatars.configured(self).await? {
            return Ok(self
                .avatars
                .generate_live(self, &agent.id.to_string(), portrait_authorization.unwrap())
                .await
                .unwrap_or(agent));
        }
        Ok(agent)
    }

    /// Plugin instances whose package gives agents access. A package that renders
    /// credentials into runs gives each agent one instance: its runs use that one.
    async fn instances_accepting_agents(
        &self,
        agent: &Value,
    ) -> Result<Vec<(crate::plugins::connections::Connection, String)>> {
        let requested = crate::agent_grants::plugins(agent);
        let mut accepting = Vec::new();
        for instance in self.store.plugin_instances().await? {
            let id = instance.id.as_str();
            if !requested.iter().any(|requested| requested == id) {
                continue;
            }
            let plugin = instance.plugin_id.as_str();
            let Ok(package) = crate::plugins::registry::active(self, plugin).await else {
                continue;
            };
            if package.manifest.agent_access.is_none() {
                continue;
            }
            accepting.push((instance, package.digest));
        }
        Ok(accepting)
    }

    /// What saving an edited agent would interrupt: its queued or running work that
    /// the new access no longer covers, and plugin delegations it would suspend.
    pub(crate) async fn agent_preview_live(
        &self,
        mut input: cairn_contracts::ReplaceAgentInput,
        authorize: crate::authorization::Authorization,
    ) -> Result<cairn_contracts::AgentPreview> {
        authorize.recheck().await?;
        input.settings.validate().map_err(Error::bad)?;
        input.review.validate().map_err(Error::bad)?;
        let current = required(
            self.store.agent(&input.agent_id.to_string()).await?,
            "Agent not found",
        )?;
        if current.revision != input.revision {
            return Err(Error::conflict(
                "This agent was changed elsewhere. Reload it before saving.",
            ));
        }
        let mut agent = current;
        input.settings.followup_mode = input
            .settings
            .followup_mode
            .or(agent.settings.followup_mode.clone());
        input.settings.access.agent_administration = input
            .settings
            .access
            .agent_administration
            .or(agent.settings.access.agent_administration)
            .filter(|enabled| *enabled);
        let saved = agent.clone();
        agent.settings = input.settings;
        validate_profile(&agent)?;
        self.require_access_targets(&agent.settings.access).await?;
        let agent = self
            .store
            .read(move |db| {
                let mut agent = agent;
                let id = agent.id.to_string();
                keep_fallback(db, &id, &mut agent.settings, Some(&saved))?;
                crate::coding_agent_configuration::validate_profile(db, &agent)?;
                Ok(agent)
            })
            .await?;
        let agent = serde_json::to_value(&agent)?;
        let id = input.agent_id.to_string();
        let owner = crate::relay::task_author_policy(self)
            .await?
            .map(|policy| policy.owner.access_id);
        authorize.recheck().await?;
        self.store
            .read(move |db| {
                let tx = rusqlite::Transaction::new_unchecked(
                    db.0,
                    rusqlite::TransactionBehavior::Deferred,
                )?;
                let db = &Db(&tx);
                authorize.authorize(db)?;
                let current = required(db.agent(&id)?, "Agent not found")?;
                if current.revision != input.revision {
                    return Err(Error::conflict(
                        "This agent was changed elsewhere. Reload it before saving.",
                    ));
                }
                let mut queued = 0;
                let mut running = 0;
                for run in db.active()? {
                    let snapshot = &run["snapshot"]["agent"];
                    if snapshot["id"] != *id || covers(&agent, snapshot) {
                        continue;
                    }
                    if run["status"] == "queued" {
                        queued += 1;
                    } else {
                        running += 1;
                    }
                }
                let delegations = crate::plugins::connections::delegation_effects(
                    db,
                    &id,
                    &agent,
                    owner.as_deref(),
                )?;
                let hook_rules = crate::rules::agent_audience_names(db, &id)?;
                Ok(cairn_contracts::AgentPreview {
                    runs: cairn_contracts::AgentPreviewRuns { queued, running },
                    delegations: serde_json::from_value(delegations)?,
                    hook_rules,
                })
            })
            .await
    }

    /// Every project, MCP connection and tool permission must reference an existing record.
    async fn require_access_targets(&self, access: &cairn_contracts::AccessPolicy) -> Result<()> {
        for project in access.projects.as_ref().into_iter().flatten() {
            self.get_project(project).await?;
        }
        for connection in access
            .mcps
            .as_ref()
            .into_iter()
            .flatten()
            .chain(access.mcp_tools.keys())
        {
            self.mcps.server(self, connection).await?;
        }
        for connection in access.mcp_tools.keys() {
            if access
                .mcps
                .as_ref()
                .is_some_and(|connections| !connections.contains(connection))
            {
                return Err(Error::bad(
                    "Tool permissions require access to the MCP connection.",
                ));
            }
        }
        Ok(())
    }

    pub async fn agent_skills(&self, agent: &Value) -> Result<Vec<Value>> {
        Ok(self
            .agent_skills_in_scope(agent, None, false, None, None)
            .await?
            .expect("direct discovery waits for Git")
            .items)
    }

    async fn agent_skills_in_scope(
        &self,
        agent: &Value,
        selected_project: Option<&str>,
        freeze: bool,
        tick: Option<&str>,
        previous: Option<&Value>,
    ) -> Result<Option<SkillSelection>> {
        let access = policy(agent);
        let mut empty_repositories = Vec::new();
        let mut proofs = Vec::new();
        let mut available = self.skills.list("global", None).await?;
        available.retain(|skill| allowed(&access["skills"], &skill_key(skill)));

        // Read current paths after global discovery. Listing creates skill roots
        // and can fail, so only visit projects in the requested scope.
        let mut pending = false;
        for project in self.store.projects().await? {
            let id = project.id.to_string();
            if selected_project.is_some_and(|selected| selected != id)
                || !allowed(&access["projects"], &id)
            {
                continue;
            }

            if access["skills"].as_array().is_some_and(|keys| {
                let prefix = format!("{id}/");
                !keys
                    .iter()
                    .any(|key| key.as_str().is_some_and(|key| key.starts_with(&prefix)))
            }) {
                if freeze && tokio::fs::try_exists(repository::policy_path(self, &project)).await? {
                    empty_repositories.push(id);
                }
                continue;
            }

            if let Some(run) = previous
                && let Some(skills) = repository::prior(self, &project, run).await?
            {
                available.extend(skills);
                continue;
            }

            let Some(catalog) = repository::Catalog::resolve(self, Some(&project), tick).await?
            else {
                pending = true;
                continue;
            };
            let mut items = catalog.list(&id).await?;
            items.retain(|skill| allowed(&access["skills"], &skill_key(skill)));
            if freeze {
                if items.is_empty() && catalog.tracked() {
                    empty_repositories.push(id);
                }
                catalog.freeze(&mut items).await?;
            }
            if let Some(authority) = catalog.authority() {
                proofs.push(authority);
            }
            available.extend(items);
        }

        if pending {
            return Ok(None);
        }
        if !freeze {
            for proof in &proofs {
                proof.recheck(self).await?;
            }
        }
        Ok(Some(SkillSelection {
            items: available,
            empty_repositories,
            proofs,
        }))
    }

    pub async fn snapshot(&self, chat: Value) -> Result<Value> {
        Ok(self
            .turn_snapshot(chat, None, None)
            .await?
            .expect("direct snapshots wait for Git")
            .0)
    }

    pub(crate) async fn turn_snapshot(
        &self,
        chat: Value,
        tick: Option<&str>,
        previous: Option<&Value>,
    ) -> Result<Option<(Value, Vec<crate::capabilities::plugin_packages::Authority>)>> {
        let agent = self.agent_snapshot(text(&chat, "agentId")).await?;
        if let Some(run) = previous {
            crate::chats::require_workspace_access(run, &agent)?;
        }
        let all_projects = self.store.projects().await?;
        let projects = chat_projects(&agent, &chat, &all_projects)?;
        let available_projects =
            chat_projects(&agent, &json!({ "projectId": null }), &all_projects)?;
        let project = if projects.len() == 1 {
            Some(projects[0].clone())
        } else {
            None
        };
        // A comparison is based solely on a captured commit. Live skill discovery
        // can create directories in the registered source, read private edits or
        // fetch another branch tip between the two independent admissions.
        let comparing = self
            .store
            .kv(&crate::delegation::comparison::trial_key(text(&chat, "id")))
            .await?
            .is_some();
        let selection = if comparing {
            SkillSelection {
                items: Vec::new(),
                empty_repositories: Vec::new(),
                proofs: Vec::new(),
            }
        } else {
            let Some(selection) = self
                .agent_skills_in_scope(&agent, chat["projectId"].as_str(), true, tick, previous)
                .await?
            else {
                return Ok(None);
            };
            selection
        };
        let mut available = selection
            .items
            .into_iter()
            .filter(|s| s["valid"] == true)
            .filter(|s| {
                s["scope"] == "global"
                    || projects
                        .iter()
                        .any(|p| Some(p.id.to_string().as_str()) == s["scope"].as_str())
            })
            .collect::<Vec<_>>();
        // A manual skill keeps the revision the conversation received, even
        // if a later edit enables automatic invocation. Only reuse a still
        // authorized local source. Tracked projects already pin the whole tree.
        if let Some(run) = previous {
            let pinned = run["snapshot"]["skills"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|s| s["bundle"].is_string() && crate::skills::manual_only(s))
                .map(|s| (text(s, "path"), s))
                .collect::<std::collections::HashMap<_, _>>();
            for skill in &mut available {
                if skill["bundle"].is_null()
                    && let Some(previous) = pinned.get(text(skill, "path"))
                    && previous["name"] == skill["name"]
                {
                    skill["bundle"] = previous["bundle"].clone();
                    skill["content"] = previous["content"].clone();
                }
            }
        }

        let paths = available
            .iter()
            .filter(|skill| skill["bundle"].is_null())
            .map(|skill| Path::new(text(skill, "path")))
            .collect::<Vec<_>>();
        let mut frozen = self.skills.freeze_selected(&paths).await?.into_iter();
        let mut skills = Vec::with_capacity(available.len());
        for skill in &available {
            let (bundle, content) = match skill["bundle"].as_str() {
                Some(revision) => (revision.to_owned(), text(skill, "content").to_owned()),
                None => frozen.next().expect("one bundle per selected path"),
            };
            let frozen_metadata = crate::skills::parse(&content)?;
            skills.push(cairn_contracts::ConversationSkill {
                name: text(skill, "name").to_owned(),
                description: text(&frozen_metadata, "description").to_owned(),
                path: text(skill, "path").to_owned(),
                content,
                bundle: Some(bundle),
            });
        }

        let chat_id = chat["id"].clone();
        let project_id = project.as_ref().map(|p| p.id);
        let snapshot = cairn_contracts::ConversationSnapshot {
            native_configuration: None,
            task: serde_json::from_value(chat)?,
            agent: serde_json::from_value(agent)?,
            project,
            projects,
            available_projects,
            skills,
            delegation: None,
        };
        let mut run = json!({
            "chatId": chat_id,
            "projectId": project_id,
            "status": RunStatus::Queued,
            "createdAt": now(),
            "startedAt": null,
            "finishedAt": null,
            "summary": "",
            "sessionId": null,
            "workspace": null,
            "usage": null,
            "snapshot": snapshot,
        });
        // An empty selection has no skill path to identify its project.
        // Persist it on admission so rollback cannot resurrect local copies.
        if !selection.empty_repositories.is_empty() {
            run["emptyRepositorySkills"] = selection.empty_repositories.into();
        }
        for proof in &selection.proofs {
            proof.recheck(self).await?;
        }
        Ok(Some((run, selection.proofs)))
    }
}

fn skill_key(skill: &Value) -> String {
    format!("{}/{}", text(skill, "scope"), text(skill, "name"))
}

pub(crate) async fn git_origin(path: &Path) -> String {
    let args = [
        "-C",
        path.to_str().unwrap_or(""),
        "config",
        "--get",
        "remote.origin.url",
    ]
    .map(str::to_owned);
    crate::process::bounded_output(
        crate::process::command("git", &args, &std::env::vars().collect(), None),
        std::time::Duration::from_secs(3),
        8000,
    )
    .await
    .ok()
    .filter(|output| output.success)
    .map(|output| output.stdout.trim().to_owned())
    .unwrap_or_default()
}

fn uses_project(run: &Value, id: &str) -> bool {
    run_projects(run).iter().any(|p| p["id"] == id)
        || run["workspaces"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|w| w["projectId"] == id)
}

/// Refuses to remove a record still referenced by an agent, a schedule or active work.
pub(crate) fn ensure_removable(db: &Db<'_>, kind: &str, id: &str) -> Result<()> {
    if kind == "agents" && id == MAIN_AGENT_ID {
        return Err(Error::conflict("The main agent cannot be removed."));
    }
    let assigned = |agent: &Value| {
        let projects = &policy(agent)["projects"];
        !projects.is_null() && allowed(projects, id)
    };
    if kind == "projects" && db.agent_snapshots()?.iter().any(assigned) {
        return Err(Error::conflict(
            "This project is assigned to an agent. Update the agent first.",
        ));
    }
    if kind == "projects" && crate::rules::clock_rule_uses_project(db, id)? {
        return Err(Error::conflict(
            "This project is used by a schedule. Update or delete that rule first.",
        ));
    }
    if matches!(kind, "agents" | "projects")
        && db.plugin_instances()?.iter().any(|instance| {
            if kind == "agents" {
                instance.agent_id == id
            } else {
                instance.project_id.as_deref() == Some(id)
            }
        })
    {
        return Err(Error::conflict(
            "This item is used by a plugin delegation. Update the instance first.",
        ));
    }
    let busy = db.active()?.iter().any(|run| match kind {
        "projects" => uses_project(run, id),
        _ => run["snapshot"]["agent"]["id"] == id,
    });
    if busy {
        return Err(Error::conflict(
            "This item has active work. Cancel or wait for the run first.",
        ));
    }
    Ok(())
}

/// Drops an agent's portrait, plugin grants and node admission reviews.
pub(crate) fn forget_agent(db: &Db<'_>, id: &str) -> Result<()> {
    db.delete(&format!("agent-avatar:{id}"))?;
    crate::nodes::native_mode::forget_agent(db, id)?;
    Ok(())
}

/// Who edits an agent: the owner from the app, or an agent through the installation MCP.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentEditor {
    Owner,
    Installation,
}

/// The other coding agent these settings let a turn move to.
fn fallback_agent(
    settings: &cairn_contracts::AgentSettings,
) -> Option<cairn_contracts::AgentProvider> {
    let fallback = settings.fallback.as_ref()?.provider?;
    (fallback != settings.provider).then_some(fallback)
}

fn validate_profile(agent: &cairn_contracts::Agent) -> Result<()> {
    crate::models::validate_speed(&agent.settings.speed)?;
    if agent.settings.provider != cairn_contracts::AgentProvider::Codex
        && !agent.settings.speed.is_empty()
    {
        return Err(Error::bad(
            "Speed applies only to Codex agents. Remove it or choose Codex.",
        ));
    }
    let access = &agent.settings.access;
    let restricted = access.projects.is_some()
        || access.skills.is_some()
        || access.mcps.is_some()
        || !access.mcp_tools.is_empty();
    if agent.id.to_string() == MAIN_AGENT_ID && restricted {
        return Err(Error::bad(
            "The main agent always has access to all resources. Create another agent for restricted access.",
        ));
    }
    Ok(())
}

/// Omission keeps the saved fallback, unless the new settings can no longer use it: an
/// editor that does not know the field could not repair it.
fn keep_fallback(
    db: &crate::store::Db<'_>,
    agent_id: &str,
    settings: &mut cairn_contracts::AgentSettings,
    current: Option<&cairn_contracts::Agent>,
) -> Result<()> {
    let Some(requested) = settings.fallback.take() else {
        let saved = current.and_then(|agent| agent.settings.fallback.clone());
        if let Some(saved) = saved
            && check_fallback(db, agent_id, settings, &saved).is_ok()
        {
            settings.fallback = Some(saved);
        }
        return Ok(());
    };
    if requested.provider.is_some() {
        check_fallback(db, agent_id, settings, &requested)?;
        settings.fallback = Some(requested);
    }
    Ok(())
}

fn check_fallback(
    db: &crate::store::Db<'_>,
    agent_id: &str,
    settings: &cairn_contracts::AgentSettings,
    fallback: &cairn_contracts::AgentFallback,
) -> Result<()> {
    let mut candidate = settings.clone();
    candidate.fallback = Some(fallback.clone());
    candidate.validate().map_err(Error::bad)?;
    let Some(provider) = fallback.provider else {
        return Ok(());
    };
    if provider == cairn_contracts::AgentProvider::Acp
        || settings.provider == cairn_contracts::AgentProvider::Acp
    {
        return Err(Error::bad(
            "ACP instances cannot participate in automatic fallback.",
        ));
    }
    crate::models::validate_speed(&fallback.speed)?;
    if provider != cairn_contracts::AgentProvider::Codex && !fallback.speed.is_empty() {
        return Err(Error::bad(
            "Speed applies only to Codex. Remove it from the fallback model.",
        ));
    }
    // The defaults it follows can complete it, such as a model OpenCode needs.
    let resolved = crate::coding_agent_configuration::resolve_fallback(db, agent_id, fallback)?;
    let agent = crate::chats::fallback::selection(&serde_json::to_value(settings)?, &resolved)?;
    crate::provider::Provider::from(provider)
        .adapter()
        .validate_agent(&agent)
}

pub fn policy(agent: &Value) -> Value {
    let mut value = json!({
        "projects": null,
        "skills": null,
        "mcps": null,
        "mcpTools": {},
        "installation": false,
        "delegation": false,
        "browser": false,
        "sandbox": "yolo",
        "nodes": [crate::nodes::LOCAL_NODE_ID],
        "backend": "firecracker",
    });
    merge(&mut value, &agent["access"]);
    value
}

/// Whether the `current` agent still allows everything `granted` allowed. Work started
/// under `granted` continues when access is unchanged or wider, but never with access
/// the owner has since removed. Node grants are excluded: placement follows the current ones.
pub fn covers(current: &Value, granted: &Value) -> bool {
    let current = serde_json::from_value(policy(current));
    let granted = serde_json::from_value(policy(granted));
    match (current, granted) {
        (Ok(current), Ok(granted)) => crate::agent_grants::covers(&current, &granted),
        _ => false,
    }
}

pub fn allowed(scope: &Value, id: &str) -> bool {
    scope.is_null() || scope.as_array().is_some_and(|a| a.iter().any(|v| v == id))
}

pub fn isolated(agent: &Value) -> bool {
    let a = policy(agent);
    !a["projects"].is_null()
        || !a["skills"].is_null()
        || !a["mcps"].is_null()
        || a["sandbox"] != "yolo"
        || a["mcpTools"].as_object().is_some_and(|a| !a.is_empty())
}

pub fn chat_projects(
    agent: &Value,
    chat: &Value,
    projects: &[cairn_contracts::Project],
) -> Result<Vec<cairn_contracts::Project>> {
    let a = policy(agent);
    let available = projects
        .iter()
        .filter(|p| allowed(&a["projects"], &p.id.to_string()))
        .cloned()
        .collect::<Vec<_>>();
    if !chat["projectId"].is_null() {
        return available
            .into_iter()
            .find(|p| Some(p.id.to_string().as_str()) == chat["projectId"].as_str())
            .map(|p| vec![p])
            .ok_or_else(|| Error::bad("This project is unavailable to the selected agent."));
    }
    Ok(available)
}

pub fn run_projects(run: &Value) -> Vec<Value> {
    run["snapshot"]["projects"]
        .as_array()
        .cloned()
        .unwrap_or_else(|| {
            if run["snapshot"]["project"].is_object() {
                vec![run["snapshot"]["project"].clone()]
            } else {
                vec![]
            }
        })
}

pub fn next_occurrences(pattern: &str, zone: &str, time: i64, count: usize) -> Result<Vec<i64>> {
    let mut result = Vec::new();
    if count > 0 {
        walk_occurrences(pattern, zone, time, |at| {
            result.push(at);
            result.len() < count
        })?;
    }
    Ok(result)
}

/// Visits the occurrences that follow `time` for as long as `visit` asks for another.
pub(crate) fn walk_occurrences(
    pattern: &str,
    zone: &str,
    time: i64,
    mut visit: impl FnMut(i64) -> bool,
) -> Result<()> {
    use chrono::{Offset, TimeZone};
    use std::str::FromStr;

    if pattern.chars().take(101).count() > 100 || zone.chars().take(101).count() > 100 {
        return Err(Error::bad(
            "Cron expressions and IANA timezones must be at most 100 characters.",
        ));
    }
    if pattern.split_whitespace().count() != 5 {
        return Err(Error::bad(
            "Enter a valid five-field cron expression and IANA timezone.",
        ));
    }
    let zone = chrono_tz::Tz::from_str(zone)
        .map_err(|_| Error::bad("Enter a valid five-field cron expression and IANA timezone."))?;
    let cron = croner::Cron::from_str(pattern)
        .map_err(|_| Error::bad("Enter a valid five-field cron expression and IANA timezone."))?;
    let mut current = zone
        .timestamp_millis_opt(time)
        .single()
        .ok_or_else(|| Error::bad("Invalid schedule time"))?;
    loop {
        let mut next = cron
            .find_next_occurrence(&current, false)
            .map_err(|_| Error::bad("No future schedule occurrence."))?;
        // cron-parser preserves the scheduled minute when a fixed wall-clock
        // time falls in the spring gap. Croner clamps it to the gap's end.
        // Resolve that missing time using the offset immediately before the gap.
        if !cron.is_time_matching(&next).map_err(Error::internal)? {
            let before = next - chrono::Duration::hours(3);
            let offset = before.offset().fix();
            let shifted = cron
                .find_next_occurrence(&current.with_timezone(&offset), false)
                .map_err(Error::internal)?
                .with_timezone(&zone);
            if shifted >= next && shifted - next < chrono::Duration::hours(3) {
                next = shifted;
            }
        }
        current = next;
        if !visit(current.timestamp_millis()) {
            return Ok(());
        }
    }
}

pub(crate) fn normalize_origin(remote: &str) -> String {
    if let Ok(mut url) = url::Url::parse(remote)
        && ["http", "https", "ssh", "git"].contains(&url.scheme())
    {
        let _ = url.set_username("");
        let _ = url.set_password(None);
        url.set_query(None);
        url.set_fragment(None);
        return url.to_string();
    }
    if let Some((host, path)) = remote.split_once(':') {
        let host = host.rsplit('@').next().unwrap_or(host);
        if !host.is_empty() && !path.is_empty() && !host.contains('/') {
            return format!("{host}:{path}");
        }
    }
    String::new()
}
