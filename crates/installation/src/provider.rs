//! The coding agent that executes an agent's work.
use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Codex,
    Claude,
    Opencode,
    Antigravity,
    Acp,
}

impl Provider {
    pub const ALL: [Provider; 5] = [
        Provider::Codex,
        Provider::Claude,
        Provider::Opencode,
        Provider::Antigravity,
        Provider::Acp,
    ];

    /// Current agent and run records explicitly select their coding engine.
    pub fn of_agent(agent: &Value) -> Result<Self> {
        match agent.get("provider") {
            None => Err(Error::bad("Missing coding agent in saved state.")),
            Some(Value::String(value)) => Self::parse(value),
            Some(_) => Err(Error::bad("Invalid coding agent.")),
        }
    }

    pub fn of_run(run: &Value) -> Result<Self> {
        Self::of_agent(&run["snapshot"]["agent"])
    }

    pub fn of_account(account: &Value) -> Result<Self> {
        Self::of_agent(account)
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "codex" => Ok(Self::Codex),
            "claude" => Ok(Self::Claude),
            "opencode" => Ok(Self::Opencode),
            "acp" => Ok(Self::Acp),
            "antigravity" => Ok(Self::Antigravity),
            _ => Err(Error::bad("Choose a supported coding agent.")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Opencode => "opencode",
            Self::Antigravity => "antigravity",
            Self::Acp => "acp",
        }
    }

    pub(crate) fn uses_acp_receipts(self) -> bool {
        matches!(self, Self::Antigravity | Self::Acp)
    }

    /// Whether the coding agent can compact its native context on request.
    pub fn compacts_context(self) -> bool {
        matches!(self, Self::Codex | Self::Claude | Self::Antigravity)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
            Self::Opencode => "OpenCode",
            Self::Antigravity => "Antigravity",
            Self::Acp => "ACP",
        }
    }
}

impl From<Provider> for cairn_contracts::AgentProvider {
    fn from(value: Provider) -> Self {
        match value {
            Provider::Codex => Self::Codex,
            Provider::Claude => Self::Claude,
            Provider::Opencode => Self::Opencode,
            Provider::Antigravity => Self::Antigravity,
            Provider::Acp => Self::Acp,
        }
    }
}

impl From<cairn_contracts::AgentProvider> for Provider {
    fn from(value: cairn_contracts::AgentProvider) -> Self {
        match value {
            cairn_contracts::AgentProvider::Codex => Self::Codex,
            cairn_contracts::AgentProvider::Claude => Self::Claude,
            cairn_contracts::AgentProvider::Opencode => Self::Opencode,
            cairn_contracts::AgentProvider::Antigravity => Self::Antigravity,
            cairn_contracts::AgentProvider::Acp => Self::Acp,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn records_require_an_explicit_provider() {
        assert!(Provider::of_agent(&json!({})).is_err());
        assert_eq!(
            Provider::of_agent(&json!({ "provider": "claude" })).unwrap(),
            Provider::Claude
        );
        assert_eq!(
            Provider::of_run(&json!({ "snapshot": { "agent": { "provider": "codex" } } })).unwrap(),
            Provider::Codex
        );
        assert!(Provider::parse("gemini").is_err());
        assert_eq!(
            Provider::parse("antigravity").unwrap(),
            Provider::Antigravity
        );
        assert_eq!(serde_json::to_value(Provider::Claude).unwrap(), "claude");
    }

    #[test]
    fn explicit_unknown_or_malformed_providers_never_fall_back_to_codex() {
        for value in [json!("unsupported"), json!(""), json!(null), json!(42)] {
            assert!(Provider::of_agent(&json!({ "provider": value })).is_err());
            assert!(Provider::of_account(&json!({ "provider": value })).is_err());
            assert!(
                Provider::of_run(&json!({
                    "snapshot": { "agent": { "provider": value } }
                }))
                .is_err()
            );
        }
    }
}
