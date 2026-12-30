//! Graceful container shutdown precedes the mandatory systemd cgroup fence.
use crate::{
    error::{Error, Result},
    validation::{text, uuid},
};
use futures_util::{StreamExt, stream};
use serde_json::Value;
use std::{path::Path, time::Duration};
use tokio::io::AsyncReadExt;

pub(super) async fn decode_inventory(
    response: &mut reqwest::Response,
    limit_message: &'static str,
) -> Result<Vec<Value>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(Error::internal)? {
        if bytes.len() + chunk.len() > 1_000_000 {
            return Err(Error::unavailable(limit_message));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(Into::into)
}

async fn stop_socket(socket: &Path) -> Result<()> {
    let client = crate::native::controller_client(socket)?;
    let mut response = client
        .get("http://localhost/containers/json?all=true")
        .send()
        .await
        .map_err(Error::internal)?;
    if !response.status().is_success() {
        return Err(Error::unavailable(
            "Unable to list native Docker containers before stopping.",
        ));
    }
    let containers = decode_inventory(
        &mut response,
        "Native Docker container inventory exceeds its limit.",
    )
    .await?;
    let results: Vec<_> = stream::iter(containers)
        .map(|container| {
            let client = client.clone();
            async move {
                let id = text(&container, "Id");
                if !super::containers::canonical(id) {
                    return Err(Error::unavailable(
                        "Invalid native Docker container identity.",
                    ));
                }
                if matches!(text(&container, "State"), "created" | "exited" | "dead") {
                    return Ok(());
                }
                if text(&container, "State") == "paused" {
                    let response = client
                        .post(format!("http://localhost/containers/{id}/unpause"))
                        .send()
                        .await
                        .map_err(Error::internal)?;
                    if !response.status().is_success()
                        && response.status() != reqwest::StatusCode::NOT_MODIFIED
                    {
                        return Err(Error::unavailable(format!(
                            "Native Docker container {id} could not be unpaused for shutdown."
                        )));
                    }
                }
                let response = client
                    .post(format!("http://localhost/containers/{id}/stop?t=1"))
                    .send()
                    .await
                    .map_err(Error::internal)?;
                if !response.status().is_success()
                    && response.status() != reqwest::StatusCode::NOT_FOUND
                    && response.status() != reqwest::StatusCode::NOT_MODIFIED
                {
                    return Err(Error::unavailable(format!(
                        "Native Docker container {id} did not stop cleanly."
                    )));
                }
                Ok(())
            }
        })
        .buffer_unordered(32)
        .collect()
        .await;
    for result in results {
        result?;
    }
    Ok(())
}

/// Failure here never substitutes for the positive systemd fence. Do not start
/// Docker just to stop it, and do not let a broken socket block lease fencing.
pub(crate) async fn stop_attempt(state: &Path, attempt: &str) -> Result<()> {
    uuid(attempt)?;
    let run = match tokio::fs::read_to_string(state.join(format!("{attempt}.active"))).await {
        Ok(run) => run,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    uuid(&run)?;
    let runtime = super::super::workspace::directory(state, &run)?.join("docker-runtime/runtime");
    stop_runtime(&runtime).await
}

async fn stop_runtime(runtime: &Path) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(3), async {
        let private = runtime.join("private/docker.sock");
        let socket = if tokio::fs::try_exists(&private).await? {
            private
        } else if tokio::fs::try_exists(runtime.join("start.sock")).await? {
            // The rootless gateway starts dockerd for every forwarded request.
            // It must never be used to stop a daemon which has not started.
            return Ok(());
        } else if tokio::fs::try_exists(runtime.join("daemon.started")).await? {
            runtime.join("docker.sock")
        } else {
            return Ok(());
        };
        if tokio::fs::try_exists(&socket).await? {
            stop_socket(&socket).await?;
        }
        Ok(())
    })
    .await
    .map_err(|_| {
        Error::timeout(
            "Native Docker graceful shutdown timed out; cgroup fencing is still required.",
        )
    })?
}

/// Observe only a daemon that already exists. Calling the lazy gateway here
/// would start Docker merely to ask whether useful work exists.
pub async fn active_current(guest: bool) -> Result<bool> {
    let guest_activity = Path::new("/run/cairn-guest-docker/activity.sock");
    if guest && tokio::fs::try_exists(guest_activity).await? {
        let result = tokio::time::timeout(Duration::from_secs(2), async {
            let mut stream = tokio::net::UnixStream::connect(guest_activity).await?;
            stream.read_u8().await
        })
        .await
        .map_err(|_| Error::timeout("Guest Docker activity observation timed out."))?
        .map_err(|error| {
            tracing::debug!(%error, "Guest Docker did not answer the container activity check");
            Error::unavailable("Guest Docker did not answer the container activity check.")
        })?;
        return match result {
            b'0' => Ok(false),
            b'1' => Ok(true),
            _ => Err(Error::unavailable(
                "Guest Docker activity could not be observed.",
            )),
        };
    }

    active_runtime(Path::new(super::RUNTIME), guest).await
}

