//! Runs in the adapter process, under the same workload identity as the checkout.
//! No manager-side Git invocation or filesystem access to a workload path.
use crate::{config::id, project_workspaces, validation::text};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{process::Command, sync::mpsc};

pub(crate) fn projects(run: &Value, prepared: &Value) -> Vec<Value> {
    if crate::chats::planning(run)
        || crate::chats::is_compaction(run)
        || run["chatExecution"]["messageId"].as_str().is_none()
    {
        return Vec::new();
    }

    project_workspaces::catalog(run)
        .into_iter()
        .filter_map(|project| {
            let project_id = text(&project, "id");
            crate::validation::uuid(project_id).ok()?;
            // Isolated plans also include projects that may open later.
            // Only a known plain directory can be excluded up front.
            if [run, prepared].iter().any(|source| {
                source["workspaces"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|entry| entry["projectId"] == project_id && entry["kind"] == "copy")
            }) {
                return None;
            }
            let path = if let Some(root) = prepared["projectRoot"].as_str() {
                Path::new(root).join(project_id)
            } else {
                let workspace = prepared["workspaces"]
                    .as_array()?
                    .iter()
                    .find(|entry| entry["projectId"] == project_id)?;
                Path::new(workspace["path"].as_str()?).to_owned()
            };
            Some(json!({
                "projectId": project_id,
                "path": path,
                "baseBranch": project["baseBranch"],
            }))
        })
        .collect()
}

struct Checkout {
    project: Value,
    key: String,
    digest: String,
}

impl Checkout {
    async fn present(&self) -> bool {
        let path = Path::new(text(&self.project, "path"));
        path.is_absolute()
            && tokio::fs::symlink_metadata(path)
                .await
                .is_ok_and(|info| info.is_dir())
            && tokio::fs::try_exists(path.join(".git"))
                .await
                .unwrap_or(false)
    }

    async fn run(&self, phase: &str) -> Option<Vec<u8>> {
        let mut command = Command::new("/usr/bin/python3");
        command
            .env_clear()
            .env("HOME", std::env::var_os("HOME")?)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(text(&self.project, "path"))
            .args(["-I", "-c", include_str!("capture.py"), phase, &self.key])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(config_home) =
            std::env::var_os("XDG_CONFIG_HOME").filter(|dir| Path::new(dir).is_absolute())
        {
            command.env("XDG_CONFIG_HOME", config_home);
        }
        if phase == "before" {
            command.arg(text(&self.project["baseline"], "previous"));
        } else {
            command.args([&self.digest, text(&self.project, "baseBranch")]);
        }
        let output = tokio::time::timeout(Duration::from_secs(14), command.output())
            .await
            .ok()?
            .ok()?;
        (output.status.success() && output.stdout.len() <= 1024 * 1024).then_some(output.stdout)
    }
}

// These frames share the guest's output transport with ordinary agent events.
// Reserve the final allowance separately, even on very long running turns.
const SAMPLE_BUDGET: usize = 2 * 1024 * 1024;
const FINAL_BUDGET: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct Samples {
    sent: usize,
    last: std::collections::HashMap<String, [u8; 32]>,
}

impl Samples {
    fn admit(&mut self, project: &str, bytes: &[u8]) -> bool {
        let hash: [u8; 32] = Sha256::digest(bytes).into();
        if self.last.get(project) == Some(&hash) || self.sent + bytes.len() + 1 > SAMPLE_BUDGET {
            return false;
        }
        self.sent += bytes.len() + 1;
        self.last.insert(project.to_owned(), hash);
        true
    }
}

#[derive(Default)]
pub struct Capture {
    samples: Samples,
    turn: String,
    checkouts: Vec<Checkout>,
}

