//! Typed management operations shared by HTTP and both MCP transports.
use crate::{
    error::{Error, Result},
    http::Input,
    service::Service,
    store::Db,
};
use cairn_contracts::*;
use serde_json::Value;
use std::sync::Arc;

/// Constructed by authenticated transport adapters, never from command JSON.
#[derive(Clone)]
pub(crate) enum ResumeContext {
    Human(String),
    Public(Vec<String>, Option<String>),
    Installation(String),
}

impl ResumeContext {
    pub(crate) fn http(input: &Input) -> Result<Self> {
        let identity = input
            .identity
            .as_ref()
            .ok_or_else(|| Error::unauthorized("A verified identity is required."))?;
        Ok(Self::identity(identity))
    }

    pub(crate) fn identity(identity: &crate::auth::InstallationIdentity) -> Self {
        if let Some(scopes) = &identity.mcp_scopes {
            return Self::Public(scopes.clone(), identity.mcp_credential_digest.clone());
        }
        Self::Human(identity.account_id.clone())
    }
}

pub(crate) fn member_account(
    identity: Option<&crate::auth::InstallationIdentity>,
) -> Option<String> {
    identity
        .filter(|identity| {
            identity.role == crate::auth::InstallationRole::Member && identity.mcp_scopes.is_none()
        })
        .map(|identity| identity.account_id.clone())
}

// Management operations keep their schemas with the route and scope. Each family
// supplies its own annotations and handler, including all authorization checks.
macro_rules! operations {
    (
        $kind:ident, $list:ident, $lookup:ident;
        $($name:literal, $scope:literal, $input:ty => $output:ty, $description:expr;)+
    ) => {
        pub(crate) struct $kind {
            pub name: &'static str,
            scope: &'static str,
            description: &'static str,
            input: fn(cairn_contracts::Contract) -> serde_json::Value,
            output: fn(cairn_contracts::Contract) -> serde_json::Value,
        }

        pub(crate) const $list: &[$kind] = &[$(
            $kind {
                name: $name,
                scope: $scope,
                description: $description,
                input: cairn_contracts::schema_for::<$input>,
                output: cairn_contracts::schema_for::<$output>,
            }
        ),+];

        pub(crate) fn $lookup(name: &str) -> Option<&'static $kind> {
            $list.iter().find(|op| op.name == name)
        }

        impl $kind {
            pub(crate) fn descriptor(&self) -> serde_json::Value {
                use cairn_contracts::Contract;

                serde_json::json!({
                    "name": self.name,
                    "description": self.description,
                    "inputSchema": (self.input)(Contract::Deserialize),
                    "outputSchema": (self.output)(Contract::Serialize),
                    "_meta": { "securitySchemes": [{ "type": "oauth2", "scopes": [self.scope] }] },
                    "annotations": self.annotations(),
                })
            }
        }
    };
}

pub(crate) use operations;

pub(crate) fn standard_annotations(read_only: bool) -> Value {
    serde_json::json!({
        "readOnlyHint": read_only,
        "destructiveHint": !read_only,
        "openWorldHint": !read_only,
    })
}

crate::capabilities::operations! {
    ProjectOperation, PROJECT_OPERATIONS, project_operation;
    "list_projects", "read", ListProjectsInput => ListProjectsOutput,
        "List registered projects.";
    "get_project", "read", ProjectInput => Project,
        "Read a registered project.";
    "save_project", "manage", CreateProjectInput => Project,
        "Create a project; creationId makes retries return the same project.";
    "replace_project", "manage", ReplaceProjectInput => Project,
        "Replace all project settings using the current revision.";
    "delete_project", "manage", ProjectInput => DeleteProjectOutput,
        "Delete an unused project; assigned projects, tasks and active work prevent deletion.";
}

fn decode<T: serde::de::DeserializeOwned>(input: Value) -> Result<T> {
    serde_json::from_value(input).map_err(|error| Error::bad(error.to_string()))
}

impl ProjectOperation {
    fn annotations(&self) -> Value {
        crate::capabilities::standard_annotations(self.scope == "read")
    }

