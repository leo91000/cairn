//! Native execution differences between coding agents. Account selection, workspace
//! ownership and execution lifecycle stay in their existing shared services.
mod acp;
mod antigravity;
pub mod antigravity_runtime;
pub(crate) mod catalog;
mod claude;
pub mod claude_process;
pub mod claude_session;
mod codex;
pub(crate) mod codex_background;
pub(crate) mod codex_login;
pub mod codex_process;
mod generic;
pub(crate) mod generic_runtime;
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
    skills::private_dir,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

// Saved receipts replay chat.delivered even without launching a provider.
// Only live admission of this turn can identify a trial's observed model.
fn comparison_accepted(plan: &Value, id: &str) -> Option<Value> {
    (plan["comparison"] == true && plan["execution"]["messageId"] == id).then(|| {
        json!({
            "type": "comparison.accepted",
            "messageId": id,
        })
    })
}

/// An execution that compacts the native context instead of delivering a message.
fn compacting(plan: &Value) -> bool {
    plan["execution"]["operation"] == "compact"
}

/// A plain `MAJOR.MINOR.PATCH` release.
fn parse_release(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.split('.').map(|part| {
        (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())
            .flatten()
    });
    let release = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(release)
}

fn stopped(status: u16, message: &str) -> Error {
    Error::coded(
        status,
        crate::background_jobs::environment::ADAPTER_STOPPED,
        message,
    )
}

pub(crate) async fn read_model_catalog(
    s: &Service,
    provider: Provider,
    availability_only: bool,
) -> Result<Value> {
    if availability_only {
        s.accounts.initialize(s).await?;
        return Ok(serde_json::to_value(cairn_contracts::ModelCatalog {
            connected: connection_available(s, provider).await?,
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

    fn state_home(&self, directory: &Path, _isolated: bool) -> PathBuf {
        directory.join("home").join(self.state_directory())
    }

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

    async fn prepare_isolated_home(
        &self,
        _config: &Config,
        home: &Path,
        _account_home: Option<&Path>,
    ) -> Result<()> {
        private_dir(&home.join(self.state_directory())).await
    }

    async fn prepare_home(
        &self,
        _s: &Service,
        home: &Path,
        _isolated: bool,
        _account: Option<&mut Lease>,
    ) -> Result<()> {
        private_dir(home).await
    }

    async fn rotate_account(
        &self,
        s: &Service,
        account: &mut Lease,
        previous_home: &Path,
        _isolated: bool,
    ) -> Result<()> {
        s.accounts.relocate(s, account, previous_home).await
    }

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
            Self::Acp => &generic::Acp,
        }
    }
}
