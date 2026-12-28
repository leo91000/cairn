//! Execution plan written by the manager for one VM attempt.
use crate::{error::Result, execution::Sandbox, provider::Provider, validation::text};
use serde_json::Value;
use std::path::Path;

/// Guest home directory; its import carries the provider credentials.
pub const HOME: &str = "/home/node";
/// Volatile chat inbox refreshed during a run.
pub const CHAT_INBOX: &str = "/run/cairn-chat";
/// Volatile runner code supplied by the current controller, outside the saved disk.
pub const ENTRYPOINT: &str = "/run/cairn-entrypoint/cairn";

/// Longest remaining lifetime a controller accepts, on its own clock.
pub(crate) const MAX_ENVIRONMENT_MS: i64 = 13 * 3_600_000;

/// How far a controller's clock may be behind the manager's. A plan can reach
/// its controller within milliseconds, so a deadline at the exact limit would
/// be refused by any controller whose clock is slightly late.
pub(crate) const CONTROLLER_CLOCK_SKEW_MS: i64 = 5 * 60_000;

/// Absolute deadline the manager writes in a plan, on the manager's clock.
pub(crate) fn execution_deadline(deadline: Option<i64>, now: i64) -> i64 {
    let longest = MAX_ENVIRONMENT_MS - CONTROLLER_CLOCK_SKEW_MS;
    deadline
        .unwrap_or(i64::MAX)
        .min(now.saturating_add(longest))
}

/// Typed view of the plan document. The document itself is forwarded unchanged
/// (except for storage credentials) to the guest entrypoint.
#[derive(Clone)]
pub struct Plan(Value, Option<crate::background_jobs::controller::Control>);

impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// A host directory copied into the guest.
#[derive(Clone, Copy, Debug)]
pub struct Import<'a> {
    pub source: &'a Path,
    pub target: &'a str,
    pub read_only: bool,
}

impl Plan {
    pub fn new(value: Value) -> Self {
        Self(value, None)
    }

    pub fn with_environment(
        mut self,
        control: crate::background_jobs::controller::Control,
    ) -> Self {
        self.1 = Some(control);
        self
    }

    pub fn environment(&self) -> Option<&crate::background_jobs::controller::Control> {
        self.1.as_ref()
    }

    pub fn as_value(&self) -> &Value {
        &self.0
    }

    /// The attempt identifier.
    pub fn id(&self) -> &str {
        text(&self.0, "id")
    }

    pub fn run_id(&self) -> &str {
        text(&self.0, "runId")
    }

    pub fn cwd(&self) -> &Path {
        Path::new(text(&self.0, "cwd"))
    }

    /// `None` without a deadline field; `Some(Null)` for an unlimited attempt.
    pub fn expires(&self) -> Option<&Value> {
        self.0.get("expires")
    }

    pub fn deadline(&self) -> Option<i64> {
        self.0["expires"].as_i64()
    }

    pub fn node_lease_required(&self) -> bool {
        self.0["nodeLeaseRequired"] == true
    }

    pub fn sandbox(&self) -> Option<Sandbox> {
        Sandbox::of(&self.0["sandbox"])
    }

    pub fn has_imports(&self) -> bool {
        self.0["imports"].is_array()
    }

