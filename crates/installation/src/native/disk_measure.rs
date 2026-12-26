//! Measures what a disk sustains, for the `diskShare` native IO setting.
#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;
use std::{
    alloc::{Layout, alloc, dealloc, handle_alloc_error},
    fs::{self, File},
    io::{Error, ErrorKind, Result},
    os::unix::fs::{FileExt, OpenOptionsExt},
    path::Path,
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

const MIB: u64 = 1024 * 1024;
const FILE: u64 = 4096 * MIB;
const BULK: usize = MIB as usize;
const PAGE: usize = 4096;
const WINDOW: Duration = Duration::from_millis(500);

/// An aligned buffer, as direct IO requires.
struct Buffer(*mut u8, Layout);

impl Buffer {
    fn random(size: usize) -> Self {
        let layout = Layout::from_size_align(size, PAGE).expect("valid layout");
        // SAFETY: the layout has a non-zero size.
        let start = unsafe { alloc(layout) };
        if start.is_null() {
            handle_alloc_error(layout);
        }
        let mut buffer = Self(start, layout);
        // SAFETY: the allocation spans `size` writable bytes, zeroed first.
        unsafe { start.write_bytes(0, size) };
        rand::fill(buffer.bytes());
        buffer
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the buffer owns this initialized allocation exclusively.
        unsafe { std::slice::from_raw_parts_mut(self.0, self.1.size()) }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: allocated with this layout in `random`.
        unsafe { dealloc(self.0, self.1) };
    }
}

#[derive(Clone, Copy)]
struct Load {
    write: bool,
    size: usize,
    random: bool,
    threads: u64,
}

/// Requests per second in the slowest quarter of the observed windows, so that
/// a burst absorbed by the disk's cache does not count as capacity.
fn sustained(mut windows: Vec<f64>) -> f64 {
    windows.sort_by(f64::total_cmp);
    let quarter = windows.len().div_ceil(4);
    windows[..quarter].iter().sum::<f64>() / quarter as f64
}

fn run(file: &File, load: Load, length: Duration) -> Result<f64> {
    let stop = AtomicBool::new(false);
    let done = AtomicU64::new(0);
    let next = AtomicU64::new(0);
    let slots = FILE / load.size as u64;
    thread::scope(|scope| {
        let workers: Vec<_> = (0..load.threads)
            .map(|_| {
                scope.spawn(|| -> Result<()> {
                    let mut buffer = Buffer::random(load.size);
                    let result = (|| {
                        while !stop.load(Relaxed) {
                            let slot = if load.random {
                                rand::random_range(0..slots)
                            } else {
                                next.fetch_add(1, Relaxed) % slots
                            };
                            let offset = slot * load.size as u64;
                            if load.write {
                                file.write_all_at(buffer.bytes(), offset)?;
                            } else {
                                file.read_exact_at(buffer.bytes(), offset)?;
                            }
                            done.fetch_add(1, Relaxed);
                        }
                        Ok(())
                    })();
                    // Do not keep loading the disk once one request failed.
                    stop.store(true, Relaxed);
                    result
                })
            })
            .collect();
        let start = Instant::now();
        let mut windows = Vec::new();
        let (mut then, mut before) = (start, 0);
        while start.elapsed() < length && !stop.load(Relaxed) {
            thread::sleep(WINDOW);
            let (now, count) = (Instant::now(), done.load(Relaxed));
            windows.push((count - before) as f64 / now.duration_since(then).as_secs_f64());
            (then, before) = (now, count);
        }
        stop.store(true, Relaxed);
        for worker in workers {
            worker.join().expect("disk worker panicked")?;
        }
        Ok(sustained(windows))
    })
}

fn free_bytes(directory: &Path) -> Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(directory.as_os_str().as_bytes())?;
    // SAFETY: `statvfs` is plain data and the kernel fills it on success.
    unsafe {
        let mut stats: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut stats) != 0 {
            return Err(Error::last_os_error());
        }
        Ok(stats.f_bavail * stats.f_frsize)
    }
}

/// Prints a `diskShare` object for the disk holding `directory`.
pub fn command(args: &[String]) -> Result<()> {
    let usage = || {
        Error::new(
            ErrorKind::InvalidInput,
            "Use native-disk-measure <directory on the backing disk> [<write seconds, 12 to 600>]",
        )
    };
    let (directory, seconds) = match args {
        [directory] => (directory, 12),
        [directory, seconds] => (directory, seconds.parse().map_err(|_| usage())?),
        _ => return Err(usage()),
    };
    if !(12..=600).contains(&seconds) {
        return Err(usage());
    }
    if Path::new(super::io_sharing::SHARE_RECORD).try_exists()? {
        return Err(Error::other(
            "Remove diskShare first. The active policy would limit the measurement.",
        ));
    }
    let directory = Path::new(directory);
    if free_bytes(directory)? < 4 * FILE {
        return Err(Error::other("The disk needs 16 GiB of free space."));
    }
    // An unnamed file disappears with the process, even if it is killed.
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_TMPFILE | libc::O_DIRECT)
        .open(directory)?;
    eprintln!(
        "Loading the disk for {} seconds or more. Keep it otherwise idle.",
        seconds + 20
    );

    let bulk = |write| Load {
        write,
        size: BULK,
        random: false,
        threads: 8,
    };
    let small = |write| Load {
        write,
        size: PAGE,
        random: true,
        threads: 32,
    };
    // Allocate every block first, so that later phases measure the disk
    // instead of the filesystem.
    let mut buffer = Buffer::random(BULK);
    for offset in (0..FILE).step_by(BULK) {
        file.write_all_at(buffer.bytes(), offset)?;
    }
    file.sync_all()?;
    let write = run(&file, bulk(true), Duration::from_secs(seconds))?;
    let read = run(&file, bulk(false), Duration::from_secs(6))?;
    let write_iops = run(&file, small(true), Duration::from_secs(8))?;
    let read_iops = run(&file, small(false), Duration::from_secs(6))?;
    let capacity = serde_json::json!({
        "diskShare": {
            "readMibS": read as u64,
            "writeMibS": write as u64,
            "readIops": read_iops as u64,
            "writeIops": write_iops as u64,
        }
    });
    println!("{}", serde_json::to_string_pretty(&capacity)?);
    eprintln!(
        "Many SSDs slow down once their write cache is full, so writeMibS and writeIops can \
         both be too high. Lower them to the rates the disk keeps after hundreds of GiB. A \
         longer bulk write phase before the small writes also gets closer to those rates."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cached_burst_does_not_count_as_capacity() {
        let windows = vec![
            3000.0, 3000.0, 3000.0, 3000.0, 900.0, 1100.0, 1200.0, 1200.0,
        ];
        assert_eq!(sustained(windows), 1000.0);
        assert_eq!(sustained(vec![5.0]), 5.0);
    }

    #[test]
    fn usage_errors_do_not_touch_the_disk() {
        assert!(command(&[]).is_err());
        assert!(command(&["/proc".into()]).is_err());
        for seconds in ["11", "601", "x"] {
            assert!(command(&["/tmp".into(), seconds.into()]).is_err());
        }
    }
}
