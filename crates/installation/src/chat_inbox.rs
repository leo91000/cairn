//! Atomic publication and bounded reads of the chat inbox.
mod publication;

pub(crate) use publication::Publication;

use crate::error::{Error, Result};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, OnceLock},
};
use tokio::sync::Notify;

pub(crate) const ADAPTER_LIMIT: usize = 2_000_000;
// Transport reads allow headroom above the adapters’ 2 MB validation limit.
pub(crate) const TRANSPORT_LIMIT: usize = 16_000_000;

use crate::run_output::NATIVE_ATTEMPT_ENV;

// Stage outside chat-input (also exported separately) but on the same filesystem.
// The manager filters these run-root entries before inventory or transfer, even
// while an uncommitted steering claim is waiting for the database writer.
const STAGING_PREFIX: &str = ".cairn-pending-input-";

pub(crate) fn is_staged_input(relative: &Path) -> bool {
    relative
        .as_os_str()
        .as_encoded_bytes()
        .starts_with(STAGING_PREFIX.as_bytes())
        && relative.parent() == Some(Path::new(""))
}

pub(crate) async fn stage(run: &Path, bytes: Vec<u8>) -> Result<tempfile::NamedTempFile> {
    let run = run.to_owned();
    tokio::task::spawn_blocking(move || {
        use std::io::Write;

        let mut file = tempfile::Builder::new()
            .prefix(STAGING_PREFIX)
            .tempfile_in(&run)
            .map_err(Error::io_at("stage chat input", &run))?;
        file.write_all(&bytes)
            .map_err(|error| Error::io_at("write staged chat input", file.path())(error))?;
        file.as_file()
            .sync_all()
            .map_err(Error::io_at("sync staged chat input", file.path()))?;
        Ok(file)
    })
    .await
    .map_err(Error::internal)?
}

pub(crate) fn message_revision(bytes: Option<&[u8]>) -> String {
    use sha2::{Digest, Sha256};
    match bytes {
        Some(bytes) => hex::encode(Sha256::digest(bytes)),
        None => "missing".into(),
    }
}

#[derive(Default)]
struct Signal {
    file: OnceLock<String>,
    changed: Notify,
}

// A relayed HTTP/1.1 request occupies a channel. Even when all the nodes
// share one address, reserve half its channel budget for other operations.
pub(crate) const MAX_OBSERVERS: usize = cairn_protocol::MAX_NODE_CHANNELS_PER_ADDRESS / 2;

// One long poll per live inbox. Keep no history for idle or retired runs.
static OBSERVERS: LazyLock<Mutex<HashMap<PathBuf, Arc<Signal>>>> = LazyLock::new(Mutex::default);

pub(crate) struct Observer {
    target: PathBuf,
    signal: Arc<Signal>,
}

impl Observer {
    pub(crate) fn register(directory: &Path) -> Option<Self> {
        let target = directory.join("messages.json");
        let mut observers = OBSERVERS.lock().unwrap();
        if observers.len() >= MAX_OBSERVERS || observers.contains_key(&target) {
            return None;
        }
        let signal = Arc::new(Signal::default());
        observers.insert(target.clone(), signal.clone());
        Some(Self { target, signal })
    }

    #[cfg(test)]
    pub(crate) fn waiting(directory: &Path) -> bool {
        OBSERVERS
            .lock()
            .unwrap()
            .get(&directory.join("messages.json"))
            .is_some_and(|signal| signal.file.get().is_some())
    }

    pub(crate) async fn changed(&self, file: &str) {
        self.signal.file.get_or_init(|| file.to_owned());
        self.signal.changed.notified().await;
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        OBSERVERS.lock().unwrap().remove(&self.target);
    }
}

// Compute outside the steering claim transaction and only for an observed
// file. If registration races staging, unconditionally notify after rename.
pub(crate) fn staged_revision(target: &Path, bytes: &[u8]) -> Option<String> {
    let observed = OBSERVERS.lock().unwrap().contains_key(target);
    observed.then(|| message_revision(Some(bytes)))
}

pub(crate) fn published(target: &Path, revision: Option<&str>) {
    let signal = OBSERVERS.lock().unwrap().get(target).cloned();
    // Retain a permit even if publication races the initial read.
    if let Some(signal) = signal
        && (revision.is_none() || signal.file.get().map(String::as_str) != revision)
    {
        signal.changed.notify_one();
    }
}

pub(crate) async fn publish(run: &Path, target: &Path, bytes: Vec<u8>) -> Result<()> {
    // Cancellation while staging must not publish the file later.
    let revision = staged_revision(target, &bytes);
    let staged = stage(run, bytes).await?;
    let target = target.to_owned();
    tokio::task::spawn_blocking(move || {
        staged
            .persist(&target)
            .map_err(|error| Error::io_at("publish chat input", &target)(error.error))?;
        published(&target, revision.as_deref());
        Ok(())
    })
    .await
    .map_err(Error::internal)?
}

