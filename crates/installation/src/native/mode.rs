//! Cooperative host privilege changes; root on this host can defeat this supervisor.
use super::{atomic_write, systemd};
use crate::{
    error::{Error, Result},
    nodes::native_mode::Mode,
};
use cairn_contracts::NativeModeObserved as Observed;
pub use cairn_contracts::{NativeModeRequest as Request, NativeObservationStatus as Status};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub const FILE: &str = "native-mode.json";
/// macOS offers no equivalent of the protected sandbox.
pub const PROTECTED_UNAVAILABLE: &str = "macOS nodes run conversations only in Native administrator mode. Turn it on for this machine first.";
const SUDO_HEADER: &str = "# Cairn native administrator; protected units retain NoNewPrivileges.";

pub fn request(value: Value) -> Result<Request> {
    let request: Request = serde_json::from_value(value)
        .map_err(|_| Error::bad("Unknown native privilege mode or protocol."))?;
    if let Some(generation) = &request.generation {
        crate::validation::uuid(generation)?;
    } else if request.mode != Mode::Protected {
        return Err(Error::bad(
            "Administrative execution needs a reviewed generation.",
        ));
    }
    Ok(request)
}

/// The confirmed mode, and the change that a pending or failed one relates to.
/// Its JSON is both the persisted record and the observation sent to the manager.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct State {
    #[serde(flatten)]
    pub confirmed: Request,
    pub status: Status,
    #[serde(flatten)]
    pub change: Option<Change>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Change {
    /// Absent when reapplying the confirmed mode failed at startup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Request>,
    pub error: Option<String>,
}

impl State {
    pub fn applied(confirmed: Request) -> Self {
        Self {
            confirmed,
            status: Status::Applied,
            change: None,
        }
    }

    pub fn pending(&self, target: Request) -> Self {
        Self {
            confirmed: self.confirmed.clone(),
            status: Status::Pending,
            change: Some(Change {
                target: Some(target),
                error: None,
            }),
        }
    }

    pub fn fail(&mut self, error: String) {
        self.status = Status::Failed;
        self.change = Some(Change {
            target: self.change.take().and_then(|change| change.target),
            error: Some(error),
        });
    }

    /// Whether this state already records that a Mac refused the same request.
    pub fn refused(&self, request: &Request) -> bool {
        request.mode == Mode::Protected
            && self.status == Status::Failed
            && self.change.as_ref().is_some_and(|change| {
                change.target.as_ref() == Some(request)
                    && change.error.as_deref() == Some(PROTECTED_UNAVAILABLE)
            })
    }

    pub fn confirms(&self, expected: &Request) -> bool {
        self.status == Status::Applied && self.confirmed == *expected
    }
}

pub async fn load(state: &Path) -> Result<State> {
    let bytes = match tokio::fs::read(state.join(FILE)).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(State::applied(Request::default()));
        }
        Err(error) => return Err(error.into()),
    };
    let value: Value = serde_json::from_slice(&bytes)?;
    let confirmed = request(json!({
        "mode": value["mode"],
        "generation": value["generation"],
    }))?;
    let saved: Observed = serde_json::from_value(value)
        .map_err(|_| Error::bad("Unknown native privilege transition state."))?;
    let change =
        (saved.target.is_some() || saved.error.is_some() || saved.status != Status::Applied)
            .then_some(Change {
                target: saved.target,
                error: saved.error,
            });
    Ok(State {
        confirmed,
        status: saved.status,
        change,
    })
}

pub fn matches(state: &Value, expected: &Value) -> bool {
    state["status"] == "applied"
        && state["mode"] == expected["mode"]
        && state["generation"] == expected["generation"]
}

pub fn check_plan(state: &State, plan: &Value) -> Result<()> {
    let expected = match plan.get("nativeMode") {
        Some(mode) => request(mode.clone())?,
        None => Request::default(),
    };
    if !state.confirms(&expected) {
        return Err(Error::conflict(
            "Native privilege generation is not confirmed; placement must wait.",
        ));
    }
    Ok(())
}

