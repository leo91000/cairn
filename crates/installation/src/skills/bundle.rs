//! Multi-file skill bundles: scanning, revisions and atomic batch changes.
//! See docs/SKILLS.md.
use super::{metadata, private_dir, relative};
use crate::error::{Error, Result};
use crate::platform::libc;
#[cfg(windows)]
use crate::platform::os::unix::fs::OpenOptionsExt as _;
use crate::platform::os::unix::fs::PermissionsExt;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
};
use tokio::{fs, io::AsyncWriteExt};

pub const FILE_BYTES: u64 = 4 * 1024 * 1024;
pub const BUNDLE_BYTES: u64 = 16 * 1024 * 1024;
pub const FILES: usize = 500;
pub const UPLOAD_BYTES: usize = 5 * 1024 * 1024;
const PATH_BYTES: usize = 240;
const SEGMENTS: usize = 8;
// Bounds walks of directories that were not written through Cairn.
const SCAN_FILES: usize = 10_000;
const SCAN_DEPTH: usize = 32;

pub fn limits() -> Value {
    json!({
        "fileBytes": FILE_BYTES,
        "bundleBytes": BUNDLE_BYTES,
        "files": FILES,
        "uploadBytes": UPLOAD_BYTES,
    })
}

/// A path Cairn may write inside a skill.
pub fn path(value: &str) -> Result<()> {
    relative(value)?;
    if value.len() > PATH_BYTES
        || value.split('/').count() > SEGMENTS
        || !super::visible(value)
        || value.contains('\\')
        || value.chars().any(char::is_control)
    {
        return Err(Error::bad(format!(
            "Use a relative path of at most {SEGMENTS} parts, without hidden names: {value}"
        )));
    }
    Ok(())
}

/// A path of a file that may already exist, written before the current rules.
fn existing(value: &str) -> Result<()> {
    relative(value)?;
    if !super::visible(value) {
        return Err(Error::bad(format!("{value} is hidden.")));
    }
    Ok(())
}

pub fn is_text(bytes: &[u8]) -> bool {
    !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok()
}

pub fn mode(executable: bool) -> u32 {
    if executable { 0o700 } else { 0o600 }
}

/// A visible regular file of a skill.
#[derive(Clone, Debug)]
pub struct Entry {
    pub path: String,
    pub size: u64,
    pub executable: bool,
}