impl Capture {
    pub async fn begin(plan: &mut Value, tx: &mpsc::Sender<Value>) -> Self {
        let turn = text(&plan["execution"], "messageId").to_owned();
        let mut checkouts = Vec::new();
        for project in plan["reviewProjects"]
            .take()
            .as_array()
            .into_iter()
            .flatten()
        {
            let mut checkout = Checkout {
                project: project.clone(),
                key: project["baseline"]["key"]
                    .as_str()
                    .map_or_else(id, str::to_owned),
                digest: "opened".into(),
            };
            if let Some(digest) = project["baseline"]["digest"].as_str() {
                checkout.digest = digest.to_owned();
            } else if checkout.present().await {
                checkout.digest = checkout
                    .run("before")
                    .await
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default();
                if !checkout.digest.is_empty() {
                    let _ = tx
                        .send(json!({
                            "@review": true,
                            "status": "baseline",
                            "projectId": project["projectId"],
                            "turnId": turn,
                            "key": checkout.key,
                            "digest": checkout.digest,
                        }))
                        .await;
                }
            }
            checkouts.push(checkout);
        }
        Self {
            samples: Samples::default(),
            turn,
            checkouts,
        }
    }

    pub async fn publish(&mut self, tx: &mpsc::Sender<Value>, status: &str) {
        let mut remaining = FINAL_BUDGET;
        let provisional = status == "partial";
        for checkout in &self.checkouts {
            if provisional && self.samples.sent >= SAMPLE_BUDGET {
                break;
            }
            let opened = checkout.digest == "opened" || checkout.digest.starts_with("opened:");
            if opened && !checkout.present().await {
                continue;
            }

            let phase = if status == "partial" {
                "progress"
            } else {
                "after"
            };
            let capture = checkout.run(phase).await
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .unwrap_or_else(|| json!({
                    "files": [],
                    "warnings": ["Capture unavailable. A local Git checkout and Python 3 are required."],
                }));
            // The marker also identifies a torn private frame at the manager.
            let mut frame = json!({
                "@review": true,
                "projectId": checkout.project["projectId"],
                "turnId": self.turn,
                "opened": opened,
                "status": status,
                "capture": capture,
            });
            let bytes = frame.to_string();
            if provisional {
                if frame["capture"]["base"].is_null()
                    || !self
                        .samples
                        .admit(text(&frame, "projectId"), bytes.as_bytes())
                {
                    continue;
                }
            } else if bytes.len() + 1 > remaining {
                frame["capture"] = json!({
                    "files": [],
                    "warnings": ["Combined review output limit reached for this turn."],
                });
            } else {
                remaining -= bytes.len() + 1;
            }
            if tx.send(frame).await.is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compaction_does_not_supersede_the_last_user_turn() {
        let mut run = json!({
            "chatExecution": {"messageId": "compact:id", "operation": "compact"},
            "snapshot": {"availableProjects": [{"id": id()}]},
        });
        let prepared = json!({"projectRoot": "/checkout"});
        assert!(projects(&run, &prepared).is_empty());
        run["chatExecution"] = json!({"messageId": id()});
        assert_eq!(projects(&run, &prepared).len(), 1);
    }

    #[test]
    fn known_directory_copies_are_excluded_from_isolated_and_direct_plans() {
        let copy = id();
        let git = id();
        let mut run = json!({
            "chatExecution": {"messageId": id()},
            "snapshot": {"availableProjects": [{"id": copy}, {"id": git}]},
        });
        let mut prepared = json!({
            "workspaces": [
                {"projectId": copy, "kind": "copy", "path": "/plain"},
                {"projectId": git, "kind": "clone", "path": "/git"}
            ],
        });
        assert_eq!(projects(&run, &prepared).len(), 1);
        prepared["projectRoot"] = "/checkout".into();
        assert_eq!(projects(&run, &prepared).len(), 1);
        run["workspaces"] = prepared["workspaces"].take();
        let selected = projects(&run, &prepared);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0]["projectId"], git);
    }

    #[test]
    fn unchanged_or_over_budget_samples_do_not_consume_guest_output() {
        let mut samples = Samples::default();
        let data = vec![0; 811_193];
        assert!(samples.admit("a", &data));
        for _ in 0..200 {
            assert!(!samples.admit("a", &data));
        }
        assert!(samples.admit("b", &data));
        assert!(!samples.admit("c", &data));
        assert_eq!(samples.sent, 2 * (data.len() + 1));
    }
}
