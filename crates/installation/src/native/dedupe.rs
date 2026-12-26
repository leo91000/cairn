//! Opportunistic sharing between retained native trees. The index is ephemeral.
//! Names and lengths only nominate pairs. The kernel compares every byte.
use super::{capacity::Targets, workspace};
#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;
use crate::{
    error::{Error, Result},
    file_lock,
};
use std::{
    collections::HashMap,
    ffi::{CStr, CString, OsStr, OsString},
    fs::{File, OpenOptions},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const MIB: u64 = 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;
const BUSY: &str = "Native storage changed during background deduplication.";

#[derive(Default)]
pub(super) struct Maintenance {
    schedule: Mutex<Schedule>,
    saved: Arc<AtomicU64>,
}

#[derive(Default)]
struct Schedule {
    next: Option<Instant>,
    worker: Option<(CancellationToken, std::thread::JoinHandle<()>)>,
}

impl Maintenance {
    /// Stop publishing exclusive-byte proofs before changing extent ownership.
    /// A focused pressure request cancels maintenance and gets the next sample.
    pub(super) fn poll(
        &self,
        state: &Path,
        targets: &Targets,
        enabled: bool,
        requested: bool,
        stop: &CancellationToken,
    ) -> (bool, Option<u64>) {
        let saved = enabled.then(|| self.saved.load(Ordering::Relaxed));
        let Ok(mut schedule) = self.schedule.lock() else {
            return (true, saved);
        };
        if let Some((cancel, worker)) = &schedule.worker {
            if requested || !enabled {
                cancel.cancel();
            }
            if !worker.is_finished() {
                return (true, saved);
            }
            schedule.worker = None;
        }
        let now = Instant::now();
        if requested
            || !enabled
            || stop.is_cancelled()
            || targets.len() < 2
            || schedule.next.is_some_and(|next| next > now)
        {
            return (false, saved);
        }
        let root = state.to_owned();
        let trees = targets.clone();
        let counter = self.saved.clone();
        let cancel = stop.child_token();
        let token = cancel.clone();
        let worker = std::thread::Builder::new()
            .name("native-dedupe".into())
            .spawn(move || {
                // Linux nice applies to this thread only. Bound metadata and data I/O separately.
                unsafe {
                    libc::nice(15);
                }
                let mut pass = Pass {
                    state: &root,
                    started: Instant::now(),
                    cancel: token,
                    saved: &counter,
                    files: HashMap::new(),
                    visited: 0,
                };
                for (run, (attempt, _, _)) in &trees {
                    if pass.stopped() {
                        break;
                    }
                    let _ = pass.scan(run, attempt);
                }
                tracing::debug!(
                    visited = pass.visited,
                    total_shared = counter.load(Ordering::Relaxed),
                    "Native deduplication pass ended"
                );
            });
        schedule.next = Some(now + Duration::from_secs(1800));
        match worker {
            Ok(worker) => schedule.worker = Some((cancel, worker)),
            Err(error) => tracing::warn!(%error, "Cannot start native deduplication"),
        }
        (schedule.worker.is_some(), saved)
    }
}

struct Candidate {
    run: String,
    attempt: String,
    relative: PathBuf,
}

struct Pass<'a> {
    state: &'a Path,
    started: Instant,
    cancel: CancellationToken,
    saved: &'a AtomicU64,
    files: HashMap<(OsString, u64), Candidate>,
    visited: usize,
}

