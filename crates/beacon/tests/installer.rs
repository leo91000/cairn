use crate::common;

use common::TestRequest;

use sha2::{Digest, Sha256};

#[tokio::test]
async fn beacon_service_serves_a_root_installer_without_putting_claim_codes_in_urls() {
    let app = common::Fixture::new().await;
    let response = app
        .client
        .get(format!("{}/install.sh", app.url))
        .response()
        .await;
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers()["content-type"],
        "text/x-shellscript; charset=utf-8"
    );
    let script = response.text().await.unwrap();
    assert!(script.starts_with("#!/usr/bin/env bash"));
    assert!(script.contains(&format!("CAIRN_BEACON_ORIGIN='{}'", app.url)));
    assert!(!script.contains("__CAIRN_BEACON_ORIGIN__"));
    assert!(script.contains("KVM"));
    let host = app
        .client
        .get(format!("{}/install/host.py", app.url))
        .response()
        .await;
    assert_eq!(host.status(), 200);
    assert_eq!(host.headers()["cache-control"], "no-store");
    let host = host.text().await.unwrap();
    assert!(host.contains("CAIRN_INSTALLATION_CLAIM_CODE"));
    let checksum = hex::encode(Sha256::digest(host.as_bytes()));
    assert!(script.contains(&format!("CAIRN_HOST_SHA256={checksum}")));
    assert!(script.contains("--proto '=https'"));
    app.close().await;
}

#[tokio::test]
async fn release_is_unavailable_until_the_operator_approves_an_immutable_image() {
    let image = format!("ghcr.io/leo91000/cairn@sha256:{}", "1".repeat(64));
    assert!(
        cairn_beacon::installer::release_router(Some("ghcr.io/leo91000/cairn:latest".into()))
            .is_err()
    );
    for approved in [None, Some(image.clone())] {
        let router = cairn_beacon::installer::release_router(approved.clone()).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/install/release", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let response = reqwest::get(url).await.unwrap();
        assert_eq!(response.headers()["cache-control"], "no-store");
        match approved {
            Some(image) => {
                assert_eq!(response.status(), 200);
                assert_eq!(
                    response.json::<serde_json::Value>().await.unwrap()["image"],
                    image
                );
            }
            None => assert_eq!(response.status(), 503),
        }
        server.abort();
    }
}

#[tokio::test]
async fn windows_nodes_receive_a_bootstrap_bound_to_the_served_gateway() {
    let gateway = b"MZ gateway".to_vec();
    for provided in [Some(gateway.clone()), None] {
        let router = cairn_beacon::installer::windows_gateway_router(
            "https://beacon.example",
            provided.clone(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let script = reqwest::get(format!("{origin}/install/node.ps1"))
            .await
            .unwrap();
        assert_eq!(
            script.headers()["content-type"],
            "text/plain; charset=utf-8"
        );
        let script = script.text().await.unwrap();
        let binary = reqwest::get(format!("{origin}/install/node-gateway.exe"))
            .await
            .unwrap();
        if provided.is_some() {
            assert!(script.contains("$beacon = 'https://beacon.example'"));
            assert!(script.contains(&hex::encode(Sha256::digest(&gateway))));
            assert!(!script.contains("__CAIRN_"));
            assert_eq!(binary.bytes().await.unwrap(), gateway);
        } else {
            assert!(script.starts_with("throw "));
            assert_eq!(binary.status(), 404);
        }
        server.abort();
    }
}
