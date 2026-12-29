//! Reuse byte-identical regions of a previous ZIP of the same project.
//! The node advertises hashes only. The manager reads only the authorized ZIP.
//! Neither side accepts a path or a file offset from the other for local reuse.
use super::{Archive, Error, MAX_ARCHIVE_BYTES, Result, catalog::Catalog};
use axum::{body::Body, response::Response};
use bytes::Bytes;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::sync::CancellationToken;

const MIB: usize = 1024 * 1024;
const MIN: usize = 2 * MIB;
const MAX: usize = 8 * MIB;
const COUNT: usize = MAX_ARCHIVE_BYTES.div_ceil(MIN as u64) as usize;
const HEADER: &str = "x-cairn-archive-blocks";
const COPY: u32 = 1 << 31;

/// A content boundary roughly every MiB of compressed data after the minimum.
/// Inserting a file shifts later offsets but leaves later boundaries intact.
/// Both the request size and the working buffer have hard bounds, even for
/// repetitive input or a ZIP that never contains the anchor.
fn boundary(bytes: &[u8]) -> usize {
    if bytes.len() <= MIN {
        return bytes.len();
    }
    let tail = &bytes[MIN..];
    for at in memchr::memmem::find_iter(tail, &[0x93, 0x6b]) {
        if tail.get(at + 2).is_some_and(|byte| byte & 15 == 0) {
            return MIN + at + 3;
        }
    }
    bytes.len()
}

struct Blocks {
    file: File,
    left: u64,
    pending: Vec<u8>,
}

impl Blocks {
    fn new(file: File) -> io::Result<Self> {
        let left = file.metadata()?.len();
        if left > MAX_ARCHIVE_BYTES {
            return Err(io::Error::other("Oversized project archive."));
        }
        Ok(Self {
            file,
            left,
            pending: Vec::new(),
        })
    }

    fn next(&mut self) -> io::Result<Option<(blake3::Hash, Vec<u8>)>> {
        if self.left == 0 {
            return Ok(None);
        }
        let mut bytes = std::mem::take(&mut self.pending);
        let buffered = bytes.len();
        bytes.resize(self.left.min(MAX as u64) as usize, 0);
        self.file.read_exact(&mut bytes[buffered..])?;
        self.pending = bytes.split_off(boundary(&bytes));
        self.left -= bytes.len() as u64;
        Ok(Some((blake3::hash(&bytes), bytes)))
    }
}

/// Each big-endian word is either a literal byte count followed by that many
/// bytes, or COPY plus an index into the hashes offered on this request.
pub(super) fn response(file: File, hashes: &[Value]) -> Result<Response> {
    if hashes.is_empty() || hashes.len() > COUNT {
        return Err(Error::bad("Invalid archive block count."));
    }
    let mut known = HashMap::new();
    for (index, value) in hashes.iter().enumerate() {
        let hash = blake3::Hash::from_hex(value.as_str().unwrap_or_default())
            .map_err(|_| Error::bad("Invalid archive block hash."))?;
        known.insert(hash, index as u32);
    }

    let blocks = Blocks::new(file)?;
    let stream =
        futures_util::stream::try_unfold((blocks, known), |(mut blocks, known)| async move {
            tokio::task::spawn_blocking(move || {
                let Some((hash, bytes)) = blocks.next()? else {
                    return Ok::<_, io::Error>(None);
                };
                let frame = if let Some(index) = known.get(&hash) {
                    (COPY | index).to_be_bytes().to_vec()
                } else {
                    let mut frame = Vec::with_capacity(bytes.len() + 4);
                    frame.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
                    frame.extend_from_slice(&bytes);
                    frame
                };
                Ok(Some((Bytes::from(frame), (blocks, known))))
            })
            .await?
        });
    Response::builder()
        .header(HEADER, "1")
        .header("content-type", "application/octet-stream")
        .body(Body::from_stream(stream))
        .map_err(Error::internal)
}

struct Block {
    offset: u64,
    length: usize,
    hash: blake3::Hash,
}

pub(super) struct Basis {
    path: PathBuf,
    blocks: Vec<Block>,
}

/// Recent verified starts in this connector fill gaps between catalogue
/// polls. These hints never affect retention or authorize a download.
struct Hint {
    directory: PathBuf,
    project: String,
    hash: String,
}

static RECENT: std::sync::Mutex<Vec<Hint>> = std::sync::Mutex::new(Vec::new());

