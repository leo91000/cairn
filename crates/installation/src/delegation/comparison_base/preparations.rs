//! Keep Git transfers resumable across the short lifetime of a relay or MCP
//! request. Only the original request or a freshly authorized replay can publish.
use super::{Base, prepare, resolve};
use crate::{
    authorization::Authorization,
    error::{Error, Result},
    service::Service,
};
use cairn_contracts::Project;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::oneshot;

tokio::task_local! {
    pub(crate) static PREPARATION_REQUEST: String;
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static TEST_WAIT: Duration;
}

pub(crate) enum Capture {
    Preview(String),
    Start(Box<Base>),
}

type Transfer = tokio::sync::Mutex<Option<oneshot::Receiver<Result<Capture>>>>;

#[derive(Default)]
pub(crate) struct Preparations {
    pending: Mutex<HashMap<String, Arc<Transfer>>>,
}

fn pending() -> Error {
    Error::unavailable(
        "Preparing the Git comparison. Repeat the identical operation with the same arguments to finish. No candidates have been submitted by this preparation.",
    )
}

impl Preparations {
    fn remove(&self, key: &str, transfer: &Arc<Transfer>) {
        let mut pending = self.pending.lock().unwrap();
        if pending
            .get(key)
            .is_some_and(|entry| Arc::ptr_eq(entry, transfer))
        {
            pending.remove(key);
        }
    }

    fn subscribe(
        self: &Arc<Self>,
        key: &str,
        work: impl Future<Output = Result<Capture>> + Send + 'static,
        shutdown: tokio_util::sync::CancellationToken,
    ) -> Result<Arc<Transfer>> {
        let mut entries = self.pending.lock().unwrap();
        if let Some(transfer) = entries.get(key) {
            return Ok(transfer.clone());
        }
        // Each unclaimed completed start can retain a single 128 MiB pack.
        if entries.len() >= 4 {
            return Err(Error::too_many_requests(
                "Comparison preparation is busy. Retry shortly.",
            ));
        }
        let (sender, receiver) = oneshot::channel();
        let transfer = Arc::new(tokio::sync::Mutex::new(Some(receiver)));
        entries.insert(key.to_owned(), transfer.clone());
        let registry = Arc::downgrade(self);
        let entry = Arc::downgrade(&transfer);
        let key = key.to_owned();
        tokio::spawn(async move {
            let result = tokio::select! {
                () = shutdown.cancelled() => return,
                outcome = tokio::time::timeout(Duration::from_secs(360), work) => {
                    outcome.unwrap_or_else(|_| Err(Error::timeout("Git comparison preparation timed out.")))
                }
            };
            if sender.send(result).is_ok() {
                tokio::select! {
                    () = shutdown.cancelled() => {}
                    () = tokio::time::sleep(Duration::from_secs(120)) => {}
                }
            }
            if let (Some(registry), Some(entry)) = (registry.upgrade(), entry.upgrade()) {
                registry.remove(&key, &entry);
            }
        });
        Ok(transfer)
    }
}

pub(crate) async fn capture(
    service: &Service,
    agent: &Value,
    project: &Project,
    authority: Authorization,
    expected: Option<&str>,
) -> Result<Capture> {
    let request = PREPARATION_REQUEST
        .try_with(|input| format!("{input}:{}:{}", project.revision, agent["revision"]));
    let (s, agent, project) = (service.clone(), agent.clone(), project.clone());
    let expected = expected.map(str::to_owned);
    let work = async move {
        if let Some(expected) = expected {
            prepare(&s, &agent, &project, authority, &expected)
                .await
                .map(Box::new)
                .map(Capture::Start)
        } else {
            resolve(&s, &agent, &project, authority)
                .await
                .map(Capture::Preview)
        }
    };

    let Ok(key) = request else {
        return work.await;
    };
    let registry = &service.comparison_preparations;
    let transfer = registry.subscribe(&key, work, service.shutdown.clone())?;
    let mut receiver = transfer.try_lock().map_err(|_| pending())?;
    let wait = Duration::from_secs(15);
    #[cfg(test)]
    let wait = TEST_WAIT.try_with(|wait| *wait).unwrap_or(wait);
    let result = tokio::time::timeout(wait, receiver.as_mut().ok_or_else(pending)?)
        .await
        .map_err(|_| pending())?;
    *receiver = None;
    registry.remove(&key, &transfer);
    let capture =
        result.map_err(|_| Error::unavailable("Git comparison preparation stopped."))??;
    if let Capture::Start(base) = &capture {
        base.authority.recheck().await?;
    }
    Ok(capture)
}
