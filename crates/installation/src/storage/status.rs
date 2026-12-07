//! What a node reports about one conversation's local disk. The manager keeps
//! this report as the run's `storage` and as its node volume's mode.
use serde::{Deserialize, Serialize};

/// Where a conversation's files live on its node.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum StorageMode {
    /// A local ext4 image that a Firecracker VM mounts.
    VmImage,
    /// A retained directory in a native node's data pool.
    Native,
}

impl StorageMode {
    pub fn of_backend(native: bool) -> Self {
        if native { Self::Native } else { Self::VmImage }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::VmImage => "vm-image",
            Self::Native => "native",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiskStatus {
    pub mode: StorageMode,
    #[serde(flatten)]
    pub availability: Availability,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(
    tag = "availability",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum Availability {
    Available {
        local_bytes: u64,
        /// The node froze the conversation's processes.
        paused: bool,
        /// What the conversation waits for while it is paused.
        waiting_for: Option<String>,
    },
    /// Native only: the node cannot inspect the retained directory. The last
    /// reported usage stays recorded, marked stale.
    Unavailable { reason: UnavailableReason },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableReason {
    MissingNativeDirectory,
}

impl DiskStatus {
    pub fn available(mode: StorageMode, local_bytes: u64) -> Self {
        Self {
            mode,
            availability: Availability::Available {
                local_bytes,
                paused: false,
                waiting_for: None,
            },
        }
    }

    pub fn missing_native_directory() -> Self {
        Self {
            mode: StorageMode::Native,
            availability: Availability::Unavailable {
                reason: UnavailableReason::MissingNativeDirectory,
            },
        }
    }

    /// Records the CPU state of the conversation's running execution.
    pub fn suspended(mut self, paused: bool, reason: Option<&str>) -> Self {
        if let Availability::Available {
            paused: current,
            waiting_for,
            ..
        } = &mut self.availability
        {
            *current = paused;
            *waiting_for = reason.map(str::to_owned);
        }
        self
    }

    pub fn local_bytes(&self) -> Option<u64> {
        match self.availability {
            Availability::Available { local_bytes, .. } => Some(local_bytes),
            Availability::Unavailable { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reports_keep_their_wire_shape() {
        let available =
            DiskStatus::available(StorageMode::VmImage, 4096).suspended(true, Some("disk-space"));
        assert_eq!(
            serde_json::to_value(&available).unwrap(),
            json!({
                "mode": "vm-image", "availability": "available", "localBytes": 4096,
                "paused": true, "waitingFor": "disk-space",
            })
        );
        let missing = DiskStatus::missing_native_directory();
        let value = serde_json::to_value(&missing).unwrap();
        assert_eq!(
            value,
            json!({
                "mode": "native", "availability": "unavailable",
                "reason": "missing_native_directory",
            })
        );
        assert_eq!(
            serde_json::from_value::<DiskStatus>(value).unwrap(),
            missing
        );
        for unknown in [
            json!({ "mode": "on-demand", "availability": "available", "localBytes": 1, "paused": false, "waitingFor": null }),
            json!({ "mode": "native", "availability": "unavailable", "reason": "elsewhere" }),
        ] {
            assert!(serde_json::from_value::<DiskStatus>(unknown).is_err());
        }
    }
}
