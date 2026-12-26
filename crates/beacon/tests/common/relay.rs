use super::{RelayedInstallation, TestRequest};
use axum::{Router, routing::get};
use reqwest::StatusCode;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::Semaphore;

impl RelayedInstallation {
    pub async fn create_chat(&self) -> reqwest::Response {
        self.app
            .client
            .post(format!("{}/chats", self.base))
            .header("origin", &self.app.url)
            .header("cookie", &self.cookie)
            .header("x-csrf-token", self.session["csrf"].as_str().unwrap())
            .json(&json!({}))
            .expect_status(StatusCode::OK)
            .await
    }
}

pub fn held_route() -> (Router, Arc<Semaphore>, Arc<Semaphore>) {
    let started = Arc::new(Semaphore::new(0));
    let release = Arc::new(Semaphore::new(0));
    let routes = Router::new().route(
        "/api/fixture/held",
        get({
            let started = started.clone();
            let release = release.clone();
            move || {
                let started = started.clone();
                let release = release.clone();
                async move {
                    started.add_permits(1);
                    release.acquire().await.unwrap().forget();
                    "completed"
                }
            }
        }),
    );
    (routes, started, release)
}

pub async fn panicking_handler() -> &'static str {
    panic!("fixture handler failure");
}
