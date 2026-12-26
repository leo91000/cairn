//! Share the disk proportionally through the kernel where it can. Elsewhere, lend
//! idle bandwidth to one attempt, a qualified pair or a busy group. Otherwise
//! split the protected slice among sustained bulk transfers, or give one of them
//! what its light peers leave unused.
//! systemd retains the conservative configuration on both units. Only the
//! running kernel cgroups and the backing disk's `io.cost` policy change, never the
//! queue of the loop or disk.
use std::{
    collections::HashMap,
    fs,
    io::{Error, Result, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

mod group;
mod mixed;
mod pair;
mod share;
pub(super) mod stale;
mod tuning;

const MIB: u64 = 1 << 20;
pub(super) const ATTEMPT: u64 = 64 * MIB;
pub(super) const SLICE: u64 = 256 * MIB;
const MAX: u64 = 8192 * MIB;
const SAMPLE: Duration = Duration::from_millis(100);
const ACTIVE: Duration = Duration::from_millis(300);
// One short flush or an unrelated burst can fill a single window. Probe again
// soon, and take the long pause only when saturation returns or persists.
const ISOLATED: Duration = Duration::from_secs(1);
const RECURRENCE: Duration = Duration::from_secs(10);

fn device(id: u64) -> String {
    format!("{}:{}", libc::major(id), libc::minor(id))
}

// A mount can obscure the original image path without changing the open
// backing file. Ask the kernel about the attachment, never resolve the name.
fn loop_backing(pool: u64) -> Result<u64> {
    use std::os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, OpenOptionsExt},
    };

    const LOOP_GET_STATUS64: libc::c_ulong = 0x4c05;

    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(format!("/dev/loop{}", libc::minor(pool)))?;
    let metadata = file.metadata()?;
    if !metadata.file_type().is_block_device() || metadata.rdev() != pool {
        return Err(Error::other("unexpected loop device"));
    }

    // linux/loop.h: loop_info64 starts with lo_device, lo_inode and
    // lo_rdevice, followed by two u64s, four u32s, 160 bytes and two u64s.
    let mut info = [0u64; 29];
    // SAFETY: the ioctl writes the fixed 232-byte ABI to aligned storage.
    if unsafe { libc::ioctl(file.as_raw_fd(), LOOP_GET_STATUS64 as _, info.as_mut_ptr()) } != 0 {
        return Err(Error::last_os_error());
    }
    if info[2] != 0 || info[0] == 0 {
        return Err(Error::other("unsupported loop backing device"));
    }
    Ok(info[0])
}

struct Pool {
    id: String,
    block: PathBuf,
    disk: PathBuf,
    ratio: u64,
}

impl Pool {
    fn open(mount: &fs::File, ratio: u64) -> Result<Self> {
        let dev = mount.metadata()?.dev();
        let backing = if libc::major(dev) == 7 {
            Some(loop_backing(dev)?)
        } else {
            None
        };
        Self::open_in(device(dev), Path::new("/sys/dev/block"), ratio, backing)
    }

    fn open_in(id: String, sys: &Path, ratio: u64, backing: Option<u64>) -> Result<Self> {
        let block = sys.join(&id);
        let disk = if let Some(backing) = backing {
            let mut disk = sys.join(device(backing)).canonicalize()?;
            if disk.join("partition").try_exists()? {
                disk.pop();
            }
            disk
        } else {
            // Require a whole hardware-backed device. Partitions share the
            // writeback state, and virtual stacks may hide other queues.
            if block.join("partition").try_exists()? {
                return Err(Error::other("unknown native pool disk"));
            }
            block.clone()
        };
        if !disk.join("device").try_exists()?
            || disk.join("loop").try_exists()?
            || disk.join("slaves").read_dir()?.next().is_some()
            || fs::read_to_string(disk.join("queue/rotational"))?.trim() != "0"
        {
            return Err(Error::other("unsupported native backing disk"));
        }
        let pool = Self {
            id,
            block,
            disk,
            ratio,
        };
        pool.stats()?;
        Ok(pool)
    }

    fn stats(&self) -> Result<[Stats; 2]> {
        let ratio = fs::read_to_string(self.block.join("bdi/max_ratio_fine"))?;
        if ratio.trim().parse::<u64>().ok() != Some(self.ratio)
            || (self.disk != self.block
                && fs::read_to_string(self.block.join("loop/dio"))?.trim() != "1")
            || fs::read_to_string(self.block.join("bdi/strict_limit"))?.trim() != "1"
        {
            return Err(Error::other(
                "native direct IO or writeback bound unavailable",
            ));
        }
        let pool = Stats::read(&self.block)?;
        let disk = if self.block == self.disk {
            pool
        } else {
            Stats::read(&self.disk)?
        };
        Ok([pool, disk])
    }
}

#[derive(Default, Copy, Clone)]
struct Stats {
    bytes: u64,
    read_bytes: u64,
    operations: u64,
    millis: u64,
    pending: u64,
    busy: u64,
}

impl Stats {
    fn read(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path.join("stat"))?;
        let mut fields = text.split_whitespace();
        let mut values = [0u64; 10];
        for field in &mut values {
            *field = fields
                .next()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| Error::other("invalid block stats"))?;
        }
        Ok(Self {
            read_bytes: values[2].saturating_mul(512),
            bytes: values[2].saturating_add(values[6]).saturating_mul(512),
            operations: values[0].saturating_add(values[4]),
            millis: values[3].saturating_add(values[7]),
            pending: values[8],
            busy: values[9],
        })
    }

    // Reject a congested queue even when no requests have completed yet.
    fn quiet_bytes(self, previous: Self) -> Option<u64> {
        let operations = self.operations.checked_sub(previous.operations)?;
        let millis = self.millis.checked_sub(previous.millis)?;
        let busy = self.busy.checked_sub(previous.busy)?;
        let bytes = self.bytes.checked_sub(previous.bytes)?;
        // Writeback can complete a large batch in a short part of a window.
        let latency = if busy < 40 { 15 } else { 2 };
        (self.pending <= 8 && millis <= operations.saturating_mul(latency)).then_some(bytes)
    }

    fn saturated(self, previous: Self, elapsed: Duration) -> bool {
        // A delayed tick must not look like a faster disk. Require over
        // 75% busy at less than 320 MiB/s over the actual observation.
        let busy = Duration::from_millis(self.busy.saturating_sub(previous.busy));
        let bytes = self.bytes.saturating_sub(previous.bytes);
        busy > elapsed.mul_f64(0.75) && (bytes as f64) < (320 * MIB) as f64 * elapsed.as_secs_f64()
    }

    fn cooldown(self, previous: Self, elapsed: Duration) -> Option<Duration> {
        if !self.saturated(previous, elapsed) {
            return None;
        }
        self.pressure_delay(previous, elapsed)
    }

    fn pressure_delay(self, previous: Self, elapsed: Duration) -> Option<Duration> {
        // A stream of fast small requests can keep the disk busy at low
        // bandwidth. Yield immediately, but don't infer slow bulk transfers.
        let ops = self.operations.checked_sub(previous.operations)?;
        let millis = self.millis.checked_sub(previous.millis)?;
        let bytes = self.bytes.checked_sub(previous.bytes)?;
        let fast_small = self.pending <= 8
            && ops as f64 >= 8_000.0 * elapsed.as_secs_f64()
            && bytes <= ops.saturating_mul(16 * 1024)
            && millis.saturating_mul(4) < ops;
        Some(if fast_small {
            ACTIVE
        } else {
            Duration::from_secs(30)
        })
    }
}

type Pair = [u64; 2];

fn counters(path: &Path, id: &str, names: [&str; 2]) -> Result<Option<Pair>> {
    let text = fs::read_to_string(path)?;
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() != Some(id) {
            continue;
        }
        if fields.clone().next().is_none() {
            return Ok(None);
        }
        let value = |name| {
            fields
                .clone()
                .filter_map(|s| s.split_once('='))
                .find(|(key, _)| *key == name)
                .and_then(|(_, n)| {
                    if n == "max" && (names == BANDWIDTH || names == ["riops", "wiops"]) {
                        Some(u64::MAX)
                    } else {
                        n.parse().ok()
                    }
                })
                .ok_or_else(|| Error::other("invalid native IO counters"))
        };
        return Ok(Some([value(names[0])?, value(names[1])?]));
    }
    Ok(None)
}

const BANDWIDTH: [&str; 2] = ["rbps", "wbps"];

// One io.max command for both directions. Omit settings we aren't changing.
fn set(path: &Path, id: &str, previous: Pair, next: Pair) -> Result<()> {
    if previous == next {
        return Ok(());
    }
    let mut command = id.to_owned();
    for (i, name) in BANDWIDTH.iter().enumerate() {
        if previous[i] != next[i] {
            if next[i] == u64::MAX {
                command.push_str(&format!(" {name}=max"));
            } else {
                command.push_str(&format!(" {name}={}", next[i]));
            }
        }
    }
    fs::OpenOptions::new()
        .write(true)
        .open(path.join("io.max"))?
        .write_all(command.as_bytes())
}

