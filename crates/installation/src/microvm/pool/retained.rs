//! Same-conversation reuse only; idle CPUs are paused, never executing a lease.
use super::{Budget, Plan, Reservation};
use crate::error::{Error, Result};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const MAX_RETAINED: usize = 2;
const MAX_MEMORY_BYTES: u64 = 2048 * 1_048_576;

pub(super) struct Retained {
    pub run: String,
    pub budget: Budget,
    pub key: Value,
    pub expires: Instant,
    pub reservation: Reservation,
    /// Keeps the journal open, with its consolidation, while the guest is idle.
    pub _volume: Option<std::sync::Arc<crate::storage::runtime::Volume>>,
}

impl Retained {
    pub fn compatible(&self, plan: &Plan, budget: &Budget, now: Instant) -> bool {
        now < self.expires
            && self.budget == *budget
            && self.key == key(plan)
            && self
                .reservation
                .vm
                .as_ref()
                .is_some_and(|vm| vm.accepts_retained(plan))
    }

    pub fn bytes(&self) -> Option<u64> {
        self.reservation.vm.as_ref()?.resident_bytes()
    }
}

pub(super) fn lifetime() -> Result<Duration> {
    let seconds = match std::env::var("CAIRN_VM_RETENTION_SECONDS") {
        Ok(value) => value
            .parse::<u64>()
            .ok()
            .filter(|value| *value <= 300)
            .ok_or_else(|| Error::bad("CAIRN_VM_RETENTION_SECONDS must be between 0 and 300."))?,
        Err(std::env::VarError::NotPresent) => 180,
        Err(_) => return Err(Error::bad("Invalid VM retention configuration.")),
    };
    Ok(Duration::from_secs(seconds))
}

pub(super) async fn eligible(plan: &Plan) -> bool {
    let codex = plan.command().is_none()
        && plan.as_value()["chat"].is_object()
        && plan
            .chat_provider()
            .is_ok_and(|provider| provider == Some(crate::provider::Provider::Codex));
    if !codex {
        return false;
    }
    // The helper can close gracefully after a provider failure. Retire the
    // guest so detached workloads cannot resume with the replacement turn.
    match plan.environment() {
        Some(control) => control.all_turns_succeeded().await,
        None => true,
    }
}

/// Filesystem mounts, privileges and disk geometry cannot change on a live VM.
pub(super) fn key(plan: &Plan) -> Value {
    let imports: Vec<_> = plan
        .imports()
        .map(|import| {
            json!({
                "source": import.source,
                "target": import.target,
                "readOnly": import.read_only,
            })
        })
        .collect();
    json!({
        "provider": plan.as_value()["chat"]["provider"],
        "cwd": plan.cwd(),
        "sandbox": plan.as_value()["sandbox"],
        "writableRoots": plan.as_value()["chat"]["writableRoots"],
        "diskMiB": plan.as_value()["resources"]["diskMiB"].as_u64().unwrap_or(super::DEFAULT_DISK_MIB),
        "imports": imports,
    })
}

pub(super) fn within_budget(count: usize, bytes: u64, budget: &Budget) -> bool {
    let allowance = (budget.limits.memory_mi_b * 1_048_576 / 4).min(MAX_MEMORY_BYTES);
    count <= MAX_RETAINED && bytes <= allowance
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_failed_managed_turn_disqualifies_the_guest_from_retention() {
        let control = crate::background_jobs::controller::Control::default();
        control
            .attach_guest("unused.sock".into(), "generation".into())
            .await
            .unwrap();
        let plan =
            Plan::new(json!({ "chat": { "provider": "codex" } })).with_environment(control.clone());

        control.begin("first", 0).await.unwrap();
        control.finished("attempt", "first", 0, 10).await.unwrap();
        assert!(eligible(&plan).await);
        control.begin("failed", 10).await.unwrap();
        control.finished("attempt", "failed", 1, 20).await.unwrap();
        assert!(!eligible(&plan).await);
    }

    #[test]
    fn idle_ram_is_bounded_independently_of_virtual_guest_size() {
        let mut budget = Budget {
            slots: 8,
            limits: crate::nodes::Resources {
                cpu: 8,
                memory_mi_b: 32768,
                disk_mi_b: 65536,
            },
        };
        assert!(within_budget(2, 2048 * 1_048_576, &budget));
        assert!(!within_budget(3, 1, &budget));
        assert!(!within_budget(1, 2048 * 1_048_576 + 1, &budget));
        budget.limits.memory_mi_b = 2048;
        assert!(within_budget(1, 512 * 1_048_576, &budget));
        assert!(!within_budget(1, 512 * 1_048_576 + 1, &budget));
    }

    #[test]
    fn live_privileges_and_mounts_must_match_but_access_tokens_are_refreshed() {
        let mut value = json!({
            "chat": { "provider": "codex", "codexConfig": { "mcp_servers": { "token": "old" } } },
            "cwd": "/data/runs/fixture", "sandbox": "workspace-write",
            "imports": [{ "source": "/data/runs/fixture/home", "target": "/home/node", "readOnly": false }],
        });
        let original = key(&Plan::new(value.clone()));
        value["chat"]["codexConfig"]["mcp_servers"]["token"] = "new".into();
        assert_eq!(key(&Plan::new(value.clone())), original);
        value["imports"][0]["readOnly"] = true.into();
        assert_ne!(key(&Plan::new(value.clone())), original);
        value["imports"][0]["readOnly"] = false.into();
        value["sandbox"] = "yolo".into();
        assert_ne!(key(&Plan::new(value)), original);
    }
}