impl Pass<'_> {
    fn stopped(&self) -> bool {
        self.cancel.is_cancelled() || self.started.elapsed() >= Duration::from_secs(600)
    }

    fn scan(&mut self, run: &str, attempt: &str) -> Result<()> {
        let pool = File::open(workspace::data_root(self.state))?;
        let mut stack = vec![(PathBuf::from(run), false, 0)];
        let mut throttle = 0;
        while let Some((relative, cache, cookie)) = stack.pop() {
            if self.stopped() {
                break;
            }
            // Inventory only names and lengths. No workload descriptor may
            // survive into a delay or a comparison, including the root.
            let started = Instant::now();
            let files = {
                let Ok(dir) = pin(&pool, &relative) else {
                    continue;
                };
                if !dir.metadata()?.is_dir() {
                    continue;
                }
                let mut files = Vec::new();
                let mut listing = Listing::open(&dir, cookie)?;
                let mut resume = cookie;
                for _ in 0..512 {
                    let Some((next, name, kind)) = listing.next_entry() else {
                        resume = 0;
                        break;
                    };
                    resume = next;
                    self.visited += 1;
                    throttle += 1;
                    if name == "." || name == ".." {
                        continue;
                    }
                    if kind == libc::DT_DIR {
                        let path = relative.join(name);
                        if stack.len() < 8192 && path.as_os_str().len() <= 1024 {
                            stack.push((path, cache || eligible(name), 0));
                        }
                    } else if cache
                        && kind == libc::DT_REG
                        && let Ok(pinned) = pin(&dir, Path::new(name))
                    {
                        let metadata = pinned.metadata()?;
                        if regular(&metadata) && (65536..=512 * MIB).contains(&metadata.len()) {
                            files.push((name.to_owned(), metadata.len()));
                        }
                    }
                    if self.stopped() || started.elapsed() > Duration::from_millis(100) {
                        break;
                    }
                }
                if resume != 0 && resume != cookie {
                    stack.push((relative.clone(), cache, resume));
                }
                files
            };
            if throttle >= 512 {
                std::thread::sleep(Duration::from_micros(throttle * 20));
                throttle = 0;
            }
            for (name, size) in files {
                if self.stopped() {
                    break;
                }
                let path = relative
                    .strip_prefix(run)
                    .expect("workload prefix")
                    .join(&name);
                let current = Candidate {
                    run: run.into(),
                    attempt: attempt.into(),
                    relative: path,
                };
                let key = (name, size);
                if let Some(source) = self.files.get(&key) {
                    if source.run != run {
                        let _ = self.compare(source, &current, size);
                    }
                } else if self.files.len() < MAX_ENTRIES {
                    self.files.insert(key, current);
                }
            }
        }
        Ok(())
    }

    fn compare(&self, source: &Candidate, dest: &Candidate, size: u64) -> Result<()> {
        // A footprint can survive for 15s locally and another 15s at the manager.
        while self.started.elapsed() < Duration::from_secs(35) && !self.stopped() {
            std::thread::sleep(Duration::from_millis(100));
        }
        let mut offset = 0;
        while offset < size && !self.stopped() {
            let length = (size - offset).min(4 * MIB);
            let outcome = {
                let _priority =
                    file_lock::exclusive(&self.state.join("storage-foreground.lock"), BUSY)?;
                let _storage = file_lock::exclusive(&self.state.join("storage.lock"), BUSY)?;
                let (_first, src) = source.open(self.state, size, false)?;
                let (_second, dst) = dest.open(self.state, size, true)?;
                if self.stopped() {
                    break;
                }
                let locked = Instant::now();
                share(&src, &dst, offset, length, &|| {
                    if self.stopped() || locked.elapsed() > Duration::from_millis(50) {
                        return Err(Error::timeout(BUSY));
                    }
                    Ok(())
                })
            };
            // Already shared ranges require metadata only. Rate limit actual
            // data comparisons after releasing all locks and file descriptors.
            if !matches!(outcome, Ok(Some(0))) {
                std::thread::sleep(Duration::from_micros(length / 64));
            }
            let Some(shared) = outcome? else {
                break;
            };
            self.saved.fetch_add(shared, Ordering::Relaxed);
            offset += length;
        }
        Ok(())
    }
}

/// Reopen by pinned descriptor and resume at the Linux directory cookie.
/// Bound each inventory slice without keeping a workload open across sleeps.
struct Listing(*mut libc::DIR);

