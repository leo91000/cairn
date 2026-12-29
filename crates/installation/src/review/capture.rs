//! Runs in the adapter process, under the same workload identity as the checkout.
//! No manager-side Git invocation or filesystem access to a workload path.
use crate::{config::id, project_workspaces, validation::text};
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{process::Command, sync::mpsc};

pub(crate) fn projects(run: &Value, prepared: &Value) -> Vec<Value> {
    if crate::chats::planning(run) || run["chatExecution"]["messageId"].as_str().is_none() {
        return Vec::new();
    }

    project_workspaces::catalog(run)
        .into_iter()
        .filter_map(|project| {
            let project_id = text(&project, "id");
            crate::validation::uuid(project_id).ok()?;
            let path = if let Some(root) = prepared["projectRoot"].as_str() {
                Path::new(root).join(project_id)
            } else {
                let workspace = prepared["workspaces"]
                    .as_array()?
                    .iter()
                    .find(|entry| entry["projectId"] == project_id && entry["kind"] != "copy")?;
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
        if phase != "before" {
            command.args([&self.digest, text(&self.project, "baseBranch")]);
        }
        let output = tokio::time::timeout(Duration::from_secs(14), command.output())
            .await
            .ok()?
            .ok()?;
        (output.status.success() && output.stdout.len() <= 1024 * 1024).then_some(output.stdout)
    }
}

pub struct Capture {
    turn: String,
    checkouts: Vec<Checkout>,
}

impl Capture {
    pub async fn begin(plan: &mut Value) -> Self {
        let mut checkouts = Vec::new();
        for project in plan["reviewProjects"]
            .take()
            .as_array()
            .into_iter()
            .flatten()
        {
            let mut checkout = Checkout {
                project: project.clone(),
                key: id(),
                digest: "opened".into(),
            };
            if checkout.present().await {
                checkout.digest = checkout
                    .run("before")
                    .await
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default();
            }
            checkouts.push(checkout);
        }
        Self {
            turn: text(&plan["execution"], "messageId").to_owned(),
            checkouts,
        }
    }

    pub async fn publish(&self, tx: &mpsc::Sender<Value>, status: &str) {
        for checkout in &self.checkouts {
            let opened = checkout.digest == "opened";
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
            let frame = json!({
                "@review": true,
                "projectId": checkout.project["projectId"],
                "turnId": self.turn,
                "opened": opened,
                "status": status,
                "capture": capture,
            });
            if tx.send(frame).await.is_err() {
                break;
            }
        }
    }
}
