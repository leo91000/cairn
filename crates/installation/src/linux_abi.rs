//! Linux-shaped `libc` surface for macOS builds.
//!
//! The Linux execution backends share modules with portable policy, planning
//! and storage code. Files that name Linux-only kernel interfaces import this
//! module as `libc`, so every other target compiles the same source.
//!
//! Interfaces with a Darwin equivalent keep their meaning here. All others fail
//! with `ENOSYS`: a Linux backend must never appear to work on another kernel.
#![allow(
    dead_code,
    non_camel_case_types,
    non_upper_case_globals,
    clippy::missing_safety_doc
)]

pub use ::libc::*;

/// Darwin's monotonic clock keeps counting while the machine sleeps.
pub const CLOCK_BOOTTIME: clockid_t = ::libc::CLOCK_MONOTONIC;
/// Directory pins are opened for reading; Darwin has no path-only descriptor.
pub const O_PATH: c_int = 0;
pub const O_DIRECT: c_int = 0;
pub const O_NOATIME: c_int = 0;
/// Reserved for calls that already fail on Darwin. No open flag has this bit.
pub const O_TMPFILE: c_int = 0x4000_0000;

pub const S_IFMT: u32 = ::libc::S_IFMT as u32;
pub const S_IFREG: u32 = ::libc::S_IFREG as u32;
pub const S_IFIFO: u32 = ::libc::S_IFIFO as u32;
pub const S_IFLNK: u32 = ::libc::S_IFLNK as u32;
pub const S_IFDIR: u32 = ::libc::S_IFDIR as u32;

pub const __WALL: c_int = 0;
pub const P_PIDFD: idtype_t = ::libc::P_PID;

pub const CGROUP2_SUPER_MAGIC: c_long = 0x6367_7270;
pub const TMPFS_MAGIC: c_long = 0x0102_1994;
pub const CLONE_FS: c_int = 0x200;
pub const CLONE_NEWNS: c_int = 0x0002_0000;
pub const CLONE_NEWNET: c_int = 0x4000_0000;
pub const MS_NOSUID: c_ulong = 0x02;
pub const MS_NODEV: c_ulong = 0x04;
pub const MS_NOEXEC: c_ulong = 0x08;
pub const MS_BIND: c_ulong = 0x1000;
pub const MS_REC: c_ulong = 0x4000;
pub const MS_SLAVE: c_ulong = 0x0008_0000;
pub const MNT_DETACH: c_int = 2;
pub const UMOUNT_NOFOLLOW: c_int = 8;
pub const MADV_PAGEOUT: c_int = 21;
pub const AT_EMPTY_PATH: c_int = 0x1000;
pub const AT_STATX_DONT_SYNC: c_int = 0x4000;
pub const RESOLVE_NO_XDEV: u64 = 0x01;
pub const RESOLVE_NO_SYMLINKS: u64 = 0x04;
pub const RESOLVE_BENEATH: u64 = 0x08;
pub const STATX_BASIC_STATS: c_uint = 0x07ff;
pub const STATX_MNT_ID: c_uint = 0x1000;
pub const STATX_ATTR_MOUNT_ROOT: c_int = 0x2000;
pub const FALLOC_FL_KEEP_SIZE: c_int = 0x01;
pub const FALLOC_FL_PUNCH_HOLE: c_int = 0x02;
pub const POSIX_FADV_DONTNEED: c_int = 4;
pub const FICLONE: c_ulong = 0x4004_9409;

pub const PR_SET_DUMPABLE: c_int = 4;
pub const PR_CAPBSET_DROP: c_int = 24;
pub const PR_SET_CHILD_SUBREAPER: c_int = 36;
pub const PR_SET_NO_NEW_PRIVS: c_int = 38;
pub const PR_CAP_AMBIENT: c_int = 47;
/// Passed as an argument of `prctl`, never as its operation.
pub const PR_CAP_AMBIENT_LOWER: c_ulong = 3;

