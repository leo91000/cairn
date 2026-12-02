use super::{
    ExecutionAdapter,
    mcp::{Configuration, Server},
};
use crate::{
    accounts::Lease,
    chat_process,
    config::Config,
    error::{Error, Result},
    execution,
    process::Environment,
    rpc::Session,
    service::Service,
    skills::{atomic_write, private_dir},
    validation::text,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub(super) struct Codex;

#[async_trait::async_trait]
impl ExecutionAdapter for Codex {
    fn binary<'a>(&self, config: &'a Config) -> &'a str {
        &config.codex_bin
    }

    fn set_binary(&self, config: &mut Config, binary: String) {
        config.codex_bin = binary;
    }

    fn state_directory(&self) -> &'static str {
        ".codex"
    }

    fn state_home(&self, directory: &Path, isolated: bool) -> PathBuf {
        directory.join(if isolated { "home/.codex" } else { "codex" })
    }

    fn isolate_environment(&self, env: &mut Environment, home: &Path) {
        env.insert("CODEX_HOME".into(), home.to_string_lossy().into_owned());
        for key in ["OPENAI_API_KEY", "CODEX_API_KEY", "CODEX_THREAD_ID"] {
            env.remove(key);
        }
    }

    fn plan_turns(&self) -> bool {
        true
    }

    fn validate_agent(&self, _agent: &Value) -> Result<()> {
        Ok(())
    }

    fn refresh_state_on_resume(&self) -> bool {
        false
    }

    async fn prepare_isolated_home(
        &self,
        config: &Config,
        home: &Path,
        account_home: Option<&Path>,
    ) -> Result<()> {
        private_dir(&home.join(".codex")).await?;
        install_auth(home, config, account_home).await
    }

    async fn prepare_home(
        &self,
        s: &Service,
        home: &Path,
        isolated: bool,
        account: Option<&mut Lease>,
    ) -> Result<()> {
        private_dir(home).await?;
        if isolated {
            if let Some(account) = account {
                s.accounts.relocate(s, account, home).await?;
            }
        } else {
            execution::codex_home(&s.config, home).await?;
        }
        Ok(())
    }

    async fn rotate_account(
        &self,
        s: &Service,
        account: &mut Lease,
        previous_home: &Path,
        isolated: bool,
    ) -> Result<()> {
        if isolated {
            s.accounts.relocate(s, account, previous_home).await
        } else {
            execution::codex_home(&s.config, &account.home).await
        }
    }

    async fn configure_plan(
        &self,
        s: &Service,
        plan: &mut Value,
        account: Option<&Lease>,
    ) -> Result<()> {
        let source = account.map_or("", |account| account.account_id.as_str());
        if text(plan, "reasoning").is_empty()
            && let Some((model, effort)) =
                crate::models::cached_defaults(s, source, text(plan, "model")).await?
        {
            plan["model"] = model.into();
            plan["reasoning"] = effort.into();
        }

        // The turn checks a faster tier with the Codex process that runs it, and says so. Only the
        // account's own recent catalog lets it confirm the tier, whichever model the turn runs.
        let tier = crate::models::service_tier(text(plan, "speed")).to_owned();
        if tier != crate::models::CODEX_STANDARD_TIER
            && let Some(tiers) = crate::models::account_tiers(s, source).await?
        {
            plan["accountTiers"] = tiers;
        }
        plan["serviceTier"] = tier.into();
        Ok(())
    }

    async fn model_catalog(&self, s: &Service) -> Result<Value> {
        s.models.list(s).await
    }

    async fn resume_session(
        &self,
        s: &Service,
        run: &Value,
        home: &Path,
        cwd: &Path,
    ) -> Result<String> {
        let unverified = || Error::conflict(super::SAVED_CODEX_SESSION_UNVERIFIED);
        let enrolled_native = run["executionBackend"] == "native"
            && crate::nodes::owner_node(run) != crate::nodes::LOCAL_NODE_ID;
        let saved_id = run["sessionId"].as_str().filter(|id| !id.is_empty());
        // The retained guest disk is authoritative; its thread/resume verifies the session.
        if (enrolled_native || run["isolated"] == true || !s.config.runner_url.is_empty())
            && let Some(id) = saved_id
        {
            return Ok(id.to_owned());
        }
        if enrolled_native {
            // The manager's staged home cannot establish what the node's home contains.
            return Err(unverified());
        }
        let mode_restart_without_session = saved_id.is_none()
            && run["nativeModeInterruption"].is_string()
            && crate::native::policy::native(&run["snapshot"]["agent"]);
        let result = async {
            let mut rpc = Session::codex(&s.config, home, &[], None).await?;
            let result = find_session(&mut rpc, run, cwd).await;
            rpc.close().await;
            result
        }
        .await;
        match result {
            Ok(Some(id)) => Ok(id),
            Ok(None) => Err(Error::conflict(super::SAVED_CODEX_SESSION_UNAVAILABLE)),
            // A mode-change recovery without a prior ID needs a conclusive lookup.
            Err(error)
                if !mode_restart_without_session
                    && crate::run_retry::startup_failure(&error).is_some() =>
            {
                Err(error)
            }
            Err(_) => Err(unverified()),
        }
    }

    async fn run(
        &self,
        config: &Config,
        plan: Value,
        events: mpsc::Sender<Value>,
        stop: CancellationToken,
    ) -> Result<()> {
        if let Ok(socket) = std::env::var("CAIRN_CODEX_SERVICE") {
            return chat_process::resident::run(Path::new(&socket), plan, events, stop).await;
        }
        let home = std::env::var("CODEX_HOME").map_err(|_| Error::bad("Missing Codex home."))?;
        chat_process::run(config, Path::new(&home), plan, events, stop).await
    }

    fn chat_mcp(&self, mcp: &Value) -> Value {
        // MCP access belongs to the thread lease, not the resident CLI arguments.
        // The prewarmed process has no run environment. Replace both shell values
        // on every lease; an empty token also clears access retained by a thread.
        let token = text(&mcp["env"], crate::mcps::RUN_TOKEN_ENV);
        let origin = mcp["env"][crate::plugins::cli::ORIGIN_ENV]
            .as_str()
            .unwrap_or(crate::microvm::mcp::ORIGIN);
        json!({
            "args": [],
            "codexConfig": {
                "mcp_servers": mcp["codexConfig"],
                "shell_environment_policy": {
                    "set": {
                        (crate::mcps::RUN_TOKEN_ENV): token,
                        (crate::plugins::cli::ORIGIN_ENV): origin,
                    }
                }
            },
        })
    }

    fn mcp_configuration(&self, configuration: &Configuration) -> Result<Value> {
        let mut servers = BTreeMap::new();
        for (name, server) in &configuration.servers {
            let value = match server {
                Server::Http {
                    url,
                    timeout,
                    enabled_tools,
                } => {
                    let mut value = json!({
                        "url": url,
                        "http_headers": configuration.bearer_headers(),
                    });
                    if let Some(timeout) = timeout {
                        value["tool_timeout_sec"] = (*timeout).into();
                    }
                    if let Some(tools) = enabled_tools {
                        value["enabled_tools"] = json!(tools);
                    }
                    value
                }
                Server::Stdio {
                    command,
                    args,
                    env,
                    enabled_tools,
                    ..
                } => {
                    let mut value = json!({
                        "command": command,
                        "args": args,
                        "env": env,
                    });
                    if let Some(tools) = enabled_tools {
                        value["enabled_tools"] = json!(tools);
                    }
                    value
                }
            };
            servers.insert(name, value);
        }
        Ok(json!({ "codexConfig": servers }))
    }
}

