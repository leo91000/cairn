//! Distribution is authenticated by the installation origin and an approved binary digest.
use crate::{
    error::{Error, Result},
    http::{App, Input},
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

/// The supervisors' download limit for the tool bundle (deploy/nodes/native-host.py
/// and [`super::host_release`]).
const TOOLS_SIZE: u64 = 768 * 1024 * 1024;
/// The supervisors' download limit for the Patchright browser bundle (ADR-0101).
const BROWSER_SIZE: u64 = 512 * 1024 * 1024;
const BINARY_SIZE: u64 = 256 * 1024 * 1024;
/// The release contract between this manager and the native host supervisor
/// (deploy/nodes/native-host.py), which outlives the runtimes it installs.
/// Version 4 adds the content-addressed Patchright browser bundle.
const NATIVE_HOST_PROTOCOL: u64 = 4;
/// The same contract with the Windows host service, which evolves separately.
pub(crate) const WINDOWS_HOST_PROTOCOL: u64 = 1;

/// A distributed file. Its digest is computed once per manager process.
struct Artifact {
    path: &'static str,
    maximum: u64,
    digest: OnceCell<(String, u64)>,
}

impl Artifact {
    const fn new(path: &'static str, maximum: u64) -> Self {
        Self {
            path,
            maximum,
            digest: OnceCell::const_new(),
        }
    }

    async fn digest(&self) -> Result<&(String, u64)> {
        self.digest
            .get_or_try_init(|| artifact_digest(self.path, self.maximum))
            .await
    }
}

static BINARY: Artifact = Artifact::new("/proc/self/exe", BINARY_SIZE);
static TOOLS: Artifact = Artifact::new("/opt/cairn-native-tools.zip", TOOLS_SIZE);
static BROWSER: Artifact = Artifact::new("/opt/cairn-native-browser.zip", BROWSER_SIZE);
static WINDOWS_BINARY: Artifact = Artifact::new("/opt/cairn-windows/cairn.exe", BINARY_SIZE);
static WINDOWS_TOOLS: Artifact = Artifact::new("/opt/cairn-windows/tools.zip", TOOLS_SIZE);

// Nodes can still have one of these update errors saved when the manager upgrades.
const PREVIOUS_SUPERVISOR_MESSAGES: [&str; 2] = [
    "The native supervisor on this node cannot install this Cairn release. Rerun the node's install command, then restart cairn-native-node when it is idle.",
    "The native supervisor on this node cannot install this Cairn release. Rerun the installation command shown by the manager, then restart cairn-native-node when the node is idle.",
];

pub(crate) const OUTDATED_SUPERVISOR: &str = "The native supervisor on this node cannot install this Cairn release. Rerun the installation command shown by the manager. On Linux, then restart cairn-native-node when the node is idle.";

pub(crate) fn supervisor_outdated(error: Option<&str>) -> bool {
    error.is_some_and(|error| {
        error == OUTDATED_SUPERVISOR || PREVIOUS_SUPERVISOR_MESSAGES.contains(&error)
    })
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

async fn metadata(windows: bool) -> Result<Value> {
    let (binary, tools) = if windows {
        (&WINDOWS_BINARY, &WINDOWS_TOOLS)
    } else {
        (&BINARY, &TOOLS)
    };
    if windows && !tokio::fs::try_exists(binary.path).await? {
        return Err(Error::unavailable(
            "This manager was built without its Windows release.",
        ));
    }
    let (digest, size) = binary.digest().await?;
    let tools = tools.digest().await?;
    let mut release = json!({
        "sha256": digest,
        "size": size,
        "version": env!("CARGO_PKG_VERSION"),
        "os": if windows { "windows" } else { "linux" },
        "arch": "x86_64",
        "nativeHostProtocol": if windows { WINDOWS_HOST_PROTOCOL } else { NATIVE_HOST_PROTOCOL },
        "runtimeId": std::env::var("APP_RUNTIME_ID").unwrap_or_else(|_| "development".into()),
        "binaryPath": "/internal/nodes/native-binary",
        "toolsPath": "/internal/nodes/native-tools",
        "toolsSha256": tools.0,
        "toolsSize": tools.1,
    });
    if !windows {
        let browser = BROWSER.digest().await?;
        release["browserPath"] = "/internal/nodes/native-browser".into();
        release["browserSha256"] = browser.0.clone().into();
        release["browserSize"] = browser.1.into();
    }
    Ok(release)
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
    let windows = input.body["os"] == "windows";
    let required = if windows {
        WINDOWS_HOST_PROTOCOL
    } else {
        NATIVE_HOST_PROTOCOL
    };
    let other_system = || Error::forbidden("This release is for another operating system.");

    if let Some(code) = input.body["code"].as_str() {
        let invitation = s
            .store
            .kv(&format!("node-enrollment:{}", crate::auth::digest(code)))
            .await?
            .unwrap_or_default();
        if code.len() != 43 || invitation["backend"] != "native" {
            return Err(Error::unauthorized("Invalid native enrollment code."));
        }
        if windows != (invitation["os"] == "windows") {
            return Err(other_system());
        }
    } else {
        let node = crate::nodes::transport::authenticate(s, &input.headers).await?;
        let record = s.node_boundary(&node).await?;
        if !super::policy::node_native(&record) {
            return Err(Error::forbidden(
                "This node is not enrolled for native execution.",
            ));
        }
        if windows != (record["capabilities"]["os"] == "windows") {
            return Err(other_system());
        }
        if release_request {
            record_supervisor(s, &node, protocol, required).await?;
        }
    }
    if release_request && protocol != Some(required) {
        return Err(supervisor_refusal());
    }

    let release = metadata(windows).await?;
    if release_request {
        return Ok(Json(release).into_response());
    }
    let artifact = match path.rsplit('/').next() {
        Some("native-tools") if windows => Some(&WINDOWS_TOOLS),
        Some("native-tools") => Some(&TOOLS),
        Some("native-browser") if !windows => Some(&BROWSER),
        Some("native-binary") if windows => Some(&WINDOWS_BINARY),
        Some("native-binary") => Some(&BINARY),
        _ => None,
    };
    if let Some(artifact) = artifact {
        let (digest, size) = artifact.digest().await?;
        let file = tokio::fs::File::open(artifact.path).await?;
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
    required: u64,
) -> Result<()> {
    let current = protocol == Some(required);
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
                tracing::warn!(%node, ?protocol, required, "{OUTDATED_SUPERVISOR}");
            }
            Ok(())
        })
        .await
}
