//! Isolated, subscription-backed Codex work that yields to foreground executions.
//! Callers own prompts and results; this module owns credentials and lease cleanup.
use crate::{
    accounts::{broker, codex::Client},
    config::id,
    error::{Error, Result},
    provider::Provider,
    rpc::{Incoming, Session},
    service::Service,
    validation::text,
};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::path::Path;
use tokio_util::sync::CancellationToken;

pub const STOPPED: &str = "Background Codex execution stopped.";
pub const YIELDED: &str = "Background Codex execution yielded to foreground work.";

pub const UNAVAILABLE: &str =
    "No Codex account is available. Check Connections and its usage limits, then try again.";

pub async fn should_yield(s: &Service) -> Result<bool> {
    s.store
        .read(|db| {
            Ok(db.kv("deployment-lease")?.is_some()
                || db.0.query_row(
                    "SELECT EXISTS(SELECT 1 FROM conversation_executions WHERE status='queued'
             AND provider='codex')",
                    [],
                    |row| row.get::<_, bool>(0),
                )?)
        })
        .await
}

async fn yield_requested(s: &Service) -> Result<()> {
    // Subscribe before reading so a queued conversation cannot be missed between them.
    let mut changes = s.store.subscribe();
    loop {
        if should_yield(s).await? {
            return Ok(());
        }
        changes
            .changed()
            .await
            .map_err(|_| Error::unavailable(STOPPED))?;
    }
}

pub async fn run<T>(
    s: &Service,
    model: &str,
    stop: &CancellationToken,
    operation: impl for<'a> FnOnce(&'a mut Session, &'a Path) -> BoxFuture<'a, Result<T>>,
) -> Result<T> {
    run_authorized(
        s,
        model,
        stop,
        crate::authorization::Authorization::default(),
        operation,
    )
    .await
}

pub(crate) async fn run_authorized<T>(
    s: &Service,
    model: &str,
    stop: &CancellationToken,
    authorize: crate::authorization::Authorization,
    operation: impl for<'a> FnOnce(&'a mut Session, &'a Path) -> BoxFuture<'a, Result<T>>,
) -> Result<T> {
    authorize.recheck().await?;
    if model.is_empty() {
        return Err(Error::bad(
            "Background Codex work requires an explicit model.",
        ));
    }
    if stop.is_cancelled() || s.shutdown.is_cancelled() {
        return Err(Error::unavailable(STOPPED));
    }
    if should_yield(s).await? {
        return Err(Error::unavailable(YIELDED));
    }
    let lease_id = id();
    // Acquisition and cleanup must complete even when cancellation arrives: dropping
    // acquisition midway could leave a newly registered lease without an owner.
    let mut lease = s
        .accounts
        .acquire(s, &lease_id, Provider::Codex, model)
        .await
        .map_err(|_| Error::unavailable(UNAVAILABLE))?
        .ok_or_else(|| Error::unavailable(UNAVAILABLE))?;
    let result = async {
        authorize.recheck().await?;
        if stop.is_cancelled() || s.shutdown.is_cancelled() {
            return Err(Error::unavailable(STOPPED));
        }
        let directory = tempfile::Builder::new()
            .prefix("cairn-codex-background-")
            .tempdir()?;
        let home = directory.path().join("codex");
        let cwd = directory.path().join("work");
        crate::skills::private_dir(&cwd).await?;
        authorize.recheck().await?;
        s.accounts.relocate(s, &mut lease, &home).await?;
        authorize.recheck().await?;
        let _broker = broker::serve(s, &lease).await?;
        let mut config = s.config.clone();
        config.home = directory.path().to_owned();
        authorize.recheck().await?;

        // A foreground request can arrive while initialize is still waiting for Codex.
        // Keep the same subscription through startup, authentication and the operation.
        let interrupted = async {
            tokio::select! {
                biased;
                () = stop.cancelled() => Error::unavailable(STOPPED),
                () = s.shutdown.cancelled() => Error::unavailable(STOPPED),
                () = authorize.cancelled() => Error::forbidden("The accepted job was cancelled."),
                requested = yield_requested(s) => match requested {
                    Ok(()) => Error::unavailable(YIELDED),
                    Err(error) => error,
                },
            }
        };
        tokio::pin!(interrupted);

        let mut session = {
            let cancel = CancellationToken::new();
            let startup = Session::codex_until(&config, &home, &[], Some(&cwd), &cancel);
            tokio::pin!(startup);
            tokio::select! {
                biased;
                result = &mut startup => result?,
                error = &mut interrupted => {
                    // Drain startup before returning the lease, even if initialization
                    // won the race with cancellation and handed us a live session.
                    cancel.cancel();
                    if let Ok(session) = startup.await {
                        session.close().await;
                    }
                    return Err(error);
                }
            }
        };

        let authenticated = async {
            authorize.recheck().await?;
            let mut auth = Client::from_socket(home.join(broker::SOCKET))
                .ok_or_else(|| Error::unavailable("Missing background authentication."))?;
            auth.login(&mut session).await?;
            session.auth = Some(auth);
            authorize.recheck().await?;
            operation(&mut session, &cwd).await
        };
        let result = tokio::select! {
            biased;
            error = &mut interrupted => Err(error),
            result = authenticated => result,
        };
        session.close().await;
        result
    }
    .await;
    let released = s.accounts.release(s, &lease).await;
    let run = s.config.data_dir.join("runs").join(&lease_id);
    if let Err(error) = crate::accounts::remove_directory(&run).await {
        tracing::warn!(%error, "could not remove background Codex files");
    }
    released.and(result)
}

/// Read a turn without losing notifications that precede its acknowledgement.
/// The caller returns Some(result) once its requested output is complete.
pub async fn turn<T>(
    session: &mut Session,
    params: Value,
    mut receive: impl FnMut(&Incoming) -> Result<Option<T>>,
) -> Result<T> {
    let thread_id = text(&params, "threadId").to_owned();
    if thread_id.is_empty() {
        return Err(Error::bad("Missing background thread."));
    }
    let rpc = session.rpc.clone();
    let request = rpc.request("turn/start", params);
    tokio::pin!(request);
    let mut acknowledged = false;
    loop {
        let incoming = tokio::select! {
            result = &mut request, if !acknowledged => {
                result?;
                acknowledged = true;
                continue;
            }
            incoming = session.incoming.recv() => incoming,
        };
        let incoming = incoming.ok_or_else(|| Error::bad("Background session disconnected."))?;
        if session.handle_auth(&incoming).await? {
            continue;
        }
        if let Some(id) = incoming.id {
            rpc.reject(id).await?;
            continue;
        }
        if incoming.params["threadId"] != thread_id.as_str() {
            continue;
        }
        if let Some(result) = receive(&incoming)? {
            return Ok(result);
        }
        if incoming.method == "turn/completed" {
            return Err(Error::bad("Codex finished without the requested output."));
        }
    }
}
