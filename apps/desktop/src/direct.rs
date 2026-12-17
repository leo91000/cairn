//! Only a read-only event subscription can switch between WebRTC and HTTPS.
//! All mutations stay on their original authenticated request path.
use super::*;
use bytes::BytesMut;
use cairn_protocol::{
    ApiRequest, Frame,
    data_channel::{EncodedFrame, FrameDecoder},
    direct::{DIRECT_VERSION, DirectAuthorization, DirectSignal, uppercase_sdp_fingerprints},
};
use live::{Event, Frames, RUNTIME, Sender, StreamResult};
use std::sync::Arc;
use tokio::{sync::mpsc, time::timeout};
use webrtc::{
    data_channel::{DataChannel, DataChannelEvent},
    peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCConfigurationBuilder,
        RTCIceCandidateInit, RTCIceServer, RTCPeerConnectionIceEvent, RTCSessionDescription,
    },
};

struct Signals(mpsc::Sender<DirectSignal>);

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Signals {
    async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
        if let Ok(candidate) = event.candidate.to_json() {
            let signal = DirectSignal::Candidate {
                candidate: candidate.candidate,
                sdp_mid: Some("0".into()),
                sdp_m_line_index: Some(0),
            };
            if let Ok(Some(signal)) = signal.sanitize_candidates() {
                let _ = self.0.try_send(signal);
            }
        }
    }
}

struct Peer(Arc<dyn PeerConnection>);

impl Drop for Peer {
    fn drop(&mut self) {
        let peer = self.0.clone();
        RUNTIME.spawn(async move {
            let _ = peer.close().await;
        });
    }
}

fn post(api: &Api, url: &str) -> reqwest::RequestBuilder {
    api.http
        .post(url)
        .header("origin", api.origin.origin().ascii_serialization())
        .header("x-csrf-token", &api.csrf)
        .timeout(Duration::from_secs(10))
}