pub(crate) fn capacity_notice_name(attempt: &str) -> Result<String> {
    crate::validation::uuid(attempt)?;
    Ok(format!("disk-notice-{attempt}.json"))
}

pub(crate) fn recovery_name(attempt: &str) -> Result<String> {
    crate::validation::uuid(attempt)?;
    Ok(format!("disk-recovery-{attempt}.json"))
}

/// The inbox's messages alone, without the controller's notice lane.
pub(crate) async fn messages(directory: &Path, limit: usize) -> Result<Option<Vec<u8>>> {
    let Ok(file) = tokio::fs::File::open(directory.join("messages.json")).await else {
        return Ok(None);
    };
    match crate::process::read_bounded(file, limit).await {
        Ok(bytes) => Ok(Some(bytes)),
        // read_bounded reports overflow as 502; adapt its executable-output error
        // to the inbox protocol. Other errors are I/O failures, ignored as before.
        Err(error) if error.status == 502 => Err(Error::bad("Chat inbox is too large.")),
        Err(_) => Ok(None),
    }
}

/// Whether an inbox message may join the running turn of `plan`. A plan request never
/// joins a turn that can change files: it stays queued for its own plan turn, even when
/// it was written to the inbox for an earlier turn. Other messages join any turn, which
/// keeps its own restrictions.
pub(crate) fn joins_turn(message: &serde_json::Value, plan: &serde_json::Value) -> bool {
    (message["plan"] != true || plan["planning"] == true)
        && message
            .get("inboxTurn")
            .is_none_or(|turn| turn.is_string() && *turn == plan["execution"]["messageId"])
}

