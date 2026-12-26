use axum::{Json, Router, routing::get};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jwt_simple::prelude::*;
use serde_json::{Value, json};

pub fn signing_key_and_jwks(key_id: &str) -> (RS256KeyPair, Value) {
    let key = RS256KeyPair::generate(2048).unwrap().with_key_id(key_id);
    let components = key.public_key().to_components();
    let keys = json!({
        "keys": [{
            "kid": key_id,
            "kty": "RSA",
            "alg": "RS256",
            "n": URL_SAFE_NO_PAD.encode(components.n),
            "e": URL_SAFE_NO_PAD.encode(components.e),
        }],
    });
    (key, keys)
}

pub async fn jwks_server(key_id: &str) -> (RS256KeyPair, String, tokio::task::JoinHandle<()>) {
    let (key, keys) = signing_key_and_jwks(key_id);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let jwks = format!("http://{}/keys", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route(
                "/keys",
                get(move || {
                    let keys = keys.clone();
                    async { Json(keys) }
                }),
            ),
        )
        .await
        .unwrap();
    });
    (key, jwks, server)
}