/// Linux numbers name unrelated Darwin calls, so none may reach the kernel.
/// `syscall` below ignores the value.
const UNSUPPORTED: c_long = -1;
pub const SYS_capget: c_long = UNSUPPORTED;
pub const SYS_capset: c_long = UNSUPPORTED;
pub const SYS_ioprio_get: c_long = UNSUPPORTED;
pub const SYS_ioprio_set: c_long = UNSUPPORTED;
pub const SYS_mount_setattr: c_long = UNSUPPORTED;
pub const SYS_move_mount: c_long = UNSUPPORTED;
pub const SYS_openat2: c_long = UNSUPPORTED;
pub const SYS_open_tree: c_long = UNSUPPORTED;
pub const SYS_pidfd_open: c_long = UNSUPPORTED;
pub const SYS_pidfd_send_signal: c_long = UNSUPPORTED;
pub const SYS_process_madvise: c_long = UNSUPPORTED;
pub const SYS_quotactl_fd: c_long = UNSUPPORTED;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct open_how {
    pub flags: u64,
    pub mode: u64,
    pub resolve: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct statx {
    pub stx_mask: u32,
    pub stx_attributes: u64,
    pub stx_attributes_mask: u64,
    pub stx_mnt_id: u64,
}

/// Linux field widths, filled from Darwin's `statvfs`.
#[derive(Clone, Copy, Debug, Default)]
pub struct statvfs {
    pub f_bsize: c_ulong,
    pub f_frsize: c_ulong,
    pub f_blocks: u64,
    pub f_bfree: u64,
    pub f_bavail: u64,
    pub f_files: u64,
    pub f_ffree: u64,
    pub f_favail: u64,
    pub f_flag: c_ulong,
}

#[derive(Clone, Copy)]
pub struct statfs {
    pub f_type: c_long,
    pub f_bsize: c_long,
    pub f_frsize: c_long,
    pub f_blocks: u64,
    pub f_bfree: u64,
    pub f_bavail: u64,
    pub f_files: u64,
    pub f_ffree: u64,
    pub f_fsid: fsid_t,
}

fn unsupported() -> c_int {
    unsafe { *::libc::__error() = ::libc::ENOSYS };
    -1
}

/// Receives Linux's variadic system calls without entering the Darwin kernel.
#[unsafe(no_mangle)]
extern "C" fn cairn_unsupported_syscall(_number: c_long) -> c_long {
    unsupported().into()
}

unsafe extern "C" 

{
    #[link_name = "cairn_unsupported_syscall"]
    pub fn syscall(number: c_long, ...) -> c_long;
}

fn volume(raw: &::libc::statvfs) -> statvfs {
    statvfs {
        f_bsize: raw.f_bsize,
        f_frsize: raw.f_frsize,
        f_blocks: raw.f_blocks.into(),
        f_bfree: raw.f_bfree.into(),
        f_bavail: raw.f_bavail.into(),
        f_files: raw.f_files.into(),
        f_ffree: raw.f_ffree.into(),
        f_favail: raw.f_favail.into(),
        f_flag: raw.f_flag,
    }
}

pub unsafe fn statvfs(path: *const c_char, output: *mut statvfs) -> c_int {
    let mut raw = std::mem::MaybeUninit::<::libc::statvfs>::uninit();
    let status = unsafe { ::libc::statvfs(path, raw.as_mut_ptr()) };
    if status == 0 {
        unsafe { output.write(volume(&raw.assume_init())) };
    }
    status
}

pub unsafe fn fstatvfs(fd: c_int, output: *mut statvfs) -> c_int {
    let mut raw = std::mem::MaybeUninit::<::libc::statvfs>::uninit();
    let status = unsafe { ::libc::fstatvfs(fd, raw.as_mut_ptr()) };
    if status == 0 {
        unsafe { output.write(volume(&raw.assume_init())) };
    }
    status
}

fn filesystem(volume: statvfs, id: fsid_t) -> statfs {
    let block = volume.f_frsize as c_long;
    statfs {
        // Never matches a Linux magic number.
        f_type: 0,
        f_bsize: block,
        f_frsize: block,
        f_blocks: volume.f_blocks,
        f_bfree: volume.f_bfree,
        f_bavail: volume.f_bavail,
        f_files: volume.f_files,
        f_ffree: volume.f_ffree,
        f_fsid: id,
    }
}

pub unsafe fn statfs(path: *const c_char, output: *mut statfs) -> c_int {
    let mut volume = statvfs::default();
    let mut raw = std::mem::MaybeUninit::<::libc::statfs>::uninit();
    if unsafe { self::statvfs(path, &raw mut volume) } != 0
        || unsafe { ::libc::statfs(path, raw.as_mut_ptr()) } != 0
    {
        return -1;
    }
    unsafe { output.write(filesystem(volume, raw.assume_init().f_fsid)) };
    0
}

pub unsafe fn fstatfs(fd: c_int, output: *mut statfs) -> c_int {
    let mut volume = statvfs::default();
    let mut raw = std::mem::MaybeUninit::<::libc::statfs>::uninit();
    if unsafe { self::fstatvfs(fd, &raw mut volume) } != 0
        || unsafe { ::libc::fstatfs(fd, raw.as_mut_ptr()) } != 0
    {
        return -1;
    }
    unsafe { output.write(filesystem(volume, raw.assume_init().f_fsid)) };
    0
}

/// Darwin flushes one file's data and the drive cache, which also commits the
/// metadata transactions that preceded it.
pub unsafe fn syncfs(fd: c_int) -> c_int {
    unsafe { ::libc::fcntl(fd, ::libc::F_FULLFSYNC) }
}

pub fn major(device: u64) -> c_uint {
    ::libc::major(device as ::libc::dev_t) as c_uint
}

pub fn minor(device: u64) -> c_uint {
    ::libc::minor(device as ::libc::dev_t) as c_uint
}

pub fn makedev(major: c_uint, minor: c_uint) -> u64 {
    ::libc::makedev(major as i32, minor as i32) as u64
}

pub unsafe fn prctl(_: c_int, _: c_ulong, _: c_ulong, _: c_ulong, _: c_ulong) -> c_int {
    unsupported()
}

pub unsafe fn unshare(_: c_int) -> c_int {
    unsupported()
}

pub unsafe fn setns(_: c_int, _: c_int) -> c_int {
    unsupported()
}

pub unsafe fn mount(
    _: *const c_char,
    _: *const c_char,
    _: *const c_char,
    _: c_ulong,
    _: *const c_void,
) -> c_int {
    unsupported()
}

pub unsafe fn umount2(_: *const c_char, _: c_int) -> c_int {
    unsupported()
}

pub unsafe fn fallocate(_: c_int, _: c_int, _: off_t, _: off_t) -> c_int {
    unsupported()
}

/// Returns its error, as the POSIX functions do.
pub unsafe fn posix_fallocate(_: c_int, _: off_t, _: off_t) -> c_int {
    ::libc::ENOSYS
}

pub unsafe fn posix_fadvise(_: c_int, _: off_t, _: off_t, _: c_int) -> c_int {
    ::libc::ENOSYS
}

pub unsafe fn statx(_: c_int, _: *const c_char, _: c_int, _: c_uint, _: *mut self::statx) -> c_int {
    unsupported()
}

pub unsafe fn getxattr(_: *const c_char, _: *const c_char, _: *mut c_void, _: size_t) -> ssize_t {
    unsupported() as ssize_t
}

pub unsafe fn lgetxattr(_: *const c_char, _: *const c_char, _: *mut c_void, _: size_t) -> ssize_t {
    unsupported() as ssize_t
}

pub unsafe fn setxattr(
    _: *const c_char,
    _: *const c_char,
    _: *const c_void,
    _: size_t,
    _: c_int,
) -> c_int {
    unsupported()
}

pub unsafe fn lsetxattr(
    _: *const c_char,
    _: *const c_char,
    _: *const c_void,
    _: size_t,
    _: c_int,
) -> c_int {
    unsupported()
}
