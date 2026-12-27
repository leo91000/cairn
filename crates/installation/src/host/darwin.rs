use crate::error::Result;
use std::io;

/// `proc_pidinfo` flavors from XNU's `sys/proc_info.h` that `libc` lacks.
const PROC_PIDUNIQIDENTIFIERINFO: libc::c_int = 17;
const PROC_PIDCOALITIONINFO: libc::c_int = 20;
const PROC_PIDT_SHORTBSDINFO: libc::c_int = 13;

#[repr(C)]
#[derive(Default)]
struct UniqueIdentifiers {
    executable: [u8; 16],
    unique: u64,
    parent_unique: u64,
    reserved: [u64; 3],
}

/// Resource coalition first, then the scheduling coalition.
#[repr(C)]
#[derive(Default)]
struct Coalitions {
    ids: [u64; 2],
    reserved: [u64; 3],
}

/// Process facts that every account may read.
#[repr(C)]
#[derive(Default)]
struct Short {
    pid: u32,
    parent: u32,
    group: u32,
    status: u32,
    command: [u8; 16],
    flags: u32,
    ids: [u32; 6],
    reserved: u32,
}

/// One process instance. Darwin never reuses `unique` during a boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Process {
    pub pid: i32,
    /// The current parent: another process once the first one exited.
    pub parent: u32,
    pub unique: u64,
    /// The process that forked this one, even after it exits.
    pub parent_unique: u64,
    pub group: u32,
    pub uid: u32,
    pub stopped: bool,
}

/// `None` when the process is gone or belongs to an account we cannot inspect.
fn info<T: Default>(pid: i32, flavor: libc::c_int) -> Option<T> {
    let mut value = T::default();
    let size = size_of::<T>() as libc::c_int;
    let read = unsafe { libc::proc_pidinfo(pid, flavor, 0, (&raw mut value).cast(), size) };
    (read == size).then_some(value)
}

/// `None` once the process has exited, even before its parent collects it.
pub(crate) fn process(pid: i32) -> Option<Process> {
    let identifiers = info::<UniqueIdentifiers>(pid, PROC_PIDUNIQIDENTIFIERINFO)?;
    let short = info::<Short>(pid, PROC_PIDT_SHORTBSDINFO)?;
    Some(Process {
        pid,
        parent: short.parent,
        unique: identifiers.unique,
        parent_unique: identifiers.parent_unique,
        group: short.group,
        uid: short.ids[0],
        stopped: short.status == libc::SSTOP,
    })
}

pub(crate) fn processes() -> io::Result<Vec<i32>> {
    loop {
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if count <= 0 {
            return Err(io::Error::last_os_error());
        }
        // The table can grow between both calls. A full buffer may be partial.
        let mut pids = vec![0i32; count as usize + 256];
        let bytes = (pids.len() * size_of::<i32>()) as libc::c_int;
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if count <= 0 {
            return Err(io::Error::last_os_error());
        }
        if (count as usize) < pids.len() {
            pids.truncate(count as usize);
            pids.retain(|pid| *pid > 0);
            return Ok(pids);
        }
    }
}

/// launchd gives every job its own resource coalition. Descendants inherit it
/// even when they start another session or outlive their parent.
pub(crate) fn coalition(pid: i32) -> Option<u64> {
    info::<Coalitions>(pid, PROC_PIDCOALITIONINFO)
        .map(|value| value.ids[0])
        .filter(|id| *id != 0)
}

pub(crate) fn coalition_members(id: u64) -> io::Result<Vec<i32>> {
    let mut members = processes()?;
    members.retain(|pid| coalition(*pid) == Some(id));
    Ok(members)
}

fn sysctl<const N: usize>(name: &std::ffi::CStr) -> io::Result<([u8; N], usize)> {
    let mut value = [0; N];
    let mut size = N;
    let status = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((value, size))
}