fn change(path: &Path, id: &str, previous: Pair, next: Pair) -> Result<()> {
    if counters(&path.join("io.max"), id, BANDWIDTH)? != Some(previous) {
        return Err(Error::other("native IO caps changed"));
    }
    set(path, id, previous, next)
}

type Loans = HashMap<PathBuf, Pair>;

// A single batch can be waiting at io.max before the first io.stat charge.
// memory.stat covers all devices, so this signal alone can only lend the
// existing slice limit, for a bounded time. Never use it to raise the slice.
const WRITEBACK_BATCH: u64 = 16 * MIB;

#[cfg_attr(test, derive(Clone))]
struct ActiveAttempt {
    path: PathBuf,
    delta: Pair,
    recent: [bool; 2],
    batch: bool,
    sustained: [bool; 2],
}

impl ActiveAttempt {
    fn light(&self) -> bool {
        !self.batch && self.delta.iter().all(|&bytes| bytes < MIB)
    }
}

#[derive(Default)]
struct Demand {
    bytes: Pair,
    last: [Option<Instant>; 2],
    armed: bool,
    batch: Option<Instant>,
    bulk: [bool; 2],
}

impl Demand {
    fn pending_batch(&mut self, path: &Path, now: Instant) -> Result<bool> {
        let memory = fs::read_to_string(path.join("memory.stat"))?;
        let pending = memory
            .lines()
            .find_map(|line| line.strip_prefix("file_writeback "))
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or_else(|| Error::other("invalid native writeback counter"))?;
        // A fresh baseline (also after lost samples) must observe a low
        // counter first. A stalled batch cannot renew its own loan.
        if pending < WRITEBACK_BATCH {
            self.armed = true;
            self.batch = None;
        } else if self.armed {
            self.armed = false;
            self.batch = Some(now);
        }
        Ok(self
            .batch
            .is_some_and(|start| now.duration_since(start) < Duration::from_secs(1)))
    }
}

// A transient slice can be empty during activation or collection. Only
// account the matching service root, never traverse delegated descendants.
fn service_path(slice: &Path, group: &Path) -> Result<Option<PathBuf>> {
    let invalid = || Error::other("unexpected native workload group");
    let name = slice
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(invalid)?;
    let prefix = name.strip_suffix(".slice").unwrap_or(name);
    let key = group
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix(prefix))
        .and_then(|s| s.strip_prefix('-'))
        .and_then(|s| s.strip_suffix(".slice"))
        .ok_or_else(invalid)?;
    if key.len() != 32 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let mut found = None;
    for entry in group.read_dir()? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let unit = entry.file_name();
        let attempt = unit
            .to_str()
            .and_then(|s| s.strip_prefix("cairn-native-"))
            .and_then(|s| s.strip_suffix(".service"))
            .ok_or_else(invalid)?;
        super::systemd::unit(attempt).map_err(|_| invalid())?;
        if !key.eq_ignore_ascii_case(&attempt.replace('-', "")) || found.is_some() {
            return Err(invalid());
        }
        found = Some(entry.path());
    }
    Ok(found)
}

#[derive(Default)]
struct Policy {
    tuning: tuning::Tuning,
    group: group::Group,
    capacity: mixed::Capacity,
    attempts: HashMap<PathBuf, Demand>,
    previous: Option<([Stats; 2], Instant)>,
    retry: Option<Instant>,
    saturated: Option<Instant>,
    alerts: Vec<Instant>,
    beside_peer: bool,
}

impl Policy {
    fn discard_samples(&mut self) {
        // A disappearing service invalidates deltas, not the disk cooldown
        // or the saturation history that decides its length.
        self.group = group::Group::default();
        self.beside_peer = false;
        self.previous = None;
        self.capacity = mixed::Capacity::default();
        self.attempts.clear();
    }

    /// Pauses loans after the short watch saw pressure. `slow` reports a late
    /// interval that was saturated throughout, not merely observed late.
    fn alert(&mut self, delay: Duration, qualified: bool, slow: bool, now: Instant) {
        let delay = if self.beside_peer && !slow {
            // A few milliseconds are weak evidence, and the light peers still
            // have their reserved rate. Ending the loan is enough at first.
            self.back_off(delay.min(ISOLATED), now)
        } else {
            if delay > ISOLATED {
                self.saturated = Some(now);
            }
            if qualified {
                delay.min(ISOLATED)
            } else {
                delay
            }
        };
        self.retry = self.retry.max(Some(now + delay));
        self.discard_samples();
    }

    /// Lengthens the pause once pressure has ended three loans beside light
    /// peers in a short time, whatever the kind of pressure.
    fn back_off(&mut self, delay: Duration, now: Instant) -> Duration {
        self.alerts
            .retain(|&at| now.duration_since(at) < RECURRENCE);
        self.alerts.push(now);
        if self.alerts.len() < 3 {
            return delay;
        }
        self.alerts.clear();
        Duration::from_secs(30)
    }

    fn confirm_saturation(&mut self, delay: Duration, late: bool, now: Instant) -> Duration {
        // Fast small requests already use a shorter pause and say nothing
        // about the disk's ability to sustain a bulk transfer.
        if delay <= ISOLATED {
            return delay;
        }

        let recurring = self
            .saturated
            .replace(now)
            .is_some_and(|last| now.duration_since(last) < RECURRENCE);
        // A late observation averages several windows, so it is not isolated.
        if recurring || late { delay } else { ISOLATED }
    }

    fn sample(
        &mut self,
        slice: &Path,
        pool: &Pool,
        current: Option<&Loans>,
    ) -> Result<Option<Loans>> {
        let stats = pool.stats()?;
        self.decide(slice, &pool.id, current, stats, Instant::now())
    }

    fn decide(
        &mut self,
        slice: &Path,
        id: &str,
        current: Option<&Loans>,
        stats: [Stats; 2],
        now: Instant,
    ) -> Result<Option<Loans>> {
        // Every early return breaks the sequence of calm group observations.
        let mut group = std::mem::take(&mut self.group);
        let previous = self.previous.replace((stats, now));
        // Disk pressure can coincide with a peer arriving, a service being
        // collected, or a shorter retry. Remember it independently of demand.
        let beside_peer = std::mem::take(&mut self.beside_peer) && current.is_some();
        if let Some((prev, time)) = previous {
            let elapsed = now.duration_since(time);
            let cooldown = stats
                .iter()
                .zip(prev)
                .filter_map(|(current, old)| current.cooldown(old, elapsed))
                .max();
            if let Some(delay) = cooldown {
                let mut delay = self.confirm_saturation(delay, elapsed > SAMPLE * 2, now);
                if beside_peer {
                    delay = delay.max(self.back_off(delay, now));
                }
                self.capacity = mixed::Capacity::default();
                self.retry = self.retry.max(Some(now + delay));
            }
        }

        // A missing or late interval establishes a baseline only. Keep the
        // disk cooldown above, but never infer sustained demand across a gap.
        let interval = previous
            .map(|(_, time)| now.duration_since(time))
            .filter(|elapsed| !elapsed.is_zero() && *elapsed <= SAMPLE * 2);

        // io.stat at the service root includes all delegated Docker leaves.
        // Count even a single 4 KiB operation as an active peer.
        let mut busy = Vec::new();
        let mut attempts = HashMap::new();
        for entry in slice.read_dir()? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(path) = service_path(slice, &entry.path())? else {
                continue;
            };
            let bytes =
                counters(&path.join("io.stat"), id, ["rbytes", "wbytes"])?.unwrap_or_default();
            let mut demand = self.attempts.remove(&path).unwrap_or_default();
            let difference = |i: usize| {
                bytes[i]
                    .checked_sub(demand.bytes[i])
                    .ok_or_else(|| Error::other("native IO counters reset"))
            };
            let delta = [difference(0)?, difference(1)?];
            for (last, transferred) in demand.last.iter_mut().zip(delta) {
                if transferred > 0 {
                    *last = Some(now);
                }
            }
            if interval.is_none() {
                // Keep the byte counters. Starting them at zero would turn
                // historical IO into a fresh peer after a delayed tick.
                demand.armed = false;
                demand.batch = None;
            }
            let batch = demand.pending_batch(&path, now)?;
            let recent = demand
                .last
                .map(|t| t.is_some_and(|last| now.duration_since(last) < ACTIVE));
            let bulk = delta.map(|bytes| {
                interval.is_some_and(|elapsed| {
                    bytes as f64 >= ATTEMPT as f64 * 0.6 * elapsed.as_secs_f64()
                })
            });
            if recent.contains(&true) || batch {
                busy.push(ActiveAttempt {
                    path: path.clone(),
                    delta,
                    recent,
                    batch,
                    sustained: std::array::from_fn(|i| bulk[i] && demand.bulk[i]),
                });
            }
            demand.bulk = bulk;
            demand.bytes = bytes;
            attempts.insert(path, demand);
        }
        self.attempts = attempts;
        let Some(((prev, _), elapsed)) = previous.zip(interval) else {
            self.capacity = mixed::Capacity::default();
            return Ok(None);
        };
        let quiet = stats[0]
            .quiet_bytes(prev[0])
            .zip(stats[1].quiet_bytes(prev[1]));
        if self.retry.is_some_and(|t| t > now) {
            return Ok(None);
        }
        let Some((pool_bytes, disk_bytes)) = quiet else {
            self.capacity = mixed::Capacity::default();
            let mut delay = ISOLATED;
            if beside_peer {
                delay = self.back_off(delay, now);
            }
            self.retry = Some(now + delay);
            return Ok(None);
        };
        // The two block layers are sampled sequentially. Allow a few requests
        // in transit, but yield to substantial activity outside these attempts.
        let used = busy.iter().fold(0u64, |sum, attempt| {
            sum.saturating_add(attempt.delta[0])
                .saturating_add(attempt.delta[1])
        });
        // Compiler caches on the same NVMe can run alongside the work
        // volume. Only groups with measured low latency can use this margin.
        let slack = if (4..=8).contains(&busy.len()) {
            ((self.tuning.backing_slack_mib_s * MIB) as f64 * elapsed.as_secs_f64()) as u64
        } else {
            4 * MIB
        };
        if disk_bytes > pool_bytes.saturating_add(slack)
            || pool_bytes > used.saturating_add(4 * MIB)
            || (used > 0 && (pool_bytes == 0 || disk_bytes == 0))
        {
            // Sampling skew between layers can look like outside traffic.
            // Revoke and break the streak without erasing measured speed.
            self.capacity.interrupt();
            return Ok(None);
        }