/// The single reader of a plan's privilege mode: a mistyped key elsewhere would
/// silently select protected execution.
pub fn administrator(plan: &Value) -> bool {
    plan["nativeMode"]["mode"] == "administrator"
}

pub fn available() -> bool {
    // The owner's account already runs the node. No host change is needed.
    if cfg!(target_os = "macos") {
        return true;
    }
    Path::new("/usr/bin/sudo").is_file()
        && Path::new("/usr/sbin/visudo").is_file()
        && Path::new("/usr/sbin/runuser").is_file()
        && Path::new("/etc/sudoers.d").is_dir()
}

fn sudoers(identity: &systemd::Identity) -> PathBuf {
    PathBuf::from(format!("/etc/sudoers.d/cairn-native-{}", identity.uid))
}

async fn remove_sudo_policies(directory: &Path, user: &str) -> Result<()> {
    let mut entries = match tokio::fs::read_dir(directory).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let grant = format!("{user} ALL=(ALL:ALL) NOPASSWD: ALL");
    let mut changed = false;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let Some(suffix) = name
            .to_str()
            .and_then(|name| name.strip_prefix("cairn-native-"))
        else {
            continue;
        };
        if suffix.is_empty() || !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        if !entry.file_type().await?.is_file() {
            return Err(Error::conflict(
                "An unrecognized native sudo policy entry needs host-owner review.",
            ));
        }
        let rule = tokio::fs::read_to_string(entry.path()).await?;
        if rule.lines().any(|line| line == SUDO_HEADER) && rule.lines().any(|line| line == grant) {
            tokio::fs::remove_file(entry.path()).await?;
            changed = true;
        }
    }
    if changed {
        tokio::fs::File::open(directory).await?.sync_all().await?;
    }
    Ok(())
}

