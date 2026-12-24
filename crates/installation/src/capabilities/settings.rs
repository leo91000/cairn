//! Installation settings, overview and audit on HTTP and both tools.
use super::{ResumeContext, decode};
use crate::{
    error::{Error, Result},
    service::Service,
    store::Db,
};
use cairn_contracts::*;
use serde_json::Value;

crate::capabilities::operations! {
    SettingsOperation, SETTINGS_OPERATIONS, settings_operation;
    "get_node_runtime_settings", "read", GetNodeRuntimeSettingsInput => NodeRuntimeSettings,
        "Read the installation's node disconnection and shutdown deadlines. Conversation disks remain local to their node.";
    "save_node_runtime_settings", "manage", NodeRuntimeSettings => NodeRuntimeSettings,
        "Save the installation's node disconnection and shutdown deadlines.";
    "get_chat_plan_settings", "read", GetChatPlanSettingsInput => ChatPlanSettings,
        "Read whether new chat plan requests are enabled for this installation and the current revision. Disabled by default, including existing installations.";
    "save_chat_plan_settings", "manage", ChatPlanSettings => ChatPlanSettings,
        "Enable or disable new chat plan requests for this installation at the expected revision. Already accepted plan requests and questionnaire answers keep their read-only boundary.";
    "get_build_cache_settings", "read", GetBuildCacheSettingsInput => BuildCacheSettings,
        "Read the installation's Cargo cache settings. No credentials.";
    "save_build_cache_settings", "manage", BuildCacheSettings => BuildCacheSettings,
        "Configure administrator Cargo caching. Opt writable protected native tasks and VMs into a private HTTPS mbx-cache server only if all readers trust their binaries. Provision credentials separately.";
    "get_task_storage_limits", "read", GetTaskStorageLimitsInput => TaskStorageLimits,
        "Read the installation's per-task disk growth limit and revision. Workspace and managed temporary files share the limit; existing larger allowances are preserved.";
    "save_task_storage_limits", "manage", TaskStorageLimits => TaskStorageLimits,
        "Save the installation's per-task disk growth limit at the expected revision. Applies to future growth without shrinking existing workspaces. Task agents may reduce the limit but cannot increase it.";
    "get_coding_agent_configuration", "read", CodingAgentConfigurationInput => CodingAgentConfiguration,
        "Read effective editable native Codex, Claude Code, OpenCode or Antigravity configuration, installation inheritance, form fields, revision and managed restrictions. Credentials are never included.";
    "preview_coding_agent_configuration", "read", EditCodingAgentConfigurationInput => CodingAgentConfiguration,
        "Validate a native document or form changes without saving. Returns the same effective document and form fields, preserving advanced options.";
    "save_coding_agent_configuration", "manage", EditCodingAgentConfigurationInput => CodingAgentConfiguration,
        "Save revision-guarded native engine defaults or agent customizations. Applies at the next message without interrupting an active turn. Cannot expand Cairn resource grants or replace managed credentials, transport or tools.";
    "get_installation_settings", "read", GetInstallationSettingsInput => InstallationSettings,
        "Read the installation's public and MCP URLs, workspace roots, worker home, host concurrency, version, commit and protocol.";
    "get_installation_overview", "read", GetInstallationOverviewInput => InstallationOverview,
        "Count retained runs by status, agents, projects and hook rules, with host concurrency.";
    "list_audit", "read", ListAuditInput => ListAuditOutput,
        "List the 100 most recent installation changes, newest first. Each detail is the JSON recorded with its action.";
}

impl SettingsOperation {
    fn annotations(&self) -> Value {
        serde_json::json!({
            "readOnlyHint": self.scope == "read",
            "destructiveHint": self.name == "save_task_storage_limits",
            "openWorldHint": self.scope != "read",
        })
    }

