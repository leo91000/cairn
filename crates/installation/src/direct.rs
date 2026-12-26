//! Direct authorization, signaling, and WebRTC peer entry points.
pub use cairn_direct_peer::{DirectConnections, DirectEvent, DirectLease, DirectTrafficHandler};

pub mod peer {
    pub use cairn_direct_peer::peer::{PEER_TASK_SPAN, PeerConfig, PeerDependencies, PeerFactory};

    use super::DirectConnections;
    use crate::relay::application::DirectTraffic;
    use axum::Router;
    use tokio_util::sync::CancellationToken;

    pub async fn run(
        router: Router,
        direct: DirectConnections,
        config: PeerConfig,
        stop: CancellationToken,
    ) {
        cairn_direct_peer::peer::run_with_traffic(
            router,
            direct,
            config,
            DirectTraffic::default(),
            stop,
        )
        .await;
    }

    pub async fn run_with_factory(
        router: Router,
        direct: DirectConnections,
        config: PeerConfig,
        stop: CancellationToken,
        factory: PeerFactory,
    ) {
        cairn_direct_peer::peer::run_with_factory_and_traffic(
            router,
            direct,
            config,
            DirectTraffic::default(),
            stop,
            factory,
        )
        .await;
    }
}