async fn install_auth(home: &Path, config: &Config, codex_home: Option<&Path>) -> Result<()> {
    let auth = codex_home
        .map_or_else(|| config.home.join(".codex"), Path::to_owned)
        .join("auth.json");
    let managed = auth
        .parent()
        .is_some_and(|p| p.join("cairn-managed-auth").exists());
    if managed {
        atomic_write(&home.join(".codex/cairn-managed-auth"), b"1").await?;
    } else {
        let bytes = tokio::fs::read(&auth)
            .await
            .map_err(|_| Error::bad("Connect Codex before starting an isolated agent."))?;
        atomic_write(&home.join(".codex/auth.json"), &bytes).await?;
    }
    atomic_write(
        &home.join(".codex/config.toml"),
        b"cli_auth_credentials_store = \"file\"\n",
    )
    .await
}

async fn find_session(rpc: &mut Session, run: &Value, cwd: &Path) -> Result<Option<String>> {
    if let Some(id) = run["sessionId"].as_str().filter(|id| !id.is_empty()) {
        let params = json!({ "threadId": id, "includeTurns": false });
        let result = rpc.request("thread/read", params).await?;
        if result["thread"]["id"] != id {
            return Err(Error::bad("Codex did not return the saved session."));
        }
        return Ok(Some(id.to_owned()));
    }
    let directory = cwd.to_string_lossy();
    let lookup = async {
        let mut search = RootSessionSearch::new();
        let mut cursor = None;
        loop {
            let mut params = json!({
                "limit": 2,
                "cwd": cwd,
                // The stdio app server can persist its own sessions with the VS Code source.
                "sourceKinds": ["appServer", "vscode"],
                "archived": false,
            });
            if let Some(value) = cursor.take() {
                params["cursor"] = Value::String(value);
            }
            let page = rpc.request("thread/list", params).await?;
            match search.read_page(&page, &directory)? {
                SessionSearchPage::Continue(next) => cursor = Some(next),
                SessionSearchPage::Complete(id) => return Ok(id),
            }
        }
    };
    tokio::time::timeout(crate::rpc::REQUEST_TIMEOUT, lookup)
        .await
        .map_err(|_| Error::gateway_timeout("Codex thread/list request timed out."))?
}

#[derive(Debug, PartialEq, Eq)]
enum SessionSearchPage {
    Continue(String),
    Complete(Option<String>),
}

struct RootSessionSearch {
    matching: Option<String>,
    cursors: super::codex_process::Cursors,
}

