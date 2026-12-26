//! Unix-named extension traits, limited to operations with a Windows meaning.
pub(crate) mod unix {
    pub(crate) mod ffi {
        use std::ffi::{OsStr, OsString};

        pub(crate) trait OsStrExt {
            /// The platform encoding of a name. Use it only for hashing,
            /// ordering and length limits, never to rebuild a path.
            fn as_bytes(&self) -> &[u8];
        }

        impl OsStrExt for OsStr {
            fn as_bytes(&self) -> &[u8] {
                self.as_encoded_bytes()
            }
        }

        pub(crate) trait OsStringExt: Sized {
            fn from_vec(bytes: Vec<u8>) -> Self;
        }

        impl OsStringExt for OsString {
            fn from_vec(bytes: Vec<u8>) -> Self {
                String::from_utf8_lossy(&bytes).into_owned().into()
            }
        }
    }

    pub(crate) mod fs {
        use std::{
            fs::{File, Metadata, OpenOptions, Permissions},
            io,
            os::windows::fs::FileExt as _,
            path::Path,
        };

        /// Files inherit the access list of their private parent directory, so
        /// Unix mode bits have no separate effect.
        pub(crate) trait OpenOptionsExt {
            fn mode(&mut self, mode: u32) -> &mut Self;

            fn custom_flags(&mut self, flags: u32) -> &mut Self;
        }

        impl OpenOptionsExt for OpenOptions {
            fn mode(&mut self, _mode: u32) -> &mut Self {
                self
            }

            fn custom_flags(&mut self, flags: u32) -> &mut Self {
                std::os::windows::fs::OpenOptionsExt::custom_flags(self, flags)
            }
        }

        /// Tokio has the same methods on Unix without an extension trait.
        impl OpenOptionsExt for tokio::fs::OpenOptions {
            fn mode(&mut self, _mode: u32) -> &mut Self {
                self
            }

            fn custom_flags(&mut self, flags: u32) -> &mut Self {
                Self::custom_flags(self, flags)
            }
        }

        pub(crate) trait DirBuilderExt {
            fn mode(&mut self, mode: u32) -> &mut Self;
        }

        impl DirBuilderExt for std::fs::DirBuilder {
            fn mode(&mut self, _mode: u32) -> &mut Self {
                self
            }
        }

        /// Only the owner write bit exists on Windows, as the read-only flag.
        pub(crate) trait PermissionsExt {
            fn mode(&self) -> u32;

            fn from_mode(mode: u32) -> Self;
        }

        impl PermissionsExt for Permissions {
            fn mode(&self) -> u32 {
                if self.readonly() { 0o555 } else { 0o755 }
            }

            fn from_mode(mode: u32) -> Self {
                // Permissions has no constructor. The executable that is
                // running always exists and its writable form is the base.
                let mut permissions = std::env::current_exe()
                    .and_then(std::fs::metadata)
                    .expect("metadata of the running executable")
                    .permissions();
                permissions.set_readonly(mode & 0o200 == 0);
                permissions
            }
        }

        /// Windows metadata has no inode or link count without an open handle.
        /// Use [`file_identity`](super::super::file_identity) for identity checks.
        pub(crate) trait MetadataExt {
            fn mode(&self) -> u32;

            fn mtime(&self) -> i64;

            fn mtime_nsec(&self) -> i64;

            fn ctime(&self) -> i64;

            fn ctime_nsec(&self) -> i64;
        }

        /// 100 ns intervals since 1601 as seconds and nanoseconds since 1970.
        fn unix_time(value: u64) -> (i64, i64) {
            const EPOCH: i64 = 11_644_473_600;
            let seconds = (value / 10_000_000) as i64 - EPOCH;
            (seconds, (value % 10_000_000) as i64 * 100)
        }

        impl MetadataExt for Metadata {
            fn mode(&self) -> u32 {
                self.permissions().mode()
            }

            fn mtime(&self) -> i64 {
                unix_time(std::os::windows::fs::MetadataExt::last_write_time(self)).0
            }

            fn mtime_nsec(&self) -> i64 {
                unix_time(std::os::windows::fs::MetadataExt::last_write_time(self)).1
            }

            fn ctime(&self) -> i64 {
                unix_time(std::os::windows::fs::MetadataExt::creation_time(self)).0
            }

            fn ctime_nsec(&self) -> i64 {
                unix_time(std::os::windows::fs::MetadataExt::creation_time(self)).1
            }
        }

        pub(crate) trait FileExt {
            fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize>;

            fn read_exact_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<()>;

            fn write_all_at(&self, buffer: &[u8], offset: u64) -> io::Result<()>;
        }

        impl FileExt for File {
            fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
                self.seek_read(buffer, offset)
            }

            fn read_exact_at(&self, mut buffer: &mut [u8], mut offset: u64) -> io::Result<()> {
                while !buffer.is_empty() {
                    let count = self.seek_read(buffer, offset)?;
                    if count == 0 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                    buffer = &mut buffer[count..];
                    offset += count as u64;
                }
                Ok(())
            }

            fn write_all_at(&self, mut buffer: &[u8], mut offset: u64) -> io::Result<()> {
                while !buffer.is_empty() {
                    let count = self.seek_write(buffer, offset)?;
                    if count == 0 {
                        return Err(io::ErrorKind::WriteZero.into());
                    }
                    buffer = &buffer[count..];
                    offset += count as u64;
                }
                Ok(())
            }
        }

        /// Directory links need another flag than file links. A dangling target
        /// becomes a file link, as `ln -s` does in Git for Windows; see
        /// `fs::settle_links` for targets that appear later.
        pub(crate) fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
            // Windows does not resolve a stored target that holds `/`.
            let target = target.as_ref().to_string_lossy().replace('/', "\\");
            let (target, link) = (Path::new(&target), link.as_ref());
            let resolved = link
                .parent()
                .map_or_else(|| target.to_owned(), |parent| parent.join(target));
            if !crate::platform::fs::remote(target) && resolved.is_dir() {
                std::os::windows::fs::symlink_dir(target, link)
            } else {
                std::os::windows::fs::symlink_file(target, link)
            }
        }
    }
}

/// Identity of an open file: volume serial number, file index and link count.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FileIdentity {
    pub volume: u32,
    pub index: u64,
    pub links: u32,
}

pub(crate) fn file_identity(file: &std::fs::File) -> std::io::Result<FileIdentity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let mut information: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle stays open and the output structure is writable.
    super::check(unsafe {
        GetFileInformationByHandle(file.as_raw_handle(), &raw mut information)
    })?;
    Ok(FileIdentity {
        volume: information.dwVolumeSerialNumber,
        index: u64::from(information.nFileIndexHigh) << 32 | u64::from(information.nFileIndexLow),
        links: information.nNumberOfLinks,
    })
}

/// Identity of a path without following a final link.
pub(crate) fn path_identity(path: &std::path::Path) -> std::io::Result<FileIdentity> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };

    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    file_identity(&file)
}
