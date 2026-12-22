//! Distribution is authenticated by the installation origin and an approved binary digest.
use crate::{
    error::{Error, Result},
    http::{App, Input},
    validation::text,
};
use axum::{
    Json,
    body::Body,
    extract::{Request, State},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{io::AsyncReadExt, sync::OnceCell};

static BINARY: OnceCell<(String, u64)> = OnceCell::const_new();
static TOOLS: OnceCell<(String, u64)> = OnceCell::const_new();
static BROWSER: OnceCell<(String, u64)> = OnceCell::const_new();
/// The supervisors' download limit for the tool bundle (deploy/nodes/native-host.py).
const TOOLS_SIZE: u64 = 768 * 1024 * 1024;
/// The supervisors' download limit for the Patchright browser bundle (ADR-0101).
const BROWSER_SIZE: u64 = 512 * 1024 * 1024;
/// The release contract between this manager and the native host supervisor
/// (deploy/nodes/native-host.py), which outlives the runtimes it installs.
/// Version 4 adds the content-addressed Patchright Chromium browser bundle.
const NATIVE_HOST_PROTOCOL: u64 = 4;
// Nodes can still have this update error saved when the manager upgrades.
const PREVIOUS_SUPERVISOR_MESSAGE: &str = "The native supervisor on this node cannot install this Cairn release. Rerun the node's install command, then restart cairn-native-node when it is idle.";

pub(crate) const OUTDATED_SUPERVISOR: &str = "The native supervisor on this node cannot install this Cairn release. Rerun the installation command shown by the manager, then restart cairn-native-node when the node is idle.";

pub(crate) fn supervisor_outdated(error: Option<&str>) -> bool {
    matches!(
        error,
        Some(OUTDATED_SUPERVISOR | PREVIOUS_SUPERVISOR_MESSAGE)
    )
}

/// Reserve 422 on release and heartbeat for this refusal. Older connectors
/// only log the numeric status and cannot print the structured error.
pub(crate) fn supervisor_refusal() -> Error {
    Error::coded(422, "native_supervisor_incompatible", OUTDATED_SUPERVISOR)
}

async fn artifact_digest(path: &str, maximum: u64) -> Result<(String, u64)> {
    let mut file = tokio::fs::File::open(path).await?;
    let size = file.metadata().await?.len();
    if size > maximum {
        return Err(Error::unavailable(
            "Native artifact exceeds its distribution size limit.",
        ));
    }
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 65536];
    loop {
        let count = file.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok((hex::encode(digest.finalize()), size))
}

pub async fn metadata() -> Result<Value> {
    let (digest, size) = BINARY
        .get_or_try_init(|| artifact_digest("/proc/self/exe", 256 * 1024 * 1024))
        .await?;
    let tools = TOOLS
        .get_or_try_init(|| artifact_digest("/opt/cairn-native-tools.zip", TOOLS_SIZE))
        .await?;
    let browser = BROWSER
        .get_or_try_init(|| artifact_digest("/opt/cairn-native-browser.zip", BROWSER_SIZE))
        .await?;
    Ok(json!({
        "sha256": digest, "size": size, "version": env!("CARGO_PKG_VERSION"),
        "os": "linux", "arch": "x86_64", "nativeHostProtocol": NATIVE_HOST_PROTOCOL,
        "runtimeId": std::env::var("APP_RUNTIME_ID").unwrap_or_else(|_| "development".into()),
        "binaryPath": "/internal/nodes/native-binary",
        "toolsPath": "/internal/nodes/native-tools", "toolsSha256": tools.0, "toolsSize": tools.1,
        "browserPath": "/internal/nodes/native-browser", "browserSha256": browser.0, "browserSize": browser.1,
    }))
}

pub async fn download(State(app): State<App>, request: Request) -> Result<Response> {
    let path = request.uri().path().to_owned();
    if request.method() != "POST" {
        return Err(Error::method_not_allowed("Use an authenticated POST."));
    }
    let input = Input::read(request).await?;
    let s = &app.service;
    let release_request = path.ends_with("native-release");
    let protocol = input.body["nativeHostProtocol"].as_u64();
    let compatible = protocol == Some(NATIVE_HOST_PROTOCOL);

    if let Some(code) = input.body["code"].as_str() {
        let invitation = s
            .store
            .kv(&format!("node-enrollment:{}", crate::auth::digest(code)))
            .await?
            .unwrap_or_default();
        if code.len() != 43 || invitation["backend"] != "native" {
            return Err(Error::unauthorized("Invalid native enrollment code."));
        }
    } else {
        let node = crate::nodes::transport::authenticate(s, &input.headers).await?;
        if !super::policy::node_native(&s.node_boundary(&node).await?) {
            return Err(Error::forbidden(
                "This node is not enrolled for native execution.",
            ));
        }
        if release_request {
            record_supervisor(s, &node, protocol).await?;
        }
    }
    if release_request && !compatible {
        return Err(supervisor_refusal());
    }

    let release = metadata().await?;
    if release_request {
        return Ok(Json(release).into_response());
    }
    let artifact = if path.ends_with("native-tools") {
        Some(("toolsSize", "toolsSha256", "/opt/cairn-native-tools.zip"))
    } else if path.ends_with("native-browser") {
        Some((
            "browserSize",
            "browserSha256",
            "/opt/cairn-native-browser.zip",
        ))
    } else if path.ends_with("native-binary") {
        Some(("size", "sha256", "/proc/self/exe"))
    } else {
        None
    };
    if let Some((size, digest, file)) = artifact {
        let size = &release[size];
        let digest = text(&release, digest);
        let file = tokio::fs::File::open(file).await?;
        return Ok((
            [
                ("content-type", "application/octet-stream".to_owned()),
                ("content-length", size.to_string()),
                ("x-cairn-sha256", digest.to_owned()),
            ],
            Body::from_stream(tokio_util::io::ReaderStream::new(file)),
        )
            .into_response());
    }
    Err(Error::not_found("Unknown native release operation."))
}

/// An older supervisor refuses this release without telling the manager, and
/// the node then keeps running its previous runtime. Tell the owner why.
async fn record_supervisor(
    s: &crate::service::Service,
    node: &str,
    protocol: Option<u64>,
) -> Result<()> {
    let current = protocol == Some(NATIVE_HOST_PROTOCOL);
    let node = node.to_owned();
    s.store
        .transaction(move |db| {
            let Some(mut record) = db.node(&node)? else {
                return Ok(());
            };
            let error = record.update_error.as_deref();
            if current && supervisor_outdated(error) {
                record.update_error = None;
                db.save_node(&record)?;
            } else if !current && error != Some(OUTDATED_SUPERVISOR) {
                record.update_error = Some(OUTDATED_SUPERVISOR.to_owned());
                db.save_node(&record)?;
                tracing::warn!(%node, ?protocol, required = NATIVE_HOST_PROTOCOL, "{OUTDATED_SUPERVISOR}");
            }
            Ok(())
        })
        .await
}