/// What an inbox message asks of the running turn.
pub(crate) enum MessageKind<'a> {
    SideQuestion(&'a serde_json::Value),
    /// Withdraws the side question with this ID.
    SideWithdrawal(&'a str),
    /// Withdraws a question the agent asked; the turn has nothing to receive.
    QuestionWithdrawal,
    Input,
}

impl<'a> MessageKind<'a> {
    pub(crate) fn of(message: &'a serde_json::Value) -> Self {
        if message["sideQuestionCancelled"] == true {
            Self::SideWithdrawal(crate::validation::text(message, "sideQuestionId"))
        } else if message["sideQuestion"].is_object() {
            Self::SideQuestion(&message["sideQuestion"])
        } else if message["questionCancelled"] == true {
            Self::QuestionWithdrawal
        } else {
            Self::Input
        }
    }
}

/// The messages an adapter polls during its turn. An inbox that is absent or is not a
/// list of messages holds none.
pub(crate) async fn poll(directory: &Path) -> Result<Vec<serde_json::Value>> {
    Ok(read(directory, ADAPTER_LIMIT)
        .await?
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default())
}

/// The controller owns a separate notice lane. Replacing user steering cannot
/// lose a disk warning, and a warning never creates a user message or authority.
pub(crate) async fn read(directory: &Path, limit: usize) -> Result<Option<Vec<u8>>> {
    let attempt = std::env::var(NATIVE_ATTEMPT_ENV).ok();
    read_at_attempt(directory, limit, attempt.as_deref()).await
}

async fn read_at_attempt(
    directory: &Path,
    limit: usize,
    attempt: Option<&str>,
) -> Result<Option<Vec<u8>>> {
    let original = messages(directory, limit).await?;
    Ok(with_notices(directory, limit, attempt, original.as_deref())
        .await?
        .or(original))
}

/// Return the augmented input only when there are notices to include.
pub(crate) async fn with_notices(
    directory: &Path,
    limit: usize,
    attempt: Option<&str>,
    original: Option<&[u8]>,
) -> Result<Option<Vec<u8>>> {
    let capacity_path = match attempt {
        Some(id) => capacity_notice_name(id)
            .ok()
            .map(|name| directory.join(name)),
        None => Some(directory.join("disk-notice.json")),
    };
    let current_notice = match capacity_path {
        Some(path) => notice_json(&path).await.filter(valid_notice),
        None => None,
    };
    let mut recovery = Vec::new();
    if let Some(name) = attempt.and_then(|id| recovery_name(id).ok())
        && let Some(serde_json::Value::Array(reports)) = notice_json(&directory.join(name)).await
    {
        recovery.extend(reports.into_iter().filter(valid_notice));
    }
    if current_notice.is_none() && recovery.is_empty() {
        return Ok(None);
    }
    let mut inbox: Vec<serde_json::Value> = match original {
        Some(bytes) => match serde_json::from_slice(bytes) {
            Ok(messages) => messages,
            Err(_) => return Ok(None),
        },
        None => Vec::new(),
    };
    let mut remaining = limit.saturating_sub(serde_json::to_vec(&inbox)?.len());
    let mut admitted = Vec::new();
    for notice in recovery.into_iter().rev().chain(current_notice) {
        let separator = usize::from(!inbox.is_empty() || !admitted.is_empty());
        let bytes = serde_json::to_vec(&notice)?.len() + separator;
        if bytes <= remaining {
            admitted.push(notice);
            remaining -= bytes;
        }
    }
    if admitted.is_empty() {
        return Ok(None);
    }
    inbox.extend(admitted.into_iter().rev());
    Ok(Some(serde_json::to_vec(&inbox)?))
}

async fn notice_json(path: &Path) -> Option<serde_json::Value> {
    let file = tokio::fs::File::open(path).await.ok()?;
    let bytes = crate::process::read_bounded(file, 16384).await.ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn valid_notice(notice: &serde_json::Value) -> bool {
    notice["operationalNotice"] == true && notice["id"].is_string() && notice["text"].is_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_steering_cannot_join_a_later_provider_turn() {
        let old_entry = serde_json::json!({"id": "steering", "inboxTurn": "first"});
        let active = serde_json::json!({"execution": {"messageId": "first"}});
        let next = serde_json::json!({"execution": {"messageId": "second"}});
        assert!(joins_turn(&old_entry, &active));
        assert!(!joins_turn(&old_entry, &next));
        assert!(joins_turn(
            &serde_json::json!({"operationalNotice": true}),
            &next
        ));
    }

    #[tokio::test]
    async fn recovery_notice_is_independent_of_capacity_advice_and_scoped_to_its_attempt() {
        let root = tempfile::tempdir().unwrap();
        let attempt = crate::config::id();
        let capacity =
            serde_json::json!({"id":"capacity","operationalNotice":true,"text":"Capacity advice"});
        let legacy =
            serde_json::json!({"id":"legacy","operationalNotice":true,"text":"Legacy advice"});
        let recovery =
            serde_json::json!({"id":"recovery","operationalNotice":true,"text":"Quota verified"});
        let later = serde_json::json!({"id":"later","operationalNotice":true,"text":"Pool full"});
        tokio::fs::write(
            root.path().join(capacity_notice_name(&attempt).unwrap()),
            capacity.to_string(),
        )
        .await
        .unwrap();
        tokio::fs::write(root.path().join("disk-notice.json"), legacy.to_string())
            .await
            .unwrap();
        tokio::fs::write(
            root.path().join(recovery_name(&attempt).unwrap()),
            serde_json::json!([recovery, later]).to_string(),
        )
        .await
        .unwrap();

        let bytes = read_at_attempt(root.path(), ADAPTER_LIMIT, Some(&attempt))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Vec<serde_json::Value>>(&bytes).unwrap(),
            [capacity, recovery, later.clone()]
        );
        let later_only = serde_json::to_vec(&[later]).unwrap();
        let bytes = read_at_attempt(root.path(), later_only.len(), Some(&attempt))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(bytes, later_only);

        let replacement = crate::config::id();
        assert!(
            read_at_attempt(root.path(), ADAPTER_LIMIT, Some(&replacement))
                .await
                .unwrap()
                .is_none()
        );

        let unscoped = read_at_attempt(root.path(), ADAPTER_LIMIT, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Vec<serde_json::Value>>(&unscoped).unwrap(),
            [legacy]
        );
    }

    #[tokio::test]
    async fn operational_notices_survive_steering_replacement_without_becoming_user_messages() {
        let root = tempfile::tempdir().unwrap();
        let attempt = crate::config::id();
        let notice = serde_json::json!({ "id": "notice", "operationalNotice": true, "text": "Disk pressure" });
        tokio::fs::write(
            root.path().join(capacity_notice_name(&attempt).unwrap()),
            notice.to_string(),
        )
        .await
        .unwrap();
        for messages in ["[]", "[{\"id\":\"user\",\"text\":\"Continue\"}]"] {
            tokio::fs::write(root.path().join("messages.json"), messages)
                .await
                .unwrap();
            let bytes = read_at_attempt(root.path(), ADAPTER_LIMIT, Some(&attempt))
                .await
                .unwrap()
                .unwrap();
            let inbox: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(inbox.last(), Some(&notice));
            assert_eq!(
                tokio::fs::read(root.path().join("messages.json"))
                    .await
                    .unwrap(),
                messages.as_bytes()
            );
        }
    }

    #[tokio::test]
    async fn missing_and_unreadable_inboxes_remain_absent() {
        let root = tempfile::tempdir().unwrap();
        assert!(read(root.path(), ADAPTER_LIMIT).await.unwrap().is_none());
        tokio::fs::create_dir(root.path().join("messages.json"))
            .await
            .unwrap();
        assert!(read(root.path(), ADAPTER_LIMIT).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn reads_exact_limit_and_rejects_one_more_byte() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("messages.json");
        for limit in [ADAPTER_LIMIT, TRANSPORT_LIMIT] {
            let bytes = vec![b' '; limit];
            tokio::fs::write(&path, &bytes).await.unwrap();
            assert_eq!(read(root.path(), limit).await.unwrap().unwrap(), bytes);
            tokio::fs::write(&path, vec![b' '; limit + 1])
                .await
                .unwrap();
            let error = read(root.path(), limit).await.unwrap_err();
            assert_eq!(error.status, 400);
            assert_eq!(error.message, "Chat inbox is too large.");
        }
    }
}