impl Listing {
    fn open(dir: &File, cookie: libc::c_long) -> std::io::Result<Self> {
        let path = CString::new(proc_fd(dir))?;
        let handle = unsafe { libc::opendir(path.as_ptr()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        if cookie != 0 {
            unsafe { libc::seekdir(handle, cookie) };
        }
        Ok(Self(handle))
    }

    fn next_entry(&mut self) -> Option<(libc::c_long, &OsStr, u8)> {
        // The name is valid until the next readdir or closedir, both of
        // which need exclusive access to this listing.
        let entry = unsafe { libc::readdir(self.0) };
        if entry.is_null() {
            return None;
        }
        // Directory records are variable length. Only the fixed fields and
        // NUL-terminated name are present, never borrow a full libc::dirent.
        let name = unsafe { CStr::from_ptr((&raw const (*entry).d_name).cast()) };
        let kind = unsafe { (*entry).d_type };
        let cookie = unsafe { libc::telldir(self.0) };
        Some((cookie, OsStr::from_bytes(name.to_bytes()), kind))
    }
}

impl Drop for Listing {
    fn drop(&mut self) {
        unsafe { libc::closedir(self.0) };
    }
}

fn eligible(name: &OsStr) -> bool {
    matches!(
        name.as_bytes(),
        b"target"
            | b"node_modules"
            | b".npm"
            | b".pnpm-store"
            | b".gradle"
            | b"ms-playwright"
            | b"registry"
            | b"objects"
    )
}

fn regular(metadata: &std::fs::Metadata) -> bool {
    metadata.is_file()
        && metadata.nlink() == 1
        && metadata.blocks().saturating_mul(512) >= metadata.len()
}

fn proc_fd(file: &File) -> String {
    format!("/proc/self/fd/{}", file.as_raw_fd())
}

/// Resolve every component beneath the trusted workload root without crossing
/// mounts or following agent-controlled links. Never open devices for I/O.
fn pin(root: &File, path: &Path) -> std::io::Result<File> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (libc::O_PATH | libc::O_CLOEXEC) as u64;
    how.resolve = libc::RESOLVE_BENEATH | libc::RESOLVE_NO_XDEV | libc::RESOLVE_NO_SYMLINKS;
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            root.as_raw_fd(),
            path.as_ptr(),
            &how,
            std::mem::size_of_val(&how),
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd as i32) })
}

impl Candidate {
    fn open(&self, state: &Path, size: u64, write: bool) -> Result<(file_lock::Guard, File)> {
        let control = workspace::directory(state, &self.run)?;
        let owner = file_lock::exclusive(&control.join("owner.lock"), BUSY)?;
        if std::fs::read_to_string(control.join("attempt"))? != self.attempt {
            return Err(Error::conflict(BUSY));
        }
        let pool = File::open(workspace::data_root(state))?;
        let file = pin(&pool, &Path::new(&self.run).join(&self.relative))?;
        let metadata = file.metadata()?;
        if !regular(&metadata) || metadata.len() != size {
            return Err(Error::conflict(BUSY));
        }
        let file = OpenOptions::new()
            .read(true)
            .write(write)
            .custom_flags(libc::O_NOATIME)
            .open(proc_fd(&file))?;
        let root = workspace::workload(state, &self.run)?;
        if super::quota::project_io(&file)?
            != super::quota::owned_project(&root, &File::open(&root)?)?
        {
            return Err(Error::conflict(BUSY));
        }
        Ok((owner, file))
    }
}