    pub fn imports(&self) -> impl Iterator<Item = Import<'_>> {
        self.0["imports"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|import| Import {
                source: Path::new(text(import, "source")),
                target: text(import, "target"),
                read_only: import["readOnly"] == true,
            })
    }

    pub fn import_to(&self, target: &str) -> Option<Import<'_>> {
        self.imports().find(|import| import.target == target)
    }

    /// Host file receiving the chat result, if this attempt is a chat.
    pub fn chat_output(&self) -> Option<&str> {
        self.0["chat"]["output"].as_str()
    }

    /// System command plans have no coding engine or provider credentials.
    pub fn chat_provider(&self) -> Result<Option<Provider>> {
        if self.0.get("chat").is_none() && self.command().is_some() {
            return Ok(None);
        }
        Provider::of_agent(&self.0["chat"]).map(Some)
    }

    pub fn storage(&self) -> &Value {
        &self.0["storage"]
    }

    pub fn set_vm_limits(&mut self, cpu: u32, memory: u64) {
        if self.resources().is_none() {
            self.0["resources"] = serde_json::json!({
                "diskMiB": crate::nodes::placement::defaults().disk_mi_b
            });
        }

        self.0["resources"]["cpu"] = cpu.into();
        self.0["resources"]["memoryMiB"] = memory.into();
    }

    pub fn resources(&self) -> Option<&Value> {
        self.0.get("resources")
    }

    pub fn command(&self) -> Option<Vec<&str>> {
        self.0["command"]
            .as_array()
            .map(|args| args.iter().filter_map(Value::as_str).collect())
    }

    /// The plan without host-only storage settings.
    pub fn for_guest(&self) -> Value {
        let mut plan = self.0.clone();
        if let Some(plan) = plan.as_object_mut() {
            plan.remove("storage");
            if self.command().is_none() {
                plan.insert(
                    "command".into(),
                    serde_json::json!([ENTRYPOINT, "environment-entry"]),
                );
            }
        }
        plan
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn system_commands_have_no_provider_but_chat_plans_require_one() {
        let command = Plan::new(json!({ "command": ["sudo", "python3", "udp-policy.py"] }));
        assert_eq!(command.chat_provider().unwrap(), None);
        let chat = Plan::new(json!({ "chat": { "provider": "claude" } }));
        assert_eq!(chat.chat_provider().unwrap(), Some(Provider::Claude));
        for chat in [json!({}), json!(null), json!({ "provider": "unknown" })] {
            let malformed =
                Plan::new(json!({ "command": [ENTRYPOINT, "environment-entry"], "chat": chat }));
            assert!(malformed.chat_provider().is_err());
        }
        assert!(Plan::new(json!({})).chat_provider().is_err());
    }

    #[test]
    fn shared_limits_preserve_default_and_existing_disk_sizes() {
        let mut default_plan = Plan::new(json!({ "id": "default-attempt" }));
        default_plan.set_vm_limits(3, 7168);
        let default_resources: crate::nodes::Resources =
            serde_json::from_value(default_plan.resources().unwrap().clone()).unwrap();
        default_resources.validate().unwrap();
        assert_eq!(default_resources.cpu, 3);
        assert_eq!(default_resources.memory_mi_b, 7168);
        assert_eq!(
            default_resources.disk_mi_b,
            crate::nodes::placement::defaults().disk_mi_b
        );

        let mut retained_plan = Plan::new(json!({
            "resources": { "cpu": 1, "memoryMiB": 512, "diskMiB": 512 }
        }));
        retained_plan.set_vm_limits(3, 7168);
        let retained_resources: crate::nodes::Resources =
            serde_json::from_value(retained_plan.resources().unwrap().clone()).unwrap();
        retained_resources.validate().unwrap();
        assert_eq!(retained_resources.disk_mi_b, 512);
        assert_eq!(retained_resources.cpu, 3);
        assert_eq!(retained_resources.memory_mi_b, 7168);
    }

    #[test]
    fn retained_guests_use_current_runner_code_without_exposing_storage_or_overwriting_commands() {
        let plan = Plan::new(json!({
            "id": "attempt", "storage": { "grant": "private" },
            "buildCache": { "client": "firecracker", "remote": { "server": "https://cache.internal" } }
        }));
        let guest = plan.for_guest();
        assert_eq!(guest["buildCache"], plan.as_value()["buildCache"]);
        assert_eq!(guest["command"], json!([ENTRYPOINT, "environment-entry"]));
        assert!(guest.get("storage").is_none());
        assert!(plan.as_value().get("command").is_none());
        let custom = Plan::new(json!({ "command": ["/usr/local/bin/node", "probe.mjs"] }));
        assert_eq!(custom.for_guest()["command"], custom.as_value()["command"]);
    }
}
