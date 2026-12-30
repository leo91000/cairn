//! The VM-local MCP origin. A guest loopback port is relayed over vsock to the
//! run's MCP channel on the host, so agents never need the manager's network.
#[cfg(unix)]
use super::listener;
use super::wire;
#[cfg(unix)]
use std::{os::fd::AsRawFd, path::PathBuf};
#[cfg(unix)]
use tokio::{net::UnixListener, task::JoinHandle};
#[cfg(unix)]
use tokio_util::sync::CancellationToken;

/// The guest loopback port, and the host vsock port it is relayed to.
pub const PORT: u32 = wire::PORT + 2;
/// The origin of run-scoped MCP for an agent inside a VM.
pub const ORIGIN: &str = "http://127.0.0.1:5202";
/// The run channel's socket in the run home, served during an attempt by the
/// manager or by the node connector that executes it.
pub const SOCKET: &str = "cairn-mcp.sock";
/// Concurrent MCP connections of one VM. Tool calls can last as long as their
/// attempt, so connections are bounded in number rather than in duration.
pub(crate) const CONNECTIONS: usize = 32;

/// The chat plan fields where coding agents carry MCP server URLs.
pub(crate) const MCP_FIELDS: [&str; 6] = [
    "codexConfig",
    "claudeMcps",
    "opencodeConfig",
    "antigravityMcp",
    "acpMcp",
    "args",
];

/// Rewrite only the MCP configuration. Other chat fields can contain user text.
pub(crate) fn replace_chat_origin(chat: &mut serde_json::Value, origin: &str) {
    for field in MCP_FIELDS {
        if let Some(value) = chat.get_mut(field) {
            replace_origin(value, origin);
        }
    }
}

/// Point every MCP URL in a plan value at another origin.
pub(crate) fn replace_origin(value: &mut serde_json::Value, origin: &str) {
    match value {
        serde_json::Value::String(text) => *text = text.replace(ORIGIN, origin),
        serde_json::Value::Array(values) => values
            .iter_mut()
            .for_each(|value| replace_origin(value, origin)),
        serde_json::Value::Object(values) => values
            .values_mut()
            .for_each(|value| replace_origin(value, origin)),
        _ => {}
    }
}

/// Guest side: relays loopback connections to the host for the VM's lifetime.
#[cfg(unix)]
pub(super) async fn serve_guest(stop: CancellationToken) {
    use tokio_vsock::{VsockAddr, VsockStream};

    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", PORT as u16)).await {
        Ok(listener) => listener,
        Err(error) => {
            tracing::warn!(%error, "Guest MCP listener is unavailable");
            return;
        }
    };
    let result = listener::serve(
        || listener.accept(),
        |(mut agent, _)| async move {
            if let Ok(mut host) = VsockStream::connect(VsockAddr::new(2, PORT)).await {
                let _ = tokio::io::copy_bidirectional(&mut agent, &mut host).await;
            }
        },
        CONNECTIONS,
        stop,
    )
    .await;
    if let Err(error) = result {
        tracing::warn!(%error, "Guest MCP listener stopped");
    }
}