        let mut progress = [u64::MAX; 2];
        for (layer, old) in stats.into_iter().zip(prev) {
            let read = layer.read_bytes.checked_sub(old.read_bytes);
            let write = (layer.bytes - layer.read_bytes).checked_sub(old.bytes - old.read_bytes);
            let Some((r, w)) = read.zip(write) else {
                self.discard_samples();
                return Ok(None);
            };
            progress[0] = progress[0].min(r);
            progress[1] = progress[1].min(w);
        }
        self.capacity.pair.observe(&busy, progress, elapsed, now);
        self.capacity
            .observe(&busy, pool_bytes.min(disk_bytes), elapsed, now);
        if busy.is_empty() {
            return Ok(None);
        }
        if busy.len() >= 4 {
            if !stats
                .into_iter()
                .zip(prev)
                .all(|(s, p)| self.tuning.responsive(s, p))
            {
                return Ok(None);
            }
            let loans = group.share(
                &busy,
                current,
                progress,
                self.tuning.group_max_mib_s * MIB,
                elapsed,
            );
            self.group = group;
            return Ok(loans);
        }
        if busy.len() > 1 {
            let calm = stats
                .into_iter()
                .zip(prev)
                .all(|(s, p)| mixed::calm(s, p, elapsed));
            let responsive = stats.into_iter().zip(prev).all(|(s, p)| {
                (s.millis - p.millis).saturating_mul(4)
                    <= (s.operations - p.operations).saturating_mul(3)
            });
            if responsive
                && let Some(loans) = self
                    .capacity
                    .pair
                    .share(&busy, current, progress, elapsed, now, calm)
            {
                self.capacity.reset_split();
                return Ok(Some(loans));
            }
            // A calm disk admits the loan. Once lent, the ordinary queue check
            // above and the short pressure watch decide when it ends. The extra
            // traffic alone would otherwise revoke and restore it repeatedly.
            if let Some(loans) = beside_light_peers(&busy, progress)
                && (calm || extends(current, &loans))
            {
                self.beside_peer = true;
                self.capacity.reset_split();
                return Ok(Some(loans));
            }

            // Without recent speed evidence the parent stays at its baseline.
            if SLICE / busy.len() as u64 <= ATTEMPT
                || busy
                    .iter()
                    .any(|attempt| !attempt.sustained.contains(&true))
            {
                return Ok(None);
            }
            let share = self.capacity.share(&busy, current, calm, now);
            let loans = busy
                .into_iter()
                .map(|attempt| {
                    (
                        attempt.path,
                        attempt
                            .sustained
                            .map(|heavy| if heavy { share } else { ATTEMPT }),
                    )
                })
                .collect();
            return Ok(Some(loans));
        }

        let ActiveAttempt {
            path,
            delta,
            recent,
            batch,
            ..
        } = busy.pop().expect("one active attempt");
        let previous = match current {
            // A light peer leaving need not restart a bulk transfer at 64 MiB/s.
            Some(loans)
                if loans.contains_key(&path)
                    && loans
                        .iter()
                        .all(|(other, rates)| other == &path || *rates == [ATTEMPT; 2]) =>
            {
                loans[&path]
            }
            Some(_) => return Ok(None),
            None => [ATTEMPT; 2],
        };
        // A copy needs both directions. Bridge short gaps in alternating IO
        // and throttled writeback, but grow each limit only on observed use.
        let rates = std::array::from_fn(|i| {
            let rate = previous[i];
            let speed = delta[i].min(pool_bytes).min(disk_bytes) as f64 / elapsed.as_secs_f64();
            if i == 1 && batch && rate <= SLICE && speed < rate as f64 * 0.7 {
                SLICE
            } else if delta[i] == 0 && recent[i] {
                rate
            } else if speed < ATTEMPT as f64 * 0.6 {
                ATTEMPT
            } else if speed >= rate as f64 * 0.7 {
                (rate * 2).clamp(SLICE, MAX)
            } else if speed < rate as f64 * 0.3 {
                rate / 2
            } else {
                rate
            }
        });
        Ok((rates != [ATTEMPT; 2]).then_some(Loans::from([(path, rates)])))
    }
}

/// Lets one bulk transfer use the part of the slice that its light peers cannot
/// claim. Each peer keeps its whole protected rate and the slice stays at its
/// baseline, so this needs a calm disk and matching progress on both layers, but
/// no earlier throughput measurement.
fn beside_light_peers(busy: &[ActiveAttempt], progress: Pair) -> Option<Loans> {
    let mut heavy = busy.iter().filter(|a| a.sustained.contains(&true));
    let (Some(bulk), None) = (heavy.next(), heavy.next()) else {
        return None;
    };
    let mut peers = busy.iter().filter(|a| a.path != bulk.path);
    let confirmed = (0..2)
        .filter(|&i| bulk.sustained[i])
        .all(|i| progress[i] as f64 >= bulk.delta[i] as f64 * 0.64);
    if !peers.all(ActiveAttempt::light) || !confirmed {
        return None;
    }

    let protected = ATTEMPT * (busy.len() as u64 - 1);
    let directions = bulk.sustained.iter().filter(|&&active| active).count() as u64;
    let share = SLICE.saturating_sub(protected) / directions;
    if share <= ATTEMPT {
        return None;
    }

    // List the peers too, so that the short pressure watch covers the loan.
    let loans = busy.iter().map(|attempt| {
        let rates = attempt
            .sustained
            .map(|active| if active { share } else { ATTEMPT });
        (attempt.path.clone(), rates)
    });
    Some(loans.collect())
}

/// Whether every direction raised by `next` is already raised.
fn extends(current: Option<&Loans>, next: &Loans) -> bool {
    current.is_some_and(|current| {
        next.iter().all(|(path, rates)| {
            let held = current.get(path).copied().unwrap_or([ATTEMPT; 2]);
            (0..2).all(|i| rates[i] <= ATTEMPT || held[i] > ATTEMPT)
        })
    })
}

struct Governor {
    guards: Loans,
    pool: Pool,
    slice: PathBuf,
    loans: Loans,
    // Track these separately. A failure updating the parent must undo
    // both the new child limit and the previous parent limit.
    parent: Pair,
    paths: share::Paths,
    share: share::State,
}

impl Governor {
    fn restore(&mut self) -> Result<()> {
        let id = &self.pool.id;
        let reset = |path: &Path, applied: Pair, base| -> Result<()> {
            if applied != [base; 2]
                && path.try_exists()?
                && let Some(limits) = counters(&path.join("io.max"), id, BANDWIDTH)?
            {
                let next = std::array::from_fn(|i| {
                    if limits[i] == applied[i] {
                        base
                    } else {
                        limits[i]
                    }
                });
                set(path, id, limits, next)?;
            }
            Ok(())
        };
        // Try every child even when a sibling or the parent could not be reset.
        let mut result = reset(&self.slice, self.parent, SLICE);
        for (path, rates) in &self.loans {
            // A service can stop while its caps are being restored.
            let restored = match reset(path, *rates, ATTEMPT) {
                Err(_) if !path.try_exists()? => Ok(()),
                other => other,
            };
            result = result.and(restored);
        }
        result?;
        self.release_guards()?;
        self.parent = [SLICE; 2];
        self.loans.clear();
        // The caps protect every service again, so the kernel policy can end.
        if matches!(self.share, share::State::On(_)) {
            self.share = share::State::Off;
        }
        Ok(())
    }

