use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::{env, path::PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub data_dir: PathBuf,
    pub home: PathBuf,
    pub workspace_roots: Vec<PathBuf>,
    pub public_url: String,
    pub host: String,
    pub port: u16,
    pub codex_bin: String,
    #[serde(default = "default_claude_bin")]
    pub claude_bin: String,
    #[serde(default = "default_opencode_bin")]
    pub opencode_bin: String,
    #[serde(default = "default_opencode_go_usage_url")]
    pub opencode_go_usage_url: String,
    #[serde(default = "default_antigravity_bin")]
    pub antigravity_bin: String,
    pub concurrency: usize,
    pub logger: bool,
    pub worker_enabled: bool,
    pub runner_url: String,
}

impl Config {
    #[cfg(test)]
    pub(crate) fn for_test(root: &std::path::Path) -> Self {
        Self {
            data_dir: root.join("data"),
            home: root.join("home"),
            workspace_roots: vec![root.into()],
            public_url: "http://localhost:4310".into(),
            host: "127.0.0.1".into(),
            port: 0,
            codex_bin: "unused".into(),
            claude_bin: "unused".into(),
            opencode_bin: "unused".into(),
            opencode_go_usage_url: crate::accounts::opencode::USAGE_URL.into(),
            antigravity_bin: "agy".into(),
            concurrency: 1,
            logger: false,
            worker_enabled: false,
            runner_url: String::new(),
        }
    }

    pub fn load() -> Result<Self> {
        let cwd = env::current_dir()?;
        let get = |key, default: &str| env::var(key).unwrap_or_else(|_| default.to_owned());
        let home = get("AGENT_HOME", &get("HOME", "/home/node"));
        let roots = get("WORKSPACE_ROOTS", &cwd.to_string_lossy());
        let port = get("PORT", "4310")
            .parse::<u16>()
            .map_err(|_| Error::bad("PORT must be a valid port number."))?;
        let mut value = serde_json::json!({
            "dataDir": get("DATA_DIR", ".data"),
            "home": home,
            "workspaceRoots": env::split_paths(&roots).collect::<Vec<_>>(),
            "publicUrl": get("PUBLIC_URL", "http://localhost:4310"),
            "host": get("HOST", "127.0.0.1"),
            "port": port,
            "codexBin": get("CODEX_BIN", "codex"),
            "claudeBin": get("CLAUDE_BIN", "claude"),
            "opencodeBin": get("OPENCODE_BIN", "opencode"),
            "antigravityBin": get("ANTIGRAVITY_BIN", "agy"),
            "concurrency": concurrency()?,
            "logger": true,
            "workerEnabled": get("WORKER_ENABLED", "true") != "false",
            "runnerUrl": get("RUNNER_URL", ""),
        });
        // A JSON file may override any of these settings.
        if let Ok(file) = env::var("CAIRN_CONFIG") {
            let overrides: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
            if !overrides.is_object() {
                return Err(Error::bad("Invalid configuration"));
            }
            crate::store::merge(&mut value, &overrides);
        }
        let mut config: Self = serde_json::from_value(value)?;
        if config.concurrency == 0 {
            return Err(Error::bad("CONCURRENCY must be a positive integer."));
        }
        let url =
            url::Url::parse(&config.public_url).map_err(|_| Error::bad("Invalid PUBLIC_URL"))?;
        if !["http", "https"].contains(&url.scheme())
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(Error::bad(
                "PUBLIC_URL must be an HTTP(S) origin without a path or credentials.",
            ));
        }
        config.public_url = url.origin().ascii_serialization();
        config.data_dir = std::path::absolute(&config.data_dir)?;
        for root in &mut config.workspace_roots {
            *root = std::path::absolute(&*root)?;
        }
        Ok(config)
    }
}

#[cfg(test)]
tokio::task_local! {
    /// Override wall time only in an explicitly scoped test future.
    pub(crate) static TEST_NOW: std::sync::Arc<std::sync::atomic::AtomicI64>;
}

#[cfg(feature = "worker-fixture-hooks")]
static FIXTURE_CLOCK: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Installs a clock for the disposable worker test fixture before startup.
#[cfg(feature = "worker-fixture-hooks")]
pub fn set_fixture_clock(path: std::path::PathBuf) {
    FIXTURE_CLOCK.set(path).expect("fixture clock already set");
}

pub fn now() -> i64 {
    #[cfg(test)]
    if let Ok(now) = TEST_NOW.try_with(|now| now.load(std::sync::atomic::Ordering::SeqCst)) {
        return now;
    }

    #[cfg(feature = "worker-fixture-hooks")]
    if let Some(path) = FIXTURE_CLOCK.get() {
        return std::fs::read_to_string(path)
            .expect("fixture clock is readable")
            .parse()
            .expect("fixture clock contains milliseconds");
    }

    chrono::Utc::now().timestamp_millis()
}

pub fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub const MAIN_AGENT_ID: &str = "00000000-0000-4000-8000-000000000001";

fn default_claude_bin() -> String {
    "claude".into()
}

fn default_opencode_bin() -> String {
    "opencode".into()
}

fn default_antigravity_bin() -> String {
    "agy".into()
}

pub fn concurrency() -> Result<usize> {
    let value = env::var("CONCURRENCY").unwrap_or_else(|_| "4".into());
    value
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| Error::bad("CONCURRENCY must be a positive integer."))
}

fn default_opencode_go_usage_url() -> String {
    crate::accounts::opencode::USAGE_URL.into()
}
