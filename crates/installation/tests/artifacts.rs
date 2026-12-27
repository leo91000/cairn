use crate::common::run_fixture::DbRunFixture;
use common::ChatRunFixture;

use crate::common;

use common::relay_fixture::router;

use axum::{
    Json, Router,
    body::{Body, Bytes, to_bytes},
    extract::State,
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use cairn_installation::{
    artifacts::{self, file, sharing},
    config::{Config, MAIN_AGENT_ID, id},
    nodes::transport::Transport,
    project_workspaces,
    run_status::RunStatus,
    service::Service,
    validation::text,
};
use common::{Credentials, RelayContext, eventually, request, send};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio_util::task::AbortOnDropHandle;

/// A running task whose run can publish artifacts through its MCP grant.
struct Fixture {
    _root: TempDir,
    s: Arc<Service>,
    run: String,
    token: String,
    /// The runner guest that serves exported files.
    server: AbortOnDropHandle<()>,
    transfer: Arc<Transfer>,
}

#[derive(Default)]
struct Transfer {
    started: Notify,
    release: Notify,
}

/// Serves the guest files the runner exports, keyed by their guest path.
fn guest_exports(transfer: Arc<Transfer>) -> Router {
    async fn export(State(transfer): State<Arc<Transfer>>, Json(value): Json<Value>) -> Response {
        match text(&value, "path") {
            path if path.starts_with("/tmp/remote") => {
                let length = match path {
                    "/tmp/remote-short.md" => Some(18),
                    "/tmp/remote-long.md" => Some(16),
                    "/tmp/remote-too-large.md" => Some(file::MAX_FILE + 1),
                    "/tmp/remote-unknown.md" => None,
                    "/tmp/remote-empty.md" => Some(0),
                    _ => Some(17),
                };
                let data = if path == "/tmp/remote-empty.md" {
                    ""
                } else {
                    "IyBGaXJzdCByZXZpc2lvbgo="
                };

                let transport = Arc::new(Transport::default());
                let node = id();
                let replying = transport.clone();
                let worker_node = node.clone();
                let worker = tokio::spawn(async move {
                    let command = replying.poll(&worker_node).await.unwrap();
                    replying
                        .reply(
                            &worker_node,
                            json!({
                                "id": command["id"],
                                "status": 200,
                                "length": length,
                                "data": data,
                                "done": true
                            }),
                        )
                        .await
                        .unwrap();
                });
                let mut response = transport
                    .request(
                        &node,
                        "POST",
                        &format!("/runs/{}/artifact", id()),
                        Vec::new(),
                    )
                    .await
                    .unwrap();
                worker.await.unwrap();

                // A streaming intermediary can remove the HTTP framing length.
                response.headers_mut().remove("content-length");
                if path == "/tmp/remote-malformed.md" {
                    response
                        .headers_mut()
                        .insert("x-cairn-artifact-size", "unknown".parse().unwrap());
                }
                if path == "/tmp/remote-conflicting.md" {
                    response
                        .headers_mut()
                        .insert("content-length", "17".parse().unwrap());
                    response
                        .headers_mut()
                        .insert("x-cairn-artifact-size", "16".parse().unwrap());
                }
                response
            }
            "/tmp/second.md" => "# Second revision\n".into_response(),
            "/tmp/movie.mp4" => include_bytes!("../../../tests/fixtures/artifacts/walkthrough.mp4")
                .as_slice()
                .into_response(),
            "/tmp/diagram.svg" => "<svg onload='alert(1)'></svg>".into_response(),
            "/tmp/preview.png" => include_bytes!("../../../tests/fixtures/artifacts/thumbnail.png")
                .as_slice()
                .into_response(),
            "/tmp/truncated.md" => {
                let stream = futures_util::stream::iter([
                    Ok::<_, std::io::Error>(Bytes::from_static(b"partial")),
                    Err(std::io::Error::other("interrupted")),
                ]);
                ([("content-length", "100")], Body::from_stream(stream)).into_response()
            }
            "/tmp/slow.md" => {
                let stream = futures_util::stream::once(async move {
                    transfer.started.notify_one();
                    transfer.release.notified().await;
                    Ok::<_, std::io::Error>(Bytes::from_static(b"# Late file"))
                });
                ([("content-length", "11")], Body::from_stream(stream)).into_response()
            }
            _ => "# First revision\n".into_response(),
        }
    }

    Router::new().fallback(post(export)).with_state(transfer)
}

/// Starts a conversation run and marks it running.
async fn start_run(s: &Arc<Service>, prompt: &str) -> Value {
    let (_chat, run) = s
        .chat_run_fixture(MAIN_AGENT_ID, None, prompt)
        .await
        .unwrap();
    s.store
        .change_run(
            text(&run, "chatId"),
            cairn_installation::runs::RunChanges::status(RunStatus::Running),
        )
        .await
        .unwrap();
    run
}

async fn run_token(s: &Arc<Service>, run: &Value) -> String {
    let config = s.mcps.run_configuration(s, run).await.unwrap();
    text(&config["env"], "CAIRN_MCP_RUN_TOKEN").to_owned()
}

impl Fixture {
    async fn new() -> Self {
        let root = TempDir::new().unwrap();
        common::managed_codex_home(&root.path().join("home"));
        let transfer = Arc::new(Transfer::default());
        let (url, server) = common::serve_locally(guest_exports(transfer.clone())).await;
        let s = Service::new(Config {
            runner_url: url,
            ..common::config(root.path())
        })
        .await
        .unwrap();
        common::relay_fixture::claimed(&s).await.unwrap();
        let run = start_run(&s, "Create a report").await;
        let run_id = text(&run, "chatId").to_owned();
        common::set_checkpoint(&s.store, &run_id, json!({ "runnerId": id() })).await;
        let token = run_token(&s, &run).await;
        Self {
            _root: root,
            s,
            run: run_id,
            token,
            server: AbortOnDropHandle::new(server),
            transfer,
        }
    }

    async fn publish(&self, args: &Value) -> cairn_installation::error::Result<Value> {
        self.s.artifacts.publish(&self.s, &self.token, args).await
    }

    async fn listed(&self) -> Vec<Value> {
        artifacts::list(&self.s, &self.run).await.unwrap()
    }
}

#[tokio::test]
async fn workspace_returns_copyable_media_references_for_the_published_version() {
    let f = Fixture::new().await;
    for (path, label) in [
        ("/tmp/preview.png", Some("Image")),
        ("/tmp/movie.mp4", Some("Video")),
        ("/tmp/report.md", None),
        ("/tmp/demo.HTML", Some("HTML")),
        ("/tmp/demo.htm", Some("HTML")),
        ("/tmp/demo.html.txt", None),
    ] {
        let call = json!({
            "name": "publish_artifact",
            "arguments": {
                "path": path,
                "title": "Title](https://example.test)",
                "key": path.rsplit('/').next().unwrap()
            }
        });
        let rpc = project_workspaces::rpc(&f.s, &f.token, "tools/call", &call)
            .await
            .unwrap();
        let file = &rpc["structuredContent"];
        assert_eq!(file["chatId"], f.run);
        let id = file["id"].as_str().unwrap();
        assert_eq!(file["url"], format!("/api/chats/{}/artifacts/{id}", f.run));
        if let Some(label) = label {
            let markdown = format!("![{label}](artifact:{id})");
            assert_eq!(file["inlineMarkdown"], markdown);
            assert!(text(&rpc["content"][0], "text").contains(&format!("`{markdown}`")));
        } else {
            assert!(file.get("inlineMarkdown").is_none());
        }
    }
}

#[tokio::test]
async fn publication_through_node_channel_survives_missing_content_length() {
    let f = Fixture::new().await;
    let artifact = f
        .publish(&json!({
            "path": "/tmp/remote.md",
            "title": "Remote report",
            "key": "remote-report"
        }))
        .await
        .expect("A complete node export must publish without HTTP Content-Length");
    assert_eq!(artifact["size"], 17);
    let response = download(&f.s, &f.run, &artifact, None).await;
    assert_eq!(
        to_bytes(response.into_body(), 1024).await.unwrap(),
        "# First revision\n"
    );
}

#[tokio::test]
async fn node_artifact_size_validation_rejects_invalid_and_incomplete_exports() {
    let f = Fixture::new().await;
    for (path, status, message) in [
        (
            "/tmp/remote-short.md",
            503,
            "Artifact transfer was incomplete. Retry publication.",
        ),
        (
            "/tmp/remote-long.md",
            400,
            "Artifact changed during transfer. Finish writing it before publishing.",
        ),
        (
            "/tmp/remote-too-large.md",
            413,
            "Artifact exceeds the 512 MiB file limit.",
        ),
        (
            "/tmp/remote-unknown.md",
            400,
            "Artifact size is unknown. The export must declare its snapshot size.",
        ),
        (
            "/tmp/remote-malformed.md",
            400,
            "Invalid artifact snapshot size header.",
        ),
        (
            "/tmp/remote-conflicting.md",
            400,
            "Artifact size headers disagree.",
        ),
    ] {
        let error = f
            .publish(&json!({
                "path": path,
                "title": "Remote report",
                "key": "remote-report"
            }))
            .await
            .unwrap_err();
        assert_eq!(error.status, status, "{path}: {error}");
        assert_eq!(error.message, message, "{path}");
        assert!(f.listed().await.is_empty());

        let directory = f.s.config.data_dir.join("artifacts");
        if directory.is_dir() {
            assert_eq!(std::fs::read_dir(directory).unwrap().count(), 0, "{path}");
        }
    }
}

#[tokio::test]
async fn empty_node_artifact_is_published_without_http_length() {
    let f = Fixture::new().await;
    let artifact = f
        .publish(&json!({
            "path": "/tmp/remote-empty.md",
            "title": "Empty report",
            "key": "empty-report"
        }))
        .await
        .unwrap();
    assert_eq!(artifact["size"], 0);
    let response = download(&f.s, &f.run, &artifact, None).await;
    assert!(
        to_bytes(response.into_body(), 1024)
            .await
            .unwrap()
            .is_empty()
    );
}

/// Downloads an artifact of `run` through the authenticated route handler.
async fn download(
    s: &Service,
    run: &str,
    artifact: &Value,
    range: Option<&str>,
) -> axum::response::Response {
    let mut request = Request::builder();
    if let Some(range) = range {
        request = request.header("range", range);
    }
    artifacts::http(
        s,
        run,
        Some(text(artifact, "id")),
        request.body(Body::empty()).unwrap(),
    )
    .await
    .unwrap()
}

async fn body(response: axum::response::Response) -> Bytes {
    to_bytes(response.into_body(), 1024).await.unwrap()
}

fn anonymous_get(path: &str) -> Request<Body> {
    request("GET", path).body(Body::empty()).unwrap()
}

#[tokio::test]
async fn publication_preserves_legal_control_characters_and_utf8_byte_bounds() {
    let f = Fixture::new().await;
    let longest = format!("\0{}a", "é".repeat(79));
    assert_eq!(longest.len(), 160);
    for (key, title, group) in [
        ("\0report", "NUL key", "\0Release"),
        ("nul-title", "\0report", "\0Release"),
        (longest.as_str(), longest.as_str(), longest.as_str()),
    ] {
        let artifact = f
            .publish(&json!({
                "path": "/tmp/report.md",
                "title": title,
                "key": key,
                "group": group,
            }))
            .await
            .unwrap();
        assert_eq!(artifact["key"], key);
        assert_eq!(artifact["title"], title);
        assert_eq!(artifact["group"], group);
        assert_eq!(
            body(download(&f.s, &f.run, &artifact, None).await).await,
            "# First revision\n"
        );
    }
    let too_long = format!("\0{}", "é".repeat(80));
    assert_eq!(too_long.len(), 161);
    for field in ["key", "title", "group"] {
        let mut args = json!({
            "path": "/tmp/report.md",
            "title": "Bounds",
            "key": "bounds",
            "group": "",
        });
        args[field] = too_long.clone().into();
        assert_eq!(f.publish(&args).await.unwrap_err().status, 400);
    }
    assert_eq!(f.listed().await.len(), 3);
}

#[tokio::test]
async fn publication_is_idempotent_versioned_and_readable_after_restart_without_a_vm() {
    let f = Fixture::new().await;
    let s = &f.s;
    let mut args = json!({
        "path": "/tmp/report.md",
        "title": "Release report",
        "key": "report",
        "group": "Release",
    });
    let (first, retry) = tokio::join!(f.publish(&args), f.publish(&args));
    let first = first.unwrap();
    assert_eq!(first["id"], retry.unwrap()["id"]);
    args["path"] = "/tmp/second.md".into();
    let second = f.publish(&args).await.unwrap();
    assert_eq!(second["version"], 2);
    assert_ne!(first["id"], second["id"]);
    assert_eq!(second["kind"], "markdown");
    assert_eq!(f.listed().await.len(), 2);
    let run_id = f.run.clone();
    let events = s
        .store
        .read(move |db| db.events_fixture(&run_id, 0, 100))
        .await
        .unwrap();
    assert_eq!(events.iter().filter(|e| e["type"] == "artifact").count(), 2);
    f.server.abort();
    s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges::status(RunStatus::Succeeded),
        )
        .await
        .unwrap();
    assert_eq!(f.publish(&args).await.unwrap_err().status, 401);
    let artifacts = s.config.data_dir.join("artifacts");
    let orphan = artifacts.join(id());
    std::fs::write(&orphan, "orphan").unwrap();
    let old = std::fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH);
    for path in [&orphan, &artifacts.join(text(&first, "id"))] {
        std::fs::File::open(path).unwrap().set_times(old).unwrap();
    }
    let restarted = Service::new(s.config.clone()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while orphan.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let response = download(&restarted, &f.run, &first, None).await;
    assert_eq!(body(response).await, "# First revision\n");
    let response = download(&restarted, &f.run, &second, Some("bytes=2-7")).await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()["content-range"], "bytes 2-7/18");
    assert_eq!(body(response).await, "Second");
    let response = download(&restarted, &f.run, &second, Some("bytes=999-")).await;
    assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(response.headers()["content-range"], "bytes */18");
}