    fn apply(&mut self, next: Loans) -> Result<()> {
        if self.loans.len() != next.len() || self.loans.keys().any(|path| !next.contains_key(path))
        {
            self.restore()?;
        }
        self.protect(&next)?;
        let id = &self.pool.id;
        let parent = pair::parent(&next);
        for (path, rates) in next {
            let previous = self.loans.get(&path).copied().unwrap_or([ATTEMPT; 2]);
            change(&path, id, previous, rates)?;
            // Record each successful change before attempting the next one.
            self.loans.insert(path, rates);
        }
        change(&self.slice, id, self.parent, parent)?;
        self.parent = parent;
        Ok(())
    }

    fn tick(&mut self, policy: &mut Policy) -> Result<()> {
        let current = (!self.loans.is_empty()).then_some(&self.loans);
        match policy.sample(&self.slice, &self.pool, current)? {
            Some(next) => self.apply(next),
            None => self.restore(),
        }
    }
}

impl Drop for Governor {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            tracing::warn!(%error, "Cannot restore native IO caps");
            // A lifted cap still needs the kernel policy. The next startup
            // lowers it, then turns the policy off.
            if let share::State::On(share) = std::mem::take(&mut self.share) {
                std::mem::forget(share);
            }
        }
    }
}

pub(super) struct Monitor(mpsc::Sender<()>, Option<thread::JoinHandle<()>>);

impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = self.0.send(());
        if let Some(worker) = self.1.take() {
            let _ = worker.join();
        }
    }
}

/// Whether the kernel can share a disk without the fixed caps.
pub(super) fn kernel_shares_disks() -> bool {
    share::Paths::system().available()
}

/// Turns off proportional sharing left by a controller that stopped uncleanly.
/// Call it before `start`, which may not support the current pool.
pub(super) fn release_stale(slice: &Path) -> Result<()> {
    share::release_stale(&share::Paths::system(), slice)
}

pub(super) fn start(mount: &fs::File, slice: PathBuf, ratio: u64) -> Result<Monitor> {
    start_with_settings(
        mount,
        slice,
        ratio,
        tuning::FILE.into(),
        share::Paths::system(),
    )
}

