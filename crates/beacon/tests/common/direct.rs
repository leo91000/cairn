use super::{Fixture, RelayedInstallation, TestRequest};
use reqwest::StatusCode;
use std::time::Duration;

impl Fixture {
    pub async fn rebind_beacon(&mut self, serve_delay: Duration) {
        let port = reqwest::Url::parse(&self.url).unwrap().port().unwrap();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .unwrap();

        self.relay = cairn_beacon::Relay::default();
        let (router, _) = cairn_beacon::router(cairn_beacon::BeaconConfig {
            relay: self.relay.clone(),
            ..cairn_beacon::BeaconConfig::new(
                self.pool.clone(),
                self.mail.clone(),
                cairn_beacon::InstallationHosts::new(&self.url, false).unwrap(),
            )
        })
        .await
        .unwrap();

        self.server = tokio::spawn(async move {
            if !serve_delay.is_zero() {
                tokio::time::sleep(serve_delay).await;
            }
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
    }
}

impl RelayedInstallation {
    pub async fn wait_for_chats(&self) -> Result<(), tokio::time::error::Elapsed> {
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.get("/chats").response_status().await != StatusCode::OK {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
    }
}
