//! Typed management operations shared by HTTP and both MCP transports.
use crate::{
    error::{Error, Result},
    http::Input,
    service::Service,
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

    /// A public grant reaches only the operations of its scopes. The apps and an
    /// installation grant have their own admission checks.
    pub(crate) fn require_scope(&self, scope: &str) -> Result<()> {
        match self {
            Self::Public(scopes, _) => require_scope(scopes, scope),
            Self::Human(_) | Self::Installation(_) => Ok(()),
        }
    }

    /// Admission of a management operation: the scope of a public grant, or the live
    /// grant of the returned execution token. The apps enforce their own role before
    /// dispatch.
    pub(crate) async fn management(
        self,
        s: &Service,
        scope: &str,
    ) -> Result<(Option<String>, crate::authorization::Authorization)> {
        self.require_scope(scope)?;
        let bearer = match self {
            Self::Human(_) | Self::Public(..) => None,
            Self::Installation(bearer) => Some(bearer),
        };
        let authorize =
            crate::installation_mcp::management_authorization(s, bearer.as_deref()).await?;
        Ok((bearer, authorize))
    }
}

pub(crate) fn require_scope(granted: &[String], scope: &str) -> Result<()> {
    if granted.iter().any(|held| held == scope) {
        return Ok(());
    }
    Err(Error::forbidden(format!("The {scope} scope is required.")))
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
// supplies its own annotations and handler, including all authorization checks, and
// dispatches exhaustively on the generated identifier.
//
// `[outside]` declares that an operation returns no content of another conversation,
// run or task. An unmarked operation reaches the caller's conversation (ADR-0075).
macro_rules! operations {
    (
        $kind:ident, $id:ident, $list:ident, $lookup:ident;
        $(
            $variant:ident = $name:literal, $scope:literal $([$reach:ident])?,
            $input:ty => $output:ty, $description:expr;
        )+
    ) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum $id {
            $($variant),+
        }

        pub(crate) struct $kind {
            id: $id,
            pub name: &'static str,
            pub outside_conversations: bool,
            scope: &'static str,
            description: &'static str,
            input: fn(cairn_contracts::Contract) -> serde_json::Value,
            output: fn(cairn_contracts::Contract) -> serde_json::Value,
        }

        pub(crate) const $list: &[$kind] = &[$(
            $kind {
                id: $id::$variant,
                name: $name,
                outside_conversations: $crate::capabilities::outside_conversations!($($reach)?),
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

macro_rules! outside_conversations {
    () => {
        false
    };
    (outside) => {
        true
    };
}

pub(crate) use operations;
pub(crate) use outside_conversations;

pub(crate) fn standard_annotations(read_only: bool) -> Value {
    serde_json::json!({
        "readOnlyHint": read_only,
        "destructiveHint": !read_only,
        "openWorldHint": !read_only,
    })
}

crate::capabilities::operations! {
    ProjectOperation, ProjectOperationId, PROJECT_OPERATIONS, project_operation;
    ListProjects = "list_projects", "read" [outside], ListProjectsInput => ListProjectsOutput,
        "List registered projects.";
    GetProject = "get_project", "read" [outside], ProjectInput => Project,
        "Read a registered project.";
    SaveProject = "save_project", "manage" [outside], CreateProjectInput => Project,
        "Create a project; creationId makes retries return the same project.";
    ReplaceProject = "replace_project", "manage" [outside], ReplaceProjectInput => Project,
        "Replace all project settings using the current revision.";
    DeleteProject = "delete_project", "manage" [outside], ProjectInput => DeleteProjectOutput,
        "Delete an unused project; assigned projects, tasks and active work prevent deletion.";
}

pub(crate) fn decode<T: serde::de::DeserializeOwned>(input: Value) -> Result<T> {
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
        let (_, authorize) = context.management(s, self.scope).await?;
        match self.id {
            ProjectOperationId::SaveProject => Ok(serde_json::to_value(
                s.create_project_live(decode(input)?, None, authorize)
                    .await?,
            )?),
            ProjectOperationId::ReplaceProject => Ok(serde_json::to_value(
                s.replace_project_live(decode(input)?, authorize).await?,
            )?),
            ProjectOperationId::DeleteProject => {
                let input: ProjectInput = decode(input)?;
                s.delete_project_live(input.project_id, authorize).await?;
                Ok(serde_json::to_value(DeleteProjectOutput { deleted: true })?)
            }
            ProjectOperationId::ListProjects => {
                let _: ListProjectsInput = decode(input)?;
                s.store
                    .read_snapshot(move |db| {
                        authorize.authorize(db)?;
                        let output = ListProjectsOutput {
                            projects: db.projects()?,
                        };
                        Ok(serde_json::to_value(output)?)
                    })
                    .await
            }
            ProjectOperationId::GetProject => {
                let input: ProjectInput = decode(input)?;
                s.store
                    .read_snapshot(move |db| {
                        authorize.authorize(db)?;
                        let project = crate::error::required(
                            db.project(&input.project_id.to_string())?,
                            "Project not found",
                        )?;
                        Ok(serde_json::to_value(project)?)
                    })
                    .await
            }
        }
    }
}

crate::capabilities::operations! {
    AgentOperation, AgentOperationId, AGENT_OPERATIONS, agent_operation;
    ManageSecretReferences = "manage_secret_references", "manage", SecretReferenceManagement => SecretReferencesResult,
        "Manage agent browser reference profiles without values or consent. Installation agents can manage only their own. list returns profiles with dependent chatId/requestId pairs and eligible accounts. browse accountId then vault then item for fields. validate or save with accountId and op:// reference. save requires name and verification from validate for that field. Replace or delete with profileId and current revision, revoking all dependent approvals.";
    GetAgentPluginGrants = "get_agent_plugin_grants", "read" [outside], AgentInput => AgentPluginGrants,
        "Read full and selected per-instance plugin contributions, resource restrictions and explicit run credential suppliers.";
    ReplaceAgentPluginGrants = "replace_agent_plugin_grants", "manage" [outside], ReplaceAgentPluginGrantsInput => AgentPluginGrants,
        "Replace plugin grants at the agent revision. Public MCP with manage may change grants and credential suppliers. Installation agents can reduce grants subject to rule protections. In a direct owner conversation, installation access also allows granting the caller’s own contributions, resource scopes and selected run credential suppliers to idle agents used only by the owner and their rules.";
    SetAgentAvatar = "set_agent_avatar", "manage" [outside], SetAgentAvatarInput => Agent,
        "Upload a PNG, JPEG or WebP portrait as base64 (at most 5 MiB); normalization and status match the apps.";
    ListAgents = "list_agents", "read" [outside], ListAgentsInput => ListAgentsOutput,
        "List typed agent profiles.";
    GetAgent = "get_agent", "read" [outside], AgentInput => Agent,
        "Read an agent profile and its portrait status.";
    SaveAgent = "save_agent", "manage" [outside], CreateAgentInput => Agent,
        "Create an agent with a stable optional creationId. followupMode defaults to autonomous and also accepts ask or disabled. fallback names a second coding agent or model: a turn moves to it when no account can run the first one, before it starts or when its usage runs out while it works, and the conversation stays there until someone chooses another model. access.backend=auto chooses an available authorized VM or native node; nodePriorities lists preferred authorized nodes in order. Existing conversations keep their environment. Only the owner in the apps can set access.agentAdministration. In a direct owner conversation, installation access includes granting the caller’s own rights. Explicit nativeNodeReviews additionally require access.agentAdministration. Choose run credentials with replace_agent_plugin_grants.";
    ReplaceAgent = "replace_agent", "manage" [outside], ReplaceAgentInput => Agent,
        "Omit followupMode to retain it, or fallback to retain it while it stays usable with the new settings; fallback.provider=null removes the fallback. Installation agents can reduce follow-up autonomy only. Replace all settings at the expected revision, including access.backend (auto, firecracker or native) and ordered nodePriorities. Owner-granted exclusiveNodes may target matching VM or native nodes whose runtime supports reservations. Priorities confer no access. In a direct owner conversation, installation access includes expanding permissions within the caller’s own rights on idle agents used only by the owner and their rules. Explicit review.nativeNodeReviews also requires access.agentAdministration. Only the owner can change agent administration or reapprove bot delegations.";
    DeleteAgent = "delete_agent", "manage" [outside], AgentInput => DeleteAgentOutput,
        "Delete an unused agent.";
    PreviewAgent = "preview_agent", "manage" [outside], ReplaceAgentInput => AgentPreview,
        "Preview work and delegations affected by a replacement, without writing.";
    MergeAgents = "merge_agents", "manage" [outside], MergeAgentsInput => MergeAgentsOutput,
        "Merge an idle agent into a destination already covering all its grants, preserving resumable work.";
    GetAgentAvatarConfiguration = "get_agent_avatar_configuration", "read" [outside], ListAgentsInput => AvatarConfiguration,
        "Whether avatar generation is configured; no account details are returned.";
    ListAgentAccounts = "list_agent_accounts", "read" [outside], AgentInput => ListAgentAccountsOutput,
        "List the member accounts the owner allowed to use an agent; the owner uses every agent. Only the owner gives or removes this access, from the apps.";
    GetAgentBrowserProfile = "get_agent_browser_profile", "read" [outside], AgentInput => AgentBrowserProfile,
        "Read non-sensitive status metadata for an agent's encrypted persistent Patchright browser profile (enabled, saved state, active use, size, timestamps). Never returns cookies or storage.";
    DeleteAgentBrowserProfile = "delete_agent_browser_profile", "manage" [outside], AgentInput => DeleteAgentBrowserProfileOutput,
        "Delete an agent's encrypted persistent browser profile when not in use by an active conversation.";
    GenerateAgentAvatar = "generate_agent_avatar", "manage" [outside], AgentInput => Agent,
        "Schedule an agent portrait. Read get_agent for generation status.";
}

impl AgentOperation {
    fn annotations(&self) -> Value {
        serde_json::json!({
            "readOnlyHint": self.scope == "read" || self.id == AgentOperationId::PreviewAgent,
            "destructiveHint": self.scope != "read" && self.id != AgentOperationId::PreviewAgent,
            "openWorldHint": self.id == AgentOperationId::GenerateAgentAvatar,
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
            self.id,
            AgentOperationId::GetAgentPluginGrants | AgentOperationId::ReplaceAgentPluginGrants
        ) {
            let installation = matches!(&context, ResumeContext::Installation(_));
            let writer = crate::conversation_writers::EntryWriter::of_context(&context);
            let authority =
                crate::capabilities::plugin_packages::Authority::for_grants(s, context, self.scope)
                    .await?;
            if self.id == AgentOperationId::ReplaceAgentPluginGrants {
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
        let merge_authority = if self.id == AgentOperationId::MergeAgents {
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
        let editor = match &context {
            ResumeContext::Human(_) => crate::service::AgentEditor::Owner,
            ResumeContext::Public(..) | ResumeContext::Installation(_) => {
                crate::service::AgentEditor::Installation
            }
        };
        let (bearer, authorization) = context.management(s, self.scope).await?;
        match self.id {
            AgentOperationId::ManageSecretReferences => {
                Box::pin(crate::secret_handoff::references(
                    s,
                    input,
                    bearer,
                    authorization,
                ))
                .await
            }
            AgentOperationId::SetAgentAvatar => {
                let input: SetAgentAvatarInput = decode(input)?;
                Ok(serde_json::to_value(
                    s.avatars
                        .upload_live(s, &input.agent_id.to_string(), &input.data, authorization)
                        .await?,
                )?)
            }
            AgentOperationId::SaveAgent => Ok(serde_json::to_value(
                s.save_profile_live(
                    crate::agents::SaveProfile::Create(decode(input)?),
                    editor,
                    writer,
                    authorization,
                )
                .await?,
            )?),
            AgentOperationId::ReplaceAgent => Ok(serde_json::to_value(
                s.save_profile_live(
                    crate::agents::SaveProfile::Replace(decode(input)?),
                    editor,
                    writer,
                    authorization,
                )
                .await?,
            )?),
            AgentOperationId::PreviewAgent => Ok(serde_json::to_value(
                s.agent_preview_live(decode(input)?, authorization).await?,
            )?),
            AgentOperationId::MergeAgents => {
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
            AgentOperationId::GenerateAgentAvatar => {
                let input: AgentInput = decode(input)?;
                Ok(serde_json::to_value(
                    s.avatars
                        .generate_live(s, &input.agent_id.to_string(), authorization)
                        .await?,
                )?)
            }
            AgentOperationId::DeleteAgent => {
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
            AgentOperationId::GetAgentBrowserProfile => {
                let input: AgentInput = decode(input)?;
                Ok(serde_json::to_value(
                    s.browser_profiles
                        .status(s, input.agent_id, authorization)
                        .await?,
                )?)
            }
            AgentOperationId::DeleteAgentBrowserProfile => {
                let input: AgentInput = decode(input)?;
                Ok(serde_json::to_value(
                    s.browser_profiles
                        .delete(s, input.agent_id, authorization)
                        .await?,
                )?)
            }
            AgentOperationId::ListAgentAccounts => {
                let input: AgentInput = decode(input)?;
                // The owner sees who may use the agent now, not an ended membership's entry.
                crate::agent_access::confirm_memberships(s).await;
                s.store
                    .read_snapshot(move |db| {
                        authorization.authorize(db)?;
                        let output = crate::agent_access::list(db, input.agent_id)?;
                        Ok(serde_json::to_value(output)?)
                    })
                    .await
            }
            AgentOperationId::ListAgents => {
                let _: ListAgentsInput = decode(input)?;
                s.store
                    .read_snapshot(move |db| {
                        authorization.authorize(db)?;
                        let agents = db.agents()?;
                        Ok(serde_json::to_value(ListAgentsOutput { agents })?)
                    })
                    .await
            }
            AgentOperationId::GetAgent => {
                let input: AgentInput = decode(input)?;
                s.store
                    .read_snapshot(move |db| {
                        authorization.authorize(db)?;
                        let agent = db.agent(&input.agent_id.to_string())?;
                        let agent = crate::error::required(agent, "Agent not found")?;
                        Ok(serde_json::to_value(agent)?)
                    })
                    .await
            }
            AgentOperationId::GetAgentAvatarConfiguration => {
                let _: ListAgentsInput = decode(input)?;
                let configured = s.avatars.configured(s).await?;
                s.store
                    .read(move |db| {
                        authorization.authorize(db)?;
                        Ok(serde_json::to_value(AvatarConfiguration { configured })?)
                    })
                    .await
            }
            AgentOperationId::GetAgentPluginGrants | AgentOperationId::ReplaceAgentPluginGrants => {
                unreachable!("plugin grants are served above")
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
        context.require_scope("manage")?;
        let bearer = match context {
            ResumeContext::Human(_) | ResumeContext::Public(..) => None,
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

mod chat_resources;

pub(crate) use chat_resources::{
    CHAT_RESOURCE_OPERATIONS, ChatResourceOperation, chat_resource_operation,
};
