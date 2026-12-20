//! Durable run deliverables. Publishing succeeds only after bytes and metadata are committed.
use cairn_contracts::EventKind;

pub(crate) mod deletion;
pub mod file;
pub mod sharing;
pub mod sql;

use cairn_contracts::Deliverable;

use crate::{
    config::{id, now},
    error::{Error, Result, required},
    service::Service,
    validation::{text, uuid},
};
use axum::{
    Json,
    body::Body,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

/// Per-conversation limits across all published versions.
const MAX_VERSIONS: usize = 500;
const MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Leading bytes kept to classify the file and excerpt text.
const SAMPLE_BYTES: usize = 8192;
/// Snapshot length independent of HTTP framing on remote node exports.
pub(crate) const EXPORT_SIZE_HEADER: &str = "x-cairn-artifact-size";
const TRANSFER_INTERRUPTED: &str = "Artifact transfer was interrupted. Retry publication.";

pub struct Artifacts {
    transfers: tokio::sync::Semaphore,
    pub(crate) commit: tokio::sync::Mutex<()>,
}

impl Default for Artifacts {
    fn default() -> Self {
        Self {
            transfers: tokio::sync::Semaphore::new(2),
            commit: tokio::sync::Mutex::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PreviewStatus {
    Pending,
    Ready,
    None,
    Unavailable,
}

impl PreviewStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ready => "ready",
            Self::None => "none",
            Self::Unavailable => "unavailable",
        }
    }
}

pub fn tool() -> Value {
    json!({
        "name": "publish_artifact",
        "description": "Publish a finished file for the user to view and download, including after this VM stops. Use for requested screenshots, videos, audio, documents and other deliverables. Files must be in the current run workspace or /tmp; max 512 MB. Use the same key for revisions of one deliverable. Wait for success before telling the user it is available. Publish each file separately; matching group values form a gallery. For images and videos paste the returned inlineMarkdown (![description](artifact:<id>)) into this conversation. Never embed GitHub user-attachments or private URLs. Returns a durable private URL and, when visibility is public, a publicUrl readable by anyone with the link. Files are private by default; only set visibility to public when the user requests public sharing. Each new version is private unless explicitly public. Never publish credentials or unrelated private files.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "visibility": { "type": "string", "enum": ["private", "public"] },
                "path": { "type": "string" },
                "title": { "type": "string", "maxLength": 160 },
                "key": { "type": "string", "maxLength": 160 },
                "group": { "type": "string", "maxLength": 160 },
            },
            "required": ["path", "title", "key"],
            "additionalProperties": false,
        },
    })
}

fn bounded<'a>(value: &'a Value, key: &str, limit: usize) -> Result<&'a str> {
    let s = text(value, key).trim();
    if s.is_empty() || s.len() > limit {
        return Err(Error::bad(format!("Invalid {key}.")));
    }
    Ok(s)
}

/// Validated `publish_artifact` arguments.
struct Publication<'a> {
    path: &'a str,
    title: &'a str,
    key: &'a str,
    group: &'a str,
    visibility: Option<&'a str>,
}

impl<'a> Publication<'a> {
    fn parse(args: &'a Value, visibility: Option<&'a str>) -> Result<Self> {
        let publication = Self {
            path: bounded(args, "path", 4096)?,
            title: bounded(args, "title", 160)?,
            key: bounded(args, "key", 160)?,
            group: text(args, "group"),
            visibility,
        };
        if publication.group.len() > 160 {
            return Err(Error::bad("Group is too long."));
        }
        Ok(publication)
    }

    /// A retry of an already committed publication from the same turn.
    fn repeats(&self, existing: &Deliverable, digest: &str, message_id: Option<&str>) -> bool {
        existing.key == self.key
            && existing.digest.as_deref() == Some(digest)
            && existing.title == self.title
            && existing.group == self.group
            && existing.message_id.as_deref() == message_id
    }
}

/// A file received from the VM into a private temporary file.
struct Download {
    file: tempfile::NamedTempFile,
    size: u64,
    digest: String,
    sample: Vec<u8>,
}