/// Visible regular files of a skill directory, sorted by path. Names starting
/// with `.` are not part of a skill; symbolic links are refused.
pub async fn scan(directory: &Path) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut queue = vec![(PathBuf::new(), 0)];
    while let Some((relative, depth)) = queue.pop() {
        let mut items = fs::read_dir(directory.join(&relative)).await?;
        while let Some(item) = items.next_entry().await? {
            let name = item.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| Error::bad("Skill file names must be UTF-8."))?;
            if name.starts_with('.') {
                continue;
            }
            let path = relative.join(name);
            let kind = item.file_type().await?;
            if kind.is_symlink() {
                return Err(Error::bad(format!(
                    "Skills must not contain symbolic links: {}",
                    path.display()
                )));
            }
            if kind.is_dir() {
                if depth >= SCAN_DEPTH {
                    return Err(Error::bad("Skill folders are nested too deeply."));
                }
                queue.push((path, depth + 1));
                continue;
            }
            if !kind.is_file() {
                return Err(Error::bad(
                    "Skills can contain only regular files and folders.",
                ));
            }
            let metadata = item.metadata().await?;
            entries.push(Entry {
                path: path.to_string_lossy().into_owned(),
                size: metadata.len(),
                executable: metadata.permissions().mode() & 0o111 != 0,
            });
            if entries.len() > SCAN_FILES {
                return Err(Error::bad("This skill has too many files."));
            }
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

/// Every visible file of a skill with its content, read once, and the
/// revision of exactly those contents.
pub async fn read_all(directory: &Path) -> Result<(String, Vec<(Entry, Vec<u8>)>)> {
    let _read = access(skills_root(directory)).await.read_owned().await;
    read_all_locked(directory).await
}

pub(super) async fn read_all_locked(directory: &Path) -> Result<(String, Vec<(Entry, Vec<u8>)>)> {
    read_filtered(directory, |_| true).await
}

pub(super) async fn read_filtered(
    directory: &Path,
    include: impl Fn(&str) -> bool,
) -> Result<(String, Vec<(Entry, Vec<u8>)>)> {
    let entries = scan(directory).await?;
    let mut hasher = blake3::Hasher::new();
    let mut files = Vec::with_capacity(entries.len());
    for mut entry in entries.into_iter().filter(|entry| include(&entry.path)) {
        let bytes = fs::read(directory.join(&entry.path)).await?;
        entry.size = bytes.len() as u64;
        hasher.update(entry.path.as_bytes());
        hasher.update(&[0, u8::from(entry.executable)]);
        hasher.update(&entry.size.to_le_bytes());
        hasher.update(&bytes);
        files.push((entry, bytes));
    }
    Ok((hasher.finalize().to_hex().to_string(), files))
}

/// A skill's files with their revision.
#[derive(Clone)]
pub struct Described {
    pub revision: String,
    pub files: Vec<Value>,
    pub description: Option<String>,
}

pub async fn describe(directory: &Path) -> Result<Described> {
    let _read = access(skills_root(directory)).await.read_owned().await;
    describe_locked(directory).await
}

pub(super) async fn describe_locked(directory: &Path) -> Result<Described> {
    let (revision, files) = read_all_locked(directory).await?;
    let description = files
        .iter()
        .find(|(entry, _)| entry.path == "SKILL.md")
        .and_then(|(_, bytes)| std::str::from_utf8(bytes).ok())
        .and_then(|content| metadata(content).ok())
        .map(|parsed| parsed.description);
    let files = files
        .iter()
        .map(|(entry, bytes)| {
            json!({
                "path": entry.path,
                "size": entry.size,
                "executable": entry.executable,
                "text": is_text(bytes),
            })
        })
        .collect();
    Ok(Described {
        revision,
        files,
        description,
    })
}

/// One edit of a batch, with its content already resolved.
pub enum Change {
    Write {
        path: String,
        bytes: Vec<u8>,
        executable: Option<bool>,
    },
    Delete {
        path: String,
    },
    Move {
        from: String,
        to: String,
    },
    Mode {
        path: String,
        executable: bool,
    },
}

pub async fn write_file(target: &Path, bytes: &[u8], executable: bool) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode(executable))
        .custom_flags(libc::O_NOFOLLOW)
        .open(target)
        .await?;
    file.write_all(bytes).await?;
    file.sync_all().await?;
    drop(file);
    fs::set_permissions(target, std::fs::Permissions::from_mode(mode(executable))).await?;
    Ok(())
}