    pub(crate) async fn invoke(
        &self,
        s: &Service,
        input: Value,
        context: ResumeContext,
    ) -> Result<Value> {
        if matches!(
            self.name,
            "get_node_runtime_settings" | "save_node_runtime_settings"
        ) {
            let authority =
                super::plugin_packages::Authority::for_grants(s, context, self.scope).await?;
            let authorize = crate::authorization::Authorization::live(s, authority);
            let name = self.name;
            return s
                .store
                .transaction(move |db| {
                    authorize.authorize(db)?;
                    let result = if name == "get_node_runtime_settings" {
                        let _: GetNodeRuntimeSettingsInput = decode(input)?;
                        crate::nodes::settings::view(db)?
                    } else {
                        crate::nodes::settings::save(db, decode(input)?)?
                    };
                    Ok(serde_json::to_value(result)?)
                })
                .await;
        }
        if matches!(
            self.name,
            "get_chat_plan_settings" | "save_chat_plan_settings"
        ) {
            let authority =
                super::plugin_packages::Authority::for_grants(s, context, self.scope).await?;
            let authorize = crate::authorization::Authorization::live(s, authority);
            let name = self.name;
            return s
                .store
                .transaction(move |db| {
                    authorize.authorize(db)?;
                    let result = if name == "get_chat_plan_settings" {
                        let _: GetChatPlanSettingsInput = decode(input)?;
                        crate::chat_plan_settings::view(db)?
                    } else {
                        crate::chat_plan_settings::save(db, decode(input)?)?
                    };
                    Ok(serde_json::to_value(result)?)
                })
                .await;
        }
        if matches!(
            self.name,
            "get_build_cache_settings" | "save_build_cache_settings"
        ) {
            let save = self.name == "save_build_cache_settings";
            let authority =
                super::plugin_packages::Authority::for_grants(s, context, self.scope).await?;
            let authorize = crate::authorization::Authorization::live(s, authority);
            return s
                .store
                .transaction(move |db| {
                    authorize.authorize(db)?;
                    let settings = if save {
                        // A legacy client can hold the current revision while ignoring
                        // the private server fields in its GET response.
                        if ["serverUrl", "protectedNative", "virtualMachines"]
                            .iter()
                            .any(|key| input.get(*key).is_none())
                            && !crate::build_cache::view(db)?.server_url.is_empty()
                        {
                            return Err(crate::error::Error::conflict(
                                "Update your client and reload all private cache settings before saving.",
                            ));
                        }
                        crate::build_cache::save(db, decode(input)?)?
                    } else {
                        let _: GetBuildCacheSettingsInput = decode(input)?;
                        crate::build_cache::view(db)?
                    };
                    Ok(serde_json::to_value(settings)?)
                })
                .await;
        }
        if matches!(
            self.name,
            "get_task_storage_limits" | "save_task_storage_limits"
        ) {
            let may_increase = !matches!(&context, ResumeContext::Installation(_));
            let authority =
                super::plugin_packages::Authority::for_grants(s, context, self.scope).await?;
            let authorize = crate::authorization::Authorization::live(s, authority);
            let name = self.name;
            return s
                .store
                .transaction(move |db| {
                    authorize.authorize(db)?;
                    let result = if name == "get_task_storage_limits" {
                        let _: GetTaskStorageLimitsInput = decode(input)?;
                        crate::task_storage::view(db)?
                    } else {
                        crate::task_storage::save(db, decode(input)?, may_increase)?
                    };
                    Ok(serde_json::to_value(result)?)
                })
                .await;
        }
        if matches!(
            self.name,
            "get_coding_agent_configuration"
                | "preview_coding_agent_configuration"
                | "save_coding_agent_configuration"
        ) {
            let writer = crate::conversation_writers::EntryWriter::of_context(&context);
            let guard = self.name == "save_coding_agent_configuration"
                && !matches!(&context, ResumeContext::Human(_));
            let authority =
                super::plugin_packages::Authority::for_grants(s, context, self.scope).await?;
            let bearer = authority.bearer.clone();
            let mut authorize = crate::authorization::Authorization::live(s, authority);
            let writer =
                if guard && crate::agent_administration::requested(s, bearer.as_deref()).await? {
                    crate::conversation_writers::EntryWriter::AdministeringAgent
                } else {
                    writer
                };
            if guard {
                let command: EditCodingAgentConfigurationInput = decode(input.clone())?;
                authorize = crate::agent_administration::guard_edit(
                    s,
                    authorize,
                    bearer,
                    command.agent_id.into_iter().collect(),
                )
                .await?;
                authorize.recheck().await?;
            }
            let name = self.name;
            return s
                .store
                .transaction(move |db| {
                    authorize.authorize(db)?;
                    let result = if name == "get_coding_agent_configuration" {
                        crate::coding_agent_configuration::view(db, decode(input)?)?
                    } else {
                        crate::coding_agent_configuration::edit_by(
                            db,
                            &decode(input)?,
                            name == "save_coding_agent_configuration",
                            &writer,
                        )?
                    };
                    Ok(serde_json::to_value(result)?)
                })
                .await;
        }
        // HTTP enforces the owner role for settings and audit before dispatch.
        let bearer = match context {
            ResumeContext::Human(_) => None,
            ResumeContext::Public(scopes, _) => {
                if !scopes.iter().any(|scope| scope == self.scope) {
                    return Err(Error::forbidden(format!(
                        "The {} scope is required.",
                        self.scope
                    )));
                }
                None
            }
            ResumeContext::Installation(bearer) => {
                crate::installation_mcp::authorize(s, &bearer).await?;
                Some(bearer)
            }
        };
        let authorize =
            crate::installation_mcp::management_authorization(s, bearer.as_deref()).await?;
        match self.name {
            "get_installation_settings" => {
                let _: GetInstallationSettingsInput = decode(input)?;
                Ok(serde_json::to_value(installation_settings(s))?)
            }
            name => {
                let audit = name == "list_audit";
                if audit {
                    let _: ListAuditInput = decode(input)?;
                } else {
                    let _: GetInstallationOverviewInput = decode(input)?;
                }
                let concurrency = s.config.concurrency as u32;
                s.store
                    .read(move |db| {
                        let tx = rusqlite::Transaction::new_unchecked(
                            db.0,
                            rusqlite::TransactionBehavior::Deferred,
                        )?;
                        let db = Db(&tx);
                        authorize.authorize(&db)?;
                        let result = if audit {
                            serde_json::to_value(ListAuditOutput {
                                entries: db.audit_entries(100)?,
                            })?
                        } else {
                            serde_json::to_value(db.overview(concurrency)?)?
                        };
                        tx.commit()?;
                        Ok(result)
                    })
                    .await
            }
        }
    }
}

