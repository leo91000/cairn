//! Node-side HTTP relay. The master can address only the private VM controller.
use super::{
    executor::{Executor, Session},
    route::Route,
    transport::RELAY_CONTROLLER_UNAVAILABLE,
};
use crate::{
    error::{Error, Result},
    validation::text,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Serialize;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

pub(super) const MAX_CONCURRENT_COMMANDS: usize = 64;
const FRAME_BYTES: usize = 65536;
const MAX_PAYLOAD_BYTES: usize = 2_000_000;
const MAX_START_REFUSAL_BYTES: usize = 1024;

/// The response head, sent before any body frame.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Head<'a> {
    id: &'a str,
    sequence: u64,
    status: u16,
    length: Option<u64>,
    content_type: &'a str,
}

#[derive(Serialize)]
struct Chunk<'a> {
    id: &'a str,
    sequence: u64,
    data: String,
}

/// The final frame of a response. A complete response without a head carries its status.
#[derive(Serialize)]
struct End<'a> {
    id: &'a str,
    sequence: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<String>,
}

impl<'a> End<'a> {
    const fn with_status(id: &'a str, status: u16) -> Self {
        Self {
            id,
            sequence: 0,
            status: Some(status),
            done: true,
            data: None,
        }
    }
}

/// The master connection a relayed command answers through.
struct Master<'a> {
    client: &'a reqwest::Client,
    controller: &'a reqwest::Client,
    url: &'a url::Url,
    token: &'a str,
}

impl Master<'_> {
    fn session(&self, attempt: &str) -> Session {
        Session {
            client: self.client.clone(),
            master: self.url.clone(),
            token: self.token.into(),
            attempt: attempt.into(),
        }
    }

    async fn send(&self, frame: &impl Serialize) -> Result<()> {
        let response = self
            .client
            .post(
                self.url
                    .join("internal/nodes/reply")
                    .map_err(Error::internal)?,
            )
            .bearer_auth(self.token)
            .json(frame)
            .timeout(Duration::from_secs(25))
            .send()
            .await
            .map_err(|_| Error::unavailable("Master connection interrupted."))?;
        if !response.status().is_success() {
            return Err(Error::conflict("Execution response rejected."));
        }
        Ok(())
    }
}

