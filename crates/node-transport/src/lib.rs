//! The WebRTC transport both ends of a direct node connection share: the node
//! gateway and the installation. Each negotiates its own connection. This is a
//! separate crate so the gateway stays small and Beacon never links WebRTC.
use rtc::{
    ice::{mdns::MulticastDnsMode, network_type::NetworkType},
    peer_connection::configuration::setting_engine::{
        SctpMaxMessageSize, SettingEngine, SettingEngineBuilder,
    },
};
use std::{net::IpAddr, sync::Arc, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use webrtc::data_channel::{DataChannel, DataChannelEvent};

// WebRTC delivers binary messages of at most this size.
const MESSAGE: usize = 16_384;
// A disk transfer needs a wide window: 4 MiB covers 80 MB/s at 50 ms.
const RECEIVE_WINDOW: u32 = 4 << 20;
pub const SEND_BUFFER: usize = 1 << 20;
/// How long an offer or answer waits for its candidates.
pub const GATHERING: Duration = Duration::from_secs(5);

/// The UDP sockets to gather on, with their ICE families: one per address
/// family with a usable interface, so possibly none.
pub fn udp_bindings() -> std::io::Result<(Vec<&'static str>, Vec<NetworkType>)> {
    let addresses = rtc::shared::ifaces::ifaces()?
        .into_iter()
        .filter_map(|interface| interface.addr.map(|address| address.ip()));

    Ok(bindings(addresses).into_iter().unzip())
}

fn bindings(addresses: impl IntoIterator<Item = IpAddr>) -> Vec<(&'static str, NetworkType)> {
    let (mut ipv4, mut ipv6) = (false, false);
    for address in addresses {
        if !cairn_protocol::direct::usable_candidate_address(address) {
            continue;
        }
        if address.is_ipv4() {
            ipv4 = true;
        } else {
            ipv6 = true;
        }
    }
    // A wildcard IPv6 socket can bind without any usable IPv6 interface.
    // The WebRTC driver then attempts STUN and remote checks on that socket,
    // even on an IPv4-only container. Keep sockets and ICE families in sync.
    [
        (ipv4, "0.0.0.0:0", NetworkType::Udp4),
        (ipv6, "[::]:0", NetworkType::Udp6),
    ]
    .into_iter()
    .filter_map(|(available, bind, family)| available.then_some((bind, family)))
    .collect()
}

pub fn settings(network_types: Vec<NetworkType>) -> SettingEngine {
    SettingEngineBuilder::new()
        .with_network_types(network_types)
        .with_multicast_dns_mode(MulticastDnsMode::Disabled)
        .with_sctp_max_message_size(SctpMaxMessageSize::Bounded(MESSAGE as u32))
        .with_sctp_max_receive_buffer_size(RECEIVE_WINDOW)
        .build()
}

/// Waits for the control channel to end. SCTP can end while ICE and DTLS
/// still look connected.
pub async fn control_ended(channel: &dyn DataChannel) {
    while let Some(event) = channel.poll().await {
        if matches!(
            event,
            DataChannelEvent::OnClosing | DataChannelEvent::OnClose | DataChannelEvent::OnError
        ) {
            break;
        }
    }
}

/// Carries one byte stream over `channel`, in both directions.
pub async fn splice<L>(local: L, channel: Arc<dyn DataChannel>)
where
    L: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut from_local, mut to_local) = tokio::io::split(local);
    let inbound = {
        let channel = channel.clone();
        async move {
            while let Some(event) = channel.poll().await {
                match event {
                    DataChannelEvent::OnMessage(message) if !message.is_string => {
                        if to_local.write_all(&message.data).await.is_err() {
                            break;
                        }
                    }
                    DataChannelEvent::OnClose
                    | DataChannelEvent::OnClosing
                    | DataChannelEvent::OnError
                    | DataChannelEvent::OnMessage(_) => break,
                    _ => {}
                }
            }
            let _ = to_local.shutdown().await;
        }
    };
    let outbound = {
        let channel = channel.clone();
        async move {
            let mut buffer = vec![0; MESSAGE];
            loop {
                match from_local.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        if channel
                            .send(bytes::BytesMut::from(&buffer[..read]))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
            close_when_sent(channel.as_ref()).await;
        }
    };
    tokio::join!(inbound, outbound);
}

/// Closing resets the stream at once; let the peer acknowledge what was
/// queued first, so the end of a response is never lost.
async fn close_when_sent(channel: &dyn DataChannel) {
    let _ = tokio::time::timeout(Duration::from_secs(30), async {
        while channel
            .outstanding_bytes()
            .await
            .is_ok_and(|bytes| bytes > 0)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let _ = channel.close().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_udp_uses_only_families_with_usable_local_interfaces() {
        let families = |addresses: &[&str]| {
            bindings(
                addresses
                    .iter()
                    .map(|address| address.parse::<IpAddr>().unwrap()),
            )
        };
        assert_eq!(
            families(&["127.0.0.1", "::1", "172.18.0.2"]),
            vec![("0.0.0.0:0", NetworkType::Udp4)]
        );
        assert_eq!(
            families(&["::", "fe80::1", "fd00::2"]),
            vec![("[::]:0", NetworkType::Udp6)]
        );
        assert_eq!(
            families(&["192.168.1.2", "2001:db8::2", "192.168.1.2"]),
            vec![
                ("0.0.0.0:0", NetworkType::Udp4),
                ("[::]:0", NetworkType::Udp6)
            ]
        );
        assert!(
            families(&[
                "127.0.0.1",
                "::1",
                "169.254.1.1",
                "fe80::1",
                "0.0.0.0",
                "ff02::1"
            ])
            .is_empty()
        );
    }
}
