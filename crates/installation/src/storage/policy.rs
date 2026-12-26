//! Node-wide disk limits.
use crate::error::{Error, Result};
#[cfg(unix)]
use crate::platform::libc;
use serde::{Deserialize, Serialize};
use std::{path::Path, sync::Arc};

pub use cairn_contracts::NodeStoragePolicy as Policy;

pub fn for_node(value: &serde_json::Value) -> Result<Policy> {
    let value = if value.is_object() {
        value.clone()
    } else {
        serde_json::Value::Object(serde_json::Map::new())
    };
    let policy = local(value).map_err(|_| Error::bad("Invalid node storage limits."))?;
    policy.validate().map_err(Error::bad)?;
    Ok(policy)
}

/// The policy last applied on this node, or `None` before the first one.
pub(crate) fn read_saved(state: &Path) -> Result<Option<Policy>> {
    match std::fs::read(state.join("storage-policy.json")) {
        Ok(bytes) => Ok(Some(saved(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Decode the node's persisted copy of the manager's last policy push.
pub(crate) fn saved(bytes: &[u8]) -> serde_json::Result<Policy> {
    local(serde_json::from_slice(bytes)?)
}

/// Node-local copies of the policy (the persisted push, runner plans and image
/// contexts) are caches of the manager's node record. Read only the limits the
/// node enforces, so a field the manager stopped sending is not an error.
fn local(value: serde_json::Value) -> serde_json::Result<Policy> {
    let serde_json::Value::Object(mut fields) = value else {
        return serde_json::from_value(value);
    };
    let limits = ["reserveMiB", "reservePercent"]
        .into_iter()
        .filter_map(|key| Some((key.to_owned(), fields.remove(key)?)))
        .collect();
    serde_json::from_value(serde_json::Value::Object(limits))
}

/// Private controller packet. Only committed policy changes advance this generation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Configuration {
    pub generation: u64,
    pub policy: Policy,
}

/// Shared by the VM and native controller routes; a disconnected request keeps
/// its application task alive so an older write cannot finish after a newer one.
#[derive(Clone, Default)]
pub(crate) struct Control(Arc<tokio::sync::Mutex<Option<Configuration>>>);

impl Control {
    pub async fn current(&self) -> Option<Configuration> {
        self.0.lock().await.clone()
    }

    pub async fn apply(&self, state: &Path, configuration: Configuration) -> Result<()> {
        let mut applied = self.0.lock().await;
        Self::apply_locked(state, configuration, &mut applied).await
    }

    /// Reserve reductions must reach blocked disk operations even while native
    /// close owns the disk gate. Other changes retain that gate's serialization
    /// with disk opening and its cached CPU/memory limits.
    pub async fn apply_relief(&self, state: &Path, configuration: &Configuration) -> Result<bool> {
        let mut applied = self.0.lock().await;
        let previous = match applied.as_ref() {
            Some(current) if configuration.generation <= current.generation => {
                Self::apply_locked(state, configuration.clone(), &mut applied).await?;
                return Ok(true);
            }
            Some(current) => current.policy.clone(),
            None => {
                // A restarted controller has no applied generation yet. Its
                // persisted policy can still constrain newly opened disks.
                let saved = tokio::fs::read(state.join("storage-policy.json"))
                    .await
                    .ok();
                let Some(policy) = saved.and_then(|bytes| self::saved(&bytes).ok()) else {
                    return Ok(false);
                };
                policy
            }
        };
        if configuration.policy.reserve_mi_b > previous.reserve_mi_b
            || configuration.policy.reserve_percent > previous.reserve_percent
        {
            return Ok(false);
        }
        Self::apply_locked(state, configuration.clone(), &mut applied).await?;
        Ok(true)
    }

    async fn apply_locked(
        state: &Path,
        configuration: Configuration,
        applied: &mut Option<Configuration>,
    ) -> Result<()> {
        configuration.policy.validate().map_err(Error::bad)?;
        if configuration.generation > 9_007_199_254_740_991 {
            return Err(Error::bad("Invalid storage policy generation."));
        }
        if let Some(current) = applied.as_ref() {
            if configuration.generation < current.generation {
                return Ok(());
            }
            if configuration.generation == current.generation {
                return if configuration.policy == current.policy {
                    Ok(())
                } else {
                    Err(Error::conflict("Storage policy generation differs."))
                };
            }
        }

        let path = state.join("storage-policy.json");
        let encoded = serde_json::to_vec(&configuration.policy)?;
        if tokio::fs::read(&path).await.ok().as_ref() != Some(&encoded) {
            crate::skills::atomic_write(&path, &encoded).await?;
        }
        *applied = Some(configuration);
        Ok(())
    }
}

#[cfg(windows)]
pub(crate) fn filesystem_id(file: &std::fs::File) -> std::io::Result<Vec<u8>> {
    let volume = crate::platform::os::file_identity(file)?.volume;
    Ok(volume.to_le_bytes().to_vec())
}

#[cfg(windows)]
pub(crate) fn physical_space(path: &Path) -> std::io::Result<(u64, u64)> {
    crate::platform::fs::space(path)
}

#[cfg(unix)]
pub(crate) fn filesystem_id(file: &std::fs::File) -> std::io::Result<Vec<u8>> {
    use crate::platform::os::fd::AsRawFd;
    let mut status = std::mem::MaybeUninit::<libc::statfs>::zeroed();
    if unsafe { libc::fstatfs(file.as_raw_fd(), status.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let status = unsafe { status.assume_init() };
    Ok(unsafe {
        std::slice::from_raw_parts(
            std::ptr::from_ref(&status.f_fsid).cast::<u8>(),
            std::mem::size_of_val(&status.f_fsid),
        )
        .to_vec()
    })
}

#[cfg(unix)]
pub(crate) fn physical_space(path: &Path) -> std::io::Result<(u64, u64)> {
    use crate::platform::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut status = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    if unsafe { libc::statvfs(name.as_ptr(), status.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let status = unsafe { status.assume_init() };
    Ok((
        status.f_blocks.saturating_mul(status.f_frsize),
        status.f_bavail.saturating_mul(status.f_frsize),
    ))
}

pub fn space(path: &Path) -> std::io::Result<(u64, u64)> {
    let (total, free) = physical_space(path)?;
    crate::microvm::budget::disk_space(path, total, free)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_free_space_reserve_scales_with_the_disk() {
        let policy = Policy::default();
        let total = 1024_u64.pow(4);
        assert_eq!(policy.reserve(total), total / 100 * 5);
        assert_eq!(
            policy.reserve(1024_u64.pow(3)),
            policy.reserve_mi_b * 1024 * 1024
        );
    }
}

#[cfg(test)]
mod configuration_tests {
    use super::*;

    #[tokio::test]
    async fn restarted_control_relaxes_only_a_compatible_persisted_policy() {
        let root = tempfile::TempDir::new().unwrap();
        let first = Configuration {
            generation: 8,
            policy: Policy::default(),
        };
        Control::default()
            .apply(root.path(), first.clone())
            .await
            .unwrap();
        let restarted = Control::default();
        let mut relief = Configuration {
            generation: 1,
            policy: Policy {
                reserve_mi_b: 64,
                reserve_percent: 1,
            },
        };
        relief.policy.reserve_percent = first.policy.reserve_percent + 1;
        assert!(!restarted.apply_relief(root.path(), &relief).await.unwrap());
        assert_eq!(restarted.current().await, None);
        relief.policy.reserve_percent = 1;
        assert!(restarted.apply_relief(root.path(), &relief).await.unwrap());
        assert_eq!(restarted.current().await, Some(relief));
    }

    #[tokio::test]
    async fn relief_is_monotonic_and_preserves_generation_ordering() {
        let root = tempfile::TempDir::new().unwrap();
        let control = Control::default();
        let first = Configuration {
            generation: 1,
            policy: Policy {
                reserve_mi_b: 4096,
                reserve_percent: 10,
            },
        };
        assert!(!control.apply_relief(root.path(), &first).await.unwrap());
        assert!(!root.path().join("storage-policy.json").exists());
        control.apply(root.path(), first.clone()).await.unwrap();
        for policy in [
            Policy {
                reserve_mi_b: 8192,
                reserve_percent: 5,
            },
            Policy {
                reserve_mi_b: 2048,
                reserve_percent: 20,
            },
        ] {
            let configuration = Configuration {
                generation: 2,
                policy,
            };
            assert!(
                !control
                    .apply_relief(root.path(), &configuration)
                    .await
                    .unwrap()
            );
            assert_eq!(control.current().await, Some(first.clone()));
        }

        let second = Configuration {
            generation: 2,
            policy: Policy {
                reserve_mi_b: 128,
                reserve_percent: 2,
            },
        };
        let latest = Configuration {
            generation: 3,
            policy: Policy {
                reserve_mi_b: 64,
                reserve_percent: 1,
            },
        };
        let (second_result, latest_result) = tokio::join!(
            control.apply_relief(root.path(), &second),
            control.apply_relief(root.path(), &latest),
        );
        assert!(second_result.unwrap());
        assert!(latest_result.unwrap());
        assert!(control.apply_relief(root.path(), &first).await.unwrap());
        assert!(control.apply_relief(root.path(), &latest).await.unwrap());
        let conflict = Configuration {
            generation: 3,
            policy: first.policy.clone(),
        };
        assert_eq!(
            control
                .apply_relief(root.path(), &conflict)
                .await
                .unwrap_err()
                .status,
            409
        );
        let increase = Configuration {
            generation: 4,
            ..second
        };
        assert!(!control.apply_relief(root.path(), &increase).await.unwrap());
        assert_eq!(control.current().await, Some(latest.clone()));
        let saved: Policy = serde_json::from_slice(
            &tokio::fs::read(root.path().join("storage-policy.json"))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(saved, latest.policy);
    }

    #[tokio::test]
    async fn applied_generations_ignore_late_writes_and_recover_after_controller_restart() {
        let root = tempfile::TempDir::new().unwrap();
        let control = Control::default();
        let first = Configuration {
            generation: 1,
            policy: Policy {
                reserve_mi_b: 4096,
                ..Policy::default()
            },
        };
        let second = Configuration {
            generation: 2,
            policy: Policy {
                reserve_mi_b: 8192,
                ..first.policy.clone()
            },
        };
        control.apply(root.path(), second.clone()).await.unwrap();
        control.apply(root.path(), first).await.unwrap();
        assert_eq!(control.current().await, Some(second.clone()));
        let saved: Policy = serde_json::from_slice(
            &tokio::fs::read(root.path().join("storage-policy.json"))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(saved, second.policy);
        let equivocation = Configuration {
            generation: second.generation,
            policy: Policy {
                reserve_mi_b: 16384,
                ..second.policy.clone()
            },
        };
        assert!(control.apply(root.path(), equivocation).await.is_err());
        assert_eq!(control.current().await, Some(second.clone()));
        let restarted = Control::default();
        assert_eq!(restarted.current().await, None);
        restarted.apply(root.path(), second.clone()).await.unwrap();
        assert_eq!(restarted.current().await, Some(second));
    }

    #[test]
    fn node_copies_of_the_policy_read_only_the_enforced_limits() {
        let policy =
            saved(br#"{"reserveMiB":64,"reservePercent":1,"memoryCacheMiB":256}"#).unwrap();
        assert_eq!(
            policy,
            Policy {
                reserve_mi_b: 64,
                reserve_percent: 1,
            }
        );
        assert_eq!(
            for_node(&serde_json::json!({ "memoryCacheMiB": 256 })).unwrap(),
            Policy::default()
        );
        assert!(saved(b"invalid").is_err());
        assert!(saved(br#"{"reserveMiB":"64"}"#).is_err());
    }
}