fn validate_runner(runner: &url::Url) -> Result<()> {
    let loopback = runner.host_str().is_some_and(|h| {
        h == "localhost"
            || h.parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if runner.scheme() != "http"
        || !loopback
        || !runner.username().is_empty()
        || runner.password().is_some()
        || runner.path() != "/"
        || runner.query().is_some()
        || runner.fragment().is_some()
    {
        return Err(Error::bad(
            "The node relay requires a loopback HTTP VM controller.",
        ));
    }
    Ok(())
}

pub async fn run(
    master: url::Url,
    token: String,
    runner: String,
    runner_token: String,
    stop: CancellationToken,
) -> Result<()> {
    let runner = url::Url::parse(&runner).map_err(|_| Error::bad("Invalid local runner URL."))?;
    validate_runner(&runner)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(Error::internal)?;
    let controller = super::local_client()?;
    let permits = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_COMMANDS));
    let mut tasks = tokio::task::JoinSet::new();
    let executor = Arc::new(Executor::default());
    let result = loop {
        let poll = client
            .post(
                master
                    .join("internal/nodes/poll")
                    .map_err(Error::internal)?,
            )
            .bearer_auth(&token)
            .json(&json!({}))
            .timeout(Duration::from_secs(25))
            .send();
        let response = tokio::select! {
            () = stop.cancelled() => break Ok(()),
            result = poll => result,
        };
        let command = match response {
            Ok(response) if response.status() == 401 => {
                break Err(Error::unauthorized("Node identity revoked."));
            }
            Ok(response) if response.status().is_success() => response.json::<Value>().await.ok(),
            _ => None,
        };
        while tasks.try_join_next().is_some() {}
        let Some(command) = command.filter(Value::is_object) else {
            tokio::select! {
                () = stop.cancelled() => break Ok(()),
                () = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
            continue;
        };
        let permit = permits
            .clone()
            .acquire_owned()
            .await
            .map_err(Error::internal)?;
        let (http, master, token, runner, runner_token) = (
            client.clone(),
            master.clone(),
            token.clone(),
            runner.clone(),
            runner_token.clone(),
        );
        let controller = controller.clone();
        let executor = executor.clone();
        tasks.spawn(async move {
            let _permit = permit;
            let master = Master {
                client: &http,
                controller: &controller,
                url: &master,
                token: &token,
            };
            // The master fails the call itself when its reply never completes.
            let _ = forward(&master, &runner, &runner_token, &command, &executor).await;
        });
    };
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    for attempt in executor.close().await {
        // Best effort: the controller also stops VMs whose lease expires.
        let _ = controller
            .delete(
                runner
                    .join(&format!("runs/{attempt}"))
                    .map_err(Error::internal)?,
            )
            .bearer_auth(&runner_token)
            .timeout(Duration::from_secs(17))
            .send()
            .await;
    }
    result
}

/// One frame of read-ahead plus the unused tail of the current controller chunk.
/// Both stay in the command task so cancellation drops the read and POST together.
struct ReplyBody {
    response: reqwest::Response,
    remaining: bytes::Bytes,
    frame: Vec<u8>,
    end: Option<Result<()>>,
}

impl ReplyBody {
    fn new(response: reqwest::Response) -> Self {
        Self {
            response,
            remaining: bytes::Bytes::new(),
            frame: Vec::with_capacity(FRAME_BYTES),
            end: None,
        }
    }

    async fn read_chunk(&mut self) {
        if self.remaining.is_empty() {
            match self.response.chunk().await {
                Ok(Some(bytes)) => self.remaining = bytes,
                Ok(None) => self.end = Some(Ok(())),
                Err(_) => self.end = Some(Err(Error::unavailable("VM response interrupted."))),
            }
        }

        let count = self.remaining.len().min(FRAME_BYTES - self.frame.len());
        self.frame
            .extend_from_slice(&self.remaining.split_to(count));
    }

    async fn send_and_buffer(&mut self, send: impl Future<Output = Result<()>>) -> Result<()> {
        self.frame.clear();
        tokio::pin!(send);

        // Give the acknowledgement priority even on a continuously readable stream.
        loop {
            let can_read = self.frame.len() < FRAME_BYTES && self.end.is_none();
            tokio::select! {
                biased;
                result = &mut send => return result,
                () = self.read_chunk(), if can_read => {}
            }
        }
    }

    async fn next_frame(&mut self) -> Result<Option<&[u8]>> {
        // Never wait for more bytes once we have any. Deliver a partial frame
        // before reporting a controller error, without synthesizing an End.
        while self.frame.is_empty() {
            if let Some(end) = self.end.take() {
                return end.map(|()| None);
            }
            self.read_chunk().await;
        }
        Ok(Some(&self.frame))
    }
}

async fn forward(
    master: &Master<'_>,
    runner: &url::Url,
    runner_token: &str,
    command: &Value,
    executor: &Arc<Executor>,
) -> Result<()> {
    let id = text(command, "id");
    crate::validation::uuid(id)?;
    let method = text(command, "method");
    let path = text(command, "path");
    if let Some(attempt) = path.strip_prefix("/prepare/") {
        crate::validation::uuid(attempt)?;
        let prepared = tokio::time::timeout(
            Duration::from_secs(280),
            executor.prepare(master.session(attempt)),
        )
        .await;
        let reply = match prepared {
            Ok(Ok(())) => {
                let data = executor
                    .native()
                    .then(super::disk_capacity::PoolStamp::capture)
                    .flatten()
                    .map(|stamp| serde_json::to_vec(&stamp))
                    .transpose()?
                    .map(|stamp| STANDARD.encode(stamp));
                End {
                    data,
                    ..End::with_status(id, 200)
                }
            }
            Ok(Err(error)) => {
                tracing::warn!(attempt, status = error.status, error = %error, "Node workspace preparation failed");
                let proof = crate::native::ingress::CAPACITY_REFUSAL;
                let data = (executor.native()
                    && error.status == 507
                    && error.code.as_deref() == Some(proof))
                .then(|| STANDARD.encode(proof));
                End {
                    data,
                    ..End::with_status(id, error.status)
                }
            }
            Err(_) => End::with_status(id, 504),
        };
        return master.send(&reply).await;
    }
    let native = executor.native();
    // The call itself refuses an operation outside the list.
    let route = Route::parse(method, path).unwrap_or(Route::Ordinary);
    let project_import = native && route == Route::ImportProject;
    let operation = call_controller(master, runner, runner_token, command, executor);
    let response = match tokio::time::timeout(route.timeouts(native).controller, operation).await {
        Ok(Ok(response)) => response,
        Ok(Err(error))
            if native
                && matches!(
                    error.code.as_deref(),
                    Some(
                        crate::background_jobs::protocol::RESUME_PAUSED_BY_STORAGE
                            | crate::background_jobs::protocol::RESUME_ATTACHMENTS_UNAVAILABLE
                            | crate::background_jobs::protocol::RESUME_STAGING_FAILED
                    )
                ) =>
        {
            let reply = End {
                data: Some(STANDARD.encode(json!({ "code": error.code }).to_string())),
                ..End::with_status(id, error.status)
            };
            return master.send(&reply).await;
        }
        Ok(Err(error)) if project_import => {
            tracing::warn!(
                status = error.status,
                error = %error,
                "Native project import failed before reaching the controller"
            );
            return master.send(&End::with_status(id, error.status)).await;
        }
        Err(_) if project_import => return master.send(&End::with_status(id, 504)).await,
        _ => {
            let unavailable = End {
                data: Some(STANDARD.encode(RELAY_CONTROLLER_UNAVAILABLE)),
                ..End::with_status(id, 503)
            };
            return master.send(&unavailable).await;
        }
    };
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let head = Head {
        id,
        sequence: 0,
        status: response.status().as_u16(),
        length: response.content_length(),
        content_type: &content_type,
    };

    master.send(&head).await?;

    let waited_attempt = path
        .strip_prefix("/runs/")
        .and_then(|v| v.strip_suffix("/wait"));
    let mut terminal_body =
        (waited_attempt.is_some() && response.status().is_success()).then(Vec::new);
    let mut sequence = 1u64;

    let mut reply = ReplyBody::new(response);
    // Send the first controller chunk immediately, before batching subsequent output.
    while let Some(bytes) = reply.next_frame().await? {
        if let Some(record) = &mut terminal_body {
            // Controller waits may send whitespace keepalives before the terminal JSON.
            let body = if record.is_empty() {
                let first = bytes
                    .iter()
                    .position(|byte| !matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                    .unwrap_or(bytes.len());
                &bytes[first..]
            } else {
                bytes
            };
            if record.len() + body.len() <= MAX_START_REFUSAL_BYTES {
                record.extend_from_slice(body);
            } else {
                terminal_body = None;
            }
        }

        let frame = Chunk {
            id,
            sequence,
            data: STANDARD.encode(bytes),
        };
        reply.send_and_buffer(master.send(&frame)).await?;
        sequence += 1;
    }

    if let Some(attempt) = waited_attempt {
        let refused = terminal_body
            .and_then(|body| serde_json::from_slice::<Value>(&body).ok())
            .is_some_and(|receipt| crate::runner::start_refusal(&receipt, attempt).is_some());
        // A refused start owns no result. Exporting could publish a previous
        // result or fail before the receipt reaches the manager.
        if !refused {
            Executor::result(&master.session(attempt)).await?;
        }
    }
    let end = End {
        id,
        sequence,
        status: None,
        done: true,
        data: None,
    };
    master.send(&end).await
}

/// Validates a relayed command and sends it to the local controller.
async fn call_controller(
    master: &Master<'_>,
    runner: &url::Url,
    runner_token: &str,
    command: &Value,
    executor: &Executor,
) -> Result<reqwest::Response> {
    let method = text(command, "method");
    let path = text(command, "path");
    if Route::parse(method, path)? == Route::Prepare {
        return Err(Error::bad("Unsupported execution operation."));
    }
    let bytes = STANDARD
        .decode(text(command, "body"))
        .map_err(|_| Error::bad("Invalid execution payload."))?;
    if bytes.len() > MAX_PAYLOAD_BYTES {
        return Err(Error::bad("Execution payload exceeds limit."));
    }

    let _attempt_gate = executor
        .before(
            master.client,
            master.url,
            master.token,
            method,
            path,
            &bytes,
        )
        .await?;
    let request = master
        .controller
        .request(
            method.parse().map_err(Error::internal)?,
            runner.join(path).map_err(Error::internal)?,
        )
        .bearer_auth(runner_token)
        .header("content-type", "application/json")
        .body(bytes);
    let request = if command["logPrefix"] == true {
        request.header("accept", crate::runner::prefix::CONTENT_TYPE)
    } else {
        request
    };
    request
        .send()
        .await
        .map_err(|_| Error::unavailable("Local VM controller unavailable."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn relay_reads_at_most_one_frame_ahead_and_drains_the_tail_before_error() {
        use futures_util::{StreamExt, stream};
        use std::sync::atomic::{AtomicUsize, Ordering};

        async fn delayed_ack(body: &mut ReplyBody, reads: &AtomicUsize, expected: usize) {
            let (ack, pending) = tokio::sync::oneshot::channel();
            let send = body.send_and_buffer(async { pending.await.unwrap() });
            tokio::pin!(send);
            assert!(futures_util::poll!(&mut send).is_pending());
            assert_eq!(reads.load(Ordering::Relaxed), expected);
            ack.send(Ok(())).unwrap();
            send.await.unwrap();
        }

        let reads = Arc::new(AtomicUsize::new(0));
        let count = reads.clone();
        let chunks = stream::iter([
            Ok(vec![0; 10]),
            Ok(vec![1; 100]),
            Ok(vec![2; 200]),
            Ok(vec![3; FRAME_BYTES]),
            Err(std::io::Error::other("interrupted")),
        ])
        .inspect(move |_| {
            count.fetch_add(1, Ordering::Relaxed);
        });
        let response = axum::http::Response::new(reqwest::Body::wrap_stream(chunks));
        let mut body = ReplyBody::new(response.into());

        assert_eq!(body.next_frame().await.unwrap().unwrap(), &[0; 10]);
        assert_eq!(reads.load(Ordering::Relaxed), 1);

        delayed_ack(&mut body, &reads, 4).await;
        let bytes = body.next_frame().await.unwrap().unwrap();
        assert_eq!(bytes.len(), FRAME_BYTES);
        assert_eq!(&bytes[..100], &[1; 100]);
        assert_eq!(&bytes[100..300], &[2; 200]);
        assert!(bytes[300..].iter().all(|byte| *byte == 3));

        delayed_ack(&mut body, &reads, 5).await;
        assert_eq!(body.next_frame().await.unwrap().unwrap(), &[3; 300]);
        body.send_and_buffer(async { Ok(()) }).await.unwrap();
        assert_eq!(body.next_frame().await.unwrap_err().status, 503);
    }

    #[tokio::test]
    async fn relay_flushes_a_lone_heartbeat_and_stops_on_rejection() {
        use futures_util::{StreamExt, stream};

        let heartbeat = b"{\"type\":\"heartbeat\"}\n";
        let chunks =
            stream::iter([Ok::<_, std::io::Error>(heartbeat.as_slice())]).chain(stream::pending());
        let response = axum::http::Response::new(reqwest::Body::wrap_stream(chunks));
        let mut body = ReplyBody::new(response.into());

        let frame = tokio::time::timeout(Duration::from_secs(1), body.next_frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(frame, heartbeat);
        let rejected = body
            .send_and_buffer(async { Err(Error::conflict("rejected")) })
            .await;
        assert_eq!(rejected.unwrap_err().status, 409);
    }

    #[test]
    fn cursor_wait_is_scoped_to_the_exact_start_read() {
        let path = format!("/runs/{}/turn/{}", crate::config::id(), crate::config::id());
        let query = crate::runner::NATIVE_CURSOR_QUERY;
        let start = format!("{path}/start?{query}");
        Route::parse("GET", &start).unwrap();
        assert!(Route::parse("POST", &start).is_err());
        assert!(Route::parse("GET", &format!("{start}&extra=1")).is_err());
        assert!(Route::parse("GET", &format!("{path}?{query}")).is_err());
        assert!(Route::parse("GET", &format!("/runs/invalid/turn/invalid/start?{query}")).is_err());
    }

    #[test]
    fn archive_plan_capacity_refusal_keeps_its_proof_through_the_native_relay() {
        let directory = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "nodes::relay::tests::archive_capacity_relay_child",
                "--ignored",
                "--nocapture",
            ])
            .env("RUNNER_STATE_DIR", directory.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test]
    #[ignore = "isolated native relay state; run by its parent"]
    async fn archive_capacity_relay_child() {
        use axum::{Json, Router, extract::Path, http::StatusCode, routing::post};
        let directory = tempfile::tempdir().unwrap();
        let typed = crate::config::id();
        let bound = typed.clone();
        let (replies, mut received) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new()
            .route(
                "/internal/node-workspace/{attempt}/{operation}",
                post(move |Path((attempt, _)): Path<(String, String)>| {
                    let capacity_refused = attempt == bound;
                    async move {
                        if capacity_refused {
                            crate::native::ingress::capacity_refusal()
                        } else {
                            Error::new(507, "Unclassified storage failure")
                        }
                    }
                }),
            )
            .route(
                "/internal/nodes/reply",
                post(move |Json(frame): Json<Value>| async move {
                    replies.send(frame).unwrap();
                    StatusCode::NO_CONTENT
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = url::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let master = Master {
            client: &client,
            controller: &client,
            url: &url,
            token: "fixture",
        };
        let executor = Arc::new(Executor::for_project_import(directory.path().into()));
        let plain = crate::config::id();
        for (attempt, expected) in [
            (
                &typed,
                Some(STANDARD.encode(crate::native::ingress::CAPACITY_REFUSAL)),
            ),
            (&plain, None),
        ] {
            let command = json!({"id":crate::config::id(), "method":"POST", "body":"",
                "path":format!("/prepare/{attempt}")});
            forward(&master, &url, "fixture", &command, &executor)
                .await
                .unwrap();
            let reply = received.recv().await.unwrap();
            assert_eq!(reply["status"], 507);
            assert_eq!(reply["data"].as_str(), expected.as_deref());
        }
        let refused = super::super::workspace::fetch(&master.session(&typed), "seed", &json!({}))
            .await
            .unwrap_err();
        assert_eq!(
            refused.code.as_deref(),
            Some(crate::native::ingress::CAPACITY_REFUSAL)
        );
        server.abort();
    }

    /// The manager waits for the first frame of an answer slightly longer than the
    /// node waits for its controller, so the node's own refusal arrives in time.
    #[test]
    fn every_accepted_operation_keeps_its_nested_deadlines() {
        use crate::{background_jobs::protocol, runner};

        let (run, other) = (crate::config::id(), crate::config::id());
        let runs = |rest: &str| format!("/runs/{run}{rest}");
        let turn = |rest: &str| format!("/runs/{run}/turn/{other}{rest}");
        let default = [25, 25, 30, 30];
        // Seconds for the controller, then for the first frame, on VM and native nodes.
        let accepted = [
            ("GET", "/health".into(), default),
            ("GET", "/exclusive".into(), default),
            ("POST", "/exclusive/acquire".into(), [150; 4]),
            ("POST", "/exclusive/release".into(), [150; 4]),
            ("POST", "/storage-policy".into(), default),
            ("POST", runs(""), default),
            ("DELETE", runs(""), [25, 300, 30, 300]),
            (
                "DELETE",
                runs(&format!("?turn={other}")),
                [25, 300, 30, 300],
            ),
            ("GET", runs("/logs"), default),
            ("GET", runs("/logs?cursor=1&offset=7"), default),
            ("GET", runs("/administrative-pause"), default),
            ("GET", runs("/cleanup-status"), default),
            (
                "GET",
                runs(&format!("/{}", protocol::NATIVE_RESUME_CLOCK_PATH)),
                default,
            ),
            ("POST", runs("/wait"), default),
            (
                "POST",
                runs(&format!(
                    "/wait?{}",
                    runner::NATIVE_CLEANUP_RETIREMENT_QUERY
                )),
                default,
            ),
            (
                "POST",
                runs(&format!("/wait?{}", runner::CODEX_CLOSE_WAIT_QUERY)),
                default,
            ),
            ("POST", runs("/artifact"), default),
            ("POST", runs("/environment"), [60, 60, 65, 65]),
            (
                "POST",
                runs(&format!("/{}", protocol::NATIVE_RESUME_READINESS_PATH)),
                default,
            ),
            (
                "POST",
                runs(&format!("/{}", protocol::NATIVE_DISK_RECEIPTS_PATH)),
                default,
            ),
            ("GET", turn(""), [60, 60, 65, 65]),
            (
                "GET",
                turn(&format!("?{}", runner::CODEX_RECEIPT_QUERY)),
                [5, 5, 65, 65],
            ),
            ("GET", turn("/start"), [60, 60, 65, 65]),
            (
                "GET",
                turn(&format!("/start?{}", runner::NATIVE_CURSOR_QUERY)),
                [60, 60, 65, 65],
            ),
            (
                "GET",
                turn(&format!("/{}", protocol::NATIVE_RECOVERY_REFUSAL_PATH)),
                [60, 60, 65, 65],
            ),
            (
                "POST",
                runs(&format!("/projects/{other}")),
                [25, 270, 30, 285],
            ),
            ("POST", format!("/disks/{run}/delete"), [25, 65, 30, 75]),
            ("POST", format!("/disks/{run}/storage-status"), default),
        ];
        for (method, path, seconds) in accepted {
            Route::parse(method, &path).unwrap();
            assert_eq!(deadlines(method, &path), seconds, "{method} {path}");
            for refused in ["GET", "POST", "PUT", "DELETE"] {
                let shared = path == format!("/runs/{run}") && refused != "GET" && refused != "PUT";
                if refused != method && !shared {
                    assert!(Route::parse(refused, &path).is_err(), "{refused} {path}");
                }
            }
            assert!(Route::parse(method, &format!("{path}/extra")).is_err());
            assert!(Route::parse(method, &format!("{path}?extra=1")).is_err());
            assert!(
                Route::parse(method, &path.replace(&run, "invalid")).is_err()
                    || !path.contains(&run)
            );
        }
        // The node prepares a workspace itself; its controller never sees this path.
        let prepare = format!("/prepare/{run}");
        assert_eq!(deadlines("POST", &prepare), [300; 4]);
        for (method, path) in [
            ("POST", "/node-budget"),
            ("POST", "/native-mode"),
            ("POST", &format!("/runs/{run}/lease")),
            ("GET", ""),
        ] {
            assert!(Route::parse(method, path).is_err());
        }
    }

    fn deadlines(method: &str, path: &str) -> [u64; 4] {
        let route = Route::parse(method, path).unwrap();
        let (vm, native) = (route.timeouts(false), route.timeouts(true));
        [vm.controller, native.controller, vm.head, native.head].map(|timeout| timeout.as_secs())
    }

    fn controller_timeout(method: &str, path: &str, native: bool) -> Duration {
        let route = Route::parse(method, path).unwrap();
        route.timeouts(native).controller
    }

    #[test]
    fn exclusive_commands_cross_the_outbound_relay_with_their_acknowledgement_deadline() {
        assert!(Route::parse("GET", "/exclusive").is_ok());
        assert_eq!(
            controller_timeout("GET", "/exclusive", false),
            Duration::from_secs(25)
        );
        for action in ["acquire", "release"] {
            let path = format!("/exclusive/{action}");
            assert!(Route::parse("POST", &path).is_ok());
            assert!(Route::parse("GET", &path).is_err());
            assert_eq!(
                controller_timeout("POST", &path, false),
                Duration::from_secs(150)
            );
        }
        for (method, path) in [
            ("POST", "/exclusive"),
            ("DELETE", "/exclusive"),
            ("POST", "/exclusive/renew"),
            ("POST", "/exclusive/acquire/extra"),
        ] {
            assert!(Route::parse(method, path).is_err());
        }
    }

    #[tokio::test]
    async fn remote_inspections_and_disk_receipts_reach_the_authenticated_controller() {
        use crate::background_jobs::protocol::NATIVE_DISK_RECEIPTS_PATH;
        use axum::{
            Router,
            http::StatusCode,
            routing::{get, post},
        };
        async fn inspect(
            headers: axum::http::HeaderMap,
            uri: axum::http::Uri,
        ) -> (StatusCode, axum::Json<Value>) {
            if headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                != Some("Bearer test-controller")
            {
                return (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(json!({ "error": "denied" })),
                );
            }
            let value = if uri.path().ends_with("/administrative-pause") {
                json!({ "administrativePausedMs": 1234 })
            } else if uri.path().ends_with(NATIVE_DISK_RECEIPTS_PATH) {
                json!({"event": "activity", "requestId": "fixture", "jobs": false, "containers": false})
            } else {
                json!({ "highestEpoch": 0, "reservation": null })
            };
            (StatusCode::OK, axum::Json(value))
        }
        let controller = Router::new()
            .route("/exclusive", get(inspect))
            .route("/runs/{id}/administrative-pause", get(inspect))
            .route(
                &format!("/runs/{{id}}/{NATIVE_DISK_RECEIPTS_PATH}"),
                post(inspect),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = url::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let stop = tokio_util::sync::CancellationToken::new();
        let stopped = stop.clone();
        let server = tokio::spawn(async move {
            axum::serve(listener, controller)
                .with_graceful_shutdown(stopped.cancelled_owned())
                .await
                .unwrap();
        });
        let http = reqwest::Client::new();
        let master = Master {
            client: &http,
            controller: &http,
            url: &url,
            token: "test-node",
        };
        let executor = Executor::default();
        let pause = format!("/runs/{}/administrative-pause", crate::config::id());
        let receipts = format!("/runs/{}/{NATIVE_DISK_RECEIPTS_PATH}", crate::config::id());
        for (method, path, expected) in [
            (
                "GET",
                "/exclusive",
                json!({ "highestEpoch": 0, "reservation": null }),
            ),
            (
                "GET",
                pause.as_str(),
                json!({ "administrativePausedMs": 1234 }),
            ),
            (
                "POST",
                receipts.as_str(),
                json!({"event": "activity", "requestId": "fixture", "jobs": false, "containers": false}),
            ),
        ] {
            let command = json!({ "method": method, "path": path, "body": "" });
            let response = call_controller(&master, &url, "test-controller", &command, &executor)
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.json::<Value>().await.unwrap(), expected);
            let denied = call_controller(&master, &url, "wrong-controller", &command, &executor)
                .await
                .unwrap();
            assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        }
        assert!(Route::parse("POST", &pause).is_err());
        assert!(Route::parse("GET", &receipts).is_err());
        assert!(Route::parse("GET", "/runs/invalid/administrative-pause").is_err());
        assert!(Route::parse("GET", &format!("{pause}/extra")).is_err());
        stop.cancel();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn cursor_compression_requires_an_opt_in_from_the_manager() {
        use crate::runner::prefix;
        use axum::{Router, http::HeaderMap, routing::get};

        let app = Router::new().route(
            "/runs/{id}/logs",
            get(|headers: HeaderMap| async move {
                if prefix::requested(&headers) {
                    "prefix"
                } else {
                    "legacy"
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = url::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = reqwest::Client::new();
        let master = Master {
            client: &http,
            controller: &http,
            url: &url,
            token: "fixture",
        };
        let mut command = json!({
            "method": "GET",
            "path": format!("/runs/{}/logs?cursor=1&offset=0", crate::config::id()),
            "body": "",
        });
        for expected in ["legacy", "prefix"] {
            let response =
                call_controller(&master, &url, "fixture", &command, &Executor::default())
                    .await
                    .unwrap();
            assert_eq!(response.text().await.unwrap(), expected);
            command["logPrefix"] = true.into();
        }
        server.abort();
    }

    #[tokio::test]
    async fn outbound_relay_reports_an_unsupported_native_route_as_unavailable() {
        use axum::{Json, Router, http::StatusCode, routing::post};

        let (replies, mut received) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new().route(
            "/internal/nodes/reply",
            post(move |Json(frame): Json<Value>| async move {
                replies.send(frame).unwrap();
                StatusCode::NO_CONTENT
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = url::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = reqwest::Client::new();
        let master = Master {
            client: &http,
            controller: &http,
            url: &url,
            token: "test-node",
        };
        let command = json!({
            "id": crate::config::id(), "method": "GET", "body": "",
            "path": format!("/runs/{}/future-operation", crate::config::id()),
        });
        forward(
            &master,
            &url,
            "test-controller",
            &command,
            &Arc::new(Executor::default()),
        )
        .await
        .unwrap();
        let reply = received.recv().await.unwrap();
        assert_eq!(reply["status"], 503);
        assert_eq!(reply["id"], command["id"]);
        assert_eq!(reply["done"], true);
        server.abort();
    }

    #[tokio::test]
    async fn remote_wait_for_a_refused_native_start_delivers_the_receipt_and_end() {
        use axum::{Json, Router, body::Body, extract::Path, http::StatusCode, routing::post};
        let (replies, mut received) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new()
            .route(
                "/internal/nodes/reply",
                post(move |Json(frame): Json<Value>| async move {
                    replies.send(frame).unwrap();
                    StatusCode::NO_CONTENT
                }),
            )
            .route(
                "/runs/{id}/wait",
                post(move |Path(attempt): Path<String>| async move {
                    let receipt = json!({
                        "StatusCode": crate::runner::CONTROLLER_INTERRUPTED,
                        "NativeStartupRefusal": {
                            "attemptId": attempt, "reason": crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
                        },
                    })
                    .to_string();
                    let parts = [vec![b' '; 2048], receipt.as_bytes()[..20].to_vec(), receipt.into_bytes().split_off(20)];
                    Body::from_stream(futures_util::stream::iter(parts.map(Ok::<_, std::io::Error>)))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = url::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = reqwest::Client::new();
        let master = Master {
            client: &http,
            controller: &http,
            url: &url,
            token: "test-node",
        };
        let data = tempfile::tempdir().unwrap();
        let executor = Arc::new(Executor::for_project_import(data.path().into()));
        let attempt = crate::config::id();
        let command = json!({
            "id": crate::config::id(), "method": "POST",
            "path": format!("/runs/{attempt}/wait"), "body": "",
        });
        // A refused start has no result to read or upload.
        forward(&master, &url, "test-controller", &command, &executor)
            .await
            .unwrap();
        assert_eq!(received.try_recv().unwrap()["status"], 200);
        let mut bytes = Vec::new();
        loop {
            let frame = received.try_recv().unwrap();
            if frame["done"] == true {
                break;
            }
            bytes.extend(STANDARD.decode(frame["data"].as_str().unwrap()).unwrap());
        }
        let receipt = serde_json::from_slice::<Value>(&bytes).unwrap();
        assert!(crate::runner::start_refusal(&receipt, &attempt).is_some());
        server.abort();
    }

    #[tokio::test]
    async fn remote_observation_wait_passes_the_exact_query_and_completes_the_response() {
        use axum::{
            Json, Router,
            extract::Path,
            http::StatusCode,
            response::IntoResponse,
            routing::{get, post},
        };
        use std::sync::atomic::{AtomicBool, Ordering};
        let pending = Arc::new(AtomicBool::new(false));
        let pending_result = pending.clone();
        let pending_receipt = pending.clone();
        let (replies, mut received) = tokio::sync::mpsc::unbounded_channel();
        let controller = Router::new()
            .route(
                "/internal/nodes/reply",
                post(move |Json(frame): Json<Value>| async move {
                    replies.send(frame).unwrap();
                    StatusCode::NO_CONTENT
                }),
            )
            .route(
                "/runs/{id}/wait",
                post(
                    move |headers: axum::http::HeaderMap, uri: axum::http::Uri| {
                        let pending = pending_result.clone();
                        async move {
                            if headers
                                .get("authorization")
                                .and_then(|value| value.to_str().ok())
                                != Some("Bearer test-controller")
                            {
                                return StatusCode::UNAUTHORIZED.into_response();
                            }
                            if !matches!(
                                uri.query(),
                                Some(
                                    crate::runner::NATIVE_CLEANUP_RETIREMENT_QUERY
                                        | crate::runner::CODEX_CLOSE_WAIT_QUERY
                                )
                            ) {
                                return StatusCode::BAD_REQUEST.into_response();
                            }
                            if pending.load(Ordering::SeqCst) {
                                return StatusCode::ACCEPTED.into_response();
                            }
                            Json(json!({ "StatusCode": 0 })).into_response()
                        }
                    },
                ),
            )
            .route(
                "/runs/{id}/turn/{turn}",
                get(
                    move |headers: axum::http::HeaderMap,
                          uri: axum::http::Uri,
                          Path((attempt, turn)): Path<(String, String)>| {
                        let pending = pending_receipt.clone();
                        async move {
                            if headers
                                .get("authorization")
                                .and_then(|value| value.to_str().ok())
                                != Some("Bearer test-controller")
                            {
                                return StatusCode::UNAUTHORIZED.into_response();
                            }
                            if uri.query() != Some(crate::runner::CODEX_RECEIPT_QUERY) {
                                return StatusCode::BAD_REQUEST.into_response();
                            }
                            if pending.load(Ordering::SeqCst) {
                                return StatusCode::ACCEPTED.into_response();
                            }
                            Json(json!({
                                "attemptId": attempt, "turnId": turn, "generation": "fixture",
                                "code": 1, "logStart": 0, "logEnd": 1,
                            }))
                            .into_response()
                        }
                    },
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = url::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, controller).await.unwrap() });
        let http = reqwest::Client::new();
        let master = Master {
            client: &http,
            controller: &http,
            url: &url,
            token: "test-node",
        };
        let executor = Arc::new(Executor::default());
        let attempt = crate::config::id();
        for query in [
            crate::runner::NATIVE_CLEANUP_RETIREMENT_QUERY,
            crate::runner::CODEX_CLOSE_WAIT_QUERY,
        ] {
            let path = format!("/runs/{attempt}/wait?{query}");
            let command =
                json!({ "id": crate::config::id(), "method": "POST", "path": path, "body": "" });
            let response = call_controller(&master, &url, "wrong-controller", &command, &executor)
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            forward(&master, &url, "test-controller", &command, &executor)
                .await
                .unwrap();
            let head = received.try_recv().unwrap();
            let body = received.try_recv().unwrap();
            let end = received.try_recv().unwrap();
            let body = STANDARD.decode(body["data"].as_str().unwrap()).unwrap();
            assert_eq!(head["status"], 200);
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({ "StatusCode": 0 })
            );
            assert_eq!(end["done"], true);
            assert!(Route::parse("GET", &path).is_err());
            assert!(Route::parse("POST", &format!("{path}&extra=1")).is_err());
            assert!(Route::parse("POST", &format!("/runs/invalid/wait?{query}")).is_err());
            assert!(Route::parse("POST", &format!("/runs/{attempt}?{query}")).is_err());
        }
        let turn = crate::config::id();
        let close_query = crate::runner::CODEX_CLOSE_WAIT_QUERY;
        let receipt_query = crate::runner::CODEX_RECEIPT_QUERY;
        let close = format!("/runs/{attempt}/wait?{close_query}");
        let receipt = format!("/runs/{attempt}/turn/{turn}?{receipt_query}");
        assert_eq!(
            controller_timeout("GET", &receipt, false),
            crate::runner::CODEX_RECEIPT_REQUEST_TIMEOUT,
        );
        assert!(Route::parse("POST", &receipt).is_err());
        assert!(Route::parse("GET", &format!("{receipt}&extra=1")).is_err());
        assert!(
            Route::parse(
                "GET",
                &format!("/runs/{attempt}/turn/{turn}/start?{receipt_query}")
            )
            .is_err()
        );
        pending.store(true, Ordering::SeqCst);
        for (method, path) in [("POST", &close), ("GET", &receipt)] {
            let commands = (0..MAX_CONCURRENT_COMMANDS).map(|_| {
                json!({ "id": crate::config::id(), "method": method, "path": path, "body": "" })
            }).collect::<Vec<_>>();
            let replies = futures_util::future::try_join_all(
                commands
                    .iter()
                    .map(|command| forward(&master, &url, "test-controller", command, &executor)),
            );
            tokio::time::timeout(Duration::from_secs(5), replies)
                .await
                .unwrap()
                .unwrap();
            let mut completed = 0;
            let mut pending_heads = 0;
            while let Ok(frame) = received.try_recv() {
                if frame["done"] == true {
                    completed += 1;
                } else {
                    assert_eq!(frame["status"], 202);
                    pending_heads += 1;
                }
            }
            assert_eq!(completed, MAX_CONCURRENT_COMMANDS);
            assert_eq!(pending_heads, MAX_CONCURRENT_COMMANDS);
        }

        pending.store(false, Ordering::SeqCst);
        let command =
            json!({ "id": crate::config::id(), "method": "GET", "path": receipt, "body": "" });
        let denied = call_controller(&master, &url, "wrong-controller", &command, &executor)
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        forward(&master, &url, "test-controller", &command, &executor)
            .await
            .unwrap();
        assert_eq!(received.try_recv().unwrap()["status"], 200);
        let body = received.try_recv().unwrap();
        let body = STANDARD.decode(body["data"].as_str().unwrap()).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({
                "attemptId": attempt, "turnId": turn, "generation": "fixture",
                "code": 1, "logStart": 0, "logEnd": 1,
            }),
        );
        assert_eq!(received.try_recv().unwrap()["done"], true);
        server.abort();
    }

    #[test]
    fn disk_deletion_uses_the_extended_relay_budget_only_for_native_nodes() {
        let run = crate::config::id();
        let path = format!("/disks/{run}/delete");
        assert_eq!(
            controller_timeout("POST", &path, true),
            Duration::from_secs(65)
        );
        assert_eq!(
            controller_timeout("POST", &path, false),
            Duration::from_secs(25)
        );
        assert_eq!(
            controller_timeout("POST", &format!("/disks/{run}/storage-status"), true),
            Duration::from_secs(25)
        );
    }

    #[test]
    fn native_stop_accepts_only_an_exact_turn_query() {
        let run = crate::config::id();
        let turn = crate::config::id();
        let path = format!("/runs/{run}?turn={turn}");
        assert!(Route::parse("DELETE", &path).is_ok());
        assert!(Route::parse("DELETE", &format!("{path}&other=1")).is_err());
        assert!(Route::parse("DELETE", &format!("/runs/{run}?unrelated={turn}")).is_err());
        assert!(Route::parse("POST", &path).is_err());
        assert_eq!(
            controller_timeout("DELETE", &path, true),
            Duration::from_secs(300)
        );
    }

    #[tokio::test]
    async fn relay_stages_the_correct_attempt_stop_and_forwards_its_turn() {
        use axum::{Json, Router, http::Uri, routing::delete};

        let app = Router::new().route(
            "/runs/{attempt}",
            delete(|uri: Uri| async move { Json(json!(uri.query())) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = url::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = reqwest::Client::new();
        let master = Master {
            client: &http,
            controller: &http,
            url: &url,
            token: "fixture",
        };
        let root = tempfile::tempdir().unwrap();
        let executor = Executor::for_project_import(root.path().to_owned());
        let attempt = crate::config::id();
        let query = format!("turn={}", crate::config::id());
        let path = format!("/runs/{attempt}?{query}");
        let gate = executor
            .before(&http, &url, "fixture", "DELETE", &path, &[])
            .await
            .unwrap();
        assert!(gate.is_some());
        drop(gate);
        let command = json!({"method": "DELETE", "path": path, "body": ""});
        let response = call_controller(&master, &url, "fixture", &command, &executor)
            .await
            .unwrap();
        assert_eq!(response.json::<String>().await.unwrap(), query);
        server.abort();
    }

    #[test]
    fn native_stop_allows_the_stopped_checkpoint_to_finish_before_relay_timeout() {
        let path = format!("/runs/{}", crate::config::id());
        assert_eq!(
            controller_timeout("DELETE", &path, true),
            Duration::from_secs(300)
        );
        assert_eq!(
            controller_timeout("DELETE", &path, false),
            Duration::from_secs(25)
        );
    }
}

#[cfg(test)]
#[path = "relay/project_import_tests.rs"]
mod project_import_tests;