#[tokio::test]
async fn publication_checks_grants_and_downloads_require_authentication_and_correct_run() {
    let f = Fixture::new().await;
    let s = &f.s;
    let args = json!({ "path": "/tmp/report.md", "title": "Report", "key": "report" });
    assert_eq!(
        s.artifacts
            .publish(s, "wrong-token", &args)
            .await
            .unwrap_err()
            .status,
        401
    );
    let item = f.publish(&args).await.unwrap();
    let app = router(s.clone()).await.unwrap();
    for path in [
        format!("/api/chats/{}/artifacts", f.run),
        text(&item, "url").to_owned(),
    ] {
        assert_eq!(
            send(&app, anonymous_get(&path)).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let (_other_chat, other) = s
        .chat_run_fixture(MAIN_AGENT_ID, None, "Other")
        .await
        .unwrap();
    assert_eq!(
        artifacts::http(
            s,
            text(&other, "chatId"),
            Some(text(&item, "id")),
            Request::new(Body::empty())
        )
        .await
        .unwrap_err()
        .status,
        404
    );
    s.mcps.revoke_run(s, &f.run).await.unwrap();
    assert_eq!(f.publish(&args).await.unwrap_err().status, 401);
}

#[tokio::test]
async fn guest_export_rejects_symlinks_devices_and_parent_paths_and_snapshots_original_bytes() {
    let root = TempDir::new().unwrap();
    let file = root.path().join("report.txt");
    std::fs::write(&file, "original").unwrap();
    let (snapshot, size) = file::snapshot(&file, root.path()).await.unwrap();
    std::fs::write(&file, "changed").unwrap();
    assert_eq!(std::fs::read(snapshot.path()).unwrap(), b"original");
    assert_eq!(size, 8);
    std::os::unix::fs::symlink(&file, root.path().join("link")).unwrap();
    std::os::unix::fs::symlink(root.path(), root.path().join("dir-link")).unwrap();
    for path in [
        root.path().join("link"),
        root.path().join("dir-link/report.txt"),
        root.path().join("../report.txt"),
        root.path().to_owned(),
        Path::new("/etc/passwd").to_owned(),
        Path::new("/dev/zero").to_owned(),
    ] {
        assert!(
            file::open_export(&path, root.path()).await.is_err(),
            "{}",
            path.display()
        );
    }
}

#[test]
fn media_detection_and_byte_ranges_do_not_trust_file_extensions() {
    assert_eq!(
        file::classify("malicious.png", b"<script>alert(1)</script>"),
        ("file", "application/octet-stream")
    );
    // Markup is previewed as inert text; only viewers decide whether to sandbox-render it.
    assert_eq!(
        file::classify("report.html", b"<html>test</html>"),
        ("code", "text/plain; charset=utf-8")
    );
    assert_eq!(
        file::classify("report.html", b"<html>\0</html>"),
        ("file", "application/octet-stream")
    );
    assert_eq!(
        file::classify("diagram.svg", b"<?xml version=\"1.0\"?><svg></svg>"),
        ("image", "image/svg+xml")
    );
    assert_eq!(
        file::classify("diagram.svg", b"<script>alert(1)</script>"),
        ("file", "application/octet-stream")
    );
    assert_eq!(
        file::classify("logo.png", b"<svg onload='alert(1)'/>"),
        ("file", "application/octet-stream")
    );
    for signature in [b"GIF87a", b"GIF89a"] {
        assert_eq!(
            file::classify("animation.gif", signature),
            ("image", "image/gif")
        );
    }
    assert_eq!(
        file::classify("photo.avif", b"\0\0\0\x1cftypavif"),
        ("image", "image/avif")
    );
    assert_eq!(
        file::classify("scan.bmp", b"BM\x3a\0\0\0"),
        ("image", "image/bmp")
    );
    assert_eq!(
        file::classify("notes.txt", b"BM is not a bitmap"),
        ("code", "text/plain; charset=utf-8")
    );
    for name in [
        "main.go",
        "App.kt",
        "Dockerfile",
        "Makefile",
        "data.tsv",
        "fix.patch",
    ] {
        assert_eq!(
            file::classify(name, b"text"),
            ("code", "text/plain; charset=utf-8"),
            "{name}"
        );
    }
    assert_eq!(
        file::classify("image.png", b"\x89PNG\r\n\x1a\n"),
        ("image", "image/png")
    );
    assert_eq!(
        file::classify("video.mp4", b"\0\0\0\x18ftypisom"),
        ("video", "video/mp4")
    );
    assert_eq!(file::range(Some("bytes=-3"), 10).unwrap(), Some((7, 9)));
    assert_eq!(file::range(Some("bytes=3-"), 10).unwrap(), Some((3, 9)));
    assert_eq!(file::range(Some("bytes=0-999"), 10).unwrap(), Some((0, 9)));
    for range in [
        "bytes=4-2",
        "bytes=0-1,3-4",
        "bytes=-0",
        "bytes=999-",
        "nope",
    ] {
        assert!(file::range(Some(range), 10).is_err());
    }
}

#[tokio::test]
async fn vector_images_are_never_rasterized_or_served_as_inline_documents() {
    let f = Fixture::new().await;
    let artifact = f
        .publish(&json!({ "path": "/tmp/diagram.svg", "title": "Diagram", "key": "diagram" }))
        .await
        .unwrap();
    assert_eq!(artifact["kind"], "image");
    assert_eq!(artifact["mediaType"], "image/svg+xml");
    assert_eq!(artifact["previewStatus"], "none");

    let response = download(&f.s, &f.run, &artifact, None).await;
    assert_eq!(response.headers()["content-type"], "image/svg+xml");
    assert_eq!(
        response.headers()["content-security-policy"],
        "default-src 'none'; sandbox"
    );
    assert!(
        response.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
}

#[tokio::test]
async fn interrupted_transfers_and_revoked_in_flight_grants_do_not_publish_partial_files() {
    let f = Fixture::new().await;
    let s = &f.s;
    let truncated = json!({ "path": "/tmp/truncated.md", "title": "Report", "key": "report" });
    assert!(f.publish(&truncated).await.is_err());
    assert!(f.listed().await.is_empty());
    let slow = json!({ "path": "/tmp/slow.md", "title": "Report", "key": "report" });
    let revoke = async {
        tokio::time::timeout(Duration::from_secs(5), f.transfer.started.notified())
            .await
            .expect("transfer did not start");
        s.mcps.revoke_run(s, &f.run).await.unwrap();
        f.transfer.release.notify_one();
    };
    let (published, ()) = tokio::join!(f.publish(&slow), revoke);
    assert_eq!(published.unwrap_err().status, 401);
    assert!(f.listed().await.is_empty());
    let artifacts = s.config.data_dir.join("artifacts");
    if artifacts.is_dir() {
        assert_eq!(std::fs::read_dir(artifacts).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn rejected_metadata_commit_removes_the_durable_unpublished_file() {
    let f = Fixture::new().await;
    let database = rusqlite::Connection::open(f.s.config.data_dir.join("manager.db")).unwrap();
    database
        .execute_batch(
            "CREATE TRIGGER reject_artifact BEFORE INSERT ON artifact_versions
             BEGIN SELECT RAISE(ABORT, 'rejected artifact commit'); END;",
        )
        .unwrap();

    let error = f
        .publish(&json!({ "path": "/tmp/report.md", "title": "Report", "key": "report" }))
        .await
        .unwrap_err();
    assert_eq!(error.status, 409);
    assert!(f.listed().await.is_empty());
    assert_eq!(
        std::fs::read_dir(f.s.config.data_dir.join("artifacts"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test]
async fn preview_is_prepared_asynchronously_or_reports_missing_optional_tools_without_losing_original()
 {
    let f = Fixture::new().await;
    let s = &f.s;
    let artifact = f
        .publish(&json!({ "path": "/tmp/preview.png", "title": "Preview", "key": "preview" }))
        .await
        .unwrap();
    let artifact_id = text(&artifact, "id");
    let completed = eventually(
        Duration::from_secs(30),
        Duration::from_millis(50),
        async || {
            let item = serde_json::to_value(
                s.store
                    .artifact(&f.run, artifact_id)
                    .await
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            (item["previewStatus"] != "pending").then_some(item)
        },
    )
    .await;
    let tools = std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    assert_eq!(
        completed["previewStatus"],
        if tools { "ready" } else { "unavailable" }
    );
    if tools {
        assert_eq!(completed["width"], 64);
        assert_eq!(completed["height"], 64);
    }
    assert!(
        s.config
            .data_dir
            .join("artifacts")
            .join(text(&artifact, "id"))
            .is_file()
    );
}

/// Makes `item` public through the owner route, which requires the trusted owner context.
async fn share_from_the_owner_route(app: &Router, s: &Service, item: &Value) {
    let session = RelayContext::new(&common::relay_fixture::context(s).await);
    let endpoint = format!("{}/visibility", text(item, "url"));
    for (credentials, expected) in [
        (Credentials::Anonymous, StatusCode::UNAUTHORIZED),
        (Credentials::Cookie(&session), StatusCode::UNAUTHORIZED),
        (Credentials::Owner(&session), StatusCode::OK),
    ] {
        let request = credentials
            .apply(request("PUT", &endpoint))
            .body(Body::from(r#"{"visibility":"public"}"#))
            .unwrap();
        assert_eq!(send(app, request).await.status(), expected);
    }
}

/// A public link opens only its artifact: private routes still need a session.
async fn assert_public_link_is_scoped(app: &Router, run: &str, item: &Value, public: &str) {
    let url = text(item, "url");
    for (path, status) in [
        (url.to_owned(), StatusCode::UNAUTHORIZED),
        (format!("{url}/../"), StatusCode::UNAUTHORIZED),
        (
            format!("/api/chats/{run}/artifacts"),
            StatusCode::UNAUTHORIZED,
        ),
        (
            format!(
                "/api/public/installations/00000000-0000-4000-8000-000000000055/artifacts/{}",
                id()
            ),
            StatusCode::NOT_FOUND,
        ),
    ] {
        assert_eq!(send(app, anonymous_get(&path)).await.status(), status);
    }
    for method in ["GET", "HEAD"] {
        let range = request(method, public)
            .header("origin", "https://recipient.example")
            .header("range", "bytes=2-6")
            .body(Body::empty())
            .unwrap();
        let response = send(app, range).await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(
            response.headers()["content-security-policy"],
            "default-src 'none'; sandbox"
        );
        assert_eq!(response.headers()["access-control-allow-origin"], "*");
        let expected = if method == "HEAD" {
            b"".as_slice()
        } else {
            b"First".as_slice()
        };
        assert_eq!(body(response).await.as_ref(), expected);
    }
}

#[tokio::test]
async fn public_links_are_scoped_revocable_and_survive_restart_without_exposing_private_routes() {
    let f = Fixture::new().await;
    let s = &f.s;
    let item = f
        .publish(&json!({ "path": "/tmp/report.md", "title": "Report", "key": "public-test" }))
        .await
        .unwrap();
    assert_eq!(item["visibility"], "private");
    assert!(item["publicUrl"].is_null());
    let app = router(s.clone()).await.unwrap();
    share_from_the_owner_route(&app, s, &item).await;
    let shared = f.listed().await.pop().unwrap();
    let public = url::Url::parse(text(&shared, "publicUrl"))
        .unwrap()
        .path()
        .to_owned();
    assert_public_link_is_scoped(&app, &f.run, &item, &public).await;

    let restarted = Service::new(s.config.clone()).await.unwrap();
    let router = router(restarted.clone()).await.unwrap();
    let public_status = async || send(&router, anonymous_get(&public)).await.status();
    assert_eq!(public_status().await, StatusCode::OK);
    let visibility = |artifact: &Value, visibility: &str| json!({ "artifactId": artifact["id"], "visibility": visibility });
    let disabled = sharing::for_agent(s, &f.token, &visibility(&item, "private"))
        .await
        .unwrap();
    assert!(disabled["publicUrl"].is_null());
    assert_eq!(public_status().await, StatusCode::NOT_FOUND);
    let enabled = sharing::for_agent(s, &f.token, &visibility(&item, "public"))
        .await
        .unwrap();
    assert_ne!(enabled["publicUrl"], shared["publicUrl"]);
    assert_eq!(public_status().await, StatusCode::NOT_FOUND);
    assert_eq!(
        sharing::for_agent(s, "invalid", &visibility(&item, "public"))
            .await
            .unwrap_err()
            .status,
        401
    );
    assert_eq!(
        sharing::for_agent(s, &f.token, &visibility(&json!({ "id": id() }), "public"))
            .await
            .unwrap_err()
            .status,
        404
    );
    assert!(
        sharing::for_agent(s, &f.token, &visibility(&item, "invalid"))
            .await
            .is_err()
    );
    // A grant for another active run cannot change a known artifact ID.
    let other_run = start_run(s, "Other task").await;
    let other_token = run_token(s, &other_run).await;
    assert_eq!(
        sharing::for_agent(s, &other_token, &visibility(&item, "private"))
            .await
            .unwrap_err()
            .status,
        404
    );
    assert_eq!(
        sharing::set(s, &f.run, text(&item, "id"), "private", Some(&other_token))
            .await
            .unwrap_err()
            .status,
        403
    );
    s.mcps.revoke_run(s, &f.run).await.unwrap();
    assert_eq!(
        sharing::for_agent(s, &f.token, &visibility(&item, "public"))
            .await
            .unwrap_err()
            .status,
        401
    );
}

#[tokio::test]
async fn agent_publication_is_explicit_per_version_and_idempotent() {
    let f = Fixture::new().await;
    let mut args = json!({
        "path": "/tmp/report.md",
        "title": "Public report",
        "key": "report",
        "visibility": "public",
    });
    let first = f.publish(&args).await.unwrap();
    assert_eq!(first["visibility"], "public");
    let again = f.publish(&args).await.unwrap();
    assert_eq!(again["publicUrl"], first["publicUrl"]);
    args["path"] = "/tmp/second.md".into();
    args.as_object_mut().unwrap().remove("visibility");
    let second = f.publish(&args).await.unwrap();
    assert_eq!(second["version"], 2);
    assert_eq!(second["visibility"], "private");
    args["visibility"] = "public".into();
    let public = f.publish(&args).await.unwrap();
    assert_eq!(public["id"], second["id"]);
    assert_ne!(public["publicUrl"], first["publicUrl"]);
    assert_eq!(f.listed().await.len(), 2);
    let call = json!({
        "name": "set_artifact_visibility",
        "arguments": { "artifactId": public["id"], "visibility": "private" },
    });
    let rpc = project_workspaces::rpc(&f.s, &f.token, "tools/call", &call)
        .await
        .unwrap();
    assert_eq!(rpc["structuredContent"]["visibility"], "private");
}

async fn delete_files(
    app: &Router,
    session: &RelayContext,
    chat: &str,
    ids: Value,
) -> axum::response::Response {
    let request = session
        .authorize(request(
            "POST",
            &format!("/api/chats/{chat}/delete-artifacts"),
        ))
        .body(Body::from(
            json!({
                "chatId": chat,
                "latestArtifactIds": ids,
            })
            .to_string(),
        ))
        .unwrap();
    send(app, request).await
}

#[tokio::test]
async fn owner_deletes_all_versions_originals_previews_and_public_links_but_keeps_history() {
    let f = Fixture::new().await;
    let app = router(f.s.clone()).await.unwrap();
    let owner = RelayContext::new(&common::relay_fixture::context(&f.s).await);
    let member = RelayContext::new(&common::relay_fixture::member_context(&f.s, "reader").await);
    let publish = async |path: &str, key: &str| {
        f.publish(&json!({
            "path": path,
            "key": key,
            "title": key,
            "visibility": "public",
        }))
        .await
        .unwrap()
    };
    let first = publish("/tmp/report.md", "report").await;
    let second = publish("/tmp/second.md", "report").await;
    let other = publish("/tmp/report.md", "other").await;
    let keep = publish("/tmp/report.md", "keep").await;
    let directory = f.s.config.data_dir.join("artifacts");
    let thumbnail = directory.join(format!("{}.jpg", text(&first, "id")));
    std::fs::write(&thumbnail, b"preview").unwrap();
    let public = |file: &Value| {
        url::Url::parse(text(file, "publicUrl"))
            .unwrap()
            .path()
            .to_owned()
    };
    let selection = json!([second["id"], other["id"]]);
    let denied = delete_files(&app, &member, &f.run, selection.clone()).await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    for ids in [
        json!([]),
        json!([first["id"], other["id"]]),
        json!([other["id"], id()]),
        json!([second["id"], second["id"]]),
    ] {
        let response = delete_files(&app, &owner, &f.run, ids).await;
        assert!(response.status().is_client_error());
        assert_eq!(f.listed().await.len(), 4);
    }
    let events = async || {
        let run = f.run.clone();
        f.s.store
            .read(move |db| db.events_fixture(&run, 0, 100))
            .await
            .unwrap()
    };
    let history = events().await;
    let response = delete_files(&app, &owner, &f.run, selection.clone()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let output: Value = serde_json::from_slice(&body(response).await).unwrap();
    assert_eq!(
        output,
        json!({
            "deletedArtifacts": 2,
            "deletedVersions": 3,
            "deletedBytes": first["size"].as_u64().unwrap() * 2 + second["size"].as_u64().unwrap(),
        })
    );
    assert_eq!(events().await, history);
    assert_eq!(f.listed().await, vec![keep.clone()]);
    assert!(!thumbnail.exists());
    for file in [&first, &second, &other] {
        assert!(!directory.join(text(file, "id")).exists());
        assert_eq!(
            send(&app, anonymous_get(&public(file))).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            artifacts::http(
                &f.s,
                &f.run,
                Some(text(file, "id")),
                anonymous_get(text(file, "url"))
            )
            .await
            .unwrap_err()
            .status,
            404
        );
    }
    assert_eq!(
        send(&app, anonymous_get(&public(&keep))).await.status(),
        StatusCode::OK
    );
    let replaced = publish("/tmp/report.md", "report").await;
    assert_eq!(replaced["version"], 1);
    assert_ne!(replaced["id"], first["id"]);
    assert_eq!(
        delete_files(&app, &owner, &f.run, selection).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(f.listed().await.len(), 2);
}

#[tokio::test]
async fn deletion_reopens_both_publication_limits_and_accepts_a_full_selection() {
    for (count, size) in [(500, 1_u64), (4, file::MAX_FILE)] {
        let f = Fixture::new().await;
        let app = router(f.s.clone()).await.unwrap();
        let owner = RelayContext::new(&common::relay_fixture::context(&f.s).await);
        let chat = f.run.clone();
        let mut ids =
            f.s.store
                .transaction(move |db| {
                    let mut ids = Vec::new();
                    for index in 0..count {
                        let id = id();
                        db.insert_artifact(&common::deliverable(
                            &chat,
                            &id,
                            &json!({
                                "key": format!("report-{index}"),
                                "size": size,
                            }),
                        ))?;
                        ids.push(id);
                    }
                    Ok(ids)
                })
                .await
                .unwrap();
        let args = json!({
            "path": "/tmp/report.md",
            "key": "new",
            "title": "New",
        });
        assert_eq!(f.publish(&args).await.unwrap_err().status, 413);
        let one = delete_files(&app, &owner, &f.run, json!([ids.pop()])).await;
        assert_eq!(one.status(), StatusCode::OK);
        let published = f.publish(&args).await.unwrap();
        ids.push(text(&published, "id").to_owned());
        let all = delete_files(&app, &owner, &f.run, json!(ids)).await;
        assert_eq!(all.status(), StatusCode::OK);
        assert!(f.listed().await.is_empty());
        assert_ne!(f.publish(&args).await.unwrap()["id"], published["id"]);
    }
}

async fn published_report() -> (Fixture, Router, RelayContext, Value) {
    let f = Fixture::new().await;
    let app = router(f.s.clone()).await.unwrap();
    let owner = RelayContext::new(&common::relay_fixture::context(&f.s).await);
    let file = f
        .publish(&json!({
            "path": "/tmp/report.md",
            "key": "report",
            "title": "Report",
        }))
        .await
        .unwrap();
    (f, app, owner, file)
}

#[tokio::test]
async fn failed_file_cleanup_retries_without_republishing_or_waiting_for_orphan_expiry() {
    let (f, app, owner, file) = published_report().await;
    let dir = f.s.config.data_dir.join("artifacts");
    let preview = dir.join(format!("{}.jpg", text(&file, "id")));
    std::fs::create_dir(&preview).unwrap();

    let response = delete_files(&app, &owner, &f.run, json!([file["id"]])).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(f.listed().await.is_empty());
    assert!(!dir.join(text(&file, "id")).exists());
    assert_eq!(f.s.store.keys("artifact-cleanup:").await.unwrap().len(), 1);

    std::fs::remove_dir(&preview).unwrap();
    std::fs::write(&preview, "preview").unwrap();
    f.s.cleanup_conversations().await.unwrap();
    assert!(!preview.exists());
    assert!(
        f.s.store
            .keys("artifact-cleanup:")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn owner_can_remove_files_after_native_execution_access_ends() {
    use common::{AgentFixture, run_fixture::RunFixture};

    let (f, app, owner, file) = published_report().await;

    let native = json!({
        "backend": "native",
        "nodes": [],
    });
    f.s.agent_fixture(json!({ "access": native }), Some(MAIN_AGENT_ID))
        .await
        .unwrap();
    f.s.store
        .change_run_fixture(
            &f.run,
            json!({
                "snapshot": { "agent": { "access": native } },
            }),
        )
        .await
        .unwrap();

    let response = delete_files(&app, &owner, &f.run, json!([file["id"]])).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(f.listed().await.is_empty());
}