async fn kind(path: &Path) -> Result<Option<std::fs::Metadata>> {
    match fs::symlink_metadata(path).await {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Creates the folders above `file`, refusing a file that already uses one of
/// their names.
pub(super) async fn parents(root: &Path, file: &str) -> Result<()> {
    let mut current = root.to_owned();
    let segments = file.split('/').collect::<Vec<_>>();
    for segment in &segments[..segments.len() - 1] {
        current.push(segment);
        match kind(&current).await? {
            Some(metadata) if metadata.is_dir() => {}
            Some(_) => {
                return Err(Error::bad(format!(
                    "{} is a file, not a folder.",
                    current.strip_prefix(root).unwrap_or(&current).display()
                )));
            }
            None => private_dir(&current).await?,
        }
    }
    Ok(())
}

async fn existing_file(root: &Path, file: &str) -> Result<std::fs::Metadata> {
    match kind(&root.join(file)).await? {
        Some(metadata) if metadata.is_file() => Ok(metadata),
        _ => Err(Error::bad(format!("{file} does not exist."))),
    }
}

async fn apply(root: &Path, change: &Change) -> Result<()> {
    match change {
        Change::Write {
            path: file,
            bytes,
            executable,
        } => {
            path(file)?;
            if bytes.len() as u64 > FILE_BYTES {
                return Err(Error::too_large(format!(
                    "{file} is larger than {} MiB.",
                    FILE_BYTES >> 20
                )));
            }
            parents(root, file).await?;
            let target = root.join(file);
            let current = kind(&target).await?;
            if current.as_ref().is_some_and(|metadata| !metadata.is_file()) {
                return Err(Error::bad(format!("{file} is a folder.")));
            }
            let executable = executable
                .or_else(|| current.map(|metadata| metadata.permissions().mode() & 0o111 != 0))
                .unwrap_or_else(|| bytes.starts_with(b"#!"));
            write_file(&target, bytes, executable).await
        }
        Change::Delete { path: file } => {
            existing(file)?;
            existing_file(root, file).await?;
            fs::remove_file(root.join(file)).await?;
            emptied(root, file).await
        }
        Change::Move { from, to } => {
            existing(from)?;
            path(to)?;
            existing_file(root, from).await?;
            parents(root, to).await?;
            if kind(&root.join(to)).await?.is_some() {
                return Err(Error::bad(format!("{to} already exists.")));
            }
            fs::rename(root.join(from), root.join(to)).await?;
            emptied(root, from).await
        }
        Change::Mode {
            path: file,
            executable,
        } => {
            existing(file)?;
            existing_file(root, file).await?;
            fs::set_permissions(
                root.join(file),
                std::fs::Permissions::from_mode(mode(*executable)),
            )
            .await?;
            Ok(())
        }
    }
}

/// Removes the folders above `file` that its delete or move left empty, so
/// later changes of the same batch can use their names.
async fn emptied(root: &Path, file: &str) -> Result<()> {
    let mut folder = Path::new(file).parent();
    while let Some(relative) = folder.filter(|relative| !relative.as_os_str().is_empty()) {
        match fs::remove_dir(root.join(relative)).await {
            Ok(()) => folder = relative.parent(),
            Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty => break,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Removes folders left empty by deletes and moves; returns whether `directory`
/// itself is now empty.
async fn prune(directory: &Path) -> Result<bool> {
    let mut empty = true;
    let mut items = fs::read_dir(directory).await?;
    while let Some(item) = items.next_entry().await? {
        if item.file_type().await?.is_dir() && Box::pin(prune(&item.path())).await? {
            fs::remove_dir(item.path()).await?;
        } else {
            empty = false;
        }
    }
    Ok(empty)
}

/// Totals of a skill, compared before and after a batch.
#[derive(Clone, Copy, Default)]
struct Size {
    files: usize,
    bytes: u64,
}

impl Size {
    fn of<'a>(entries: impl ExactSizeIterator<Item = &'a Entry>) -> Self {
        Self {
            files: entries.len(),
            bytes: entries.map(|entry| entry.size).sum(),
        }
    }
}

/// Checks the limits and `SKILL.md` of a prepared directory. Each written file
/// was checked when written; a skill that already exceeded a total, for example
/// one cloned with a project, can still be edited as long as it does not grow
/// further beyond it.
async fn validate(directory: &Path, skill: &str, before: Size) -> Result<()> {
    let entries = scan(directory).await?;
    let after = Size::of(entries.iter());
    if after.files > FILES.max(before.files) {
        return Err(Error::too_large(format!(
            "A skill can contain at most {FILES} files."
        )));
    }
    if after.bytes > BUNDLE_BYTES.max(before.bytes) {
        return Err(Error::too_large(format!(
            "A skill can contain at most {} MiB.",
            BUNDLE_BYTES >> 20
        )));
    }
    if !entries.iter().any(|entry| entry.path == "SKILL.md") {
        return Err(Error::bad("A skill needs a SKILL.md file."));
    }
    let content = super::small_file(&directory.join("SKILL.md")).await?;
    let parsed = metadata(&content)?;
    if parsed.name != skill {
        return Err(Error::bad(
            "Frontmatter name must match the skill directory.",
        ));
    }
    Ok(())
}

/// Copies a directory tree, preserving file modes. Links inside hidden folders
/// (such as a `.venv`) are copied as links; `scan` refuses visible ones.
pub async fn copy_dir(source: &Path, target: &Path) -> Result<()> {
    private_dir(target).await?;
    let mut items = fs::read_dir(source).await?;
    while let Some(item) = items.next_entry().await? {
        let kind = item.file_type().await?;
        let destination = target.join(item.file_name());
        if kind.is_dir() {
            Box::pin(copy_dir(&item.path(), &destination)).await?;
        } else if kind.is_file() {
            fs::copy(item.path(), destination).await?;
        } else if kind.is_symlink() {
            crate::platform::fs::copy_link(&item.path(), &destination).await?;
        } else {
            return Err(Error::bad(
                "Skills can contain only regular files and folders.",
            ));
        }
    }
    Ok(())
}

/// Windows has no atomic exchange. The caller renames each side in turn.
#[cfg(windows)]
#[expect(clippy::unnecessary_wraps, reason = "Linux reports filesystem errors")]
fn exchange(_a: &Path, _b: &Path) -> Result<bool> {
    Ok(false)
}

/// Atomically exchanges two directories; `false` when the filesystem cannot.
#[cfg(unix)]
fn exchange(a: &Path, b: &Path) -> Result<bool> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let (a, b) = (
        CString::new(a.as_os_str().as_bytes()).map_err(|_| Error::bad("Invalid path."))?,
        CString::new(b.as_os_str().as_bytes()).map_err(|_| Error::bad("Invalid path."))?,
    );
    // SAFETY: both paths are valid NUL-terminated strings for the call.
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) };
    // SAFETY: both paths are valid NUL-terminated strings for the call.
    #[cfg(not(target_os = "macos"))]
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if result == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP) => Ok(false),
        _ => Err(error.into()),
    }
}