/// Host side: relays an attempt's guest connections to its run channel. A run
/// without a channel gets its connections closed.
#[cfg(unix)]
pub(super) fn relay(
    listener: UnixListener,
    channel: Option<PathBuf>,
    stop: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let result = listener::serve(
            || listener.accept(),
            |(mut guest, _)| {
                let channel = channel.clone();
                async move {
                    let Some(channel) = channel else {
                        return;
                    };
                    if let Ok(mut run) = tokio::net::UnixStream::connect(channel).await {
                        let _ = tokio::io::copy_bidirectional(&mut guest, &mut run).await;
                    }
                }
            },
            CONNECTIONS,
            stop,
        )
        .await;

        // A concurrently forked child can retain the listener until exec.
        // Shut down the socket itself before completing, so dropping only our
        // descriptor cannot leave an ended attempt accepting connections.
        // SAFETY: the listener owns this descriptor throughout the syscall;
        // shutdown does not close it or transfer ownership.
        if unsafe { libc::shutdown(listener.as_raw_fd(), libc::SHUT_RDWR) } != 0 {
            let error = std::io::Error::last_os_error();
            tracing::warn!(%error, "VM MCP listener shutdown failed");
        }

        if let Err(error) = result {
            tracing::warn!(%error, "VM MCP relay stopped");
        }
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn the_agent_origin_is_the_relayed_guest_port() {
        assert_eq!(ORIGIN, format!("http://127.0.0.1:{PORT}"));
    }

    #[tokio::test]
    async fn guest_connections_reach_only_the_run_channel_until_the_attempt_ends() {
        let directory = tempfile::tempdir().unwrap();
        let guest = directory.path().join("v.sock_5202");
        let channel = directory.path().join(SOCKET);
        let run = UnixListener::bind(&channel).unwrap();
        let stop = CancellationToken::new();
        let relay = relay(
            UnixListener::bind(&guest).unwrap(),
            Some(channel),
            stop.clone(),
        );
        let answered = tokio::spawn(async move {
            let (mut stream, _) = run.accept().await.unwrap();
            let mut request = [0; 4];
            stream.read_exact(&mut request).await.unwrap();
            stream.write_all(b"pong").await.unwrap();
            request
        });

        let mut agent = tokio::net::UnixStream::connect(&guest).await.unwrap();
        agent.write_all(b"ping").await.unwrap();
        let mut reply = [0; 4];
        agent.read_exact(&mut reply).await.unwrap();

        assert_eq!(&answered.await.unwrap(), b"ping");
        assert_eq!(&reply, b"pong");
        stop.cancel();
        relay.await.unwrap();
        assert!(tokio::net::UnixStream::connect(&guest).await.is_err());
    }

    #[tokio::test]
    async fn a_run_without_a_channel_closes_guest_connections() {
        let directory = tempfile::tempdir().unwrap();
        let guest = directory.path().join("v.sock_5202");
        let stop = CancellationToken::new();
        let relay = relay(UnixListener::bind(&guest).unwrap(), None, stop.clone());

        let mut agent = tokio::net::UnixStream::connect(&guest).await.unwrap();
        let mut reply = Vec::new();
        agent.read_to_end(&mut reply).await.unwrap();

        assert!(reply.is_empty());
        stop.cancel();
        relay.await.unwrap();
    }

    #[tokio::test]
    async fn stopping_a_relay_disables_inherited_listener_descriptors() {
        let directory = tempfile::tempdir().unwrap();
        let guest = directory.path().join("v.sock_5202");
        let listener = std::os::unix::net::UnixListener::bind(&guest).unwrap();
        listener.set_nonblocking(true).unwrap();
        // A concurrently forked child retains this descriptor until exec,
        // even though the socket has close-on-exec set.
        let inherited = listener.try_clone().unwrap();
        let stop = CancellationToken::new();
        let relay = relay(
            UnixListener::from_std(listener).unwrap(),
            None,
            stop.clone(),
        );

        stop.cancel();
        relay.await.unwrap();

        assert!(tokio::net::UnixStream::connect(&guest).await.is_err());
        drop(inherited);
    }

    #[tokio::test]
    async fn stopping_a_relay_preserves_a_rebound_socket() {
        let directory = tempfile::tempdir().unwrap();
        let guest = directory.path().join("v.sock_5202");
        let stop = CancellationToken::new();
        let relay = relay(UnixListener::bind(&guest).unwrap(), None, stop.clone());
        std::fs::remove_file(&guest).unwrap();
        let resumed = UnixListener::bind(&guest).unwrap();

        stop.cancel();
        relay.await.unwrap();

        let agent = tokio::net::UnixStream::connect(&guest).await.unwrap();
        let _ = resumed.accept().await.unwrap();
        drop(agent);
    }
}