pub(super) fn remember(root: &Path, archive: &Archive) {
    let Ok(mut recent) = RECENT.lock() else {
        return;
    };
    let directory = root.join("project-archives");
    recent.retain(|hint| hint.directory != directory || hint.project != archive.project_id);
    if recent.len() >= 256 {
        recent.remove(0);
    }
    recent.push(Hint {
        directory: directory.clone(),
        project: archive.project_id.clone(),
        hash: archive.hash.clone(),
    });
}

impl Basis {
    pub(super) async fn find(
        root: &Path,
        next: &Archive,
        stop: &CancellationToken,
    ) -> Option<Self> {
        if next.bytes < 16 * MIB as u64 {
            return None;
        }
        let directory = root.join("project-archives");
        let next = next.clone();
        let stop = stop.clone();
        tokio::task::spawn_blocking(move || {
            let recent = RECENT.lock().ok().and_then(|hints| {
                hints
                    .iter()
                    .find(|hint| hint.directory == directory && hint.project == next.project_id)
                    .map(|hint| hint.hash.clone())
            });
            let catalog = Catalog::load(&directory).unwrap_or_default();
            let mut choices = Vec::new();
            for entry in std::fs::read_dir(directory).ok()?.flatten() {
                let name = entry.file_name();
                let Some(hash) = name.to_str().and_then(|name| name.strip_suffix(".zip")) else {
                    continue;
                };
                if hash == next.hash || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
                    continue;
                }
                if recent.as_deref() == Some(hash) || catalog.precedes(hash, &next) {
                    choices.push((catalog.replaced_for(hash).unwrap_or_default(), entry.path()));
                }
            }
            let (_, path) = choices.into_iter().min()?;
            let mut reader = Blocks::new(File::open(&path).ok()?).ok()?;
            let mut blocks = Vec::new();
            let mut offset = 0;
            while !stop.is_cancelled() {
                let Some((hash, bytes)) = reader.next().ok()? else {
                    return (!blocks.is_empty()).then_some(Self { path, blocks });
                };
                blocks.push(Block {
                    offset,
                    length: bytes.len(),
                    hash,
                });
                offset += bytes.len() as u64;
            }
            None
        })
        .await
        .ok()?
    }

    pub(super) fn offer(&self, body: &mut Value) {
        body["blocksV1"] = self
            .blocks
            .iter()
            .map(|block| Value::String(block.hash.to_string()))
            .collect();
    }

    async fn read(&self, block: &Block) -> Result<Bytes> {
        // Never hold an unlinked archive open across a network wait.
        let mut file = tokio::fs::File::open(&self.path).await?;
        file.seek(io::SeekFrom::Start(block.offset)).await?;
        let mut bytes = vec![0; block.length];
        file.read_exact(&mut bytes).await?;
        if blake3::hash(&bytes) != block.hash {
            return Err(Error::unavailable("Previous project archive changed."));
        }
        Ok(bytes.into())
    }
}

pub(super) struct Transfer {
    response: reqwest::Response,
    basis: Option<Basis>,
    pending: Bytes,
    literal: usize,
    reused: u64,
    pub(super) lost_basis: bool,
}

impl Transfer {
    pub(super) fn new(response: reqwest::Response, basis: Option<Basis>) -> Result<Self> {
        let basis = match response.headers().get(HEADER) {
            None => None,
            Some(version) if version == "1" && basis.is_some() => basis,
            Some(_) => return Err(Error::bad("Unexpected archive block response.")),
        };
        Ok(Self {
            response,
            basis,
            pending: Bytes::new(),
            literal: 0,
            reused: 0,
            lost_basis: false,
        })
    }

    async fn fill(&mut self) -> Result<bool> {
        while self.pending.is_empty() {
            let next = self
                .response
                .chunk()
                .await
                .map_err(|_| Error::unavailable("Project archive download interrupted."))?;
            let Some(bytes) = next else {
                return Ok(false);
            };
            self.pending = bytes;
        }
        Ok(true)
    }