fn start_with_settings(
    mount: &fs::File,
    slice: PathBuf,
    ratio: u64,
    settings: PathBuf,
    paths: share::Paths,
) -> Result<Monitor> {
    let mut governor = Governor {
        guards: Loans::new(),
        pool: Pool::open(mount, ratio)?,
        slice,
        loans: Loans::new(),
        parent: [SLICE; 2],
        paths,
        share: share::State::Off,
    };
    let (stop, receiver) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("native-io".into())
        .spawn(move || {
            let mut policy = Policy::default();
            let mut reload = tuning::Reload::default();
            let mut watch = mixed::Watch::default();
            while let Err(mpsc::RecvTimeoutError::Timeout) =
                receiver.recv_timeout(watch.wait(&governor))
            {
                let result = if reload.update(&mut policy, &settings, Instant::now())
                    && governor.loans.len() >= 4
                    && !matches!(governor.share, share::State::On(_))
                {
                    watch = mixed::Watch::default();
                    governor.restore()
                } else {
                    watch.poll(&mut governor, &mut policy)
                };
                if let Err(error) = result {
                    watch = mixed::Watch::default();
                    tracing::warn!(%error, "Using conservative native IO caps");
                    // Retry a failed restore before allowing another increase.
                    // Back off even after successful cleanup on persistent errors.
                    loop {
                        let restored = governor.restore().is_ok();
                        if !matches!(
                            receiver.recv_timeout(Duration::from_secs(1)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        ) {
                            return;
                        }
                        if restored {
                            break;
                        }
                    }
                    policy.discard_samples();
                }
            }
        })?;
    Ok(Monitor(stop, Some(worker)))
}

#[cfg(test)]
mod qualification;

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "7:1";

    fn service(slice: &Path, digit: char) -> PathBuf {
        let attempt = format!("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaa{digit}");
        let prefix = slice.file_name().unwrap().to_str().unwrap();
        let path = slice
            .join(format!("{prefix}-{}.slice", attempt.replace('-', "")))
            .join(format!("cairn-native-{attempt}.service"));
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("memory.stat"), "file_writeback 0\n").unwrap();
        fs::write(
            path.join("io.stat"),
            format!("7:11 rbytes=999 wbytes=0\n{ID}\n"),
        )
        .unwrap();
        path
    }

    fn caps(path: &Path, read: u64, write: u64) {
        fs::write(
            path.join("io.max"),
            format!("{ID} rbps={read} wbps={write} riops=max wiops=max"),
        )
        .unwrap();
    }

    #[test]
    fn require_a_whole_disk_or_direct_loop_with_known_nonrotating_backing() {
        let sys = tempfile::tempdir().unwrap();
        let backing = libc::makedev(259, 1);
        let id = device(backing);
        let block = sys.path().join("7:99999999");
        let disk = sys.path().join("disk");
        for path in ["loop", "bdi"] {
            fs::create_dir_all(block.join(path)).unwrap();
        }
        for path in ["slaves", "queue", "part"] {
            fs::create_dir_all(disk.join(path)).unwrap();
        }
        fs::write(disk.join("part/partition"), "1").unwrap();
        std::os::unix::fs::symlink(disk.join("part"), sys.path().join(id)).unwrap();
        for path in [&block, &disk] {
            fs::write(path.join("stat"), "1 0 2 0 0 0 0 0 0 0").unwrap();
        }
        fs::write(block.join("bdi/strict_limit"), "1").unwrap();
        fs::write(disk.join("queue/rotational"), "0").unwrap();
        let open = || Pool::open_in("7:99999999".into(), sys.path(), 10, Some(backing));
        assert!(open().is_err());
        fs::write(
            block.join("loop/backing_file"),
            "/obscured/by/another/mount",
        )
        .unwrap();
        fs::write(block.join("loop/dio"), "0").unwrap();
        assert!(open().is_err());
        fs::write(block.join("loop/dio"), "1").unwrap();
        assert!(open().is_err());
        let share = block.join("bdi/max_ratio_fine");
        fs::write(&share, "10").unwrap();
        assert!(open().is_err(), "a virtual backing queue has no device");
        fs::create_dir(disk.join("device")).unwrap();
        let pool = open().unwrap();
        assert_eq!(pool.disk, disk.canonicalize().unwrap());
        fs::write(&share, "20").unwrap();
        assert!(pool.stats().is_err());
        fs::write(&share, "10").unwrap();
        fs::create_dir(disk.join("bdi")).unwrap();
        fs::write(disk.join("bdi/strict_limit"), "1").unwrap();
        fs::write(disk.join("bdi/max_ratio_fine"), "10").unwrap();
        let whole = || Pool::open_in("disk".into(), sys.path(), 10, None);
        let direct = whole().unwrap();
        assert_eq!(direct.stats().unwrap()[0].bytes, 1024);
        assert!(Pool::open_in("disk/part".into(), sys.path(), 10, None).is_err());
        fs::write(disk.join("queue/rotational"), "1").unwrap();
        assert!(whole().is_err());
        assert!(open().is_err());
        fs::write(disk.join("queue/rotational"), "0").unwrap();
        fs::write(disk.join("slaves/other"), []).unwrap();
        assert!(whole().is_err());
        assert!(open().is_err());
    }

    #[test]
    fn lend_only_to_one_busy_direction_and_yield_to_even_a_small_peer() {
        let root = tempfile::tempdir().unwrap();
        let slice = root.path();
        let writer = service(slice, 'a');
        let reader = service(slice, 'b');
        fs::create_dir(writer.join("runner")).unwrap();
        let mut policy = Policy::default();
        let start = Instant::now();
        let mut sample = |tick, current: Option<&Loans>| {
            let bytes = u64::from(tick) * 6 * MIB;
            let stats = Stats {
                bytes,
                ..Stats::default()
            };
            fs::write(
                writer.join("io.stat"),
                format!("{ID} wbytes={bytes} rios=0 rbytes=0"),
            )
            .unwrap();
            policy
                .decide(slice, ID, current, [stats; 2], start + SAMPLE * tick)
                .unwrap()
        };
        assert_eq!(sample(0, None), None);
        let loan = sample(1, None).unwrap();
        assert_eq!(loan[&writer], [ATTEMPT, SLICE]);
        fs::write(reader.join("io.stat"), format!("{ID} rbytes=4096 wbytes=0")).unwrap();
        // The slice stays at its baseline and the peer keeps its whole share.
        let beside_peer = Loans::from([
            (writer.clone(), [ATTEMPT, SLICE - ATTEMPT]),
            (reader.clone(), [ATTEMPT; 2]),
        ]);
        assert_eq!(sample(2, Some(&loan)), Some(beside_peer.clone()));
        assert_eq!(pair::parent(&beside_peer), [SLICE; 2]);
        assert_eq!(sample(3, Some(&beside_peer)), Some(beside_peer.clone()));
        // Demand has not grown, so the peer leaving does not raise the limit.
        let alone = Loans::from([(writer.clone(), [ATTEMPT, SLICE - ATTEMPT])]);
        assert_eq!(sample(5, Some(&beside_peer)), Some(alone));
    }

    #[test]
    fn buffered_writeback_can_borrow_only_the_slice_and_expires_without_progress() {
        let root = tempfile::tempdir().unwrap();
        let writer = service(root.path(), 'a');
        let memory = writer.join("memory.stat");
        let mut policy = Policy::default();
        let start = Instant::now();
        let sample = |policy: &mut Policy, tick, current: Option<&Loans>| {
            policy.decide(
                root.path(),
                ID,
                current,
                [Stats::default(); 2],
                start + SAMPLE * tick,
            )
        };
        assert_eq!(sample(&mut policy, 0, None).unwrap(), None);
        fs::write(&memory, "file_dirty 134217728\nfile_writeback 4096\n").unwrap();
        assert_eq!(sample(&mut policy, 1, None).unwrap(), None);
        fs::write(&memory, "file_writeback 134217728\n").unwrap();
        let loan = Loans::from([(writer.clone(), [ATTEMPT, SLICE])]);
        for tick in 2..12 {
            let current = (tick > 2).then_some(&loan);
            assert_eq!(
                sample(&mut policy, tick, current).unwrap().as_ref(),
                Some(&loan)
            );
        }
        assert_eq!(sample(&mut policy, 12, Some(&loan)).unwrap(), None);
        policy.discard_samples();
        for tick in 13..16 {
            assert_eq!(sample(&mut policy, tick, None).unwrap(), None);
        }
        fs::write(&memory, "file_writeback 0\n").unwrap();
        assert_eq!(sample(&mut policy, 16, None).unwrap(), None);
        fs::write(&memory, "file_writeback 134217728\n").unwrap();
        assert_eq!(sample(&mut policy, 17, None).unwrap(), Some(loan));
        fs::write(&memory, "file_writeback 0\n").unwrap();
        assert_eq!(sample(&mut policy, 18, None).unwrap(), None);
        fs::write(&memory, "file_writeback 134217728\n").unwrap();
        assert_eq!(sample(&mut policy, 38, None).unwrap(), None);
        assert_eq!(sample(&mut policy, 39, None).unwrap(), None);
        fs::write(&memory, "file_writeback bad\n").unwrap();
        assert!(sample(&mut policy, 40, None).is_err());
    }

    #[test]
    fn bulk_transfers_share_the_slice_until_an_interactive_peer_arrives() {
        let root = tempfile::tempdir().unwrap();
        let reader = service(root.path(), 'a');
        let writer = service(root.path(), 'b');
        let mut policy = Policy::default();
        let start = Instant::now();
        let mut sample = |tick, current: Option<&Loans>| {
            let bytes = u64::from(tick) * 6 * MIB;
            fs::write(
                reader.join("io.stat"),
                format!("{ID} rbytes={bytes} wbytes=0"),
            )
            .unwrap();
            fs::write(
                writer.join("io.stat"),
                format!("{ID} rbytes=0 wbytes={bytes}"),
            )
            .unwrap();
            let stats = Stats {
                bytes: 2 * bytes,
                ..Stats::default()
            };
            policy
                .decide(root.path(), ID, current, [stats; 2], start + SAMPLE * tick)
                .unwrap()
        };
        assert_eq!(sample(0, None), None);
        assert_eq!(sample(1, None), None);
        let loans = sample(2, None).unwrap();
        assert_eq!(loans[&reader], [SLICE / 2, ATTEMPT]);
        assert_eq!(loans[&writer], [ATTEMPT, SLICE / 2]);
        let peer = service(root.path(), 'c');
        fs::write(peer.join("io.stat"), format!("{ID} rbytes=4096 wbytes=0")).unwrap();
        assert_eq!(sample(3, Some(&loans)), None);
        assert_eq!(sample(5, None), None);
        assert_eq!(sample(6, None), Some(loans.clone()));

        assert_eq!(sample(26, Some(&loans)), None);
        assert_eq!(sample(27, None), None);
        assert_eq!(sample(28, None), Some(loans));

        for tick in 29..=30 {
            let bytes = u64::from(tick - 28) * 6 * MIB;
            fs::write(
                peer.join("io.stat"),
                format!("{ID} rbytes={bytes} wbytes=0"),
            )
            .unwrap();
            let result = sample(tick, None);
            if tick == 29 {
                assert!(result.is_none());
            } else {
                let three = result.unwrap();
                assert_eq!(three[&reader], [SLICE / 3, ATTEMPT]);
                assert_eq!(three[&writer], [ATTEMPT, SLICE / 3]);
                assert_eq!(three[&peer], [SLICE / 3, ATTEMPT]);
            }
        }
        let fourth = service(root.path(), 'd');
        for tick in 31..=32 {
            for path in [&peer, &fourth] {
                let bytes = u64::from(tick - 28) * 6 * MIB;
                fs::write(
                    path.join("io.stat"),
                    format!("{ID} rbytes={bytes} wbytes=0"),
                )
                .unwrap();
            }
            assert!(sample(tick, None).is_none());
        }
    }

    #[test]
    fn four_readers_ramp_together_and_fall_back_on_pressure_or_missing_samples() {
        let root = tempfile::tempdir().unwrap();
        let readers = ['a', 'b', 'c', 'd'].map(|digit| service(root.path(), digit));
        let mut policy = Policy::default();
        let start = Instant::now();
        let mut sample = |tick: u32, current: Option<&Loans>, pending| {
            let bytes = u64::from(tick) * 6 * MIB;
            for reader in &readers {
                fs::write(
                    reader.join("io.stat"),
                    format!("{ID} rbytes={bytes} wbytes=0"),
                )
                .unwrap();
            }
            let stats = Stats {
                bytes: bytes * 4,
                read_bytes: bytes * 4,
                operations: u64::from(tick) * 24,
                millis: u64::from(tick) * 8,
                pending,
                ..Stats::default()
            };
            policy
                .decide(root.path(), ID, current, [stats; 2], start + SAMPLE * tick)
                .unwrap()
        };
        assert!(sample(0, None, 0).is_none());
        assert!(sample(1, None, 0).is_none());
        let loans = sample(2, None, 0).unwrap();
        assert_eq!(pair::parent(&loans), [512 * MIB, SLICE]);
        assert!(sample(3, Some(&loans), 4).is_none());
        assert!(sample(4, None, 0).is_none());
        assert!(sample(7, None, 0).is_none());
        assert!(sample(8, None, 0).is_none());
        assert_eq!(sample(9, None, 0), Some(loans));
    }

    #[test]
    fn compiler_reads_can_share_a_busy_disk_with_writes_and_bounded_cache_io() {
        let root = tempfile::tempdir().unwrap();
        let readers = ['a', 'b', 'c', 'd'].map(|digit| service(root.path(), digit));
        let start = Instant::now();
        let sample = |policy: &mut Policy, tick: u32, extra: u64, latency: u64| {
            let n = u64::from(tick);
            for (index, reader) in readers.iter().enumerate() {
                let writes = if index == 0 { n * 5 * MIB } else { 0 };
                fs::write(
                    reader.join("io.stat"),
                    format!("{ID} rbytes={} wbytes={writes}", n * 6 * MIB),
                )
                .unwrap();
            }
            let pool = Stats {
                bytes: n * 29 * MIB,
                read_bytes: n * 24 * MIB,
                operations: n * 100,
                millis: n * 40,
                busy: n * 52,
                ..Stats::default()
            };
            let disk = Stats {
                bytes: pool.bytes + n * extra,
                read_bytes: pool.read_bytes + n * extra,
                millis: n * latency,
                ..pool
            };
            policy
                .decide(root.path(), ID, None, [pool, disk], start + SAMPLE * tick)
                .unwrap()
        };
        let probe = |cap, extra, latency| {
            let mut policy = Policy::default();
            policy.tuning.group_max_mib_s = cap;
            assert!(sample(&mut policy, 0, extra, latency).is_none());
            assert!(sample(&mut policy, 1, extra, latency).is_none());
            sample(&mut policy, 2, extra, latency)
        };
        let granted = probe(384, 12 * MIB, 100).unwrap();
        assert_eq!(pair::parent(&granted), [384 * MIB, SLICE]);
        assert!(granted.values().all(|r| *r == [96 * MIB, ATTEMPT]));
        assert!(probe(256, 12 * MIB, 100).is_none());
        assert!(probe(1024, 17 * MIB, 100).is_none());
        assert!(probe(1024, 12 * MIB, 126).is_none());
    }

    #[test]
    fn restore_attempts_every_sibling_after_partial_failure() {
        let root = tempfile::tempdir().unwrap();
        let first = service(root.path(), 'a');
        let other = service(root.path(), 'b');
        let mut governor = Governor {
            guards: Loans::new(),
            pool: Pool {
                id: ID.into(),
                block: PathBuf::new(),
                disk: PathBuf::new(),
                ratio: 10,
            },
            slice: root.path().to_owned(),
            loans: Loans::from([
                (first.clone(), [SLICE / 2, ATTEMPT]),
                (other.clone(), [SLICE / 2, ATTEMPT]),
            ]),
            parent: [SLICE; 2],
            paths: share::Paths::default(),
            share: share::State::Off,
        };
        caps(&other, SLICE / 2, ATTEMPT);
        assert!(governor.restore().is_err());
        assert!(
            fs::read_to_string(other.join("io.max"))
                .unwrap()
                .starts_with("7:1 rbps=67108864")
        );
        caps(&first, SLICE / 2, ATTEMPT);
        caps(&other, ATTEMPT, ATTEMPT);
        governor.restore().unwrap();
        assert!(governor.loans.is_empty());
    }

    #[test]
    fn copy_needs_progress_at_both_layers_and_grows_in_both_directions() {
        let root = tempfile::tempdir().unwrap();
        let child = service(root.path(), 'a');
        let mut policy = Policy::default();
        let start = Instant::now();
        let mut sample = |tick, bytes, transferred, current: Option<&Loans>| {
            fs::write(
                child.join("io.stat"),
                format!("{ID} rbytes={bytes} wbytes={bytes}"),
            )
            .unwrap();
            let fast = Stats {
                bytes: 2 * bytes,
                ..Stats::default()
            };
            let backing = Stats {
                bytes: transferred,
                pending: 1,
                ..Stats::default()
            };
            policy
                .decide(
                    root.path(),
                    ID,
                    current,
                    [fast, backing],
                    start + SAMPLE * tick,
                )
                .unwrap()
        };
        assert_eq!(sample(0, 0, 0, None), None);
        assert_eq!(sample(1, 6 * MIB, 0, None), None);
        let loan = sample(2, 12 * MIB, 12 * MIB, None).unwrap();
        assert_eq!(loan[&child], [SLICE; 2]);
        let next = sample(3, 36 * MIB, 60 * MIB, Some(&loan)).unwrap();
        assert_eq!(next[&child], [2 * SLICE; 2]);
    }

    #[test]
    fn slow_disk_detection_uses_elapsed_time_when_the_monitor_is_delayed() {
        for millis in [100, 160, 200] {
            let elapsed = Duration::from_millis(millis);
            let busy = Stats {
                bytes: millis * MIB / 5,
                busy: millis,
                ..Stats::default()
            };
            assert!(busy.saturated(Stats::default(), elapsed));
            assert!(
                !Stats {
                    bytes: busy.bytes * 2,
                    ..busy
                }
                .saturated(Stats::default(), elapsed)
            );
            assert!(
                !Stats {
                    busy: millis / 2,
                    ..busy
                }
                .saturated(Stats::default(), elapsed)
            );
        }
    }

    #[test]
    fn fast_small_io_protects_peers_without_delaying_the_next_bulk_transfer() {
        let root = tempfile::tempdir().unwrap();
        let reader = service(root.path(), 'a');
        let start = Instant::now();
        let mut policy = Policy {
            previous: Some(([Stats::default(); 2], start)),
            ..Policy::default()
        };
        // One 100 ms window from the interactive reader qualification.
        let small = Stats {
            bytes: 12_877_824,
            read_bytes: 0,
            operations: 3144,
            millis: 94,
            pending: 1,
            busy: 94,
        };
        let mut sample = |tick, stats: Stats| {
            fs::write(
                reader.join("io.stat"),
                format!("{ID} rbytes={} wbytes=0", stats.bytes),
            )
            .unwrap();
            policy
                .decide(root.path(), ID, None, [stats; 2], start + SAMPLE * tick)
                .unwrap()
        };
        assert_eq!(sample(1, small), None);
        let mut bulk = small;
        for tick in 2..=4 {
            bulk.bytes += 6 * MIB;
            bulk.operations += 6;
            assert_eq!(sample(tick, bulk).is_some(), tick == 4);
        }
        let slow = Stats {
            millis: 1500,
            ..small
        };
        assert_eq!(
            slow.cooldown(Stats::default(), SAMPLE),
            Some(Duration::from_secs(30))
        );
    }

    #[test]
    fn isolated_saturation_pauses_briefly_and_only_recurrence_pauses_longer() {
        let root = tempfile::tempdir().unwrap();
        let writer = service(root.path(), 'a');
        let start = Instant::now();
        let mut policy = Policy {
            previous: Some(([Stats::default(); 2], start)),
            ..Policy::default()
        };
        let mut pool = Stats::default();
        let mut disk = Stats::default();
        let mut sample = |tick: u32, busy: u64| {
            for (layer, busy) in [(&mut pool, busy), (&mut disk, busy)] {
                layer.bytes += 13 * MIB / 2;
                layer.operations += 300;
                layer.millis += 100;
                layer.busy += busy;
            }
            fs::write(
                writer.join("io.stat"),
                format!("{ID} rbytes=0 wbytes={}", pool.bytes),
            )
            .unwrap();
            policy
                .decide(root.path(), ID, None, [pool, disk], start + SAMPLE * tick)
                .unwrap()
        };

        assert_eq!(sample(1, 85), None);
        for tick in 2..11 {
            assert_eq!(sample(tick, 2), None, "tick {tick}");
        }
        let loan = sample(11, 2).expect("an isolated spike must not hold the cap");
        assert_eq!(loan[&writer], [ATTEMPT, SLICE]);

        // Saturation soon after the probe means the disk cannot keep up.
        assert_eq!(sample(12, 85), None);
        for tick in 13..312 {
            assert_eq!(sample(tick, 2), None, "tick {tick}");
        }
        assert!(sample(312, 2).is_some());
    }

    #[test]
    fn late_or_remembered_saturation_keeps_the_long_pause() {
        let now = Instant::now();
        let long = Duration::from_secs(30);
        let mut policy = Policy::default();
        assert_eq!(policy.confirm_saturation(ACTIVE, false, now), ACTIVE);
        assert_eq!(policy.saturated, None);
        assert_eq!(policy.confirm_saturation(long, false, now), ISOLATED);

        // Lost samples erase deltas, not the evidence of a slow disk.
        policy.discard_samples();
        let soon = now + RECURRENCE - SAMPLE;
        assert_eq!(policy.confirm_saturation(long, false, soon), long);
        let later = soon + RECURRENCE;
        assert_eq!(policy.confirm_saturation(long, false, later), ISOLATED);

        // The policy itself must recognize a window observed too late.
        for (delay, pause) in [(SAMPLE, ISOLATED), (SAMPLE * 3, long)] {
            let root = tempfile::tempdir().unwrap();
            let mut policy = Policy {
                previous: Some(([Stats::default(); 2], now)),
                ..Policy::default()
            };
            let slow = Stats {
                bytes: MIB,
                operations: 1,
                busy: delay.as_millis() as u64,
                ..Stats::default()
            };
            let at = now + delay;
            assert!(
                policy
                    .decide(root.path(), ID, None, [slow; 2], at)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(policy.retry, Some(at + pause));
        }
    }

    #[test]
    fn short_alerts_back_off_beside_light_peers_and_pause_other_loans() {
        let now = Instant::now();
        let long = Duration::from_secs(30);
        let pause = |policy: &mut Policy, delay, qualified, slow, seconds| {
            let at = now + Duration::from_secs(seconds);
            policy.retry = None;
            policy.alert(delay, qualified, slow, at);
            policy.retry.unwrap() - at
        };
        for (delay, short) in [(long, ISOLATED), (ACTIVE, ACTIVE)] {
            let mut policy = Policy::default();
            for (at, expected) in [(0, short), (9, short), (11, short), (12, long), (43, short)] {
                policy.beside_peer = true;
                assert_eq!(pause(&mut policy, delay, false, false, at), expected);
                assert_eq!(policy.saturated, None);
            }
        }

        // A late interval that was saturated is strong evidence at once.
        let mut policy = Policy {
            beside_peer: true,
            ..Policy::default()
        };
        assert_eq!(pause(&mut policy, long, false, true, 0), long);

        // Other loans keep the long pause, and their alert makes a following
        // saturated window recurrent.
        let mut policy = Policy::default();
        assert_eq!(pause(&mut policy, ACTIVE, false, false, 0), ACTIVE);
        assert_eq!(policy.saturated, None);
        assert_eq!(pause(&mut policy, long, false, false, 0), long);
        assert_eq!(pause(&mut policy, long, true, false, 0), ISOLATED);
        assert_eq!(policy.confirm_saturation(long, false, now + SAMPLE), long);
    }

    #[test]
    fn pressure_that_keeps_ending_a_loan_beside_a_light_peer_stops_the_probes() {
        // End each loan with a short alert, a long queue, or a disk kept busy
        // by fast small requests.
        for ending in ["alert", "queue", "small"] {
            let root = tempfile::tempdir().unwrap();
            let writer = service(root.path(), 'a');
            let peer = service(root.path(), 'b');
            let mut policy = Policy::default();
            let start = Instant::now();
            let mut stats = Stats::default();
            let mut current: Option<Loans> = None;
            let mut lent = Vec::new();
            for tick in 0..450u32 {
                let now = start + SAMPLE * tick;
                let loaded = current.is_some();
                if loaded && ending == "alert" {
                    policy.alert(ACTIVE, false, false, now);
                    current = None;
                }
                stats.bytes += 7 * MIB;
                stats.operations += 1000;
                stats.millis += 100;
                stats.busy += if loaded && ending == "small" { 95 } else { 20 };
                stats.pending = if loaded && ending == "queue" { 9 } else { 0 };
                let read = u64::from(tick + 1) * 4096;
                let written = stats.bytes;
                fs::write(peer.join("io.stat"), format!("{ID} rbytes={read} wbytes=0")).unwrap();
                fs::write(
                    writer.join("io.stat"),
                    format!("{ID} rbytes=0 wbytes={written}"),
                )
                .unwrap();
                current = policy
                    .decide(root.path(), ID, current.as_ref(), [stats; 2], now)
                    .unwrap();
                if current.is_some() && !loaded {
                    lent.push(tick);
                }
            }
            // Three attempts, a 30 s pause, then three more at most.
            assert!((4..=6).contains(&lent.len()), "{ending}: {lent:?}");
            assert!(lent[3] - lent[2] >= 300, "{ending}: {lent:?}");
        }
    }

    #[test]
    fn a_loan_beside_a_light_peer_starts_calm_and_holds_until_the_disk_queues() {
        let root = tempfile::tempdir().unwrap();
        let writer = service(root.path(), 'a');
        let peer = service(root.path(), 'b');
        let mut policy = Policy::default();
        let start = Instant::now();
        let mut stats = Stats::default();
        let mut sample = |tick: u32, current: Option<&Loans>, busy, pending| {
            stats.bytes += 7 * MIB;
            stats.operations += 200;
            stats.millis += 100;
            stats.busy += busy;
            stats.pending = pending;
            let read = u64::from(tick + 1) * 4096;
            fs::write(peer.join("io.stat"), format!("{ID} rbytes={read} wbytes=0")).unwrap();
            fs::write(
                writer.join("io.stat"),
                format!("{ID} rbytes=0 wbytes={}", stats.bytes),
            )
            .unwrap();
            policy
                .decide(root.path(), ID, current, [stats; 2], start + SAMPLE * tick)
                .unwrap()
        };
        assert_eq!(sample(0, None, 5, 0), None);
        assert_eq!(sample(1, None, 5, 0), None);
        // Half busy is not calm enough to start, only to continue.
        assert_eq!(sample(2, None, 50, 0), None);
        let loan = sample(3, None, 5, 0).unwrap();
        assert_eq!(loan[&writer], [ATTEMPT, SLICE - ATTEMPT]);
        assert_eq!(loan[&peer], [ATTEMPT; 2]);
        assert_eq!(pair::parent(&loan), [SLICE; 2]);
        assert_eq!(sample(4, Some(&loan), 50, 4), Some(loan.clone()));
        assert_eq!(sample(5, Some(&loan), 5, 9), None);
    }

    #[test]
    fn a_bulk_writer_leaves_each_light_peer_its_protected_share() {
        let attempt = |digit, delta: Pair, sustained| ActiveAttempt {
            path: PathBuf::from(format!("{digit}")),
            delta,
            recent: delta.map(|bytes| bytes > 0),
            batch: false,
            sustained,
        };
        let writer = attempt('a', [0, 7 * MIB], [false, true]);
        let copy = attempt('a', [7 * MIB; 2], [true; 2]);
        let light = |digit| attempt(digit, [4096, 0], [false; 2]);
        let granted = |busy: &[ActiveAttempt]| {
            beside_light_peers(busy, [7 * MIB; 2]).map(|loans| loans[Path::new("a")])
        };

        assert_eq!(
            granted(&[writer.clone(), light('b')]),
            Some([ATTEMPT, SLICE - ATTEMPT])
        );
        assert_eq!(
            granted(&[light('b'), writer.clone(), light('c')]),
            Some([ATTEMPT, SLICE - 2 * ATTEMPT])
        );
        assert_eq!(
            granted(&[copy.clone(), light('b')]),
            Some([(SLICE - ATTEMPT) / 2; 2])
        );

        // Completed reads cannot vouch for a write still waiting on disk.
        let unconfirmed = [writer.clone(), light('b')];
        assert_eq!(beside_light_peers(&unconfirmed, [7 * MIB, 0]), None);

        // Nothing is left to lend, or the peer is no longer light.
        assert_eq!(granted(&[copy, light('b'), light('c')]), None);
        assert_eq!(
            granted(&[writer.clone(), light('b'), light('c'), light('d')]),
            None
        );
        let moderate = attempt('b', [2 * MIB, 0], [false; 2]);
        assert_eq!(granted(&[writer.clone(), moderate]), None);
        let mut pending = light('b');
        pending.batch = true;
        assert_eq!(granted(&[writer.clone(), pending]), None);
        let second = attempt('b', [7 * MIB, 0], [true, false]);
        assert_eq!(granted(&[writer, second]), None);
        assert_eq!(granted(&[light('b'), light('c')]), None);
    }

    #[test]
    fn saturation_during_contention_extends_the_device_cooldown() {
        let root = tempfile::tempdir().unwrap();
        let reader = service(root.path(), 'a');
        let peer = service(root.path(), 'b');
        let start = Instant::now();
        let mut policy = Policy {
            previous: Some(([Stats::default(); 2], start)),
            retry: Some(start + Duration::from_secs(1)),
            saturated: Some(start),
            ..Policy::default()
        };
        fs::write(
            reader.join("io.stat"),
            format!("{ID} rbytes={} wbytes=0", 20 * MIB),
        )
        .unwrap();
        fs::write(peer.join("io.stat"), format!("{ID} rbytes=4096 wbytes=0")).unwrap();
        let now = start + SAMPLE;
        let slow = Stats {
            bytes: 20 * MIB,
            busy: 96,
            ..Stats::default()
        };
        assert_eq!(
            policy
                .decide(root.path(), ID, None, [slow; 2], now)
                .unwrap(),
            None
        );
        assert_eq!(policy.retry, Some(now + Duration::from_secs(30)));
    }

    #[test]
    fn slow_backing_disk_blocks_growth_even_after_a_quiet_window() {
        let root = tempfile::tempdir().unwrap();
        let child = service(root.path(), 'a');
        let start = Instant::now();
        // The disk was saturated recently, so its next window earns the long pause.
        let mut policy = Policy {
            saturated: Some(start),
            ..Policy::default()
        };
        for tick in [0u32, 1, 12, 13] {
            if tick == 12 {
                // Model collection between read_dir and opening io.stat.
                fs::remove_file(child.join("io.stat")).unwrap();
                let missed = policy.decide(
                    root.path(),
                    ID,
                    None,
                    [Stats::default(); 2],
                    start + SAMPLE * 2,
                );
                assert!(missed.is_err());
                policy.discard_samples();
                assert!(policy.previous.is_none());
            }
            let bytes = u64::from(tick) * 6 * MIB;
            fs::write(
                child.join("io.stat"),
                format!("{ID} rbytes={bytes} wbytes=0"),
            )
            .unwrap();
            let fast = Stats {
                bytes,
                ..Stats::default()
            };
            let slow = Stats {
                busy: if tick == 0 { 0 } else { 96 },
                ..fast
            };
            assert_eq!(
                policy
                    .decide(root.path(), ID, None, [fast, slow], start + SAMPLE * tick)
                    .unwrap(),
                None
            );
        }
        let empty = Stats::default();
        assert!(
            Stats {
                pending: 9,
                ..empty
            }
            .quiet_bytes(empty)
            .is_none()
        );
        assert!(
            Stats {
                operations: 10,
                millis: 60,
                busy: 65,
                ..empty
            }
            .quiet_bytes(empty)
            .is_none()
        );
        assert!(empty.quiet_bytes(Stats { bytes: 42, ..empty }).is_none());
    }

    #[test]
    fn partial_update_restores_both_levels_and_respects_operator_changes() {
        let root = tempfile::tempdir().unwrap();
        let slice = root.path();
        let path = service(slice, 'a');
        let pool = Pool {
            id: ID.into(),
            block: PathBuf::new(),
            disk: PathBuf::new(),
            ratio: 10,
        };
        let old = 512 * MIB;
        let mut governor = Governor {
            guards: Loans::new(),
            pool,
            slice: slice.to_owned(),
            loans: Loans::from([(path.clone(), [old, ATTEMPT])]),
            parent: [old, SLICE],
            paths: share::Paths::default(),
            share: share::State::Off,
        };
        caps(&path, old, ATTEMPT);
        // Model a failed parent write after the child has been raised.
        assert!(
            governor
                .apply(Loans::from([(path.clone(), [old * 2, ATTEMPT])]))
                .is_err()
        );
        assert!(
            fs::read_to_string(path.join("io.max"))
                .unwrap()
                .starts_with("7:1 rbps=1073741824")
        );
        // Regular files record commands. Supply the kernel's readbacks.
        caps(slice, old, SLICE / 2);
        caps(&path, old * 2, ATTEMPT);
        governor.restore().unwrap();
        assert!(
            fs::read_to_string(slice.join("io.max"))
                .unwrap()
                .starts_with("7:1 rbps=268435456")
        );
        assert!(
            fs::read_to_string(path.join("io.max"))
                .unwrap()
                .starts_with("7:1 rbps=67108864")
        );

        caps(slice, SLICE, SLICE);
        caps(&path, ATTEMPT, ATTEMPT);
        governor
            .apply(Loans::from([(path.clone(), [old, ATTEMPT])]))
            .unwrap();
        caps(&path, ATTEMPT / 2, ATTEMPT);
        caps(slice, SLICE, SLICE);
        // systemd reasserted the parent. The operator narrowed the child.
        assert!(
            governor
                .apply(Loans::from([(path.clone(), [old, ATTEMPT])]))
                .is_err()
        );
        drop(governor);
        assert_eq!(
            counters(&path.join("io.max"), ID, BANDWIDTH).unwrap(),
            Some([ATTEMPT / 2, ATTEMPT])
        );
    }

    #[test]
    fn mixed_loans_need_recent_solo_progress_and_two_calm_shared_samples() {
        let root = tempfile::tempdir().unwrap();
        let reader = service(root.path(), 'a');
        let writer = service(root.path(), 'b');
        let mut policy = Policy::default();
        let start = Instant::now();
        let mut totals = [0u64; 2];
        let mut loans = None;
        for tick in 0..=115 {
            let delta = match tick {
                0 => [0, 0],
                1..=4 => [75, 0],
                5..=7 => [0, 0],
                8..=11 => [0, 75],
                12..=14 => [0, 0],
                _ => [12, 12],
            };
            for i in 0..2 {
                totals[i] += delta[i] * MIB;
            }
            fs::write(
                reader.join("io.stat"),
                format!("{ID} rbytes={} wbytes=0", totals[0]),
            )
            .unwrap();
            fs::write(
                writer.join("io.stat"),
                format!("{ID} rbytes=0 wbytes={}", totals[1]),
            )
            .unwrap();
            let stats = Stats {
                bytes: totals.iter().sum(),
                ..Stats::default()
            };
            loans = policy
                .decide(
                    root.path(),
                    ID,
                    loans.as_ref(),
                    [stats; 2],
                    start + SAMPLE * tick,
                )
                .unwrap();
            if tick >= 16 {
                let raised = (18..104).contains(&tick);
                let rate = if raised { SLICE } else { SLICE / 2 };
                let current = loans.as_ref().unwrap();
                assert_eq!(current[&reader], [rate, ATTEMPT], "tick {tick}");
                assert_eq!(current[&writer], [ATTEMPT, rate]);
            }
        }
        policy.discard_samples();
        for tick in 116..=120 {
            let bytes = u64::from(tick) * 10 * MIB;
            fs::write(
                reader.join("io.stat"),
                format!("{ID} rbytes={bytes} wbytes=0"),
            )
            .unwrap();
            fs::write(
                writer.join("io.stat"),
                format!("{ID} rbytes=0 wbytes={bytes}"),
            )
            .unwrap();
            let stats = Stats {
                bytes: bytes * 2,
                ..Stats::default()
            };
            loans = policy
                .decide(
                    root.path(),
                    ID,
                    loans.as_ref(),
                    [stats; 2],
                    start + SAMPLE * tick,
                )
                .unwrap();
        }
        assert_eq!(loans.unwrap()[&reader][0], SLICE / 2);
    }

    #[test]
    fn fast_pair_cannot_borrow_on_unconfirmed_layers_and_yields_to_a_third_service() {
        let root = tempfile::tempdir().unwrap();
        let a = service(root.path(), 'a');
        let b = service(root.path(), 'b');
        let mut policy = Policy::default();
        let start = Instant::now();
        let mut total = [0u64; 2];
        let mut read = 0;
        let mut loans = None;
        let mut tick = 0;
        let mut step = |left: u64, right: u64, read_progress: bool| {
            tick += 1;
            for (i, path) in [&a, &b].into_iter().enumerate() {
                total[i] += [left, right][i];
                fs::write(
                    path.join("io.stat"),
                    format!("{ID} rbytes={} wbytes=0", total[i]),
                )
                .unwrap();
            }
            if read_progress {
                read += left + right;
            }
            let layer = Stats {
                bytes: total.iter().sum(),
                read_bytes: read,
                ..Stats::default()
            };
            loans = policy
                .decide(
                    root.path(),
                    ID,
                    loans.as_ref(),
                    [layer; 2],
                    start + SAMPLE * tick,
                )
                .unwrap();
            loans.clone()
        };
        step(0, 0, true);
        // High total throughput in the opposite direction cannot certify reads.
        for _ in 0..3 {
            step(200 * MIB, 0, false);
        }
        // A light peer still allows only the unused part of the ordinary slice.
        assert!(step(6 * MIB, 4096, false).is_none());
        let unqualified = step(6 * MIB, 4096, true).unwrap();
        assert_eq!(unqualified[&a], [SLICE - ATTEMPT, ATTEMPT]);
        assert_eq!(pair::parent(&unqualified), [SLICE; 2]);
        for _ in 0..4 {
            step(200 * MIB, 0, true);
        }
        let light = step(6 * MIB, 4096, true).unwrap();
        assert_eq!(light[&b], [ATTEMPT; 2]);
        assert_eq!(light[&a], [SLICE - ATTEMPT, ATTEMPT]);
        assert_eq!(pair::parent(&light), [SLICE; 2]);
        step(18 * MIB, 4096, true);
        let full = step(36 * MIB, 4096, true).unwrap();
        assert_eq!(full[&a], [512 * MIB, ATTEMPT]);
        assert_eq!(pair::parent(&full), [576 * MIB, SLICE]);

        // A newly busy reader needs two observations, even after a light read.
        assert!(step(50 * MIB, 6 * MIB, true).is_none());
        let initial = step(6 * MIB, 6 * MIB, true).unwrap();
        assert_eq!(initial[&a], [SLICE / 2, ATTEMPT]);
        for amount in [12, 25, 51, 100] {
            let pair = step(amount * MIB, amount * MIB, true).unwrap();
            assert_eq!(pair[&a], pair[&b]);
            assert_eq!(pair::parent(&pair)[0], pair[&a][0] * 2);
            assert!(pair[&a][0] <= 1024 * MIB);
            if amount == 100 {
                assert_eq!(pair[&a][0], 1024 * MIB);
            }
        }
        let third = service(root.path(), 'c');
        fs::write(third.join("io.stat"), format!("{ID} rbytes=4096 wbytes=0")).unwrap();
        assert!(step(90 * MIB, 90 * MIB, true).is_none());
    }

    #[test]
    fn a_busy_pair_cannot_refresh_an_expiring_share_by_combining_its_throughput() {
        let root = tempfile::tempdir().unwrap();
        let a = service(root.path(), 'a');
        let b = service(root.path(), 'b');
        let start = Instant::now();
        let mut policy = Policy::default();
        let mut loans = None;
        let mut stats = Stats::default();
        let mut totals = [0u64; 2];
        for tick in 0..=607 {
            let delta = match tick {
                0 => [0, 0],
                1..=2 => [200, 0],
                // Together 1600 MiB/s, but only 78% of each 1 GiB/s share.
                _ => [80, 80],
            };
            for (i, path) in [&a, &b].into_iter().enumerate() {
                totals[i] += delta[i] * MIB;
                fs::write(
                    path.join("io.stat"),
                    format!("{ID} rbytes={} wbytes=0", totals[i]),
                )
                .unwrap();
            }
            stats.bytes = totals.iter().sum();
            stats.read_bytes = stats.bytes;
            stats.operations += 160;
            if tick > 10 {
                stats.busy += 60;
                stats.millis += 60;
            }
            loans = policy
                .decide(
                    root.path(),
                    ID,
                    loans.as_ref(),
                    [stats; 2],
                    start + SAMPLE * tick,
                )
                .unwrap();
            if tick == 606 {
                assert_eq!(loans.as_ref().unwrap()[&a][0], 1024 * MIB);
            }
        }
        assert_eq!(loans.unwrap()[&a][0], SLICE / 2);
    }

    #[test]
    fn attempt_slice_must_own_the_exact_service() {
        let root = tempfile::tempdir().unwrap();
        let a = service(root.path(), 'a');
        let b = service(root.path(), 'b');
        let group = a.parent().unwrap();
        fs::rename(&a, group.join(b.file_name().unwrap())).unwrap();
        assert!(service_path(root.path(), group).is_err());
        assert_eq!(
            service_path(root.path(), b.parent().unwrap()).unwrap(),
            Some(b)
        );
    }
}
