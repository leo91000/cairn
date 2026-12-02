//! Master-approved node releases and bounded preparation for maintenance.
use super::NodeState;
use crate::{
    error::{Error, Result},
    http::App,
    runner::NativeStartDisposition,
    service::Service,
    validation::text,
};
use axum::{
    body::Body,
    extract::{Request, State},
    response::Response,
};
use cairn_contracts::EventKind;
use serde::Serialize;
use serde_json::{Value, json};
use std::time::Duration;

mod diagnostic;

use diagnostic::{Drain, Outcome, Phase};

#[cfg(test)]
mod diagnostic_tests;

/// Maintenance progress of a node, persisted in `node.maintenance`.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Maintenance {
    Draining,
    ReadyToUpdate,
}

/// The node image and protocol the master currently deploys.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Release {
    pub image: String,
    commit: String,
    protocol: u32,
    shutdown_timeout_seconds: Value,
}

pub(crate) fn release() -> Result<Release> {
    let image = std::env::var("CAIRN_NODE_IMAGE").unwrap_or_default();
    let (repository, digest) = image.split_once("@sha256:").ok_or_else(|| {
        Error::unavailable(
            "The master must configure CAIRN_NODE_IMAGE with its immutable deployed image digest.",
        )
    })?;
    if repository.is_empty()
        || repository.len() > 400
        || !repository.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !repository
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"/:._-".contains(&c))
        || digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(Error::unavailable("Invalid master node image digest."));
    }
    Ok(Release {
        commit: std::env::var("APP_COMMIT").unwrap_or_else(|_| "development".into()),
        image,
        protocol: 2,
        shutdown_timeout_seconds: 300.into(),
    })
}

pub async fn downloads(State(app): State<App>, request: Request) -> Result<Response> {
    if request.method() != "GET" {
        return Err(Error::method_not_allowed("Method not allowed."));
    }
    let (kind, body) = match request.uri().path() {
        "/internal/nodes/native-host.py" => (
            "text/x-python",
            include_str!("../../../../deploy/nodes/native-host.py").into(),
        ),
        "/internal/nodes/native-install.sh" => (
            "text/x-shellscript",
            include_str!("../../../../deploy/nodes/native-install.sh").into(),
        ),
        "/internal/nodes/release" => ("application/json", advertise(&app.service).await?),
        "/internal/nodes/host.py" => (
            "text/x-python",
            include_str!("../../../../deploy/nodes/host.py").into(),
        ),
        "/internal/nodes/install.sh" => {
            if request.uri().query().is_some() {
                return Err(Error::bad(
                    "Pass the direct manager address as an installer argument, not in its URL.",
                ));
            }
            release()?;
            // The manager's Docker-only origin need not be reachable or HTTPS.
            // The generated command supplies the validated direct address.
            let origin = super::connector::master(&app.service.config.public_url)
                .map(|origin| origin.to_string())
                .unwrap_or_default();
            let quoted = format!("'{}'", origin.replace('\'', "'\\''"));
            (
                "text/x-shellscript",
                include_str!("../../../../deploy/nodes/install.sh")
                    .replace("__CAIRN_MASTER_ORIGIN__", &quoted),
            )
        }
        _ => return Err(Error::not_found("Unknown node download.")),
    };
    Response::builder()
        .header("content-type", kind)
        .header("cache-control", "no-store")
        .body(Body::from(body))
        .map_err(Error::internal)
}

/// The current release and configured shutdown deadline.
async fn advertise(s: &Service) -> Result<String> {
    let mut release = release()?;
    release.shutdown_timeout_seconds = super::settings::current(s)
        .await?
        .shutdown_timeout_seconds
        .into();
    Ok(serde_json::to_value(release)?.to_string())
}

pub async fn request(s: &Service, node: &str, input: &Value) -> Result<Value> {
    match text(input, "action") {
        "status" => s.node_boundary(node).await,
        "complete" => complete(s, node, input).await,
        "drain" => start_drain(s, node).await,
        _ => Err(Error::bad("Invalid maintenance action.")),
    }
}

async fn complete(s: &Service, node: &str, input: &Value) -> Result<Value> {
    let node = node.to_owned();
    let image = text(input, "image").to_owned();
    let error = input["error"]
        .as_str()
        .map(|v| v.chars().take(500).collect::<String>());
    s.store
        .transaction(move |db| {
            let mut record = db
                .node_boundary(&node)?
                .ok_or_else(|| Error::not_found("Node removed."))?;
            record["maintenance"] = Value::Null;
            record["maintenanceGeneration"] = Value::Null;
            record["imageDigest"] = image.into();
            record["updateError"] = error.into();
            db.save_node_boundary(&record)?;
            Ok(record)
        })
        .await
}

/// Marks the node draining and pauses its conversations in the background.
async fn start_drain(s: &Service, node: &str) -> Result<Value> {
    let node = node.to_owned();
    if !s.node_maintenance_tasks.lock().await.insert(node.clone()) {
        return s.node_boundary(&node).await;
    }
    let timeout = super::settings::current(s)
        .await?
        .shutdown_timeout_seconds
        .saturating_sub(20)
        .max(10);
    let generation = crate::config::id();
    let started = {
        let (id, generation) = (node.clone(), generation.clone());
        s.store
            .transaction(move |db| {
                let mut record = db
                    .node_boundary(&id)?
                    .ok_or_else(|| Error::not_found("Node removed."))?;
                record["maintenance"] = serde_json::to_value(Maintenance::Draining)?;
                record["maintenanceGeneration"] = generation.into();
                record["maintenanceStartedAt"] = crate::config::now().into();
                db.save_node_boundary(&record)?;
                Ok(())
            })
            .await
    };
    if let Err(error) = started {
        s.node_maintenance_tasks.lock().await.remove(&node);
        return Err(error);
    }
    let service = s.clone();
    tokio::spawn(async move {
        let error = prepare(&service, &node, Duration::from_secs(timeout)).await;
        if let Err(error) = finish_drain(&service, &node, generation, error).await {
            tracing::warn!(error = %error, "failed to record node maintenance readiness");
        }
        service.node_maintenance_tasks.lock().await.remove(&node);
    });
    Ok(json!({ "maintenance": Maintenance::Draining }))
}