    pub(super) async fn next(&mut self) -> Result<Option<Bytes>> {
        if !self.fill().await? {
            if self.literal != 0 {
                return Err(Error::unavailable("Incomplete archive block."));
            }
            if self.reused > 0 {
                tracing::info!(target: "cairn_performance", operation = "project_archive_delta",
                    reused_bytes = self.reused, "Reused project archive blocks");
            }
            return Ok(None);
        }
        if self.basis.is_none() {
            return Ok(Some(std::mem::take(&mut self.pending)));
        }
        if self.literal == 0 {
            let mut header = [0; 4];
            for byte in &mut header {
                if !self.fill().await? {
                    return Err(Error::unavailable("Incomplete archive block header."));
                }
                *byte = self.pending.split_to(1)[0];
            }
            let word = u32::from_be_bytes(header);
            if word & COPY != 0 {
                let basis = self.basis.as_ref().expect("block mode has a basis");
                let block = basis
                    .blocks
                    .get((word ^ COPY) as usize)
                    .ok_or_else(|| Error::bad("Invalid archive block index."))?;
                let bytes = basis
                    .read(block)
                    .await
                    .inspect_err(|_| self.lost_basis = true)?;
                self.reused += bytes.len() as u64;
                return Ok(Some(bytes));
            }
            self.literal = word as usize;
            if self.literal == 0 || self.literal > MAX {
                return Err(Error::bad("Invalid archive block length."));
            }
            if !self.fill().await? {
                return Err(Error::unavailable("Missing archive block."));
            }
        }
        let bytes = self.pending.split_to(self.pending.len().min(self.literal));
        self.literal -= bytes.len();
        Ok(Some(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_archives::CatalogueEntry;
    use serde_json::json;
    use std::fs;

    fn client(reply: Response) -> reqwest::Response {
        reply
            .map(|body| reqwest::Body::wrap_stream(body.into_data_stream()))
            .into()
    }

    fn descriptor(bytes: &[u8]) -> Archive {
        Archive {
            project_id: crate::config::id(),
            revision: "a".repeat(40),
            origin_hash: None,
            key: "b".repeat(64),
            hash: blake3::hash(bytes).to_string(),
            bytes: bytes.len() as u64,
            logical_bytes: bytes.len() as u64,
        }
    }

    async fn remember(root: &Path, old: Archive) {
        let directory = root.join("project-archives");
        fs::create_dir_all(&directory).unwrap();
        let entry = CatalogueEntry {
            archive: old,
            last_used_at: None,
        };
        Catalog::follow(&directory, &[entry], &HashMap::new())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn reuses_shifted_blocks_only_from_the_same_project() -> Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path();
        let mut bytes = vec![0; 18 * MIB];
        for (index, block) in bytes.chunks_exact_mut(3 * MIB).enumerate() {
            block[0] = index as u8;
            block[3 * MIB - 3..].copy_from_slice(&[0x93, 0x6b, 0]);
        }
        let old = descriptor(&bytes);
        remember(root, old.clone()).await;
        fs::write(old.path(root), &bytes)?;
        bytes.insert(0, 7);
        let mut next = descriptor(&bytes);
        let stop = CancellationToken::new();
        assert!(Basis::find(root, &next, &stop).await.is_none());
        next.project_id = old.project_id;
        let basis = Basis::find(root, &next, &stop).await.unwrap();
        let mut request = json!({});
        basis.offer(&mut request);
        let target = root.join("new.zip");
        fs::write(&target, &bytes)?;
        let reply = response(File::open(target)?, request["blocksV1"].as_array().unwrap())?;
        let mut stream = Transfer::new(client(reply), Some(basis))?;
        let mut reconstructed = Vec::new();
        while let Some(chunk) = stream.next().await? {
            reconstructed.extend_from_slice(&chunk);
        }
        assert_eq!(stream.reused, 15 * MIB as u64);
        assert!(reconstructed == bytes);
        Ok(())
    }

    #[tokio::test]
    async fn accepts_an_older_manager_but_rejects_unoffered_or_invalid_references() -> Result<()> {
        let empty = || {
            Some(Basis {
                path: PathBuf::new(),
                blocks: Vec::new(),
            })
        };
        let plain = Response::new(Body::from("zip"));
        let mut stream = Transfer::new(client(plain), empty())?;
        assert_eq!(stream.next().await?.unwrap(), "zip");
        assert!(stream.next().await?.is_none());

        let reply = |bytes: Vec<u8>| {
            client(
                Response::builder()
                    .header(HEADER, "1")
                    .body(Body::from(bytes))
                    .unwrap(),
            )
        };
        assert!(Transfer::new(reply(vec![]), None).is_err());
        for bytes in [
            COPY.to_be_bytes().to_vec(),
            vec![0; 4],
            vec![0, 0],
            vec![0, 0, 0, 1],
        ] {
            let mut stream = Transfer::new(reply(bytes), empty())?;
            assert!(stream.next().await.is_err());
        }
        Ok(())
    }

    #[test]
    fn block_offer_fits_the_workspace_request_limit() {
        let body = json!({
            "projectId": crate::config::id(),
            "hash": "f".repeat(64),
            "blocksV1": vec!["f".repeat(64); COUNT],
        });
        assert!(serde_json::to_vec(&body).unwrap().len() < 150_000);
    }
}