    pub(crate) async fn invoke(
        &self,
        s: &Service,
        input: Value,
        context: ResumeContext,
    ) -> Result<Value> {
        use cairn_contracts::*;
        let bearer = match context {
            ResumeContext::Human(_) => None, // HTTP enforces owner writes before dispatch.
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
            "save_project" => Ok(serde_json::to_value(
                s.create_project_live(decode(input)?, None, authorize)
                    .await?,
            )?),
            "replace_project" => Ok(serde_json::to_value(
                s.replace_project_live(decode(input)?, authorize).await?,
            )?),
            "delete_project" => {
                let input: ProjectInput = decode(input)?;
                s.delete_project_live(input.project_id, authorize).await?;
                Ok(serde_json::to_value(DeleteProjectOutput { deleted: true })?)
            }
            "list_projects" => {
                let _: ListProjectsInput = decode(input)?;
                s.store
                    .read(move |db| {
                        let tx = rusqlite::Transaction::new_unchecked(
                            db.0,
                            rusqlite::TransactionBehavior::Deferred,
                        )?;
                        let db = Db(&tx);
                        authorize.authorize(&db)?;
                        let output = ListProjectsOutput {
                            projects: db.projects()?,
                        };
                        tx.commit()?;
                        Ok(serde_json::to_value(output)?)
                    })
                    .await
            }
            _ => {
                let input: ProjectInput = decode(input)?;
                s.store
                    .read(move |db| {
                        let tx = rusqlite::Transaction::new_unchecked(
                            db.0,
                            rusqlite::TransactionBehavior::Deferred,
                        )?;
                        let db = Db(&tx);
                        authorize.authorize(&db)?;
                        let project = crate::error::required(
                            db.project(&input.project_id.to_string())?,
                            "Project not found",
                        )?;
                        tx.commit()?;
                        Ok(serde_json::to_value(project)?)
                    })
                    .await
            }
        }
    }
}

crate::capabilities::operations! {
    AgentOperation, AGENT_OPERATIONS, agent_operation;
    "get_agent_plugin_grants", "read", AgentInput => AgentPluginGrants,
        "Read full and selected per-instance plugin contributions, resource restrictions and explicit run credential suppliers.";
    "replace_agent_plugin_grants", "manage", ReplaceAgentPluginGrantsInput => AgentPluginGrants,
        "Replace plugin grants at the agent revision. Public MCP with manage may change grants and credential suppliers. Installation agents can reduce grants subject to rule protections. In an eligible owner conversation, agent administrators may also grant their own contributions, resource scopes and selected run credential suppliers to private agents within their access.";
    "set_agent_avatar", "manage", SetAgentAvatarInput => Agent,
        "Upload a PNG, JPEG or WebP portrait as base64 (at most 5 MiB); normalization and status match the apps.";
    "list_agents", "read", ListAgentsInput => ListAgentsOutput,
        "List typed agent profiles.";
    "get_agent", "read", AgentInput => Agent,
        "Read an agent profile and its portrait status.";
    "save_agent", "manage", CreateAgentInput => Agent,
        "Create an agent with a stable optional creationId. access.backend=auto chooses an available authorized VM or native node; nodePriorities lists preferred authorized nodes in order. Existing conversations keep their environment. Only the owner in the apps can set access.agentAdministration. In a direct owner conversation, an authorized administrator can grant its own rights, including explicitly reviewed nativeNodeReviews. Choose run credentials with replace_agent_plugin_grants.";
    "replace_agent", "manage", ReplaceAgentInput => Agent,
        "Replace all settings at the expected revision, including access.backend (auto, firecracker or native) and ordered nodePriorities. Owner-granted exclusiveNodes may target matching VM or native nodes whose runtime supports reservations. Priorities confer no access. Agent administrators can expand access within their own rights on unshared agents, including review.nativeNodeReviews. Only the owner can change agent administration or reapprove bot delegations.";
    "delete_agent", "manage", AgentInput => DeleteAgentOutput,
        "Delete an unused agent.";
    "preview_agent", "manage", ReplaceAgentInput => AgentPreview,
        "Preview work and delegations affected by a replacement, without writing.";
    "merge_agents", "manage", MergeAgentsInput => MergeAgentsOutput,
        "Merge an idle agent into a destination already covering all its grants, preserving resumable work.";
    "get_agent_avatar_configuration", "read", ListAgentsInput => AvatarConfiguration,
        "Whether avatar generation is configured; no account details are returned.";
    "list_agent_accounts", "read", AgentInput => ListAgentAccountsOutput,
        "List the member accounts the owner allowed to use an agent; the owner uses every agent. Only the owner gives or removes this access, from the apps.";
    "get_agent_browser_profile", "read", AgentInput => AgentBrowserProfile,
        "Read non-sensitive status metadata for an agent's encrypted persistent Patchright browser profile (enabled, saved state, active use, size, timestamps). Never returns cookies or storage.";
    "delete_agent_browser_profile", "manage", AgentInput => DeleteAgentBrowserProfileOutput,
        "Delete an agent's encrypted persistent browser profile when not in use by an active conversation.";
    "generate_agent_avatar", "manage", AgentInput => Agent,
        "Schedule an agent portrait. Read get_agent for generation status.";
}