async fn negotiate(
    api: &Api,
    peer: &dyn PeerConnection,
    mut outgoing: mpsc::Receiver<DirectSignal>,
    tx: &Sender,
) -> StreamResult<Option<(Arc<dyn DataChannel>, DirectAuthorization, String)>> {
    let channel = peer.create_data_channel("cairn.v4", None).await?;
    let mut offer = peer.create_offer(None).await?;
    offer.sdp = uppercase_sdp_fingerprints(&offer.sdp);
    let fingerprint = offer
        .sdp
        .lines()
        .find_map(|l| l.strip_prefix("a=fingerprint:"))
        .ok_or("Missing fingerprint")?;
    let base = format!(
        "{}api/installations/{}/direct",
        api.origin, api.installation
    );
    let response = post(api, &format!("{base}/authorize"))
        .json(&json!({"fingerprint":fingerprint,"version":DIRECT_VERSION}))
        .send()
        .await?;
    if response.status() == 426 {
        tx.send(Event::Upgrade).await?;
        return Ok(None);
    }
    let reply: V = response.error_for_status()?.json().await?;
    if reply["available"] != true {
        return Err("Relay only".into());
    }
    let grant: DirectAuthorization = serde_json::from_value(reply["grant"].clone())?;
    if grant.claims.installation_id != api.installation || grant.claims.fingerprint != fingerprint {
        return Err("Unexpected direct grant".into());
    }
    let base = format!("{base}/{}", catalog::segment(&grant.claims.connection_id)?);
    let urls = rows(&reply["iceServers"][0]["urls"])
        .iter()
        .filter_map(V::as_str)
        .filter(|v| v.starts_with("stun:"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if !urls.is_empty() {
        peer.set_configuration(
            RTCConfigurationBuilder::default()
                .with_ice_servers(vec![RTCIceServer {
                    urls,
                    ..Default::default()
                }])
                .build(),
        )
        .await?;
    }
    let signal_url = format!("{base}/signal");
    peer.set_local_description(offer.clone()).await?;
    post(api, &signal_url)
        .json(&DirectSignal::Offer { sdp: offer.sdp })
        .send()
        .await?
        .error_for_status()?;
    let mut events = api
        .http
        .get(format!("{base}/events"))
        .send()
        .await?
        .error_for_status()?;
    let mut incoming = Signaling::default();
    loop {
        tokio::select! {
            Some(signal) = outgoing.recv() => {
                let sent = post(api, &signal_url).json(&signal).send().await?;
                if !matches!(sent.status().as_u16(), 400 | 429) {
                    sent.error_for_status()?;
                }
            }
            chunk = events.chunk() => {
                let bytes = chunk?.ok_or("Signaling ended")?;
                incoming.receive(peer, &bytes).await?;
            }
            event = channel.poll() => match event {
                Some(DataChannelEvent::OnOpen) => return Ok(Some((channel, grant, base))),
                None | Some(DataChannelEvent::OnClose | DataChannelEvent::OnError) => {
                    return Err("Channel closed".into());
                }
                _ => {}
            }
        }
    }
}

#[derive(Default)]
struct Signaling {
    buffer: Vec<u8>,
    early: Vec<RTCIceCandidateInit>,
    answered: bool,
}

impl Signaling {
    async fn receive(&mut self, peer: &dyn PeerConnection, bytes: &[u8]) -> StreamResult {
        for block in bytes.split_inclusive(|b| *b == b'\n') {
            self.buffer.extend_from_slice(block);
            if self.buffer.len() > 65536 {
                return Err("Oversized signaling event".into());
            }
            if !self.buffer.ends_with(b"\n") {
                continue;
            }
            let raw = std::mem::take(&mut self.buffer);
            let line = std::str::from_utf8(&raw)?;
            let Some(value) = line.strip_prefix("data:") else {
                continue;
            };
            let Some(signal) =
                serde_json::from_str::<DirectSignal>(value)?.sanitize_candidates()?
            else {
                continue;
            };
            match signal {
                DirectSignal::Answer { sdp } if !self.answered => {
                    peer.set_remote_description(RTCSessionDescription::answer(sdp)?)
                        .await?;
                    self.answered = true;
                    for candidate in self.early.drain(..) {
                        peer.add_ice_candidate(candidate).await?
                    }
                }
                DirectSignal::Candidate {
                    candidate,
                    sdp_mid,
                    sdp_m_line_index,
                } => {
                    let candidate = RTCIceCandidateInit {
                        candidate,
                        sdp_mid,
                        sdp_mline_index: sdp_m_line_index,
                        ..Default::default()
                    };
                    if self.answered {
                        peer.add_ice_candidate(candidate).await?
                    } else if self.early.len() < 16 {
                        self.early.push(candidate)
                    } else {
                        return Err("Too many pending candidates".into());
                    }
                }
                _ => return Err("Unexpected signaling message".into()),
            }
        }
        Ok(())
    }
}

async fn send(channel: &dyn DataChannel, sequence: u32, frame: Frame) -> StreamResult {
    for packet in EncodedFrame::new(sequence, &frame)?.packets() {
        channel.send(BytesMut::from(packet.as_slice())).await?;
    }
    Ok(())
}

pub async fn stream(api: &Api, path: &str, tx: &Sender) -> StreamResult {
    let (outgoing, signals) = mpsc::channel(32);
    let peer = Peer(Arc::new(
        PeerConnectionBuilder::new()
            .with_handler(Arc::new(Signals(outgoing)))
            .with_udp_addrs(vec!["0.0.0.0:0"])
            .with_data_channel_send_buffer_limit(65536)
            .build()
            .await?,
    ));
    let connect = timeout(
        Duration::from_secs(12),
        negotiate(api, &*peer.0, signals, tx),
    );
    // Keep serving live changes over Beacon until the peer is ready.
    let ready = tokio::select! {
        result = connect => result??,
        result = live::relay(api, path, tx) => return result,
    };
    let Some((channel, mut grant, base)) = ready else {
        return Ok(());
    };
    let key = id();
    let request = ApiRequest {
        id: key.clone(),
        account_id: grant.claims.account_id.clone(),
        role: grant.claims.role,
        mcp_scopes: None,
        mcp_credential_digest: None,
        public_artifact: None,
        method: "GET".into(),
        path: path.into(),
        headers: vec![
            ("accept".into(), "text/event-stream".into()),
            ("accept-encoding".into(), "identity".into()),
        ],
        body: vec![],
    };
    send(&*channel, 1, Frame::Request(request)).await?;
    let mut decoder = FrameDecoder::default();
    let mut frames = Frames::default();
    let mut sequence = 1u32;
    let mut started = false;
    loop {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        if grant.claims.expires_at <= now + 30 {
            let reply: V = post(api, &format!("{base}/renew"))
                .json(&json!({"fingerprint":grant.claims.fingerprint,"version":DIRECT_VERSION}))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            let next: DirectAuthorization = serde_json::from_value(reply["grant"].clone())?;
            if next.claims.expires_at <= grant.claims.expires_at
                || next.claims.connection_id != grant.claims.connection_id
            {
                return Err("Lease ended".into());
            }
            grant = next;
        }
        let msg = match timeout(Duration::from_secs(35), channel.poll()).await? {
            Some(DataChannelEvent::OnMessage(msg)) => msg,
            None
            | Some(
                DataChannelEvent::OnClose | DataChannelEvent::OnClosing | DataChannelEvent::OnError,
            ) => return Err("Direct stream ended".into()),
            _ => continue,
        };
        if msg.is_string {
            return Err("Invalid frame".into());
        }
        let Some(frame) = decoder.push(&msg.data)? else {
            continue;
        };
        match frame {
            Frame::UpdateRequired { .. } => {
                tx.send(Event::Upgrade).await?;
                return Ok(());
            }
            Frame::StreamStart(response)
                if !started && response.id == key && response.status == 200 =>
            {
                started = true
            }
            Frame::StreamChunk { id, body } if started && id == key => {
                frames.receive(&body, tx, true).await?
            }
            _ => return Err("Direct stream interrupted".into()),
        }
        sequence = sequence.checked_add(1).ok_or("Stream sequence exhausted")?;
        send(&*channel, sequence, Frame::StreamCredit { id: key.clone() }).await?;
    }
}
