//! Delete whole deliverables by immutable latest version ID. A stale selection
//! cannot delete a new revision or a later publication reusing the same key.
use super::{MAX_VERSIONS, Service, id, uuid};
use crate::{
    error::{Error, Result, required},
    skills::lifecycle::Authority,
    store::Db,
};
use cairn_contracts::{DeleteChatArtifactsInput, DeleteChatArtifactsOutput};
use std::collections::{HashMap, HashSet};

const PENDING: &str = "artifact-cleanup:";

pub(crate) async fn delete(
    s: &Service,
    input: DeleteChatArtifactsInput,
    authority: Authority,
) -> Result<DeleteChatArtifactsOutput> {
    let count = input.latest_artifact_ids.len();
    let selected: HashSet<_> = input
        .latest_artifact_ids
        .iter()
        .map(ToString::to_string)
        .collect();
    if !(1..=MAX_VERSIONS).contains(&count) || selected.len() != count {
        return Err(Error::bad("Select between 1 and 500 distinct files."));
    }

    let chat = input.chat_id.to_string();
    let guard = s.artifacts.commit.lock().await;
    authority.recheck(s).await?;
    let (result, key, versions) = s
        .store
        .transaction(move |db| {
            authority.authorize(db)?;
            crate::conversation_lifecycle::require_active_run(db, &chat)?;
            required(db.conversation(&chat)?, "Chat not found")?;
            remove(db, &chat, &selected)
        })
        .await?;
    drop(guard);

    if let Err(error) = cleanup(s, key, versions).await {
        tracing::warn!(%error, "artifact cleanup deferred");
        return Err(Error::unavailable(
            "Files deleted and links revoked. Storage cleanup is pending and will retry automatically.",
        ));
    }
    Ok(result)
}

fn remove(
    db: &Db<'_>,
    chat: &str,
    selected: &HashSet<String>,
) -> Result<(DeleteChatArtifactsOutput, String, Vec<String>)> {
    let items = db.artifacts(Some(chat))?;
    let mut latest = HashMap::new();
    for item in &items {
        let version = latest.entry(&item.key).or_insert(item);
        if item.version > version.version {
            *version = item;
        }
    }
    latest.retain(|_, item| selected.contains(&item.id));
    if latest.len() != selected.len() {
        return Err(Error::conflict(
            "Files changed. Refresh the list before deleting.",
        ));
    }

    let mut versions = Vec::new();
    let mut deleted_bytes = 0;
    for item in &items {
        if latest.contains_key(&item.key) {
            uuid(&item.id)?;
            versions.push(item.id.clone());
            deleted_bytes += item.size;
        }
    }

    // Foreign keys cascade to all versions and public tokens. Commit a durable
    // cleanup record with the deletion before touching any filesystem entry.
    let mut delete =
        db.0.prepare_cached("DELETE FROM artifacts WHERE chat_id=? AND key=?")?;
    for key in latest.keys() {
        delete.execute([chat, key.as_str()])?;
    }
    let key = format!("{PENDING}{}", id());
    db.set_as(&key, &versions, None)?;
    let result = DeleteChatArtifactsOutput {
        deleted_artifacts: latest.len() as u32,
        deleted_versions: versions.len() as u32,
        deleted_bytes,
    };
    Ok((result, key, versions))
}

async fn cleanup(s: &Service, key: String, versions: Vec<String>) -> Result<()> {
    let directory = s.config.data_dir.join("artifacts");
    tokio::task::spawn_blocking(move || -> Result<()> {
        let mut failure = None;
        for version in versions {
            uuid(&version)?;
            for name in [format!("{version}.jpg"), version] {
                match std::fs::remove_file(directory.join(name)) {
                    Ok(()) => (),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(e) => failure = Some(e),
                }
            }
        }
        if directory.try_exists()? {
            crate::platform::fs::sync_directory(directory)?;
        }
        failure.map_or(Ok(()), |error| Err(error.into()))
    })
    .await
    .map_err(Error::internal)??;
    s.store.delete(&key).await
}

pub(crate) async fn recover(s: &Service) -> Result<()> {
    let pending = s.store.keys_as::<Vec<String>>(PENDING).await?;
    for (key, versions) in pending {
        if let Err(error) = cleanup(s, key, versions).await {
            tracing::warn!(%error, "artifact cleanup failed");
        }
    }
    Ok(())
}
