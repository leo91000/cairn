use std::{future::Future, pin::Pin};

use super::{ResumeContext, decode};
use crate::{
    error::{Error, Result},
    service::Service,
};
use cairn_contracts::*;
use serde_json::{Value, json};

crate::capabilities::operations! {
    McpOperation, MCP_OPERATIONS, mcp_operation;
    "list_mcps", "read", ListMcpsInput => ListMcpsOutput,
        "List external MCP connections without credentials.";
    "create_mcp", "manage", McpInput => McpView,
        "Create an external MCP connection. Credentials are encrypted separately.";
    "update_mcp", "manage", UpdateMcpInput => McpView,
        "Replace connection settings using the current revision.";
    "probe_mcp", "manage", ProbeMcpInput => ProbeMcpOutput,
        "Inspect an unsaved HTTP endpoint without credentials: whether it answers, the sign-in it asks for and its name. Records an audit entry and creates no connection.";
    "test_mcp", "manage", TestMcpInput => McpView,
        "Discover tools using the connection's current credentials. Specify a revision to test only that saved configuration.";
    "disconnect_mcp", "manage", McpIdInput => McpMutationOutput,
        "Remove connection credentials and invalidate its active grants.";
    "delete_mcp", "manage", McpIdInput => McpMutationOutput,
        "Delete a connection and revoke agent selections.";
    "begin_mcp_connection", "manage", BeginMcpInput => BeginMcpOutput,
        "Begin OAuth sign-in for the current configuration or the specified revision. Agents receive the human management URL; only an authenticated human session can authorize.";
    "mcp_connection_status", "manage", McpIdInput => McpConnectionStatus,
        "Read OAuth sign-in status. Only the initiating human session can complete its native callback.";
    "cancel_mcp_connection", "manage", McpIdInput => McpMutationOutput,
        "Cancel pending OAuth sign-in without removing existing credentials.";
}

impl McpOperation {
    fn annotations(&self) -> Value {
        crate::capabilities::standard_annotations(self.scope == "read")
    }

    /// `binding` is supplied only by the authenticated HTTP adapter, never command JSON.
    pub(crate) fn invoke<'a>(
        &'a self,
        s: &'a Service,
        input: Value,
        context: ResumeContext,
        binding: Option<String>,
    ) -> Pin<Box<dyn Future<Output = Result<Value>> + Send + 'a>> {
        // Keep OAuth and catalogue discovery off the shared MCP dispatch stack.
        Box::pin(self.invoke_inner(s, input, context, binding))
    }

    async fn invoke_inner(
        &self,
        s: &Service,
        input: Value,
        context: ResumeContext,
        binding: Option<String>,
    ) -> Result<Value> {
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
            "list_mcps" => {
                let _: ListMcpsInput = decode(input)?;
                s.store
                    .read({
                        let authorize = authorize.clone();
                        move |db| authorize.authorize(db)
                    })
                    .await?;
                let mcps = s.mcps.list(s).await?;
                authorize.recheck().await?;
                s.store.read(move |db| authorize.authorize(db)).await?;
                Ok(json!({"mcps":mcps}))
            }
            "create_mcp" => {
                let input: McpInput = decode(input)?;
                Ok(serde_json::to_value(
                    s.mcps.save_live(s, input, None, None, authorize).await?,
                )?)
            }
            "update_mcp" => {
                let input: UpdateMcpInput = decode(input)?;
                s.mcps.assert_management(s, &input.id).await?;
                Ok(serde_json::to_value(
                    s.mcps
                        .save_live(
                            s,
                            input.connection.into(),
                            Some(&input.id),
                            Some(input.revision),
                            authorize,
                        )
                        .await?,
                )?)
            }
            "probe_mcp" => {
                let input: ProbeMcpInput = decode(input)?;
                Ok(serde_json::to_value(
                    s.mcps.probe_live(s, input, authorize).await?,
                )?)
            }
            "test_mcp" => {
                let input: TestMcpInput = decode(input)?;
                s.mcps.assert_management(s, &input.id).await?;
                Ok(serde_json::to_value(
                    s.mcps
                        .test_live(s, &input.id, input.revision, authorize)
                        .await?,
                )?)
            }
            "begin_mcp_connection" => {
                let input: BeginMcpInput = decode(input)?;
                s.mcps.assert_management(s, &input.id).await?;
                if let Some(binding) = binding {
                    return s
                        .mcps
                        .connect_mode(s, &input.id, &binding, input.native, input.revision)
                        .await;
                }
                let server = s.mcps.server(s, &input.id).await?;
                if input
                    .revision
                    .is_some_and(|revision| revision != server.revision)
                {
                    return Err(Error::conflict(crate::mcp_oauth::SIGN_IN_CHANGED));
                }
                if !server.uses_oauth() || !server.is_http() {
                    return Err(Error::bad("This connection does not use OAuth."));
                }
                s.store.read(move |db| authorize.authorize(db)).await?;
                let url = crate::mcps::callback_url(s)
                    .await?
                    .trim_end_matches("/callback")
                    .to_owned();
                Ok(serde_json::to_value(BeginMcpOutput { url })?)
            }
            _ => {
                let input: McpIdInput = decode(input)?;
                s.mcps.assert_management(s, &input.id).await?;
                match self.name {
                    "mcp_connection_status" => {
                        if let Some(binding) = binding {
                            return s.mcps.finish_native_callback(s, &input.id, &binding).await;
                        }
                        let status = s
                            .store
                            .read(move |db| {
                                authorize.authorize(db)?;
                                let server = crate::error::required(
                                    db.mcp_server(&input.id)?,
                                    "MCP connection not found.",
                                )?;
                                let pending: bool = db.0.query_row(
                                    "SELECT EXISTS(SELECT 1 FROM mcp_pending_oauth WHERE server_id=? AND expires_at>?)",
                                    rusqlite::params![input.id, crate::config::now()],
                                    |row| row.get(0),
                                )?;
                                let state_value = serde_json::to_value(server.state)?;
                                let result = state_value.as_str().unwrap().to_owned();

                                Ok(McpConnectionStatus {
                                    pending,
                                    result: Some(result),
                                })
                            })
                            .await?;
                        Ok(serde_json::to_value(status)?)
                    }
                    "cancel_mcp_connection" => {
                        let _guard = s.mcps.lock(&input.id).await;
                        let mut secrets = s.mcps.server_secrets(s, &input.id).await?;
                        secrets.verifier = None;
                        let ciphertext = s
                            .vault
                            .encrypt_bytes(&input.id, &serde_json::to_vec(&secrets)?)?;
                        s.store
                            .transaction(move |db| {
                                authorize.authorize(db)?;
                                crate::error::required(
                                    db.mcp_server(&input.id)?,
                                    "MCP connection not found.",
                                )?;
                                db.cancel_mcp_oauth(&input.id)?;
                                db.save_mcp_credentials(&input.id, &ciphertext)
                            })
                            .await?;
                        Ok(serde_json::to_value(McpMutationOutput {
                            completed: true,
                            revision: None,
                        })?)
                    }
                    _ => {
                        let revision = s
                            .mcps
                            .disconnect_live(s, &input.id, self.name == "delete_mcp", authorize)
                            .await?;
                        Ok(serde_json::to_value(McpMutationOutput {
                            completed: true,
                            revision,
                        })?)
                    }
                }
            }
        }
    }
}