/// Runs the existing bounded drain before readiness is persisted. Keeping this
/// future separate also makes cancellation observable when its owner drops it.
async fn prepare(s: &Service, node: &str, timeout: Duration) -> Value {
    let mut diagnostic = Drain::new();
    let result = tokio::time::timeout(timeout, drain(s, node, &mut diagnostic)).await;
    let (outcome, error) = match result {
        Ok(Ok(())) => (Outcome::Completed, Value::Null),
        Ok(Err(error)) => (Outcome::Error, error.message.into()),
        Err(_) => (
            Outcome::Deadline,
            "Preparation deadline reached; the node must stop its controller before updating."
                .into(),
        ),
    };
    diagnostic.finish(outcome);
    error
}

/// Reports readiness only for the drain that is still current.
async fn finish_drain(s: &Service, node: &str, generation: String, error: Value) -> Result<()> {
    let node = node.to_owned();
    s.store
        .transaction(move |db| {
            if let Some(mut record) = db.node_boundary(&node)?
                && record["maintenanceGeneration"] == generation
            {
                record["maintenance"] = serde_json::to_value(Maintenance::ReadyToUpdate)?;
                record["maintenanceError"] = error;
                db.save_node_boundary(&record)?;
            }
            Ok(())
        })
        .await
}

async fn drain(s: &Service, node: &str, diagnostic: &mut Drain) -> Result<()> {
    let mut failure = None;
    for attempt in s.store.attempts().await?.into_iter().filter(|a| {
        a.node_id == node
            && super::is_active_attempt(a)
            && a.role == super::placement::AttemptRole::Execution
    }) {
        diagnostic.counters.attempts += 1;
        diagnostic.next(Phase::Preparation);
        let run = s.store.run(&attempt.run_id).await?;
        let native = run["executionBackend"] == "native"
            || crate::native::policy::native(&run["snapshot"]["agent"]);
        let run_id = text(&run, "id");
        let checkpoint = super::checkpoint(s, run_id).await?;
        if checkpoint["nodeId"] != node || checkpoint["runnerId"] != attempt.id {
            diagnostic.counters.stale_attempts += 1;
            continue;
        }
        s.store
            .update_run_placement(
                run_id,
                crate::nodes::run_placement::PlacementChanges {
                    node_state: Some(serde_json::from_value(serde_json::json!(
                        NodeState::Updating
                    ))?),
                    ..Default::default()
                },
            )
            .await?;
        s.store
            .event(
                run_id,
                &EventKind::Status,
                "Node maintenance: pausing the environment before restart.",
                None,
            )
            .await?;
        diagnostic.next(Phase::PauseRequest);
        diagnostic.counters.pause_requests += 1;
        let stopped = s
            .http
            .delete(format!(
                "{}/internal/execution/{node}/runs/{}",
                s.config.public_url.trim_end_matches('/'),
                attempt.id
            ))
            .bearer_auth(super::runner_secret(s).await?)
            .timeout(Duration::from_secs(if native { 300 } else { 20 }))
            .send()
            .await;
        let requires_native_disposition = native
            && run["sessionId"].is_null()
            && checkpoint["retainedNativeStartAttempt"] == attempt.id
            && checkpoint["startRejected"] == false;
        let pause = match stopped {
            Ok(response) if response.status().is_success() => {
                let disposition = if native {
                    native_stop_disposition(response, &attempt.id).await
                } else {
                    None
                };
                match disposition {
                    Some(NativeStartDisposition::Pending) => None,
                    None if requires_native_disposition => None,
                    disposition => Some(disposition == Some(NativeStartDisposition::Fenced)),
                }
            }
            _ => None,
        };
        let Some(native_start_fenced) = pause else {
            diagnostic.counters.pause_failures += 1;
            failure = Some(Error::unavailable(
                "Node did not confirm maintenance pause.",
            ));
            continue;
        };
        // The paused environment stays on this node and resumes there after
        // the restart; nothing is published before the update.
        release_placement(s, &attempt.id, native_start_fenced, diagnostic).await?;
    }
    failure.map_or(Ok(()), Err)
}

async fn native_stop_disposition(
    response: reqwest::Response,
    attempt: &str,
) -> Option<NativeStartDisposition> {
    use futures_util::TryStreamExt;

    let stream = response.bytes_stream().map_err(std::io::Error::other);
    let reader = tokio_util::io::StreamReader::new(stream);
    let bytes = crate::process::read_bounded(reader, 16 * 1024).await.ok()?;
    let receipt = serde_json::from_slice(&bytes).ok()?;
    NativeStartDisposition::for_attempt(&receipt, attempt)
}

async fn release_placement(
    s: &Service,
    attempt: &str,
    native_start_fenced: bool,
    diagnostic: &mut Drain,
) -> Result<()> {
    diagnostic.next(Phase::PlacementRelease);
    diagnostic.counters.placement_releases += 1;
    let attempt = attempt.to_owned();
    let result = s
        .store
        .transaction(move |db| {
            super::placement::release_with_start_fence(db, &attempt, native_start_fenced)
        })
        .await;
    if result.is_err() {
        diagnostic.counters.placement_failures += 1;
    }
    result
}
