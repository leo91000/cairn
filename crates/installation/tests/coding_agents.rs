use crate::common;

use cairn_installation::{
    coding_agent::mcp::{Configuration, Server},
    provider::Provider,
    run_output,
};
use serde_json::json;
use std::collections::BTreeMap;
use tempfile::TempDir;

#[test]
fn adapters_preserve_native_mcp_permissions_and_thread_credentials() {
    let mut configuration = Configuration::new("synthetic-run-token".into());
    configuration.servers.insert(
        "cairn_workspace".into(),
        Server::Http {
            url: "http://127.0.0.1:5202/mcp-workspace".into(),
            timeout: Some(3660),
            enabled_tools: None,
        },
    );
    configuration.servers.insert(
        "cairn_installation".into(),
        Server::Http {
            url: "http://127.0.0.1:5202/mcp-installation".into(),
            timeout: None,
            enabled_tools: None,
        },
    );
    configuration.servers.insert(
        "cairn_browser".into(),
        Server::Stdio {
            command: "cairn".into(),
            args: vec!["browser-mcp".into()],
            env: BTreeMap::new(),
            enabled_tools: None,
            tools: vec!["browser_navigate".into(), "browser_close".into()],
        },
    );
    configuration.servers.insert(
        "cairn_selected".into(),
        Server::Stdio {
            command: "fixture-tool".into(),
            args: vec!["--fixture".into()],
            env: BTreeMap::from([("FIXTURE".into(), "synthetic-tool-secret".into())]),
            enabled_tools: Some(vec!["read".into()]),
            tools: vec!["read".into(), "write".into()],
        },
    );
    for provider in Provider::ALL {
        let limited = if provider == Provider::Acp {
            assert!(
                provider
                    .adapter()
                    .mcp_configuration(&configuration)
                    .is_err()
            );
            configuration.servers.remove("cairn_selected")
        } else {
            None
        };
        let native = provider
            .adapter()
            .mcp_configuration(&configuration)
            .unwrap();
        if let Some(server) = limited {
            configuration
                .servers
                .insert("cairn_selected".into(), server);
        }
        let chat = provider.adapter().chat_mcp(&native);
        match provider {
            Provider::Codex => {
                assert!(native.get("claudeMcps").is_none());
                let workspace = &chat["codexConfig"]["mcp_servers"]["cairn_workspace"];
                assert_eq!(workspace["tool_timeout_sec"], 3660);
                assert_eq!(workspace["default_tools_approval_mode"], "approve");
                let installation = &chat["codexConfig"]["mcp_servers"]["cairn_installation"];
                assert_eq!(installation["default_tools_approval_mode"], "approve");
                let browser = &chat["codexConfig"]["mcp_servers"]["cairn_browser"];
                assert_eq!(browser["default_tools_approval_mode"], "approve");
                assert!(
                    chat["codexConfig"]["mcp_servers"]["cairn_selected"]
                        .get("default_tools_approval_mode")
                        .is_none()
                );
                assert_eq!(
                    workspace["http_headers"]["Authorization"],
                    "Bearer synthetic-run-token"
                );
                assert!(workspace.get("bearer_token_env_var").is_none());
                assert_eq!(
                    chat["codexConfig"]["mcp_servers"]["cairn_selected"]["enabled_tools"],
                    json!(["read"])
                );
                assert_eq!(chat["args"], json!([]));
            }
            Provider::Claude => {
                assert!(native.get("codexConfig").is_none());
                let workspace = &chat["claudeMcps"]["mcpServers"]["cairn_workspace"];
                assert_eq!(workspace["type"], "http");
                assert_eq!(
                    workspace["headers"]["Authorization"],
                    "Bearer synthetic-run-token"
                );
                assert_eq!(
                    chat["claudeDeniedTools"],
                    json!(["mcp__cairn_selected__write"])
                );
                assert_eq!(
                    chat["claudeMcps"]["mcpServers"]["cairn_selected"]["env"]["FIXTURE"],
                    "synthetic-tool-secret"
                );
            }
            Provider::Opencode => {
                let native = &chat["opencodeConfig"];
                assert_eq!(native["mcp"]["cairn_workspace"]["type"], "remote");
                assert_eq!(
                    native["mcp"]["cairn_workspace"]["headers"]["Authorization"],
                    "Bearer synthetic-run-token"
                );
                assert_eq!(native["mcp"]["cairn_workspace"]["timeout"], 3_660_000);
                assert_eq!(native["mcp"]["cairn_workspace"]["oauth"], false);
                assert_eq!(
                    native["mcp"]["cairn_selected"]["command"],
                    json!(["fixture-tool", "--fixture"])
                );
                assert_eq!(native["permission"]["cairn_selected_*"], "deny");
                assert_eq!(native["permission"]["cairn_selected_read"], "allow");
                assert!(native["permission"].get("cairn_selected_write").is_none());
            }
            Provider::Acp => {
                let servers = chat["acpMcp"].as_array().unwrap();
                assert_eq!(servers.len(), 3);
                let workspace = servers
                    .iter()
                    .find(|s| s["name"] == "cairn_workspace")
                    .unwrap();
                assert_eq!(
                    workspace["headers"][0]["value"],
                    "Bearer synthetic-run-token"
                );
                assert_eq!(servers[0]["command"], "cairn");
            }
            Provider::Antigravity => {
                let workspace = &chat["antigravityMcp"]["mcpServers"]["cairn_workspace"];
                assert_eq!(
                    workspace["headers"]["Authorization"],
                    "Bearer synthetic-run-token"
                );
                assert_eq!(
                    chat["antigravityMcp"]["mcpServers"]["cairn_selected"]["enabledTools"],
                    json!(["read"])
                );
                assert_eq!(
                    chat["antigravityPolicyMcp"]["cairn_selected"],
                    json!(["read"])
                );
                assert_eq!(chat["args"], json!([]));
            }
        }
    }
}

