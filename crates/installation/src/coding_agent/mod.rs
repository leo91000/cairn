//! Native execution differences between coding agents. Account selection, workspace
//! ownership and execution lifecycle stay in their existing shared services.
mod acp;
mod antigravity;
pub mod antigravity_runtime;
mod claude;
pub mod claude_process;
pub mod claude_session;
mod codex;
pub(crate) mod codex_background;
pub(crate) mod codex_login;
pub mod codex_process;
pub mod mcp;
mod opencode;
pub mod opencode_runtime;

use crate::{
    accounts::Lease,
    config::Config,
    error::{Error, Result},
    process::Environment,
    provider::Provider,
    service::Service,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub(crate) const SAVED_CODEX_SESSION_UNAVAILABLE: &str = "The saved Codex conversation is unavailable. Working files were preserved; review them before starting a new run.";

pub(crate) const SAVED_CODEX_SESSION_UNVERIFIED: &str =
    "Cairn could not verify the saved Codex conversation. Working files were preserved.";

pub(crate) async fn read_model_catalog(
    s: &Service,
    provider: Provider,
    availability_only: bool,
) -> Result<Value> {
    if availability_only {
        s.accounts.initialize(s).await?;
        return Ok(serde_json::to_value(cairn_contracts::ModelCatalog {
            connected: Some(connection_available(s, provider).await?),
            ..cairn_contracts::ModelCatalog::default()
        })?);
    }

    let mut catalog = match provider.adapter().model_catalog(s).await {
        Ok(catalog) => catalog,
        Err(error) if matches!(error.status, 502..=504) => json!({
            "models": [],
            "checkedAt": null,
            "stale": true,
            "error": "The model catalog is temporarily unavailable. Retry to refresh models.",
        }),
        Err(error) => return Err(error),
    };

    // Provider inventory can fail independently of the account pool.
    let connected = connection_available(s, provider).await?;
    let fields = catalog
        .as_object_mut()
        .ok_or_else(|| Error::bad_gateway("The coding agent returned an invalid model catalog."))?;
    fields.insert("connected".into(), json!(connected));
    Ok(catalog)
}

async fn connection_available(s: &Service, provider: Provider) -> Result<bool> {
    if provider == Provider::Codex && !provider.driver().managed(s).await? {
        Ok(crate::accounts::codex::host_login_present(s).await)
    } else {
        Ok(!s.accounts.needs_attention(s, provider).await?)
    }
}

/// The native CLI configuration and session protocol for one coding agent.
/// Credentials and usage remain the responsibility of `accounts::Driver`.
#[async_trait::async_trait]
pub trait ExecutionAdapter: Send + Sync {
    fn binary<'a>(&self, config: &'a Config) -> &'a str;

    fn set_binary(&self, config: &mut Config, binary: String);

    fn state_directory(&self) -> &'static str;

    fn state_home(&self, directory: &Path, isolated: bool) -> PathBuf;

    /// Isolates state and inherited credentials even when this CLI is invoked as a tool.
    fn isolate_environment(&self, env: &mut Environment, home: &Path);

    fn configure_environment(&self, env: &mut Environment, home: &Path) {
        self.isolate_environment(env, home);
    }

    /// Whether plan turns can run on this engine: Cairn must be able to enforce
    /// their read-only boundary, not only ask the model to respect it.
    fn plan_turns(&self) -> bool {
        false
    }

    fn validate_agent(&self, agent: &Value) -> Result<()>;

    fn chat_mcp(&self, mcp: &Value) -> Value;

    fn mcp_configuration(&self, configuration: &mcp::Configuration) -> Result<Value>;

    /// Whether access-only credential files need reimporting on a retained disk.
    fn refresh_state_on_resume(&self) -> bool;

    async fn prepare_isolated_home(
        &self,
        config: &Config,
        home: &Path,
        account_home: Option<&Path>,
    ) -> Result<()>;

    async fn prepare_home(
        &self,
        s: &Service,
        home: &Path,
        isolated: bool,
        account: Option<&mut Lease>,
    ) -> Result<()>;

    async fn rotate_account(
        &self,
        s: &Service,
        account: &mut Lease,
        previous_home: &Path,
        isolated: bool,
    ) -> Result<()>;

    async fn configure_plan(
        &self,
        s: &Service,
        plan: &mut Value,
        account: Option<&Lease>,
    ) -> Result<()>;

    async fn model_catalog(&self, s: &Service) -> Result<Value>;

    async fn resume_session(
        &self,
        s: &Service,
        run: &Value,
        home: &Path,
        cwd: &Path,
    ) -> Result<String>;

    async fn run(
        &self,
        config: &Config,
        plan: Value,
        events: mpsc::Sender<Value>,
        stop: CancellationToken,
    ) -> Result<()>;
}

impl Provider {
    /// Keep every installed coding agent's inherited credentials out of the run.
    /// Other native CLIs invoked as tools must also use this run's private state.
    pub fn configure_run_environment(
        self,
        env: &mut Environment,
        directory: &Path,
        isolated: bool,
        active_home: &Path,
    ) {
        for provider in Self::ALL {
            let adapter = provider.adapter();
            adapter.isolate_environment(env, &adapter.state_home(directory, isolated));
        }
        self.adapter().configure_environment(env, active_home);
    }

    pub fn adapter(self) -> &'static dyn ExecutionAdapter {
        match self {
            Self::Codex => &codex::Codex,
            Self::Claude => &claude::Claude,
            Self::Opencode => &opencode::Opencode,
            Self::Antigravity => &antigravity::Antigravity,
        }
    }
}
