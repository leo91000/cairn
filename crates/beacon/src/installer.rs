use axum::{
    Json, Router,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use serde_json::json;
use sha2::{Digest, Sha256};

/// Public installer assets contain no credentials; the launcher supplies the claim code.
pub fn router(origin: &str) -> Router {
    let script = include_str!("../../../deploy/installations/install.sh")
        .replace("__CAIRN_BEACON_ORIGIN__", &shell_quote(origin))
        .replace(
            "__CAIRN_HOST_SHA256__",
            &hex::encode(Sha256::digest(include_bytes!(
                "../../../deploy/installations/host.py"
            ))),
        )
        .replace(
            "__CAIRN_NODE_HOST_SHA256__",
            &hex::encode(Sha256::digest(include_bytes!(
                "../../../deploy/nodes/host.py"
            ))),
        );
    Router::new()
        .route(
            "/install.sh",
            get(move || async move {
                (
                    [
                        (header::CONTENT_TYPE, "text/x-shellscript; charset=utf-8"),
                        (header::CACHE_CONTROL, "no-store"),
                    ],
                    script,
                )
            }),
        )
        .route(
            "/install/node-host.py",
            get(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "text/x-python; charset=utf-8"),
                        (header::CACHE_CONTROL, "no-store"),
                    ],
                    include_str!("../../../deploy/nodes/host.py"),
                )
            }),
        )
        .route(
            "/install/host.py",
            get(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "text/x-python; charset=utf-8"),
                        (header::CACHE_CONTROL, "no-store"),
                    ],
                    include_str!("../../../deploy/installations/host.py"),
                )
            }),
        )
}

/// The node gateway for each system, when this Beacon was built with it.
#[derive(Default)]
pub struct Gateways {
    pub linux: Option<Vec<u8>>,
    pub macos: Option<Vec<u8>>,
}

/// Nodes added without a manager address install the node gateway first. It
/// is built with this Beacon, which serves it with its checksum in the script.
pub fn gateway_router(origin: &str, gateways: Gateways) -> Router {
    if gateways.linux.is_none() && gateways.macos.is_none() {
        let script = "#!/usr/bin/env bash\necho 'Cairn node installer: this Beacon does not provide the node gateway. Enter a direct manager address instead.' >&2\nexit 1\n";
        return Router::new().route(
            "/install/node.sh",
            get(move || async move { shell_script(script.to_owned()) }),
        );
    }

    // The script refuses a system whose checksum is empty.
    let checksum = |gateway: &Option<Vec<u8>>| {
        gateway
            .as_ref()
            .map(|gateway| hex::encode(Sha256::digest(gateway)))
            .unwrap_or_default()
    };
    let script = include_str!("../../../deploy/nodes/bootstrap.sh")
        .replace("__CAIRN_BEACON_ORIGIN__", &shell_quote(origin))
        .replace("__CAIRN_GATEWAY_SHA256__", &checksum(&gateways.linux))
        .replace("__CAIRN_GATEWAY_MACOS_SHA256__", &checksum(&gateways.macos));
    let mut router = Router::new().route(
        "/install/node.sh",
        get(move || async move { shell_script(script) }),
    );
    for (path, gateway) in [
        ("/install/node-gateway", gateways.linux),
        ("/install/node-gateway/macos-arm64", gateways.macos),
    ] {
        let Some(gateway) = gateway.map(axum::body::Bytes::from) else {
            continue;
        };
        router = router.route(
            path,
            get(move || async move {
                (
                    [
                        (header::CONTENT_TYPE, "application/octet-stream"),
                        (header::CACHE_CONTROL, "no-store"),
                    ],
                    gateway,
                )
            }),
        );
    }
    router
}

/// The same bootstrap for Windows computers.
pub fn windows_gateway_router(origin: &str, gateway: Option<Vec<u8>>) -> Router {
    let Some(gateway) = gateway else {
        let script = "throw 'This Beacon does not provide the node gateway for Windows. Enter a direct manager address instead.'\n";
        return Router::new().route(
            "/install/node.ps1",
            get(move || async move { text(script.to_owned()) }),
        );
    };
    let script = include_str!("../../../deploy/nodes/bootstrap.ps1")
        .replace(
            "__CAIRN_BEACON_ORIGIN__",
            &format!("'{}'", origin.replace('\'', "''")),
        )
        .replace(
            "__CAIRN_GATEWAY_SHA256__",
            &hex::encode(Sha256::digest(&gateway)),
        );
    let gateway = axum::body::Bytes::from(gateway);
    Router::new()
        .route(
            "/install/node.ps1",
            get(move || async move { text(script) }),
        )
        .route(
            "/install/node-gateway.exe",
            get(move || async move {
                (
                    [
                        (header::CONTENT_TYPE, "application/octet-stream"),
                        (header::CACHE_CONTROL, "no-store"),
                    ],
                    gateway,
                )
            }),
        )
}

/// PowerShell decodes a script by its declared character set.
fn text(script: String) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        script,
    )
}

fn shell_script(script: String) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/x-shellscript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        script,
    )
}

/// The operator explicitly selects an immutable, tested image; never follow `latest`.
pub fn release_router(image: Option<String>) -> Result<Router, &'static str> {
    if let Some(image) = &image {
        let digest = image
            .strip_prefix("ghcr.io/leo91000/cairn@sha256:")
            .ok_or("CAIRN_INSTALLATION_IMAGE must be an immutable Cairn image digest")?;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err("CAIRN_INSTALLATION_IMAGE must be an immutable Cairn image digest");
        }
    }
    Ok(Router::new().route(
        "/install/release",
        get(move || async move {
            let headers = [(header::CACHE_CONTROL, "no-store")];
            match image {
                Some(image) => (
                    headers,
                    Json(json!({
                        "image": image
                    })),
                )
                    .into_response(),
                None => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    headers,
                    Json(json!({
                        "error": "The operator must configure CAIRN_INSTALLATION_IMAGE before installing Cairn."
                    })),
                )
                    .into_response(),
            }
        }),
    ))
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}