#[test]
fn claude_plan_turns_allow_only_restricted_mcp_tools() {
    let mut configuration = Configuration::new("synthetic-run-token".into());
    configuration.servers.insert(
        "cairn_workspace".into(),
        Server::Http {
            url: "http://127.0.0.1:5202/mcp-workspace".into(),
            timeout: None,
            enabled_tools: None,
        },
    );
    configuration.servers.insert(
        "cairn_command".into(),
        Server::Stdio {
            command: "fixture-tool".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            enabled_tools: Some(vec!["read".into()]),
            tools: vec!["read".into(), "write".into()],
        },
    );
    let ordinary = Provider::Claude
        .adapter()
        .mcp_configuration(&configuration)
        .unwrap();
    assert!(ordinary.get("claudePlanTools").is_none());

    configuration.planning = true;
    let native = Provider::Claude
        .adapter()
        .mcp_configuration(&configuration)
        .unwrap();
    let chat = Provider::Claude.adapter().chat_mcp(&native);
    // A command server's tools discovered later are not in this allowlist.
    assert_eq!(
        chat["claudePlanTools"],
        json!(["mcp__cairn_command__read", "mcp__cairn_workspace__*"])
    );
    assert_eq!(
        chat["claudeDeniedTools"],
        json!(["mcp__cairn_command__write"])
    );
}

#[test]
fn malformed_engine_selection_cannot_produce_a_launch_plan() {
    let root = TempDir::new().unwrap();
    let prepared = json!({ "output": root.path().join("output/result.md") });
    for value in [json!("unsupported"), json!(""), json!(null), json!(42)] {
        let run = json!({ "snapshot": { "agent": { "provider": value } } });
        assert!(run_output::chat_plan(&run, &prepared, root.path(), &json!({}), None).is_err());
    }
}