/// Replaces `target` with `staging`. Readers see either the old or the new
/// skill, never a mix.
fn swap(staging: &Path, target: &Path, exists: bool) -> Result<()> {
    if !exists {
        return crate::platform::fs::rename_fresh(staging, target).map_err(|error| {
            if matches!(
                error.kind(),
                ErrorKind::AlreadyExists | ErrorKind::DirectoryNotEmpty
            ) {
                Error::conflict("A skill with this name was created meanwhile.")
            } else {
                error.into()
            }
        });
    }
    replace_directory(staging, target)
}

/// Replace an existing directory on the same filesystem. Fall back to a
/// reversible rename when the filesystem does not support exchange.
pub(crate) fn replace_directory(staging: &Path, target: &Path) -> Result<()> {
    if exchange(staging, target)? {
        std::fs::remove_dir_all(staging)?;
        return Ok(());
    }
    let previous = staging.with_file_name(format!(
        ".{}.previous-{}",
        target.file_name().unwrap().to_string_lossy(),
        crate::config::id()
    ));
    crate::platform::fs::rename_fresh(target, &previous)?;
    if let Err(error) = crate::platform::fs::rename_fresh(staging, target) {
        crate::platform::fs::rename_fresh(&previous, target)?;
        return Err(error.into());
    }
    std::fs::remove_dir_all(previous)?;
    Ok(())
}