async fn receive(
    response: reqwest::Response,
    directory: &Path,
    maximum: u64,
    limit_message: &str,
) -> Result<Download> {
    let snapshot_size = response
        .headers()
        .get(EXPORT_SIZE_HEADER)
        .map(|value| {
            value
                .to_str()
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .ok_or_else(|| Error::bad("Invalid artifact snapshot size header."))
        })
        .transpose()?;

    let framing_size = response.content_length();
    if let (Some(snapshot), Some(framing)) = (snapshot_size, framing_size)
        && snapshot != framing
    {
        return Err(Error::bad("Artifact size headers disagree."));
    }

    let expected = snapshot_size.or(framing_size).ok_or_else(|| {
        Error::bad("Artifact size is unknown. The export must declare its snapshot size.")
    })?;
    if expected > maximum {
        return Err(Error::too_large(limit_message));
    }

    crate::skills::private_dir(directory).await?;
    let temporary = tempfile::NamedTempFile::new_in(directory)?;
    let mut output = tokio::fs::File::from_std(temporary.reopen()?);
    let mut stream = response.bytes_stream();
    let mut digest = Sha256::new();
    let mut size = 0u64;
    let mut sample = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| Error::unavailable(TRANSFER_INTERRUPTED))?;
        size += chunk.len() as u64;
        if size > maximum {
            return Err(Error::too_large(limit_message));
        }
        if size > expected {
            return Err(Error::bad(
                "Artifact changed during transfer. Finish writing it before publishing.",
            ));
        }
        let remaining = SAMPLE_BYTES.saturating_sub(sample.len());
        sample.extend_from_slice(&chunk[..remaining.min(chunk.len())]);
        digest.update(&chunk);
        output.write_all(&chunk).await?;
    }
    if size != expected {
        return Err(Error::unavailable(
            "Artifact transfer was incomplete. Retry publication.",
        ));
    }
    output.sync_all().await?;
    Ok(Download {
        file: temporary,
        size,
        digest: hex::encode(digest.finalize()),
        sample,
    })
}

pub(crate) fn over_limit(existing: &[Deliverable], size: u64) -> bool {
    let stored: u64 = existing.iter().map(|v| v.size).sum();
    existing.len() >= MAX_VERSIONS || stored + size > MAX_TOTAL_BYTES
}

pub(crate) fn next_version(existing: &[Deliverable], key: &str) -> u64 {
    existing
        .iter()
        .filter(|v| v.key == key)
        .map(|v| v.version)
        .max()
        .unwrap_or(0)
        + 1
}

fn preview_status(kind: &str, media_type: &str) -> PreviewStatus {
    // Vector images are displayed directly; they are never handed to a rasterizer.
    if media_type != "image/svg+xml" && ["image", "video", "audio", "pdf"].contains(&kind) {
        PreviewStatus::Pending
    } else {
        PreviewStatus::None
    }
}

pub(crate) fn excerpt(kind: &str, sample: &[u8]) -> Option<String> {
    ["markdown", "code"]
        .contains(&kind)
        .then(|| String::from_utf8_lossy(sample).chars().take(400).collect())
}