impl AgentOperation {
    fn annotations(&self) -> Value {
        serde_json::json!({
            "readOnlyHint": self.scope == "read" || self.name == "preview_agent",
            "destructiveHint": self.scope != "read" && self.name != "preview_agent",
            "openWorldHint": self.name == "generate_agent_avatar",
        })
    }

    pub(crate) async fn invoke(
        &self,
        s: &Arc<Service>,
        input: Value,
        context: ResumeContext,
    ) -> Result<Value> {
        Box::pin(self.invoke_inner(s, input, context)).await
    }

    async fn invoke_inner(
        &self,
        s: &Arc<Service>,
        input: Value,
        context: ResumeContext,
    ) -> Result<Value> {
        use cairn_contracts::*;
        if matches!(
            self.name,
            "get_agent_plugin_grants" | "replace_agent_plugin_grants"
        ) {
            let installation = matches!(&context, ResumeContext::Installation(_));
            let writer = crate::conversation_writers::EntryWriter::of_context(&context);
            let authority =
                crate::capabilities::plugin_packages::Authority::for_grants(s, context, self.scope)
                    .await?;
            if self.name == "replace_agent_plugin_grants" {
                return Ok(serde_json::to_value(
                    crate::plugins::grants::replace(
                        s,
                        decode(input)?,
                        authority,
                        installation,
                        writer,
                    )
                    .await?,
                )?);
            }
            let input: AgentInput = decode(input)?;
            authority.recheck(s).await?;
            return s
                .store
                .read(move |db| {
                    authority.authorize(db)?;
                    Ok(serde_json::to_value(
                        db.agent_plugin_grants(&input.agent_id.to_string())?,
                    )?)
                })
                .await;
        }
        let merge_authority = if self.name == "merge_agents" {
            Some(
                crate::capabilities::plugin_packages::Authority::for_grants(
                    s,
                    context.clone(),
                    "manage",
                )
                .await?,
            )
        } else {
            None
        };
        let writer = crate::conversation_writers::EntryWriter::of_context(&context);
        let (editor, bearer) = match context {
            ResumeContext::Human(_) => (crate::service::AgentEditor::Owner, None),
            ResumeContext::Public(scopes, _) => {
                if !scopes.iter().any(|scope| scope == self.scope) {
                    return Err(Error::forbidden(format!(
                        "The {} scope is required.",
                        self.scope
                    )));
                }
                (crate::service::AgentEditor::Installation, None)
            }
            ResumeContext::Installation(bearer) => {
                crate::installation_mcp::authorize(s, &bearer).await?;
                (crate::service::AgentEditor::Installation, Some(bearer))
            }
        };
        let authorization =
            crate::installation_mcp::management_authorization(s, bearer.as_deref()).await?;
        match self.name {
            "set_agent_avatar" => {
                let input: SetAgentAvatarInput = decode(input)?;
                Ok(serde_json::to_value(
                    s.avatars
                        .upload_live(s, &input.agent_id.to_string(), &input.data, authorization)
                        .await?,
                )?)
            }
            "save_agent" => Ok(serde_json::to_value(
                s.save_profile_live(
                    crate::agents::SaveProfile::Create(decode(input)?),
                    editor,
                    writer,
                    authorization,
                )
                .await?,
            )?),
            "replace_agent" => Ok(serde_json::to_value(
                s.save_profile_live(
                    crate::agents::SaveProfile::Replace(decode(input)?),
                    editor,
                    writer,
                    authorization,
                )
                .await?,
            )?),
            "preview_agent" => Ok(serde_json::to_value(
                s.agent_preview_live(decode(input)?, authorization).await?,
            )?),
            "merge_agents" => {
                let input: MergeAgentsInput = decode(input)?;
                let authorization = if editor == crate::service::AgentEditor::Installation {
                    crate::agent_administration::guard_edit(
                        s,
                        authorization,
                        bearer,
                        vec![input.source_id, input.target_id],
                    )
                    .await?
                } else {
                    authorization
                };
                Ok(serde_json::to_value(
                    s.merge_agents_live(input, authorization, merge_authority)
                        .await?,
                )?)
            }
            "generate_agent_avatar" => {
                let input: AgentInput = decode(input)?;
                Ok(serde_json::to_value(
                    s.avatars
                        .generate_live(s, &input.agent_id.to_string(), authorization)
                        .await?,
                )?)
            }
            "delete_agent" => {
                let input: AgentInput = decode(input)?;
                let id = input.agent_id.to_string();
                let authorization = if editor == crate::service::AgentEditor::Installation {
                    crate::agent_administration::guard_edit(
                        s,
                        authorization,
                        bearer,
                        vec![input.agent_id],
                    )
                    .await?
                } else {
                    authorization
                };
                crate::browser_profiles::BrowserProfiles::remove_with_agent(
                    s,
                    id.clone(),
                    move |service| async move {
                        authorization.recheck().await?;
                        service
                            .store
                            .transaction(move |db| {
                                authorization.authorize(db)?;
                                crate::error::required(db.agent(&id)?, "Agent not found")?;
                                crate::service::ensure_removable(db, "agents", &id)?;
                                crate::service::forget_agent(db, &id)?;
                                db.remove_agent(&id)
                            })
                            .await?;
                        Ok(((), true))
                    },
                )
                .await?;
                Ok(serde_json::to_value(DeleteAgentOutput { deleted: true })?)
            }
            "get_agent_browser_profile" => {
                let input: AgentInput = decode(input)?;
                Ok(serde_json::to_value(
                    s.browser_profiles
                        .status(s, input.agent_id, authorization)
                        .await?,
                )?)
            }
            "delete_agent_browser_profile" => {
                let input: AgentInput = decode(input)?;
                Ok(serde_json::to_value(
                    s.browser_profiles
                        .delete(s, input.agent_id, authorization)
                        .await?,
                )?)
            }
            "list_agent_accounts" => {
                let input: AgentInput = decode(input)?;
                // The owner sees who may use the agent now, not an ended membership's entry.
                crate::agent_access::confirm_memberships(s).await;
                s.store
                    .read(move |db| {
                        let tx = rusqlite::Transaction::new_unchecked(
                            db.0,
                            rusqlite::TransactionBehavior::Deferred,
                        )?;
                        let db = Db(&tx);
                        authorization.authorize(&db)?;
                        let output = crate::agent_access::list(&db, input.agent_id)?;
                        tx.commit()?;
                        Ok(serde_json::to_value(output)?)
                    })
                    .await
            }
            name => {
                let agent_id = if name == "get_agent" {
                    Some(decode::<AgentInput>(input)?.agent_id)
                } else {
                    let _: ListAgentsInput = decode(input)?;
                    None
                };
                let configured = if name == "get_agent_avatar_configuration" {
                    s.avatars.configured(s).await?
                } else {
                    false
                };
                let list = name == "list_agents";
                s.store
                    .read(move |db| {
                        let tx = rusqlite::Transaction::new_unchecked(
                            db.0,
                            rusqlite::TransactionBehavior::Deferred,
                        )?;
                        let db = Db(&tx);
                        authorization.authorize(&db)?;
                        let result = if let Some(id) = agent_id {
                            serde_json::to_value(crate::error::required(
                                db.agent(&id.to_string())?,
                                "Agent not found",
                            )?)?
                        } else if list {
                            serde_json::to_value(ListAgentsOutput {
                                agents: db.agents()?,
                            })?
                        } else {
                            serde_json::to_value(AvatarConfiguration { configured })?
                        };
                        tx.commit()?;
                        Ok(result)
                    })
                    .await
            }
        }
    }
}