#[test]
fn engine_configuration_and_validation_do_not_depend_on_the_other_engine() {
    let root = TempDir::new().unwrap();
    let config = common::config(root.path());
    for provider in Provider::ALL {
        let adapter = provider.adapter();
        let mut isolated_config = config.clone();
        adapter.set_binary(&mut isolated_config, "fixture-native-cli".into());
        if provider == Provider::Acp {
            assert_eq!(adapter.binary(&isolated_config), "acp");
        } else {
            assert_eq!(adapter.binary(&isolated_config), "fixture-native-cli");
        }
        let home = adapter.state_home(root.path(), true);
        let mut environment = cairn_installation::process::Environment::from([
            ("OPENAI_API_KEY".into(), "synthetic-openai-key".into()),
            ("ANTHROPIC_API_KEY".into(), "synthetic-anthropic-key".into()),
            ("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS".into(), "0".into()),
        ]);
        provider.configure_run_environment(&mut environment, root.path(), true, &home);
        assert!(!environment.contains_key("OPENAI_API_KEY"));
        assert!(!environment.contains_key("ANTHROPIC_API_KEY"));
        match provider {
            Provider::Codex => {
                assert_eq!(environment["CODEX_HOME"], home.to_string_lossy());
                assert!(!environment.contains_key("BROWSER"));
                assert!(!environment.contains_key("DISABLE_AUTOUPDATER"));
            }
            Provider::Claude => {
                assert_eq!(environment["CLAUDE_CONFIG_DIR"], home.to_string_lossy());
                assert_eq!(environment["BROWSER"], "true");
                assert_eq!(environment["DISABLE_AUTOUPDATER"], "1");
                assert_eq!(environment["CLAUDE_CODE_DISABLE_BACKGROUND_TASKS"], "1");
                assert!(
                    adapter
                        .validate_agent(&json!({ "provider": "claude", "reasoning": "ultra" }))
                        .is_err()
                );
                assert_eq!(
                    environment["CODEX_HOME"],
                    root.path().join("home/.codex").to_string_lossy()
                );
            }
            Provider::Opencode => {
                assert_eq!(environment["CAIRN_OPENCODE_HOME"], home.to_string_lossy());
                assert!(!environment.contains_key("XDG_DATA_HOME"));
                assert_eq!(environment["OPENCODE_AUTH_CONTENT"], "{}");
                assert!(adapter.validate_agent(&json!({ "provider": "opencode", "model": "openrouter/anthropic/claude-sonnet", "access": { "sandbox": "read-only" } })).is_err());
                assert!(adapter.validate_agent(&json!({ "provider": "opencode", "model": "openrouter/anthropic/claude-sonnet" })).is_ok());
            }
            Provider::Acp => {
                assert_eq!(environment["CAIRN_ACP_HOME"], home.to_string_lossy());
                assert!(adapter.validate_agent(&json!({"model":"bogus"})).is_err());
            }
            Provider::Antigravity => {
                assert_eq!(
                    environment["CAIRN_ANTIGRAVITY_HOME"],
                    home.to_string_lossy()
                );
                // HOME stays the shell's: only the native process receives the private state.
                assert!(!environment.contains_key("HOME"));
                assert!(adapter.validate_agent(&json!({ "provider": "antigravity", "model": "gemini-4-neon", "access": { "sandbox": "read-only" } })).is_err());
                assert!(
                    adapter
                        .validate_agent(
                            &json!({ "provider": "antigravity", "model": "gemini-4-neon" })
                        )
                        .is_ok()
                );
            }
        }
    }
}

#[test]
fn opencode_normalizes_mcp_permissions_and_rejects_ambiguous_tool_names() {
    let mut configuration = Configuration::new("synthetic-token".into());
    configuration.servers.insert(
        "docs.v1".into(),
        Server::Stdio {
            command: "fixture-tool".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            enabled_tools: Some(vec!["read.file".into()]),
            tools: vec!["read.file".into(), "write.file".into()],
        },
    );
    let native = Provider::Opencode
        .adapter()
        .mcp_configuration(&configuration)
        .unwrap();
    assert_eq!(native["opencodeConfig"]["permission"]["docs_v1_*"], "deny");
    assert_eq!(
        native["opencodeConfig"]["permission"]["docs_v1_read_file"],
        "allow"
    );
    assert!(
        native["opencodeConfig"]["permission"]
            .get("docs_v1_write_file")
            .is_none()
    );
    if let Server::Stdio { tools, .. } = configuration.servers.get_mut("docs.v1").unwrap() {
        tools.push("read_file".into());
    }
    assert!(
        Provider::Opencode
            .adapter()
            .mcp_configuration(&configuration)
            .is_err()
    );
}

#[test]
fn opencode_rejects_utf16_normalization_collisions_with_excluded_mcp_tools() {
    let mut configuration = Configuration::new("synthetic-token".into());
    configuration.servers.insert(
        "docs".into(),
        Server::Stdio {
            command: "fixture-tool".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            enabled_tools: Some(vec!["read__".into()]),
            tools: vec!["read__".into(), "read😀".into()],
        },
    );
    assert!(
        Provider::Opencode
            .adapter()
            .mcp_configuration(&configuration)
            .is_err()
    );
}