async fn active_runtime(runtime: &Path, guest: bool) -> Result<bool> {
    // The workload cannot traverse the root-owned private socket directory.
    // The public proxy is safe only after a positive daemon-start marker;
    // otherwise even this read would start a lazy daemon.
    let socket = if tokio::fs::try_exists(runtime.join("daemon.started")).await? {
        runtime.join("docker.sock")
    } else if tokio::fs::try_exists(runtime.join("start.sock")).await? {
        return Ok(false);
    } else if guest && tokio::fs::try_exists("/var/run/docker.sock").await? {
        "/var/run/docker.sock".into()
    } else {
        return Ok(false);
    };
    let client = crate::native::controller_client(&socket)?;
    let path = if tokio::fs::try_exists(runtime.join("start.sock")).await? {
        "http://localhost/cairn/activity"
    } else {
        "http://localhost/containers/json"
    };
    // The manager receives only this message, so it names the failed check.
    let unanswered = |error: reqwest::Error| {
        tracing::debug!(%error, "Docker did not answer the container activity check");
        Error::unavailable(if error.is_timeout() {
            "Docker did not answer the container activity check in time."
        } else if error.is_connect() {
            "Docker could not be reached for the container activity check."
        } else {
            "Docker did not answer the container activity check."
        })
    };
    let mut response = client
        .get(path)
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .map_err(unanswered)?;
    if !response.status().is_success() {
        return Err(Error::unavailable(
            "Container activity could not be observed.",
        ));
    }
    let containers = decode_inventory(&mut response, "Container inventory exceeds its limit.")
        .await
        .map_err(|error| {
            if error.is_internal() {
                // The shared decoder already logged the cause.
                Error::unavailable("Docker returned an incomplete or invalid container inventory.")
            } else {
                error
            }
        })?;
    Ok(!containers.is_empty())
}

/// systemd ExecStop runs before killing descendants, including when the engine
/// exits normally. The '!' command prefix supplies host root without removing mount bindings for both stores.
pub async fn stop_current() -> Result<()> {
    stop_runtime(Path::new(super::RUNTIME)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        routing::{get, post},
    };
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[tokio::test]
    async fn stopping_a_lazy_rootless_gateway_never_starts_the_daemon() {
        let root = tempfile::tempdir().unwrap();
        tokio::fs::write(root.path().join("start.sock"), b"gateway fixture")
            .await
            .unwrap();
        let listener = tokio::net::UnixListener::bind(root.path().join("docker.sock")).unwrap();
        stop_runtime(root.path()).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(30), listener.accept())
                .await
                .is_err()
        );
    }

    /// The manager shows or logs only this message, so it names the check.
    #[tokio::test]
    async fn a_failed_activity_check_names_what_docker_did() {
        use tokio::io::AsyncWriteExt;

        for (reply, expected) in [
            (
                None,
                "Docker did not answer the container activity check in time.",
            ),
            (
                Some("HTTP/1.1 200 OK\r\ncontent-length: 1\r\n\r\n{"),
                "Docker returned an incomplete or invalid container inventory.",
            ),
            (
                Some("HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\n\r\n"),
                "Container activity could not be observed.",
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join("daemon.started"), "").unwrap();
            let listener = tokio::net::UnixListener::bind(root.path().join("docker.sock")).unwrap();
            let daemon = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                if let Some(reply) = reply {
                    stream.read_u8().await.unwrap();
                    stream.write_all(reply.as_bytes()).await.unwrap();
                }
                std::future::pending::<()>().await;
            });
            let error = active_runtime(root.path(), false).await.unwrap_err();
            assert_eq!(error.message, expected);
            assert!(error.is_unavailable());
            daemon.abort();
        }

        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("daemon.started"), "").unwrap();
        let error = active_runtime(root.path(), false).await.unwrap_err();
        assert_eq!(
            error.message,
            "Docker could not be reached for the container activity check."
        );
    }

    #[tokio::test]
    async fn graceful_shutdown_stops_the_running_inventory_before_returning() {
        let root = tempfile::tempdir().unwrap();
        let socket = root.path().join("docker.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let stopped = Arc::new(Mutex::new(Vec::new()));
        let ids = ["a".repeat(64), "b".repeat(64)];
        let inventory = serde_json::json!([{ "Id": ids[0], "State": "running" }, { "Id": ids[1], "State": "paused" }]);
        let unpaused = Arc::new(Mutex::new(Vec::new()));
        let router = Router::new()
            .route(
                "/containers/json",
                get(move || async move { axum::Json(inventory) }),
            )
            .route(
                "/containers/{id}/unpause",
                post({
                    let unpaused = unpaused.clone();
                    move |axum::extract::Path(id): axum::extract::Path<String>| {
                        let unpaused = unpaused.clone();
                        async move {
                            unpaused.lock().await.push(id);
                            axum::http::StatusCode::NO_CONTENT
                        }
                    }
                }),
            )
            .route(
                "/containers/{id}/stop",
                post({
                    let stopped = stopped.clone();
                    move |axum::extract::Path(id): axum::extract::Path<String>,
                          axum::extract::Query(query): axum::extract::Query<
                        std::collections::HashMap<String, String>,
                    >| {
                        let stopped = stopped.clone();
                        async move {
                            assert_eq!(query["t"], "1");
                            stopped.lock().await.push(id);
                            axum::http::StatusCode::NO_CONTENT
                        }
                    }
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, router).await });
        stop_socket(&socket).await.unwrap();
        let mut actual = stopped.lock().await.clone();
        actual.sort();
        assert_eq!(actual, ids);
        assert_eq!(*unpaused.lock().await, vec!["b".repeat(64)]);
        server.abort();
    }
}