mod mcps;

pub(crate) use mcps::{MCP_OPERATIONS, McpOperation, mcp_operation};

/// Plugin management retains one named entry with a closed, generated command
/// union. Manifest payloads do not supply authority or Cairn configuration keys.
pub(crate) struct ManagePlugin;

pub(crate) const MANAGE_PLUGIN: ManagePlugin = ManagePlugin;

impl ManagePlugin {
    pub(crate) fn descriptor(&self) -> Value {
        serde_json::json!({
            "name": "manage_plugin",
            "description": "Configure a plugin instance with a typed command. Setup and sign-in keep credentials on the host. Agents cannot grant plugin access through setup or turn on owner-only switches. Agent administrators cannot approve bot delegations and agents cannot approve native delegations; the owner does so in the apps.",
            "inputSchema": cairn_contracts::schema_for::<cairn_contracts::ManagePluginInput>(cairn_contracts::Contract::Deserialize),
            "outputSchema": cairn_contracts::schema_for::<cairn_contracts::ManagePluginOutput>(cairn_contracts::Contract::Serialize),
            "_meta": { "securitySchemes": [{ "type": "oauth2", "scopes": ["manage"] }] },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": true },
        })
    }

    pub(crate) async fn invoke(
        &self,
        s: &Arc<Service>,
        input: Value,
        context: ResumeContext,
    ) -> Result<Value> {
        let bearer = match context {
            ResumeContext::Human(_) => None,
            ResumeContext::Public(scopes, _) => {
                if !scopes.iter().any(|scope| scope == "manage") {
                    return Err(Error::forbidden("The manage scope is required."));
                }
                None
            }
            ResumeContext::Installation(bearer) => Some(bearer),
        };
        let input = crate::plugins::management::decode(input)?;
        Ok(serde_json::to_value(
            Box::pin(crate::plugins::management::invoke(
                s,
                input,
                bearer.as_deref(),
                false,
                None,
            ))
            .await?,
        )?)
    }
}

pub(crate) mod plugin_packages;

pub(crate) use plugin_packages::{PLUGIN_PACKAGE_OPERATIONS, plugin_package_operation};

pub(crate) mod nodes;

pub(crate) use nodes::{NODE_OPERATIONS, NodeOperation, node_operation};

pub(crate) mod accounts;

pub(crate) use accounts::{ACCOUNT_OPERATIONS, AccountOperation, account_operation};

pub(crate) mod conversations;

pub(crate) use conversations::{CHAT_OPERATIONS, chat_operation};

pub(crate) mod personal;

pub(crate) use personal::{PERSONAL_OPERATIONS, personal_operation};

pub(crate) mod settings;

pub(crate) use settings::{SETTINGS_OPERATIONS, settings_operation};

mod resources;

pub(crate) use resources::{
    RESOURCE_OPERATIONS, ResourceOperation, resource_operation, stage_resource_upload,
};

pub(crate) mod artifacts;

pub(crate) use artifacts::{ARTIFACT_OPERATIONS, artifact_operation};
