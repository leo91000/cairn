//! Inventory/configuration contracts. Machine observations grant no execution authority.
use crate::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(transparent)]
#[schemars(inline)]
pub struct NodeId(pub Uuid);

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "kebab-case")]
pub enum NodeBackend {
    #[default]
    Firecracker,
    Native,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "kebab-case")]
pub enum NodeOs {
    #[default]
    Linux,
    Windows,
    Macos,
}

impl NodeOs {
    /// The name that a node of this system reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Windows => "windows",
            Self::Macos => "macos",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "kebab-case")]
pub enum NativeMode {
    #[default]
    Protected,
    Administrator,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeResources {
    #[schemars(range(min = 1, max = 4096))]
    pub cpu: u32,
    #[schemars(range(min = 128, max = 1073741824_u64))]
    #[ts(type = "number")]
    pub memory_mi_b: u64,
    #[schemars(range(min = 128, max = 1099511627776_u64))]
    #[ts(type = "number")]
    pub disk_mi_b: u64,
}

impl Default for NodeResources {
    fn default() -> Self {
        Self {
            cpu: 1,
            memory_mi_b: 128,
            disk_mi_b: 128,
        }
    }
}

impl NodeResources {
    pub fn validate(&self) -> Result<(), &'static str> {
        self.validate_allocation()?;
        if self.disk_mi_b < 128 {
            return Err("Invalid node resource limits.");
        }
        Ok(())
    }