pub async fn sudo(identity: &systemd::Identity, enabled: bool) -> Result<()> {
    // macOS keeps the owner's own sudo policy.
    if cfg!(target_os = "macos") {
        return if enabled {
            Ok(())
        } else {
            Err(Error::conflict(PROTECTED_UNAVAILABLE))
        };
    }
    if !enabled {
        // A supported reinstall can assign this username a different UID.
        // Remove its owned grants across generations, not just today's filename.
        return remove_sudo_policies(Path::new("/etc/sudoers.d"), &identity.user).await;
    }
    let path = sudoers(identity);
    if !available() {
        return Err(Error::unavailable(
            "Install sudo with its standard sudoers.d include before enabling native administrator.",
        ));
    }
    let rule = format!(
        "{SUDO_HEADER}\n{} ALL=(ALL:ALL) NOPASSWD: ALL\n",
        identity.user
    );
    atomic_write(&path, rule.as_bytes()).await?;
    tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o440)).await?;
    let checked = tokio::process::Command::new("/usr/sbin/visudo")
        .args(["--check", "--file", "/etc/sudoers"])
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .output()
        .await?;
    if !checked.status.success() {
        return Err(Error::unavailable(
            "The host sudo policy could not be validated.",
        ));
    }
    // Verify the ordinary workload identity can really obtain root, including
    // include and PAM policy, rather than advertising cosmetic sudo support.
    let checked = tokio::process::Command::new("/usr/sbin/runuser")
        .args([
            "-u",
            &identity.user,
            "--",
            "/usr/bin/sudo",
            "-n",
            "/usr/bin/true",
        ])
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .output()
        .await?;
    if !checked.status.success() {
        return Err(Error::unavailable(
            "Passwordless host root access could not be confirmed.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mac_answers_a_repeated_protected_request_once() {
        let mut state = State::applied(Request::default()).pending(Request::default());
        assert!(!state.refused(&Request::default()));
        state.fail(PROTECTED_UNAVAILABLE.into());
        assert!(state.refused(&Request::default()));
        assert!(!state.confirms(&Request::default()));

        let administrator = Request {
            mode: Mode::Administrator,
            generation: Some("8f7ad2a8-9e6f-4b43-a0b7-4f2f5d3a7c11".into()),
        };
        assert!(!state.refused(&administrator));
    }

    #[tokio::test]
    async fn protected_cleanup_removes_owned_grants_across_uid_changes_only() {
        let root = tempfile::tempdir().unwrap();
        for uid in [1000, 2000] {
            tokio::fs::write(
                root.path().join(format!("cairn-native-{uid}")),
                format!("{SUDO_HEADER}\ncairn-workload ALL=(ALL:ALL) NOPASSWD: ALL\n"),
            )
            .await
            .unwrap();
        }
        let other = root.path().join("cairn-native-3000");
        let manual = root.path().join("manual-policy");
        tokio::fs::write(
            &other,
            format!("{SUDO_HEADER}\nother-workload ALL=(ALL:ALL) NOPASSWD: ALL\n"),
        )
        .await
        .unwrap();
        tokio::fs::write(&manual, "cairn-workload ALL=(ALL:ALL) NOPASSWD: ALL\n")
            .await
            .unwrap();
        remove_sudo_policies(root.path(), "cairn-workload")
            .await
            .unwrap();
        assert!(!root.path().join("cairn-native-1000").exists());
        assert!(!root.path().join("cairn-native-2000").exists());
        assert!(other.exists());
        assert!(manual.exists());
        remove_sudo_policies(root.path(), "cairn-workload")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn protected_cleanup_refuses_unrecognized_entries_without_following_links() {
        let root = tempfile::tempdir().unwrap();
        let target = tempfile::NamedTempFile::new().unwrap();
        std::os::unix::fs::symlink(target.path(), root.path().join("cairn-native-1000")).unwrap();
        assert!(
            remove_sudo_policies(root.path(), "cairn-workload")
                .await
                .is_err()
        );
        assert!(target.path().exists());
    }

    #[test]
    fn unknown_modes_and_stale_or_unconfirmed_plans_fail_closed() {
        assert!(request(json!({ "mode": "root", "generation": null })).is_err());
        assert!(request(json!({ "mode": "administrator", "generation": null })).is_err());
        let protected = State::applied(Request::default());
        check_plan(&protected, &json!({})).unwrap();
        let generation = crate::config::id();
        let target = Request {
            mode: Mode::Administrator,
            generation: Some(generation.clone()),
        };
        let admin = State::applied(target.clone());
        assert!(check_plan(&admin, &json!({})).is_err());
        let plan = json!({ "nativeMode": { "mode": "administrator", "generation": generation } });
        check_plan(&admin, &plan).unwrap();
        let pending = admin.pending(target);
        assert!(check_plan(&pending, &plan).is_err());
        let mut failed = admin;
        failed.fail("fixture".into());
        assert!(check_plan(&failed, &plan).is_err());
        assert!(check_plan(&protected, &plan).is_err());
    }

    #[tokio::test]
    async fn persisted_transitions_keep_their_json_through_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let generation = crate::config::id();
        let target = json!({ "mode": "administrator", "generation": generation });
        let applied = State::applied(Request::default());
        let pending = applied.pending(request(target.clone()).unwrap());
        let mut refused = pending.clone();
        refused.fail("stop unconfirmed".into());
        let mut unapplied = applied.clone();
        unapplied.fail("sudo unavailable".into());

        assert_eq!(load(root.path()).await.unwrap(), applied);
        for (state, expected) in [
            (
                applied,
                json!({ "mode": "protected", "generation": null, "status": "applied" }),
            ),
            (
                pending,
                json!({
                    "mode": "protected", "generation": null, "status": "pending",
                    "target": target, "error": null,
                }),
            ),
            (
                refused,
                json!({
                    "mode": "protected", "generation": null, "status": "failed",
                    "target": target, "error": "stop unconfirmed",
                }),
            ),
            (
                unapplied,
                json!({
                    "mode": "protected", "generation": null, "status": "failed",
                    "error": "sudo unavailable",
                }),
            ),
        ] {
            assert_eq!(json!(state), expected);
            tokio::fs::write(root.path().join(FILE), expected.to_string())
                .await
                .unwrap();
            assert_eq!(load(root.path()).await.unwrap(), state);
        }

        let unknown = json!({ "mode": "protected", "generation": null, "status": "done" });
        tokio::fs::write(root.path().join(FILE), unknown.to_string())
            .await
            .unwrap();
        assert!(load(root.path()).await.is_err());
    }
}
