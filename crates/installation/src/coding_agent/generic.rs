use super::{
    ExecutionAdapter, catalog, generic_runtime,
    mcp::{Configuration, Server},
};
use crate::{
    accounts::Lease,
    config::Config,
    error::{Error, Result},
    process::Environment,
    provider::Provider,
    service::Service,
    validation::text,
};
use serde_json::{Value, json};
use std::path::Path;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub(super) struct Acp;

#[async_trait::async_trait]
impl ExecutionAdapter for Acp {
    // The guest derives the executable only from the authenticated catalog revision.
    fn binary<'a>(&self, _config: &'a Config) -> &'a str {
        "acp"
    }

    fn set_binary(&self, _config: &mut Config, _binary: String) {}

    fn state_directory(&self) -> &'static str {
        ".acp"
    }

    fn isolate_environment(&self, env: &mut Environment, home: &Path) {
        env.retain(|key, _| {
            !key.starts_with("ACP_")
                && !key.starts_with("GROK_")
                && !matches!(
                    key.as_str(),
                    "GEMINI_API_KEY" | "MISTRAL_API_KEY" | "KIRO_API_KEY"
                )
        });
        env.insert("CAIRN_ACP_HOME".into(), home.to_string_lossy().into_owned());
    }

    fn validate_agent(&self, agent: &Value) -> Result<()> {
        let (_, model) = catalog::selection(text(agent, "model"))?;
        let access = crate::service::policy(agent);
        let native = model == catalog::GROK_MODEL && access["backend"] == "native";
        if access["sandbox"] != "yolo" || (!native && access["backend"] != "firecracker") {
            return Err(Error::bad(
                "ACP requires YOLO access in a Firecracker microVM or on a supported native node.",
            ));
        }
        if !text(agent, "speed").is_empty()
            || !text(agent, "reasoning").is_empty()
            || agent["fallback"]["provider"].is_string()
        {
            return Err(Error::bad(
                "ACP does not offer reasoning, speed or automatic fallback.",
            ));
        }
        Ok(())
    }

    fn chat_mcp(&self, mcp: &Value) -> Value {
        json!({"args": [],"acpMcp":mcp["acpMcp"]})
    }

    fn mcp_configuration(&self, configuration: &Configuration) -> Result<Value> {
        if configuration.planning {
            return Err(Error::bad("ACP cannot enforce a read-only Plan turn."));
        }
        let mut servers = Vec::new();
        for (name, server) in &configuration.servers {
            let value = match server {
                // HTTP endpoints are Cairn gateways. The run grant enforces each tool.
                Server::Http { url, .. } => json!({
                    "name":name,
                    "type":"http",
                    "url":url,
                    "headers":[{"name":"Authorization","value":format!("Bearer {}",configuration.token)}],
                }),
                Server::Stdio {
                    command,
                    args,
                    env,
                    enabled_tools,
                    ..
                } => {
                    if enabled_tools.is_some() {
                        return Err(Error::bad(
                            "ACP cannot enforce a tool selection on a command MCP server. Remove this server or use an HTTP gateway.",
                        ));
                    }
                    let entries: Vec<_> = env
                        .iter()
                        .map(|(key, value)| json!({"name":key,"value":value}))
                        .collect();
                    json!({"name":name,"command":command,"args":args,"env":entries})
                }
            };
            servers.push(value);
        }
        Ok(json!({"args":[],"acpMcp":servers}))
    }

    async fn configure_plan(
        &self,
        s: &Service,
        plan: &mut Value,
        account: Option<&Lease>,
    ) -> Result<()> {
        let lease = account.ok_or_else(catalog::invalid_selection)?;
        let model = text(plan, "model");
        let (instance, native) = catalog::selection(model)?;
        if lease.provider != Provider::Acp || lease.account_id != instance || lease.model != model {
            return Err(catalog::invalid_selection());
        }
        let account = s.accounts.account(s, instance).await?;
        let revision = account
            .model_provider
            .as_deref()
            .ok_or_else(catalog::invalid_selection)?;
        if !account.is_active()
            || account.provider != Provider::Acp
            || plan["nativeConfigurationRevision"] != revision
        {
            return Err(Error::conflict(
                "The frozen ACP instance is unavailable. Reconnect its original version.",
            ));
        }
        let profile = catalog::authorized(s, revision).await?;
        if !profile.models.iter().any(|m| m == native) {
            return Err(catalog::invalid_selection());
        }
        plan["acpProfile"] = revision.into();
        Ok(())
    }

    async fn model_catalog(&self, s: &Service) -> Result<Value> {
        let profiles = catalog::profiles(s).await?;
        let mut models = Vec::new();
        for account in s
            .accounts
            .of(s, Provider::Acp)
            .await?
            .into_iter()
            .filter(crate::accounts::Account::is_active)
        {
            let Some(profile) = profiles
                .iter()
                .find(|p| Some(&p.id) == account.model_provider.as_ref())
            else {
                continue;
            };
            for native in &profile.models {
                models.push(json!({
                    "model": format!("{}/{native}",account.id),
                    "displayName": format!("{} · {native}",account.name),
                    "description":profile.name,
                    "serviceTiers":[],
                }));
            }
        }
        Ok(json!({"models":models,"checkedAt":null,"stale":false,"error":""}))
    }

    async fn resume_session(
        &self,
        _s: &Service,
        run: &Value,
        _home: &Path,
        _cwd: &Path,
    ) -> Result<String> {
        generic_runtime::session_id(text(run, "sessionId"))
            .map(str::to_owned)
            .map_err(|_| {
                Error::conflict(
                    "The saved ACP session is unavailable. Working files were preserved.",
                )
            })
    }

    async fn run(
        &self,
        config: &Config,
        plan: Value,
        events: mpsc::Sender<Value>,
        stop: CancellationToken,
    ) -> Result<()> {
        generic_runtime::run(config, plan, events, stop).await
    }
}