/// The lock of one skills root. Reads hold one version for their entire walk;
/// saves and removals wait for those readers before replacing a skill and
/// serialize their revision checks. Saves fsync every file, so other roots, such
/// as another project's skills, keep their own lock instead of waiting for them.
pub(super) async fn access(root: &Path) -> Arc<tokio::sync::RwLock<()>> {
    static ROOTS: LazyLock<Mutex<HashMap<PathBuf, Weak<tokio::sync::RwLock<()>>>>> =
        LazyLock::new(Mutex::default);

    // Different spellings of one existing root must share its lock.
    let key = fs::canonicalize(root)
        .await
        .unwrap_or_else(|_| root.to_path_buf());

    let mut roots = ROOTS.lock().unwrap();
    if let Some(lock) = roots.get(&key).and_then(Weak::upgrade) {
        return lock;
    }
    roots.retain(|_, lock| lock.strong_count() > 0);
    let lock = Arc::new(tokio::sync::RwLock::new(()));
    roots.insert(key, Arc::downgrade(&lock));
    lock
}

/// The skills root that contains a skill directory.
fn skills_root(directory: &Path) -> &Path {
    directory.parent().unwrap_or(directory)
}

/// How a batch relates to the existing skill.
pub enum Base<'a> {
    /// The skill must not exist yet.
    Create,
    /// The skill must currently have this revision; changes apply to a copy.
    Edit(&'a str),
    /// Like `Edit`, but the changes describe the whole new skill.
    Replace(&'a str),
}

/// Applies `changes` to a copy of `root/skill`, validates it, then swaps it in.
pub async fn save(
    root: &Path,
    skill: &str,
    base: Base<'_>,
    changes: &[Change],
) -> Result<Described> {
    save_authorized(root, skill, base, changes, None).await
}

type PublicationCheck =
    Box<dyn FnOnce(&crate::store::Db<'_>, &Described, &Path) -> Result<()> + Send>;

pub(crate) struct Authorization<'a> {
    pub store: crate::store::Store,
    pub recheck: std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>>,
    pub authorize: PublicationCheck,
}

pub(crate) async fn save_authorized(
    root: &Path,
    skill: &str,
    base: Base<'_>,
    changes: &[Change],
    authorization: Option<Authorization<'_>>,
) -> Result<Described> {
    let _save = access(root).await.write_owned().await;
    let directory = root.join(skill);
    let exists = match kind(&directory).await? {
        Some(metadata) if metadata.is_dir() => true,
        Some(_) => return Err(Error::bad("The skill path is not a directory.")),
        None => false,
    };
    let mut before = Size::default();
    match (&base, exists) {
        (Base::Create, true) => {
            return Err(Error::conflict(format!(
                "A skill named {skill} already exists here."
            )));
        }
        (Base::Edit(_) | Base::Replace(_), false) => {
            return Err(Error::not_found("Skill not found."));
        }
        (Base::Edit(revision) | Base::Replace(revision), true) => {
            let (current, files) = read_all_locked(&directory).await?;
            if current != *revision {
                return Err(Error::conflict(
                    "This skill changed since you opened it. Reload it and try again.",
                ));
            }
            before = Size::of(files.iter().map(|(entry, _)| entry));
        }
        (Base::Create, false) => {}
    }

    let staging = root.join(format!(".{skill}.staging-{}", crate::config::id()));
    let result = async {
        if matches!(base, Base::Edit(_)) {
            copy_dir(&directory, &staging).await?;
        } else {
            private_dir(&staging).await?;
        }
        for change in changes {
            apply(&staging, change).await?;
        }
        prune(&staging).await?;
        validate(&staging, skill, before).await?;
        let described = describe_locked(&staging).await?;
        let prepared = staging.clone();
        let publication = described.clone();
        if let Some(Authorization {
            store,
            recheck,
            authorize,
        }) = authorization
        {
            // External owner/public proofs must be fresh after the lock wait and
            // staging. Local execution/source revisions remain transactional.
            recheck.await?;
            store
                .transaction(move |db| {
                    authorize(db, &publication, &directory)?;
                    swap(&prepared, &directory, exists)
                })
                .await?;
        } else {
            tokio::task::spawn_blocking(move || swap(&prepared, &directory, exists))
                .await
                .map_err(|_| Error::bad("Could not save the skill."))??;
        }
        Ok::<_, Error>(described)
    }
    .await;
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging).await;
    }
    result
}

