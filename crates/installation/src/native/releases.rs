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

/// One downloadable file. Its digest is computed once per manager process.
struct Artifact {
    /// The kind in the endpoint `/internal/nodes/native-<kind>`.
    kind: &'static str,
    /// The release fields with its digest and size.
    fields: [&'static str; 2],
    path: &'static str,
    maximum: u64,
    digest: OnceCell<(String, u64)>,
}

impl Artifact {
    const fn binary(path: &'static str) -> Self {
        Self::new("binary", ["sha256", "size"], path, BINARY_SIZE)
    }

    const fn tools(path: &'static str) -> Self {
        Self::new("tools", ["toolsSha256", "toolsSize"], path, TOOLS_SIZE)
    }

    const fn browser(path: &'static str) -> Self {
        Self::new(
            "browser",
            ["browserSha256", "browserSize"],
            path,
            BROWSER_SIZE,
        )
    }

    const fn new(
        kind: &'static str,
        fields: [&'static str; 2],
        path: &'static str,
        maximum: u64,
    ) -> Self {
        Self {
            kind,
            fields,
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

/// The files that nodes on one system install.
struct Platform {
    os: &'static str,
    arch: &'static str,
    /// The version of the contract with this system's supervisor.
    protocol: u64,
    /// Ends this system's artifact endpoints.
    suffix: &'static str,
    artifacts: &'static [Artifact],
}

static LINUX_ARTIFACTS: [Artifact; 3] = [
    Artifact::binary("/proc/self/exe"),
    Artifact::tools("/opt/cairn-native-tools.zip"),
    Artifact::browser("/opt/cairn-native-browser.zip"),
];

static LINUX: Platform = Platform {
    os: "linux",
    arch: "x86_64",
    protocol: NATIVE_HOST_PROTOCOL,
    suffix: "",
    artifacts: &LINUX_ARTIFACTS,
};

static MACOS_ARTIFACTS: [Artifact; 3] = [
    Artifact::binary("/opt/cairn-node/macos/cairn"),
    Artifact::tools("/opt/cairn-node/macos/tools.zip"),
    Artifact::browser("/opt/cairn-node/macos/browser.zip"),
];

/// Built on a Mac and copied into the image: Apple's tools do not run on Linux.
static MACOS: Platform = Platform {
    os: "macos",
    arch: "arm64",
    protocol: NATIVE_HOST_PROTOCOL,
    suffix: "/macos-arm64",
    artifacts: &MACOS_ARTIFACTS,
};

static WINDOWS_ARTIFACTS: [Artifact; 2] = [
    Artifact::binary("/opt/cairn-windows/cairn.exe"),
    Artifact::tools("/opt/cairn-windows/tools.zip"),
];

/// Its supervisor downloads from the same endpoints as Linux, and names its system.
static WINDOWS: Platform = Platform {
    os: "windows",
    arch: "x86_64",
    protocol: WINDOWS_HOST_PROTOCOL,
    suffix: "",
    artifacts: &WINDOWS_ARTIFACTS,
};

static PLATFORMS: [&Platform; 3] = [&LINUX, &MACOS, &WINDOWS];

impl Platform {
    /// Older Linux supervisors name no system, and only name it in release requests.
    fn requested(path: &str, body: &Value) -> Result<&'static Self> {
        if path.ends_with(MACOS.suffix) {
            return Ok(&MACOS);
        }
        let Some(os) = body["os"].as_str() else {
            return Ok(&LINUX);
        };
        let arch = body["arch"].as_str();
        PLATFORMS
            .into_iter()
            .find(|platform| platform.os == os && arch.is_none_or(|arch| arch == platform.arch))
            .ok_or_else(|| Error::bad("Cairn has no native node release for this system."))
    }

    /// The artifact behind a download endpoint.
    fn artifact(&self, path: &str) -> Option<&'static Artifact> {
        let kind = path
            .strip_prefix("/internal/nodes/native-")?
            .strip_suffix(self.suffix)?;
        self.artifacts.iter().find(|artifact| artifact.kind == kind)
    }

    async fn metadata(&self) -> Result<Value> {
        let mut release = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "os": self.os,
            "arch": self.arch,
            "nativeHostProtocol": self.protocol,
            "runtimeId": std::env::var("APP_RUNTIME_ID").unwrap_or_else(|_| "development".into()),
        });
        for artifact in self.artifacts {
            let (digest, size) = artifact.digest().await.map_err(|error| {
                if self.os == LINUX.os {
                    return error;
                }
                Error::unavailable("This manager was built without the release for this system.")
            })?;
            release[artifact.fields[0]] = digest.as_str().into();
            release[artifact.fields[1]] = (*size).into();
            release[format!("{}Path", artifact.kind)] =
                format!("/internal/nodes/native-{}{}", artifact.kind, self.suffix).into();
        }
        Ok(release)
    }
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

pub async fn download(State(app): State<App>, request: Request) -> Result<Response> {
    let path = request.uri().path().to_owned();
    if request.method() != "POST" {
        return Err(Error::method_not_allowed("Use an authenticated POST."));
    }
    let input = Input::read(request).await?;
    let s = &app.service;
    let release_request = path.ends_with("native-release");
    let protocol = input.body["nativeHostProtocol"].as_u64();
    let platform = Platform::requested(&path, &input.body)?;
    let required = platform.protocol;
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
        // Invitations of earlier managers name no system.
        if invitation["os"].as_str().unwrap_or(LINUX.os) != platform.os {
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
        if record["capabilities"]["os"] != platform.os {
            return Err(other_system());
        }
        if release_request {
            record_supervisor(s, &node, protocol, required).await?;
        }
    }
    if release_request && protocol != Some(required) {
        return Err(supervisor_refusal());
    }

    if release_request {
        return Ok(Json(platform.metadata().await?).into_response());
    }
    let Some(artifact) = platform.artifact(&path) else {
        return Err(Error::not_found("Unknown native release operation."));
    };
    let (digest, size) = artifact.digest().await?;
    let file = tokio::fs::File::open(artifact.path).await?;
    Ok((
        [
            ("content-type", "application/octet-stream".to_owned()),
            ("content-length", size.to_string()),
            ("x-cairn-sha256", digest.clone()),
        ],
        Body::from_stream(tokio_util::io::ReaderStream::new(file)),
    )
        .into_response())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_system_downloads_its_own_files() {
        let requested = |body: Value| {
            Platform::requested("/internal/nodes/native-release", &body).map(|platform| platform.os)
        };
        assert_eq!(requested(json!({})).unwrap(), "linux");
        for (os, arch) in [
            ("linux", "x86_64"),
            ("macos", "arm64"),
            ("windows", "x86_64"),
        ] {
            assert_eq!(requested(json!({ "os": os, "arch": arch })).unwrap(), os);
        }
        assert!(requested(json!({ "os": "macos", "arch": "x86_64" })).is_err());

        for platform in PLATFORMS {
            for artifact in platform.artifacts {
                let path = format!(
                    "/internal/nodes/native-{}{}",
                    artifact.kind, platform.suffix
                );
                assert_eq!(platform.artifact(&path).unwrap().path, artifact.path);
                // Linux and macOS supervisors do not name their system in downloads.
                if platform.os != WINDOWS.os {
                    let requested = Platform::requested(&path, &json!({})).unwrap();
                    assert_eq!(requested.os, platform.os);
                }
            }
        }
        assert!(LINUX.artifact("/internal/nodes/native-host.py").is_none());
        assert!(WINDOWS.artifact("/internal/nodes/native-browser").is_none());
    }

    #[tokio::test]
    async fn an_image_without_mac_files_says_so() {
        static MISSING: [Artifact; 1] = [Artifact::binary("/nonexistent/cairn")];

        let platform = Platform {
            artifacts: &MISSING,
            ..MACOS
        };
        let error = platform.metadata().await.unwrap_err();
        assert_eq!(error.status, 503);
        assert!(error.to_string().contains("without the release"));
    }
}