impl RootSessionSearch {
    fn new() -> Self {
        Self {
            matching: None,
            cursors: super::codex_process::Cursors::new(1000),
        }
    }

    fn read_page(&mut self, result: &Value, directory: &str) -> Result<SessionSearchPage> {
        let invalid = || Error::bad("Invalid Codex session search response.");
        let threads = result["data"].as_array().ok_or_else(invalid)?;
        for thread in threads {
            let cwd = thread["cwd"].as_str().ok_or_else(invalid)?;
            let id = thread["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(invalid)?;
            // Codex serializes a root thread with an explicit null parent.
            let parent = thread.get("parentThreadId").ok_or_else(invalid)?;
            if !parent.is_null() && parent.as_str().is_none_or(str::is_empty) {
                return Err(invalid());
            }
            if cwd == directory && parent.is_null() {
                if self.matching.is_some() {
                    return Err(Error::bad(
                        "Multiple Codex sessions match the saved workspace.",
                    ));
                }
                self.matching = Some(id.to_owned());
            }
        }
        let invalid_cursor = || Error::bad("Invalid Codex session search pagination.");
        // Only an explicit null cursor proves that this is the final page.
        let cursor = result.get("nextCursor").ok_or_else(invalid_cursor)?;
        if cursor.is_null() {
            return Ok(SessionSearchPage::Complete(self.matching.take()));
        }
        let next = cursor
            .as_str()
            .filter(|value| !value.is_empty())
            .filter(|_| self.cursors.fresh(cursor));
        next.map(|cursor| SessionSearchPage::Continue(cursor.to_owned()))
            .ok_or_else(invalid_cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ordinary_session_discovery_preserves_transient_app_server_errors() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("disconnecting-app-server");
        tokio::fs::write(
            &binary,
            b"#!/bin/sh\nIFS= read -r initialize_frame\nexit 0\n",
        )
        .await
        .unwrap();
        tokio::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700))
            .await
            .unwrap();
        let mut config = crate::common::config(root.path());
        config.codex_bin = binary.to_string_lossy().into_owned();
        let service = Service::new(config).await.unwrap();

        for run in [
            json!({}),
            json!({ "executionBackend": "firecracker", "isolated": true }),
        ] {
            let error = Codex
                .resume_session(&service, &run, root.path(), root.path())
                .await
                .unwrap_err();
            assert_eq!(error.status, 503);
            assert!(crate::run_retry::startup_failure(&error).is_some());
        }

        let enrolled = json!({
            "executionBackend": "native", "isolated": true, "nodeId": "fixture-node",
        });
        let error = Codex
            .resume_session(&service, &enrolled, root.path(), root.path())
            .await
            .unwrap_err();
        assert_eq!(error.message, super::super::SAVED_CODEX_SESSION_UNVERIFIED);
        assert!(crate::run_retry::startup_failure(&error).is_none());
    }

    #[test]
    fn decoded_thread_list_distinguishes_no_match_from_an_unknown_lookup() {
        let empty = json!({"data":[], "nextCursor":null});
        let root = json!({"id":"saved", "cwd":"/fixture", "parentThreadId":null});
        let child = json!({"id":"child", "cwd":"/fixture", "parentThreadId":"saved"});
        assert_eq!(
            RootSessionSearch::new()
                .read_page(&empty, "/fixture")
                .unwrap(),
            SessionSearchPage::Complete(None)
        );

        let mut search = RootSessionSearch::new();
        let initial = json!({"data":[root, child], "nextCursor":"next"});
        assert_eq!(
            search.read_page(&initial, "/fixture").unwrap(),
            SessionSearchPage::Continue("next".into())
        );
        assert_eq!(
            search
                .read_page(&json!({"data":[child], "nextCursor":null}), "/fixture")
                .unwrap(),
            SessionSearchPage::Complete(Some("saved".into()))
        );

        let mut search = RootSessionSearch::new();
        search.read_page(&initial, "/fixture").unwrap();
        assert!(
            search
                .read_page(
                    &json!({"data":[{"id":"other", "cwd":"/fixture", "parentThreadId":null}], "nextCursor":null}),
                    "/fixture"
                )
                .is_err()
        );

        let mut search = RootSessionSearch::new();
        let empty_page = json!({"data":[], "nextCursor":"next"});
        search.read_page(&empty_page, "/fixture").unwrap();
        assert!(search.read_page(&empty_page, "/fixture").is_err());
        for malformed in [
            json!({}),
            json!({"data":[]}),
            json!({"data":[{}], "nextCursor":null}),
            json!({"data":[{"id":"incomplete", "cwd":"/fixture"}], "nextCursor":null}),
            json!({"data":[{"id":"incomplete", "cwd":"/fixture", "parentThreadId":""}], "nextCursor":null}),
            json!({"data":[], "nextCursor":true}),
            json!({"data":[
                {"id":"invalid", "cwd":"/fixture", "parentThreadId":false},
            ], "nextCursor":null}),
        ] {
            assert!(
                RootSessionSearch::new()
                    .read_page(&malformed, "/fixture")
                    .is_err()
            );
        }
    }
}