pub(crate) fn boot_id() -> io::Result<String> {
    let (value, _) = sysctl::<64>(c"kern.bootsessionuuid")?;
    let text = std::ffi::CStr::from_bytes_until_nul(&value).map_err(io::Error::other)?;
    let id = uuid::Uuid::parse_str(text.to_str().map_err(io::Error::other)?)
        .map_err(io::Error::other)?;
    Ok(id.to_string())
}

/// Start time of a process that has not exited, for the node's own account.
pub(crate) async fn process_start(pid: u32) -> Result<Option<String>> {
    let Ok(pid) = i32::try_from(pid) else {
        return Ok(None);
    };
    let mut basic = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            basic.as_mut_ptr().cast(),
            size,
        )
    };
    if read != size {
        return Ok(None);
    }
    let basic = unsafe { basic.assume_init() };
    let started = basic.pbi_start_tvsec * 1_000_000 + basic.pbi_start_tvusec;
    Ok(Some(started.to_string()))
}

pub(crate) fn memory_mi_b() -> Result<u64> {
    let (value, _) = sysctl::<8>(c"hw.memsize")?;
    Ok(u64::from_ne_bytes(value) / 1_048_576)
}

/// Free memory plus the file cache that the system can drop at once.
pub(crate) fn available_memory_mi_b() -> io::Result<u64> {
    let mut statistics = std::mem::MaybeUninit::<libc::vm_statistics64>::zeroed();
    let mut count = libc::HOST_VM_INFO64_COUNT;
    #[allow(deprecated)]
    let host = unsafe { libc::mach_host_self() };
    let status = unsafe {
        libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            statistics.as_mut_ptr().cast(),
            &raw mut count,
        )
    };
    if status != 0 {
        return Err(io::Error::other("Memory statistics are unavailable"));
    }
    let statistics = unsafe { statistics.assume_init() };
    let pages = u64::from(statistics.free_count) + u64::from(statistics.external_page_count);
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
    Ok(pages * size / 1_048_576)
}

pub(crate) fn cpu_count() -> Result<usize> {
    Ok(std::thread::available_parallelism()?.get())
}

pub(crate) fn mount_points() -> io::Result<Vec<std::path::PathBuf>> {
    use std::os::unix::ffi::OsStrExt;

    loop {
        let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut volumes: Vec<libc::statfs> = Vec::with_capacity(count as usize + 16);
        let bytes = (volumes.capacity() * size_of::<libc::statfs>()) as libc::c_int;
        let count = unsafe { libc::getfsstat(volumes.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        if (count as usize) < volumes.capacity() {
            unsafe { volumes.set_len(count as usize) };
            return Ok(volumes
                .iter()
                .map(|volume| {
                    let path = unsafe { std::ffi::CStr::from_ptr(volume.f_mntonname.as_ptr()) };
                    std::ffi::OsStr::from_bytes(path.to_bytes()).into()
                })
                .collect());
        }
    }
}

/// The current path of an open directory, wherever it was moved.
pub(crate) fn open_directory_path(directory: &std::fs::File) -> io::Result<std::path::PathBuf> {
    use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};

    let mut path = [0u8; libc::PATH_MAX as usize];
    if unsafe { libc::fcntl(directory.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let path = std::ffi::CStr::from_bytes_until_nul(&path).map_err(io::Error::other)?;
    Ok(std::ffi::OsStr::from_bytes(path.to_bytes()).into())
}

/// Memory that a process group's members hold, compressed pages included.
pub(crate) fn memory_footprint(pid: i32) -> u64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    let status =
        unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, usage.as_mut_ptr().cast()) };
    if status != 0 {
        return 0;
    }
    unsafe { usage.assume_init() }.ri_phys_footprint
}

/// Each installed version keeps its own directory, so this path stays the same file.
pub(crate) fn running_executable() -> io::Result<String> {
    std::env::current_exe()?
        .into_os_string()
        .into_string()
        .map_err(|_| io::Error::other("The executable path is not text"))
}