#[cfg(test)]
mod publication_tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[tokio::test]
    async fn archive_of_nested_alias_waits_for_the_skills_root_lock() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".agents/skills");
        let nested = root.join("real/nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("SKILL.md"), b"content").unwrap();
        crate::platform::os::unix::fs::symlink("real/nested", root.join("alias")).unwrap();
        let config = serde_json::from_value(json!({
            "dataDir": temp.path().join("data"),
            "home": temp.path(),
            "workspaceRoots": [],
            "publicUrl": "http://localhost",
            "host": "127.0.0.1",
            "port": 4310,
            "codexBin": "codex",
            "concurrency": 1,
            "logger": false,
            "workerEnabled": false,
            "runnerUrl": ""
        }))
        .unwrap();
        let skills = super::super::Skills {
            config,
            mutations: Arc::default(),
        };
        let lock = access(&root).await.write_owned().await;
        let mut archive = Box::pin(skills.archive("alias", None, 0, None));
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut archive)
                .await
                .is_err()
        );
        drop(lock);
        archive.await.unwrap();
    }

    #[tokio::test]
    async fn revoked_external_proof_after_lock_wait_leaves_the_bundle_and_metadata_intact() {
        let root = tempfile::tempdir().unwrap();
        let content = b"---\nname: review\ndescription: Review changes\n---\nBefore.";
        let changes = [Change::Write {
            path: "SKILL.md".into(),
            bytes: content.to_vec(),
            executable: None,
        }];
        let saved = save(root.path(), "review", Base::Create, &changes)
            .await
            .unwrap();
        let store = crate::store::Store::open(&root.path().join("db")).unwrap();
        let revoked = Arc::new(AtomicBool::new(false));
        let lock = access(root.path()).await.write_owned().await;
        let (started, waiting) = tokio::sync::oneshot::channel();
        let pending = tokio::spawn({
            let directory = root.path().to_owned();
            let proof = revoked.clone();
            let store = store.clone();
            let revision = saved.revision.clone();
            async move {
                let staging_root = directory.clone();
                let authorization = Authorization {
                    store,
                    recheck: Box::pin(async move {
                        // The proof must be checked after staging, not merely
                        // before waiting for the shared file lock.
                        assert!(
                            std::fs::read_dir(staging_root)
                                .unwrap()
                                .flatten()
                                .any(|entry| entry
                                    .file_name()
                                    .to_string_lossy()
                                    .starts_with(".review.staging-"))
                        );
                        if proof.load(Ordering::SeqCst) {
                            return Err(Error::forbidden("External proof revoked"));
                        }
                        Ok(())
                    }),
                    authorize: Box::new(|db, _, _| db.set("published", &json!(true), None)),
                };
                started.send(()).unwrap();
                save_authorized(
                    &directory,
                    "review",
                    Base::Edit(&revision),
                    &[Change::Write {
                        path: "SKILL.md".into(),
                        bytes: b"---\nname: review\ndescription: Review changes\n---\nAfter."
                            .to_vec(),
                        executable: None,
                    }],
                    Some(authorization),
                )
                .await
            }
        });
        waiting.await.unwrap();
        assert!(!pending.is_finished());
        revoked.store(true, Ordering::SeqCst);
        drop(lock);
        assert_eq!(pending.await.unwrap().err().unwrap().status, 403);
        assert_eq!(
            describe(&root.path().join("review"))
                .await
                .unwrap()
                .revision,
            saved.revision
        );
        assert_eq!(
            fs::read(root.path().join("review/SKILL.md")).await.unwrap(),
            content
        );
        assert!(store.kv("published").await.unwrap().is_none());
        assert!(
            !std::fs::read_dir(root.path())
                .unwrap()
                .flatten()
                .any(|entry| entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".review.staging-"))
        );
    }
}
