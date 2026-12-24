//! Installation settings, task storage limits, audit and overview views.
use crate::*;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
pub struct GetInstallationSettingsInput {}

/// Installation opt-in for new chat plan requests. Missing policy means disabled.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatPlanSettings {
    pub enabled: bool,
    #[schemars(length(min = 1, max = 200))]
    pub revision: String,
}

impl Default for ChatPlanSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            revision: "default".into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
pub struct GetChatPlanSettingsInput {}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
pub struct GetBuildCacheSettingsInput {}

/// A private cache service and direct S3 are mutually exclusive. No credentials.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuildCacheSettings {
    pub enabled: bool,
    #[schemars(range(min = 1, max = 4096))]
    pub local_gi_b: u16,
    #[schemars(length(max = 63))]
    pub bucket: String,
    #[schemars(length(max = 512))]
    pub endpoint: String,
    #[schemars(length(max = 64))]
    pub region: String,
    pub publish: bool,
    #[serde(default)]
    #[schemars(length(max = 512))]
    pub server_url: String,
    #[serde(default)]
    pub protected_native: bool,
    #[serde(default)]
    pub virtual_machines: bool,
    #[schemars(length(min = 1, max = 200))]
    pub revision: String,
}

impl Default for BuildCacheSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            local_gi_b: 100,
            bucket: String::new(),
            endpoint: String::new(),
            region: String::new(),
            publish: false,
            server_url: String::new(),
            protected_native: false,
            virtual_machines: false,
            revision: "default".into(),
        }
    }
}

pub const DEFAULT_TASK_DISK_GIB: u16 = 150;
pub const MIN_TASK_DISK_GIB: u16 = 32;
pub const MAX_TASK_DISK_GIB: u16 = 1024;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
pub struct GetTaskStorageLimitsInput {}

/// Installation policy for future native workspace growth. Existing grants never shrink.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskStorageLimits {
    #[schemars(range(min = 32, max = 1024))]
    pub max_disk_gi_b: u16,
    #[schemars(length(min = 1, max = 200))]
    pub revision: String,
}

impl Default for TaskStorageLimits {
    fn default() -> Self {
        Self {
            max_disk_gi_b: DEFAULT_TASK_DISK_GIB,
            revision: "default".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallationSettings {
    pub public_url: String,
    pub mcp_url: String,
    pub workspace_roots: Vec<String>,
    pub home: String,
    pub concurrency: u32,
    pub version: String,
    pub commit: String,
    pub protocol: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
pub struct ListAuditInput {}

/// One recorded installation change; `detail` is the JSON recorded with it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuditEntry {
    #[schemars(range(min = 1, max = 9007199254740991_i64))]
    #[ts(type = "number")]
    pub id: i64,
    #[schemars(range(min = 0, max = 9007199254740991_i64))]
    #[ts(type = "number")]
    pub created_at: i64,
    pub action: String,
    pub detail: String,
}

/// The 100 most recent entries, newest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListAuditOutput {
    pub entries: Vec<AuditEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
pub struct GetInstallationOverviewInput {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallationOverview {
    /// Retained conversations with execution state by status.
    pub chats_by_status: std::collections::BTreeMap<String, u32>,
    pub agents: u32,
    pub projects: u32,
    pub hook_rules: u32,
    pub concurrency: u32,
}

/// Installation-wide runtime deadlines. Working disks are local to their node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct NodeRuntimeSettings {
    #[ts(type = "number")]
    #[schemars(range(min = 10, max = 300))]
    pub disconnect_timeout_seconds: u64,
    #[ts(type = "number")]
    #[schemars(range(min = 30, max = 300))]
    pub shutdown_timeout_seconds: u64,
}

impl Default for NodeRuntimeSettings {
    fn default() -> Self {
        Self {
            disconnect_timeout_seconds: 60,
            shutdown_timeout_seconds: 300,
        }
    }
}

impl NodeRuntimeSettings {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(10..=300).contains(&self.disconnect_timeout_seconds)
            || !(30..=300).contains(&self.shutdown_timeout_seconds)
        {
            return Err("Invalid node runtime deadlines.");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
pub struct GetNodeRuntimeSettingsInput {}