impl Artifacts {
    pub async fn publish(&self, s: &Service, bearer: &str, args: &Value) -> Result<Value> {
        let visibility = match args.get("visibility") {
            Some(_) => Some(sharing::visibility(args)?),
            None => None,
        };
        let _permit = self.transfers.acquire().await.map_err(Error::internal)?;
        let run = crate::project_workspaces::authorize(s, bearer).await?;
        let publication = Publication::parse(args, visibility)?;
        let run_id = text(&run, "chatId");
        let checkpoint = required(
            s.store.checkpoint_boundary(run_id).await?,
            "Workspace is not ready",
        )?;
        let attempt = text(&checkpoint, "runnerId");
        uuid(attempt)?;
        let response = export(s, run_id, attempt, publication.path).await?;
        let directory = s.config.data_dir.join("artifacts");
        let download = receive(
            response,
            &directory,
            file::MAX_FILE,
            "Artifact exceeds the 512 MiB file limit.",
        )
        .await?;
        // Recheck cancellation and permissions after the potentially long transfer.
        let current = crate::project_workspaces::authorize(s, bearer).await?;
        let current_checkpoint = s
            .store
            .checkpoint_boundary(run_id)
            .await?
            .unwrap_or_default();
        let message_id = crate::waits::execution_id(&run);
        if current_checkpoint["runnerId"] != checkpoint["runnerId"]
            || crate::waits::execution_id(&current) != message_id
        {
            return Err(Error::conflict(
                "The active turn changed. Publish again from the current turn.",
            ));
        }
        let _commit = self.commit.lock().await;
        let existing = s.store.artifacts(Some(run_id)).await?;
        let repeated = existing
            .iter()
            .find(|v| publication.repeats(v, &download.digest, message_id.as_str()));
        if let Some(item) = repeated {
            return match publication.visibility {
                Some(value) => sharing::set(s, run_id, &item.id, value, Some(bearer)).await,
                None => Ok(serde_json::to_value(item)?),
            };
        }
        if over_limit(&existing, download.size) {
            return Err(Error::too_large(
                "This conversation has reached its artifact limit (2 GB or 500 versions).",
            ));
        }
        let name = Path::new(publication.path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("download");
        let (kind, media_type) = file::classify(name, &download.sample);
        let artifact_id = id();
        let record = Deliverable {
            id: artifact_id.clone(),
            chat_id: run_id.to_owned(),
            message_id: message_id.as_str().map(str::to_owned),
            key: publication.key.to_owned(),
            version: next_version(&existing, publication.key),
            title: publication.title.to_owned(),
            name: name.to_owned(),
            group: publication.group.to_owned(),
            kind: kind.to_owned(),
            media_type: media_type.to_owned(),
            size: download.size,
            digest: Some(download.digest),
            created_at: now(),
            url: format!("/api/chats/{run_id}/artifacts/{artifact_id}"),
            preview_status: preview_status(kind, media_type).as_str().to_owned(),
            excerpt: excerpt(kind, &download.sample),
            visibility: None,
            public_token: None,
            public_url: None,
            width: None,
            height: None,
            duration: None,
        };
        download
            .file
            .persist_noclobber(directory.join(&artifact_id))
            .map_err(|e| Error::internal(e.error))?;
        std::fs::File::open(&directory)?.sync_all()?;
        let visibility = publication.visibility.unwrap_or("private");
        let artifact = match commit(s, bearer, attempt, record, visibility).await {
            Ok(artifact) => artifact,
            Err(error) => {
                // A revocation can win after the file's fsync but before the
                // metadata transaction. Only remove bytes once the database
                // confirms they were not committed. Cancellation/uncertainty
                // still leave reconciliation to recover(), not a Drop guard.
                if matches!(s.store.artifact(run_id, &artifact_id).await, Ok(None)) {
                    if let Err(cleanup) = tokio::fs::remove_file(directory.join(&artifact_id)).await
                    {
                        tracing::warn!(%cleanup, "Could not remove rejected artifact");
                    } else {
                        std::fs::File::open(&directory)?.sync_all()?;
                    }
                }
                return Err(error);
            }
        };
        let service = s.clone();
        let published = artifact.clone();
        tokio::spawn(async move {
            if let Err(error) = preview::prepare(service, published).await {
                tracing::warn!(error = %error, "artifact preview failed");
            }
        });
        Ok(serde_json::to_value(artifact)?)
    }
}

/// Uses the runner's private export route without creating a deliverable.
pub(crate) async fn download_private(
    s: &Service,
    run: &str,
    attempt: &str,
    path: &str,
    directory: &Path,
    maximum: u64,
) -> Result<(tempfile::NamedTempFile, String)> {
    let response = export(s, run, attempt, path).await?;
    let download = receive(
        response,
        directory,
        maximum,
        "The project capture exceeds the 128 MiB transfer limit.",
    )
    .await?;
    Ok((download.file, download.digest))
}

/// Streams a finished file out of the run's VM.
async fn export(s: &Service, run_id: &str, attempt: &str, path: &str) -> Result<reqwest::Response> {
    let credential = crate::execution::secret(&s.config.data_dir, "runner-secret").await?;
    let node = crate::nodes::transport::url(s, run_id).await?;
    let response = s
        .http
        .post(format!("{node}/runs/{attempt}/artifact"))
        .bearer_auth(credential)
        .json(&json!({
            "runId": run_id,
            "path": path
        }))
        .timeout(Duration::from_secs(300))
        .send()
        .await
        .map_err(|_| Error::unavailable(TRANSFER_INTERRUPTED))?;
    if !response.status().is_success() {
        return Err(Error::bad(
            "Cannot read artifact. Use a finished file in the run workspace or /tmp, without symlinks.",
        ));
    }
    Ok(response)
}

/// Commits the record if the publishing turn is still the active one.
async fn commit(
    s: &Service,
    bearer: &str,
    attempt: &str,
    mut record: Deliverable,
    visibility: &str,
) -> Result<Deliverable> {
    let visibility = visibility.to_owned();
    let origin = if visibility == "public" {
        sharing::public_origin(s).await?
    } else {
        String::new()
    };
    let token = bearer.to_owned();
    let expected_attempt = attempt.to_owned();
    s.store
        .transaction(move |db| {
            let run = record.chat_id.clone();
            crate::conversation_lifecycle::require_active_run(db, &run)?;
            let current = crate::project_workspaces::authorize_in(db, &token)?;
            let checkpoint = db.checkpoint_boundary(&run)?.unwrap_or_default();
            if current["chatId"] != run
                || checkpoint["runnerId"] != expected_attempt
                || crate::waits::execution_id(&current).as_str() != record.message_id.as_deref()
            {
                return Err(Error::conflict(
                    "The active turn changed during publication.",
                ));
            }
            sharing::apply(db, &mut record, &visibility, &origin)?;
            db.insert_artifact(&record)?;
            db.event(
                &run,
                &EventKind::Artifact,
                &record.title,
                Some(&serde_json::to_value(&record)?),
            )?;
            Ok(record)
        })
        .await
}

pub(crate) mod preview;

pub async fn list(s: &Service, run: &str) -> Result<Vec<Value>> {
    uuid(run)?;
    s.store.run(run).await?;
    s.store
        .artifacts(Some(run))
        .await?
        .into_iter()
        .map(|item| Ok(serde_json::to_value(item)?))
        .collect()
}

pub async fn http(
    s: &Service,
    run: &str,
    artifact: Option<&str>,
    request: Request,
) -> Result<Response> {
    uuid(run)?;
    if !["GET", "HEAD"].contains(&request.method().as_str()) {
        return Err(Error::method_not_allowed("Method not allowed."));
    }
    let Some(artifact) = artifact else {
        return Ok(Json(list(s, run).await?).into_response());
    };
    uuid(artifact)?;
    s.store.run(run).await?;
    let record = required(s.store.artifact(run, artifact).await?, "Artifact not found")?;
    if request
        .uri()
        .query()
        .is_some_and(|q| q.split('&').any(|p| p == "metadata=1"))
    {
        return Ok(Json(record).into_response());
    }
    serve(s, &record, request).await
}

pub(crate) async fn serve(s: &Service, record: &Deliverable, request: Request) -> Result<Response> {
    let artifact = &record.id;
    let query: std::collections::HashMap<String, String> =
        serde_urlencoded::from_str(request.uri().query().unwrap_or("")).map_err(Error::internal)?;
    let preview = query.contains_key("preview");
    if preview && record.preview_status != PreviewStatus::Ready.as_str() {
        return Err(Error::not_found("Preview is unavailable."));
    }
    let path = s.config.data_dir.join("artifacts").join(if preview {
        format!("{artifact}.jpg")
    } else {
        artifact.to_owned()
    });
    let mut file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .await?;
    let size = file.metadata().await?.len();
    let requested = request
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok());
    let Ok(range) = file::range(requested, size) else {
        return Ok((
            StatusCode::RANGE_NOT_SATISFIABLE,
            [(header::CONTENT_RANGE, format!("bytes */{size}"))],
        )
            .into_response());
    };
    let (start, count) = range.map_or((0, size), |(a, b)| (a, b - a + 1));
    file.seek(std::io::SeekFrom::Start(start)).await?;
    let body = if request.method() == "HEAD" {
        Body::empty()
    } else {
        // Each relay chunk costs a credit round trip, so read whole chunks.
        Body::from_stream(tokio_util::io::ReaderStream::with_capacity(
            file.take(count),
            cairn_protocol::MAX_STREAM_CHUNK,
        ))
    };
    let mut response = body.into_response();
    // A file that fits one relay frame stays finite and may be compressed, as before
    // files could stream. The margin covers compression overhead on incompressible
    // bytes. A larger file streams with its stored length and byte ranges.
    let finite_limit = (cairn_protocol::MAX_BODY - cairn_protocol::MAX_STREAM_CHUNK) as u64;
    if count <= finite_limit {
        response.extensions_mut().insert(crate::http::FiniteFile);
    } else {
        response.extensions_mut().insert(crate::http::Uncompressed);
    }
    if let Some((a, b)) = range {
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
        response.headers_mut().insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {a}-{b}/{size}")).map_err(Error::internal)?,
        );
    }
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(count));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(if preview {
            "image/jpeg"
        } else {
            &record.media_type
        })
        .map_err(Error::internal)?,
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    let name: String = url::form_urlencoded::byte_serialize(record.name.as_bytes()).collect();
    let disposition = if query.contains_key("download")
        || record.kind == "file"
        || record.media_type == "image/svg+xml"
    {
        "attachment"
    } else {
        "inline"
    };
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "{disposition}; filename*=UTF-8''{}",
            name.replace('+', "%20")
        ))
        .map_err(Error::internal)?,
    );
    Ok(response)
}
