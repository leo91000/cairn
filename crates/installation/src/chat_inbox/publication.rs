//! Local steering hints. Arm before the first interval tick so publication
//! either precedes that read or queues a hint. Every adapter keeps polling:
//! guest tar imports, watch failures and directory replacement can miss events.
use std::path::Path;
use tokio_util::sync::CancellationToken;

pub(crate) struct Publication {
    #[cfg(target_os = "linux")]
    watch: Option<linux::Watch>,
}

impl Publication {
    pub(crate) fn new(directory: &Path) -> Self {
        #[cfg(not(target_os = "linux"))]
        let _ = directory;

        Self {
            #[cfg(target_os = "linux")]
            watch: linux::Watch::open(directory),
        }
    }

    pub(crate) async fn changed(&mut self, cancel: &CancellationToken) {
        #[cfg(not(target_os = "linux"))]
        let _ = cancel;

        #[cfg(target_os = "linux")]
        if let Some(watch) = &mut self.watch {
            // A select guard runs before parking. Stop may arrive alongside
            // the rename, so check the token after waking instead.
            if watch.changed().await && !cancel.is_cancelled() {
                return;
            }
            self.watch = None;
        }
        std::future::pending::<()>().await;
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        ffi::CString,
        fs::File,
        io::Read,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        },
        path::Path,
        time::{Duration, Instant},
    };
    use tokio::io::{Interest, unix::AsyncFd};

    const MAX_BATCHES: usize = 8;

    pub(super) struct Watch {
        fd: AsyncFd<File>,
        window: Instant,
        batches: usize,
    }

    impl Watch {
        pub(super) fn open(directory: &Path) -> Option<Self> {
            let path = CString::new(directory.as_os_str().as_bytes()).ok()?;

            // SAFETY: inotify_init1 takes only the flag bits below.
            let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            if raw < 0 {
                return None;
            }

            // SAFETY: raw is valid and has no other owner.
            let file = unsafe { File::from_raw_fd(raw) };

            // Watch the directory, since every atomic publication changes inode.
            let mask = libc::IN_MOVED_TO
                | libc::IN_ONLYDIR
                | libc::IN_DONT_FOLLOW
                | libc::IN_MOVE_SELF
                | libc::IN_DELETE_SELF;
            // SAFETY: both the descriptor and terminated path live through the call.
            if unsafe { libc::inotify_add_watch(file.as_raw_fd(), path.as_ptr(), mask) } < 0 {
                return None;
            }
            Some(Self {
                fd: AsyncFd::with_interest(file, Interest::READABLE).ok()?,
                window: Instant::now(),
                batches: 0,
            })
        }

        // Coalesce one bounded batch per read. Count unrelated traffic too,
        // and retire a noisy watch for the attempt instead of spinning.
        pub(super) async fn changed(&mut self) -> bool {
            loop {
                let Ok(Some(changed)) = self.fd.async_io(Interest::READABLE, read_batch).await
                else {
                    return false;
                };

                if self.window.elapsed() >= Duration::from_millis(250) {
                    self.window = Instant::now();
                    self.batches = 0;
                }
                self.batches += 1;
                if self.batches > MAX_BATCHES {
                    return false;
                }

                if changed {
                    return true;
                }
            }
        }
    }

    // Keep this buffer out of the adapters' hot select loops until readable.
    fn read_batch(mut file: &File) -> std::io::Result<Option<bool>> {
        let mut buffer = [0; 512];
        let n = file.read(&mut buffer)?;
        Ok(published(&buffer[..n]))
    }

    #[tokio::test]
    async fn overflow_and_excess_traffic_retire_the_watch() {
        let mut overflow = [0; size_of::<libc::inotify_event>()];
        let offset = std::mem::offset_of!(libc::inotify_event, mask);
        overflow[offset..offset + 4].copy_from_slice(&libc::IN_Q_OVERFLOW.to_ne_bytes());
        assert_eq!(published(&overflow), None);

        let directory = tempfile::tempdir().unwrap();
        let mut watch = Watch::open(directory.path()).unwrap();
        let temporary = directory.path().join("temporary");
        std::fs::write(&temporary, b"[]").unwrap();
        std::fs::rename(temporary, directory.path().join("messages.json")).unwrap();
        tokio::time::timeout(Duration::from_secs(2), watch.fd.readable())
            .await
            .unwrap()
            .unwrap()
            .retain_ready();

        watch.window = Instant::now();
        watch.batches = MAX_BATCHES;
        assert!(!watch.changed().await);
    }

    fn published(mut bytes: &[u8]) -> Option<bool> {
        if bytes.is_empty() {
            return None;
        }
        let mut found = false;
        while !bytes.is_empty() {
            let (header, rest) = bytes.split_at_checked(size_of::<libc::inotify_event>())?;
            // SAFETY: the complete fixed-size header contains only integers.
            let event = unsafe {
                header
                    .as_ptr()
                    .cast::<libc::inotify_event>()
                    .read_unaligned()
            };
            // Only MOVED_TO was requested for children. Overflow, ignored,
            // unmount and self events invalidate the watch.
            if event.mask & libc::IN_MOVED_TO == 0 {
                return None;
            }
            let (name, remaining) = rest.split_at_checked(event.len as usize)?;
            found |= event.mask & libc::IN_ISDIR == 0 && name.starts_with(b"messages.json\0");
            bytes = remaining;
        }
        Some(found)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::chat_inbox::{ADAPTER_LIMIT, publish, read};
    use std::{fs, time::Duration};
    use tokio::time::timeout;

    #[tokio::test]
    async fn repeated_replacements_survive_cancelled_waits_and_ignore_other_files() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("chat-input");
        fs::create_dir(&directory).unwrap();
        let mut publication = Publication::new(&directory);
        let cancel = CancellationToken::new();
        let target = directory.join("messages.json");

        for contents in [b"[1]", b"[2]"] {
            publish(root.path(), &directory.join("messages.json.bak"), vec![])
                .await
                .unwrap();
            assert!(
                timeout(Duration::from_millis(20), publication.changed(&cancel))
                    .await
                    .is_err()
            );

            // Publish before the next select, including on an initially empty directory.
            publish(root.path(), &target, contents.to_vec())
                .await
                .unwrap();
            timeout(Duration::from_secs(2), publication.changed(&cancel))
                .await
                .unwrap();
            assert_eq!(
                read(&directory, ADAPTER_LIMIT).await.unwrap().unwrap(),
                contents
            );
        }
    }

    #[tokio::test]
    async fn stop_while_parked_suppresses_an_already_queued_hint() {
        let root = tempfile::tempdir().unwrap();
        let mut publication = Publication::new(root.path());
        assert!(publication.watch.is_some());
        let cancel = CancellationToken::new();
        {
            let mut hint = std::pin::pin!(publication.changed(&cancel));
            assert!(futures_util::poll!(&mut hint).is_pending());

            publish(
                root.path(),
                &root.path().join("messages.json"),
                b"[]".to_vec(),
            )
            .await
            .unwrap();
            cancel.cancel();
            assert!(timeout(Duration::from_millis(100), hint).await.is_err());
        }
        assert!(publication.watch.is_none());
    }

    #[tokio::test]
    async fn unavailable_or_moved_directory_leaves_polling_in_control() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("chat-input");
        let mut missing = Publication::new(&directory);
        assert!(missing.watch.is_none());
        fs::create_dir(&directory).unwrap();
        let mut moved = Publication::new(&directory);

        fs::rename(&directory, root.path().join("old")).unwrap();
        fs::create_dir(&directory).unwrap();
        publish(
            root.path(),
            &directory.join("messages.json"),
            b"[]".to_vec(),
        )
        .await
        .unwrap();

        let watch = moved.watch.as_mut().unwrap();
        assert!(
            !timeout(Duration::from_secs(2), watch.changed())
                .await
                .unwrap()
        );
        let cancel = CancellationToken::new();
        tokio::select! {
            () = missing.changed(&cancel) => panic!("unexpected hint"),
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
        }

        assert_eq!(
            read(&directory, ADAPTER_LIMIT).await.unwrap().unwrap(),
            b"[]"
        );
    }
}
