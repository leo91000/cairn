use super::*;

pub(super) fn guest_data(plan: &Value, data: &Path) -> PathBuf {
    plan["guestDataRoot"]
        .as_str()
        .map_or_else(|| data.to_owned(), PathBuf::from)
}

/// A stable, controller-owned socket reconnects each request to the current
/// turn's broker. The destination can be rebound without a stale bind inode.
pub(super) async fn relay_unix(
    listener: tokio::net::UnixListener,
    target: PathBuf,
    stop: CancellationToken,
) {
    let _ = crate::microvm::listener::serve(
        || listener.accept(),
        |(mut client, _)| {
            let target = target.clone();
            let stop = stop.clone();
            async move {
                if let Ok(mut server) = tokio::net::UnixStream::connect(target).await {
                    tokio::select! {
                        () = stop.cancelled() => {},
                        _ = tokio::io::copy_bidirectional(&mut client,&mut server) => {},
                    }
                }
            }
        },
        32,
        stop.clone(),
    )
    .await;
}

pub(super) async fn relay(
    listener: tokio::net::TcpListener,
    channel: PathBuf,
    stop: CancellationToken,
) {
    let _ = crate::microvm::listener::serve(
        || listener.accept(),
        |(mut client, _)| {
            let channel = channel.clone();
            async move {
                if let Ok(mut server) = tokio::net::UnixStream::connect(channel).await {
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                }
            }
        },
        32,
        stop,
    )
    .await;
}