    /// Native admission can derive a workload allowance below a configured disk
    /// budget's 128 MiB minimum. Persist that allowance without reapplying it.
    pub fn validate_allocation(&self) -> Result<(), &'static str> {
        if !(1..=4096).contains(&self.cpu)
            || !(128..=1_073_741_824).contains(&self.memory_mi_b)
            || self.disk_mi_b > 1_099_511_627_776
        {
            return Err("Invalid node resource limits.");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeCapabilities {
    pub os: String,
    pub arch: String,
    #[schemars(with = "String", pattern("^(firecracker|native)$"))]
    pub backend: NodeBackend,
    pub kvm: bool,
    pub cpu: u32,
    #[ts(type = "number")]
    pub memory_mi_b: u64,
    #[ts(type = "number")]
    pub disk_mi_b: u64,
    #[ts(type = "number")]
    pub disk_total_mi_b: u64,
}

/// Systems with a published node runtime.
pub fn node_platform(os: &str, arch: &str) -> bool {
    matches!(
        (os, arch),
        ("linux" | "windows", "x86_64") | ("macos", "arm64")
    )
}

impl NodeCapabilities {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !node_platform(&self.os, &self.arch) {
            return Err("Nodes require Linux or Windows on x86-64, or macOS on Apple silicon.");
        }
        if self.administrator_only() && self.backend != NodeBackend::Native {
            return Err("Windows and macOS nodes only run native execution.");
        }
        if self.disk_total_mi_b > 1_099_511_627_776 {
            return Err("Invalid detected disk capacity.");
        }
        self.resources().validate()
    }

    pub fn windows(&self) -> bool {
        self.os == "windows"
    }

    pub fn macos(&self) -> bool {
        self.os == "macos"
    }

    /// Only Linux offers the isolation that protected execution needs.
    pub fn administrator_only(&self) -> bool {
        self.windows() || self.macos()
    }

    pub const fn resources(&self) -> NodeResources {
        NodeResources {
            cpu: self.cpu,
            memory_mi_b: self.memory_mi_b,
            disk_mi_b: self.disk_mi_b,
        }
    }

    pub fn limits(&self) -> NodeResources {
        if self.backend == NodeBackend::Native {
            return NodeResources {
                cpu: (self.cpu / 2).clamp(1, 8),
                memory_mi_b: (self.memory_mi_b / 4).clamp(128, 8192),
                disk_mi_b: (self.disk_mi_b / 5).clamp(128, 32768),
            };
        }
        NodeResources {
            cpu: self.cpu.saturating_sub(1).max(1),
            memory_mi_b: self.memory_mi_b.saturating_sub(512).max(128),
            disk_mi_b: (self.disk_mi_b * 4 / 5).max(128),
        }
    }

    pub fn tags(&self) -> Vec<String> {
        let mut tags = vec![self.os.clone(), self.arch.clone()];
        if self.kvm {
            tags.push("kvm".into());
        }
        tags
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct NodeStoragePolicy {
    #[ts(type = "number")]
    pub reserve_mi_b: u64,
    #[ts(type = "number")]
    pub reserve_percent: u64,
}

impl Default for NodeStoragePolicy {
    fn default() -> Self {
        Self {
            reserve_mi_b: 10240,
            reserve_percent: 5,
        }
    }
}

impl NodeStoragePolicy {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(64..=16 * 1024 * 1024).contains(&self.reserve_mi_b)
            || !(1..=50).contains(&self.reserve_percent)
        {
            return Err("Invalid storage limits.");
        }
        Ok(())
    }

    pub fn reserve(&self, total: u64) -> u64 {
        (self.reserve_mi_b * 1024 * 1024).max(total / 100 * self.reserve_percent)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeModeRequest {
    #[schemars(with = "String", pattern("^(protected|administrator)$"))]
    pub mode: NativeMode,
    pub generation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "kebab-case")]
pub enum NativeObservationStatus {
    Pending,
    Applied,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeModeObserved {
    #[schemars(with = "String", pattern("^(protected|administrator)$"))]
    pub mode: NativeMode,
    pub generation: Option<String>,
    #[schemars(with = "String", pattern("^(pending|applied|failed)$"))]
    pub status: NativeObservationStatus,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub target: Option<NativeModeRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeModeProposal {
    pub preview_id: String,
    #[schemars(with = "String", pattern("^(protected|administrator)$"))]
    pub mode: NativeMode,
    pub status: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "kebab-case")]
pub enum NodeStatus {
    Revoked,
    Local,
    Online,
    #[default]
    Offline,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct NodeUsage {
    #[ts(type = "number")]
    pub memory_mi_b: u64,
    #[ts(type = "number")]
    pub disk_mi_b: u64,
    // Native health reports exact disk bytes; VM health only reports MiB.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null", optional = nullable)]
    pub disk_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StaleDisks {
    pub count: u32,
    #[ts(type = "number")]
    pub disk_mi_b: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeAgent {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub all_nodes: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutionNode {
    pub id: NodeId,
    pub name: String,
    pub revision: String,
    #[serde(default)]
    pub local: bool,
    #[serde(default)]
    pub accepting: bool,
    #[serde(default)]
    pub revoked: bool,
    #[serde(default)]
    #[schemars(with = "String", pattern("^(online|offline|local|revoked)$"))]
    pub status: NodeStatus,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub system_tags: Vec<String>,
    pub capabilities: NodeCapabilities,
    pub limits: NodeResources,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub slots: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub runtime_slots: Option<u32>,
    #[serde(default)]
    pub native_enabled: bool,
    /// Keeps `cairn_browser` on software rendering on a native node.
    #[serde(default)]
    pub browser_gpu_disabled: bool,
    #[serde(default)]
    pub native_accounts: Vec<String>,
    #[serde(default)]
    pub native_reviewed_agents: Vec<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub native_mode_request: Option<NativeModeRequest>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub native_mode_observed: Option<NativeModeObserved>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub native_mode_proposal: Option<NativeModeProposal>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub native_mode_status: Option<String>,
    // A10 owns the reservation state and its writer. This view has no authority.
    #[serde(default)]
    pub exclusive_reservation: Option<crate::ExclusiveReservation>,
    #[serde(default)]
    pub exclusive_agents: Vec<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub usage: Option<NodeUsage>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub budget_error: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub pressure: Option<String>,
    #[serde(default)]
    pub execution_ready: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub maintenance: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub maintenance_error: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub maintenance_generation: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    #[ts(type = "number | null")]
    pub maintenance_started_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub image_digest: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub update_error: Option<String>,
    #[serde(default)]
    pub runtime_id: String,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub last_seen: Option<i64>,
    #[ts(type = "number")]
    pub created_at: i64,
    pub storage: NodeStoragePolicy,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub retained_runs: Option<Vec<String>>,
    // A11 owns disk-growth accounting. The observation is typed at its boundary.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub disk_capacity: Option<NodeDiskObservation>,
    #[serde(default)]
    pub occupied_slots: u32,
    /// Conversations holding those slots, including one waiting with its environment open. Absent from an older installation.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub occupied_by: Option<Vec<String>>,
    #[serde(default)]
    pub available_slots: u32,
    #[serde(default)]
    pub agents: Vec<NodeAgent>,
    pub stale_disks: StaleDisks,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub disk_accounting: Option<NodeDiskAccounting>,
}

impl ExecutionNode {
    pub fn slots(&self) -> u32 {
        self.slots.or(self.runtime_slots).unwrap_or(4).max(1)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeDiskObservation {
    #[ts(type = "number")]
    pub captured_at: i64,
    #[ts(type = "number")]
    pub used_bytes: u64,
    #[ts(type = "number")]
    pub free_bytes: u64,
    #[ts(type = "{ [key: string]: number }")]
    pub owned_bytes: std::collections::BTreeMap<String, u64>,
    #[ts(type = "{ [key: string]: number }")]
    pub retained_bytes: std::collections::BTreeMap<String, u64>,
    pub requests: Vec<NodeGrowthRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeGrowthRequest {
    pub attempt_id: String,
    #[ts(type = "number")]
    pub current_mi_b: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeDiskAccounting {
    #[ts(type = "number")]
    pub captured_at: i64,
    #[ts(type = "number")]
    pub local_bytes: u64,
    #[ts(type = "number")]
    pub unused_granted_bytes: u64,
    #[ts(type = "number")]
    pub host_free_bytes: u64,
    /// Newly shared extent bytes since this controller started.
    #[serde(default)]
    #[ts(type = "number | null")]
    pub deduplicated_bytes: Option<u64>,
    /// Free slots covered by the standard native disk budget before project staging.
    #[serde(default)]
    pub estimated_starts: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeConfiguration {
    pub revision: String,
    #[schemars(length(min = 1, max = 100))]
    pub name: String,
    #[schemars(length(max = 32))]
    pub tags: Vec<String>,
    pub limits: NodeResources,
    #[serde(default)]
    #[schemars(range(min = 1, max = 4096))]
    pub slots: Option<u32>,
    pub accepting: bool,
    #[serde(default)]
    pub native_enabled: Option<bool>,
    /// Native nodes let browsers use the graphics card unless this is true. Omit it to
    /// keep the current choice.
    #[serde(default)]
    pub browser_gpu_disabled: Option<bool>,
    #[serde(default)]
    #[schemars(length(max = 100))]
    pub native_accounts: Option<Vec<String>>,
    #[serde(default)]
    pub confirm_native_administration: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateNodeInput {
    pub node_id: NodeId,
    pub node: NodeConfiguration,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateNodeEnrollmentInput {
    #[schemars(length(min = 1, max = 100))]
    pub name: String,
    #[serde(default)]
    #[schemars(with = "String", pattern("^(firecracker|native)$"))]
    pub backend: NodeBackend,
    /// Windows machines and Macs only offer native execution.
    #[serde(default)]
    #[schemars(with = "String", pattern("^(linux|windows|macos)$"))]
    pub os: NodeOs,
    #[serde(default)]
    pub manager_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeEnrollment {
    pub node_id: NodeId,
    #[schemars(with = "String", pattern("^(firecracker|native)$"))]
    pub backend: NodeBackend,
    /// Absent from earlier managers, which only enroll Linux machines.
    #[serde(default)]
    #[schemars(with = "String", pattern("^(linux|windows|macos)$"))]
    pub os: NodeOs,
    pub route: String,
    pub manager_url: Option<String>,
    pub install_command: Option<String>,
    pub code: String,
    #[ts(type = "number")]
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListNodesInput {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeInput {
    pub node_id: NodeId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteStaleDisksInput {
    pub node_id: NodeId,
    /// Reuse this UUID to recover the same batch after a lost response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub operation_id: Option<Uuid>,
    /// Confirm irreversible deletion of old working disks on this node.
    pub confirm: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GetStaleDiskCleanupInput {
    pub node_id: NodeId,
    pub operation_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StaleDiskCleanup {
    pub operation_id: Uuid,
    pub total: u32,
    pub pending: u32,
    pub retrying: u32,
    pub freed: u32,
    #[ts(type = "number")]
    pub freed_mi_b: u64,
    pub failed: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevokeNodeInput {
    pub node_id: NodeId,
    #[serde(default)]
    pub release_placements: bool,
    /// Confirms that the working files of the node's conversations are lost.
    #[serde(default)]
    pub discard_working_files: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeRevocation {
    pub node: ExecutionNode,
    pub released_placements: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateNodeStorageInput {
    pub node_id: NodeId,
    pub revision: String,
    pub storage: NodeStoragePolicy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeCaller {
    pub id: String,
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeModeChange {
    #[schemars(with = "String", pattern("^(protected|administrator)$"))]
    pub mode: NativeMode,
    #[serde(default)]
    pub preview_id: Option<String>,
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeNativeNodeModeInput {
    pub node_id: NodeId,
    pub change: NativeModeChange,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct NativeModeImpact {
    #[schemars(with = "String", pattern("^(protected|administrator)$"))]
    pub mode: NativeMode,
    pub warning: String,
    pub interruptions: String,
    pub trusted_accounts: Vec<String>,
    pub trusted_people: Vec<NativeTrustedPerson>,
    pub agents: Vec<NativeAffectedAgent>,
    pub conversations: Vec<NativeAffectedConversation>,
    pub tasks: Vec<NativeAffectedAgent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct NativeTrustedPerson {
    pub id: String,
    pub email: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct NativeAffectedAgent {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct NativeAffectedConversation {
    pub id: String,
    pub name: Option<String>,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeModePreview {
    pub preview_id: String,
    pub preview: NativeModeImpact,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum NativeModeChangeOutput {
    Preview {
        preview_id: String,
        preview: NativeModeImpact,
    },
    AwaitingOwner {
        node: ExecutionNode,
        message: String,
    },
    Requested {
        node: ExecutionNode,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_allowances_do_not_lower_configured_disk_budget_limits() {
        for disk_mi_b in [0, 116, 120, 127] {
            let resources = NodeResources {
                disk_mi_b,
                ..Default::default()
            };
            resources.validate_allocation().unwrap();
            assert!(resources.validate().is_err());
        }
        NodeResources::default().validate().unwrap();
        assert!(
            NodeResources {
                disk_mi_b: 1_099_511_627_777,
                ..Default::default()
            }
            .validate_allocation()
            .is_err()
        );
    }

    #[test]
    fn node_contracts_keep_capacity_observation_separate_from_configuration_and_authority() {
        let corpus: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/fixtures/node-contracts.json"))
                .unwrap();
        for view in corpus["views"].as_array().unwrap() {
            let node: ExecutionNode = serde_json::from_value(view.clone()).unwrap();
            assert_eq!(serde_json::to_value(&node).unwrap(), *view);
            assert_eq!(node.slots(), 4);
            assert_eq!(
                node.native_mode_request.unwrap().mode,
                NativeMode::Protected
            );
        }
        for command in corpus["commands"].as_array().unwrap() {
            let request: UpdateNodeInput = serde_json::from_value(command.clone()).unwrap();
            request.node.limits.validate().unwrap();
        }
        for command in corpus["invalidCommands"].as_array().unwrap() {
            match serde_json::from_value::<UpdateNodeInput>(command.clone()) {
                Err(_) => {}
                Ok(request) => assert!(
                    request.node.limits.validate().is_err()
                        || request
                            .node
                            .slots
                            .is_some_and(|slots| !(1..=4096).contains(&slots))
                ),
            }
        }
    }
}