/// FIDEDUPERANGE can report success for already shared extents. Count at
/// most the drop in verified exclusive backing on the destination inode.
fn share(
    src: &File,
    dst: &File,
    offset: u64,
    length: u64,
    check: &impl Fn() -> Result<()>,
) -> Result<Option<u64>> {
    const FIDEDUPERANGE: libc::c_ulong = 0xc0189436;
    #[repr(C)]
    #[derive(Default)]
    struct Request {
        offset: u64,
        length: u64,
        count: u16,
        reserved: u16,
        reserved2: u32,
        dest: i64,
        dest_offset: u64,
        bytes: u64,
        status: i32,
        reserved3: u32,
    }
    let range = offset..offset + length;
    let before = workspace::extent_usage(dst, range.clone(), check)?;
    if before.exclusive == 0
        || !before.fully_written
        || !workspace::extent_usage(src, range.clone(), check)?.fully_written
    {
        return Ok(Some(0));
    }
    let mut req = Request {
        offset,
        length,
        count: 1,
        dest: i64::from(dst.as_raw_fd()),
        dest_offset: offset,
        ..Default::default()
    };
    check()?;
    if unsafe { libc::ioctl(src.as_raw_fd(), FIDEDUPERANGE, &mut req) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    if req.status != 0 || req.bytes != length {
        return Ok(None);
    }
    // The ioctl committed. Finish accounting for this bounded range even if
    // the foreground deadline expired while the kernel compared the data.
    let after = workspace::extent_usage(dst, range, &|| Ok(()))?;
    if !after.fully_written {
        return Ok(Some(0));
    }
    Ok(Some(
        before
            .exclusive
            .saturating_sub(after.exclusive)
            .min(req.bytes),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn index_only_nominates_single_link_regular_cache_files_beneath_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path();
        let run = crate::config::id();
        let root = workspace::data_root(state).join(&run);
        let deps = root.join("node_modules");
        fs::create_dir_all(&deps).unwrap();
        for path in [root.join("code"), deps.join("dep"), deps.join("linked")] {
            fs::write(path, vec![1u8; 65536]).unwrap();
        }
        fs::hard_link(deps.join("linked"), deps.join("other")).unwrap();
        symlink(root.join("code"), deps.join("alias")).unwrap();
        symlink(&root, deps.join("cycle")).unwrap();
        let counter = AtomicU64::default();
        let mut pass = Pass {
            state,
            started: Instant::now(),
            cancel: CancellationToken::new(),
            saved: &counter,
            files: HashMap::new(),
            visited: 0,
        };
        pass.scan(&run, "first").unwrap();
        assert_eq!(pass.files.len(), 1);
        assert!(pass.files.contains_key(&("dep".into(), 65536)));
        for i in 0..530 {
            fs::write(deps.join(format!("dep-{i}")), vec![2; 65536]).unwrap();
        }
        pass.scan(&run, "first").unwrap();
        assert_eq!(pass.files.len(), 531);
        let file = File::open(root).unwrap();
        for path in [
            "node_modules/alias",
            "node_modules/cycle/code",
            "../outside",
            "/etc",
        ] {
            assert!(pin(&file, Path::new(path)).is_err());
        }
    }

    #[test]
    fn maintenance_yields_before_sharing_when_measurements_are_requested() {
        let state = tempfile::tempdir().unwrap();
        let mut targets = Targets::default();
        for _ in 0..2 {
            let run = crate::config::id();
            let root = workspace::data_root(state.path()).join(&run);
            fs::create_dir_all(root.join("target")).unwrap();
            fs::write(root.join("target/object"), vec![1u8; 65536]).unwrap();
            targets.insert(run, ("attempt".into(), root, MIB));
        }
        let worker = Maintenance::default();
        let stop = CancellationToken::new();
        let poll = |requested| worker.poll(state.path(), &targets, true, requested, &stop);
        assert_eq!(poll(false), (true, Some(0)));
        let start = Instant::now();
        while poll(true).0 {
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(poll(false), (false, Some(0)));
    }

    #[tokio::test]
    #[ignore = "requires a disposable XFS quota pool; scripts/ci/qualify-native-quota.mjs"]
    async fn kernel_sharing_is_private_and_counted_once() {
        assert_eq!(
            std::env::var("CAIRN_NATIVE_DISPOSABLE_HOST").as_deref(),
            Ok("1")
        );
        let state = PathBuf::from(std::env::var_os("CAIRN_NATIVE_QUOTA_TEST_STATE").unwrap());
        let runs = [crate::config::id(), crate::config::id()];
        let data = vec![3; 1024 * 1024];
        for run in &runs {
            let root = workspace::workload(&state, run).unwrap();
            let control = workspace::directory(&state, run).unwrap();
            fs::create_dir_all(&root).unwrap();
            fs::create_dir_all(&control).unwrap();
            fs::write(control.join("attempt"), run).unwrap();
            super::super::quota::prepare(&state, &root, 128 * MIB)
                .await
                .unwrap();
            fs::create_dir(root.join("target")).unwrap();
            let file = root.join("target/object");
            fs::write(&file, &data).unwrap();
            File::open(file).unwrap().sync_all().unwrap();
        }
        let counter = AtomicU64::default();
        let mut pass = Pass {
            state: &state,
            started: Instant::now() - Duration::from_secs(36),
            cancel: CancellationToken::new(),
            saved: &counter,
            files: HashMap::new(),
            visited: 0,
        };
        let [one, two] = &runs;
        pass.scan(one, one).unwrap();
        let owner = file_lock::exclusive(
            &workspace::directory(&state, two)
                .unwrap()
                .join("owner.lock"),
            BUSY,
        )
        .unwrap();
        pass.scan(two, two).unwrap();
        drop(owner);
        pass.scan(two, "old").unwrap();
        assert_eq!(counter.load(Ordering::Relaxed), 0);
        pass.scan(two, two).unwrap();
        assert_eq!(counter.load(Ordering::Relaxed), MIB);
        pass.scan(two, two).unwrap();
        assert_eq!(counter.load(Ordering::Relaxed), MIB);
        let path = |run: &str| {
            workspace::workload(&state, run)
                .unwrap()
                .join("target/object")
        };
        fs::write(path(two), vec![7; data.len()]).unwrap();
        pass.scan(two, two).unwrap();
        assert_eq!(fs::read(path(one)).unwrap(), data);
        assert_eq!(fs::read(path(two)).unwrap(), vec![7; data.len()]);
        assert_eq!(counter.load(Ordering::Relaxed), MIB);

        // Simulate cancellation immediately after the kernel commits.
        fs::write(path(two), &data).unwrap();
        let dst = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path(two))
            .unwrap();
        dst.sync_all().unwrap();
        let src = File::open(path(one)).unwrap();
        let deadline = || {
            if workspace::extent_usage(&dst, 0..MIB, &|| Ok(()))?.exclusive == 0 {
                return Err(Error::timeout(BUSY));
            }
            Ok(())
        };
        assert_eq!(share(&src, &dst, 0, MIB, &deadline).unwrap(), Some(MIB));
        assert!(deadline().is_err());

        // Beyond-EOF allocation can mask a hole in the block count.
        let dense = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path(one))
            .unwrap();
        for file in [&dense, &dst] {
            file.set_len(0).unwrap();
            std::os::unix::fs::FileExt::write_all_at(file, &vec![0; data.len()], 0).unwrap();
            file.sync_all().unwrap();
        }
        let half = 512 * 1024;
        for (flags, offset) in [(libc::FALLOC_FL_PUNCH_HOLE, 0), (0, 2 * half)] {
            assert_eq!(
                unsafe {
                    libc::fallocate(
                        dst.as_raw_fd(),
                        flags | libc::FALLOC_FL_KEEP_SIZE,
                        offset,
                        half,
                    )
                },
                0
            );
        }
        dst.sync_all().unwrap();
        assert!(regular(&dst.metadata().unwrap()));
        assert!(
            !workspace::extent_usage(&dst, 0..MIB, &|| Ok(()))
                .unwrap()
                .fully_written
        );
        assert_eq!(share(&dense, &dst, 0, MIB, &|| Ok(())).unwrap(), Some(0));
        assert_eq!(share(&dst, &dense, 0, MIB, &|| Ok(())).unwrap(), Some(0));
        assert_eq!(
            workspace::extent_usage(&dense, 0..MIB, &|| Ok(()))
                .unwrap()
                .exclusive,
            MIB
        );
    }
}