pub(crate) fn installation_settings(s: &Service) -> InstallationSettings {
    InstallationSettings {
        public_url: s.config.public_url.clone(),
        mcp_url: format!("{}/mcp", s.config.public_url),
        workspace_roots: s
            .config
            .workspace_roots
            .iter()
            .map(|root| root.display().to_string())
            .collect(),
        home: s.config.home.display().to_string(),
        concurrency: s.config.concurrency as u32,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        commit: std::env::var("APP_COMMIT").unwrap_or_else(|_| "development".into()),
        protocol: "2026-07-28".to_owned(),
    }
}

impl Db<'_> {
    pub fn audit_entries(&self, limit: u32) -> Result<Vec<AuditEntry>> {
        let mut statement = self.0.prepare_cached(
            "SELECT id,created_at,action,detail FROM audit ORDER BY id DESC LIMIT ?",
        )?;
        let entries = statement
            .query_map([limit], |row| {
                Ok(AuditEntry {
                    id: row.get(0)?,
                    created_at: row.get(1)?,
                    action: row.get(2)?,
                    detail: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(entries)
    }

    pub fn overview(&self, concurrency: u32) -> Result<InstallationOverview> {
        let count = |table: &str| -> Result<u32> {
            Ok(self
                .0
                .prepare_cached(&format!("SELECT count(*) FROM {table}"))?
                .query_row([], |row| row.get(0))?)
        };
        let chats_by_status = self
            .0
            .prepare_cached("SELECT status,count(*) FROM conversation_executions GROUP BY status")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(InstallationOverview {
            chats_by_status,
            agents: count("agents")?,
            projects: count("projects")?,
            hook_rules: count("hook_rules")?,
            concurrency,
        })
    }
}
