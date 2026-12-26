use crate::common::{self, RelayContext, relay_fixture::router};
use axum::{Router, body::Body, http::StatusCode};
use cairn_installation::service::Service;
use serde_json::Value;
use std::sync::Arc;
use tempfile::TempDir;

pub(crate) struct App {
    pub(crate) root: TempDir,
    pub(crate) router: Router,
    pub(crate) service: Arc<Service>,
    pub(crate) owner: RelayContext,
    pub(crate) member: RelayContext,
}

impl App {
    pub(crate) async fn from_root(root: TempDir) -> Self {
        let service = Service::new(common::config(root.path())).await.unwrap();
        let router = router(service.clone()).await.unwrap();
        let owner = RelayContext::new(&common::relay_fixture::context(&service).await);
        let member = RelayContext::new(
            &common::relay_fixture::member_context(&service, "fixture-member").await,
        );
        Self {
            root,
            router,
            service,
            owner,
            member,
        }
    }

    pub(crate) async fn request(
        &self,
        who: &RelayContext,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let request = who
            .authorize(common::request(method, path))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = common::send(&self.router, request).await;
        (response.status(), common::read_json(response).await)
    }
}
