//! Proportional sharing of the whole backing disk through `io.cost`.
//!
//! The kernel gives an idle disk to whoever asks and splits a busy one by
//! cgroup weight, so the fixed bandwidth caps can be lifted. It starts from its
//! own model for the type of disk, then moves the overall rate continuously:
//! up while clients wait for a disk that still answers in time, down once
//! latency exceeds the target. Nobody has to know or measure the capacity.
use super::*;

/// High enough to never limit a disk, while each cap stays visible and can be
/// told from the ones that systemd applies.
pub(super) const OPEN: u64 = 65_536 * MIB;

// The bounds only limit how far the kernel may move its rate from its model.
const QOS: [(&str, u64); 7] = [
    ("enable", 1),
    ("rpct", 95),
    ("rlat", 2000),
    ("wpct", 95),
    ("wlat", 2000),
    ("min", 1),
    ("max", 10_000),
];

/// The settings of one device, or none while the kernel has no entry for it.
fn entry(file: &Path, id: &str) -> Result<Option<HashMap<String, String>>> {
    Ok(fs::read_to_string(file)?.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        (fields.next() == Some(id)).then(|| {
            fields
                .filter_map(|field| field.split_once('='))
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .collect()
        })
    }))
}

fn matches(entry: &HashMap<String, String>, expected: &[(&str, u64)]) -> bool {
    entry.get("ctrl").is_some_and(|control| control == "user")
        && expected.iter().all(|(key, value)| {
            entry
                .get(*key)
                .and_then(|text| text.parse::<f64>().ok())
                .is_some_and(|actual| actual == *value as f64)
        })
}

fn enabled(qos: &HashMap<String, String>) -> bool {
    qos.get("enable").is_none_or(|enabled| enabled != "0")
}

fn write(file: &Path, command: &str) -> Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .open(file)?
        .write_all(command.as_bytes())
}

fn assignments(values: &[(&str, u64)]) -> String {
    values
        .iter()
        .map(|(key, value)| format!(" {key}={value}"))
        .collect()
}

/// Lives as long as the kernel settings do: both disappear on reboot.
const RECORD: &str = "/run/cairn-native-io-cost.json";
const RETRY: Duration = Duration::from_secs(300);

/// Identifies the policy Cairn configured, so that cleanup finds the right disk
/// even after the pool moved, and never touches anyone else's settings.
#[derive(serde::Serialize, serde::Deserialize)]
struct Record {
    id: String,
}

/// Where the kernel exposes `io.cost` and where Cairn records its use.
#[derive(Clone, Default)]
pub(super) struct Paths {
    pub root: PathBuf,
    pub record: PathBuf,
}

impl Paths {
    pub(super) fn system() -> Self {
        Self {
            root: "/sys/fs/cgroup".into(),
            record: RECORD.into(),
        }
    }

    /// Whether this kernel has the `io.cost` controller.
    pub(super) fn available(&self) -> bool {
        self.qos().exists()
    }

    fn qos(&self) -> PathBuf {
        self.root.join("io.cost.qos")
    }

    fn model(&self) -> PathBuf {
        self.root.join("io.cost.model")
    }

    fn owned(&self, record: &Record) -> Result<bool> {
        Ok(entry(&self.qos(), &record.id)?.is_some_and(|qos| matches(&qos, &QOS)))
    }

    /// Replaces the record in one step, so that a crash or a full filesystem
    /// never leaves a truncated one behind.
    fn save(&self, record: &Record) -> Result<()> {
        let draft = self.record.with_extension("tmp");
        fs::write(&draft, serde_json::to_vec(record)?)
            .and_then(|()| fs::rename(&draft, &self.record))
            .inspect_err(|_| {
                let _ = fs::remove_file(&draft);
            })
    }

    /// Turns off the recorded policy, unless someone changed it since.
    pub(super) fn release(&self) -> Result<()> {
        let bytes = match fs::read(&self.record) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        // Cairn completes the record before it configures the kernel, so an
        // unreadable one describes nothing to undo.
        if let Ok(record) = serde_json::from_slice::<Record>(&bytes) {
            self.disable(&record)?;
        }
        fs::remove_file(&self.record)
    }

    fn disable(&self, record: &Record) -> Result<()> {
        if !self.owned(record)? {
            return Ok(());
        }
        write(&self.qos(), &format!("{} enable=0 ctrl=auto", record.id))
    }
}

/// Owns the `io.cost` settings of one disk and turns them off when dropped.
pub(super) struct Share {
    record: Record,
    paths: Paths,
}

impl Share {
    pub(super) fn enable(disk: &Path, paths: &Paths) -> Result<Self> {
        paths.release()?;
        let id = fs::read_to_string(disk.join("dev"))?.trim().to_owned();
        // Settings someone prepared without enabling them are theirs too.
        let custom = |entry: &HashMap<_, _>| entry.get("ctrl").is_some_and(|by| by == "user");
        if entry(&paths.qos(), &id)?.is_some_and(|qos| enabled(&qos) || custom(&qos))
            || entry(&paths.model(), &id)?.is_some_and(|model| custom(&model))
        {
            return Err(Error::other("another io.cost policy owns the disk"));
        }
        let record = Record { id };
        paths.save(&record)?;
        let share = Self {
            record,
            paths: paths.clone(),
        };
        write(
            &paths.qos(),
            &format!("{} ctrl=user{}", share.record.id, assignments(&QOS)),
        )?;
        share.verify()?;
        Ok(share)
    }

    /// Fails once anyone else changed the settings the lifted caps rely on.
    pub(super) fn verify(&self) -> Result<()> {
        if self.paths.owned(&self.record)? {
            return Ok(());
        }
        Err(Error::other("io.cost settings changed"))
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        // The record on disk may have been removed meanwhile.
        let disabled = self.paths.disable(&self.record);
        if let Err(error) = disabled.and_then(|()| self.paths.release()) {
            tracing::warn!(%error, "Cannot turn off proportional disk sharing");
        }
    }
}

#[derive(Default)]
pub(super) enum State {
    #[default]
    Off,
    On(Share),
    /// Sharing failed. Keep the ordinary caps for a while.
    Refused(Instant),
    /// This kernel or disk cannot do it.
    Unsupported,
}

impl Governor {
    /// Reports whether the disk is shared proportionally with every cap lifted.
    /// After a failure, which is logged once per attempt, ordinary loans
    /// continue.
    pub(super) fn share(&mut self, now: Instant) -> Result<bool> {
        let result = match &self.share {
            State::Unsupported => return Ok(false),
            State::Refused(until) if now < *until => return Ok(false),
            State::On(share) => share.verify().and_then(|()| self.lift()),
            State::Off | State::Refused(_) => {
                self.restore()?;
                if !self.supported()? {
                    tracing::info!("No proportional disk sharing here, using bandwidth caps");
                    self.share = State::Unsupported;
                    return Ok(false);
                }
                self.begin()
            }
        };
        let Err(error) = result else {
            return Ok(true);
        };
        tracing::warn!(%error, "Proportional disk sharing unavailable, using bandwidth caps");
        // Lower the caps before the kernel policy that made them unnecessary.
        self.restore()?;
        self.share = State::Refused(now + RETRY);
        Ok(false)
    }

    // Seeks dominate a rotating disk. The latency target would throttle it to
    // a fraction of its speed.
    fn supported(&self) -> Result<bool> {
        Ok(self.paths.available()
            && fs::read_to_string(self.pool.disk.join("queue/rotational"))?.trim() == "0")
    }

    fn begin(&mut self) -> Result<()> {
        // Check what lifting needs before touching the settings of the disk.
        self.pool.stats()?;
        if counters(&self.slice.join("io.max"), &self.pool.id, BANDWIDTH)? != Some([SLICE; 2]) {
            return Err(Error::other(
                "unexpected bandwidth limit on the shared slice",
            ));
        }
        // Enabling turns an earlier policy off first.
        lower_survivors(&self.slice)?;
        self.share = State::On(Share::enable(&self.pool.disk, &self.paths)?);
        self.lift()?;
        tracing::info!("Sharing the native disk proportionally");
        Ok(())
    }

    /// Lifts the caps of every running service, then of the slice.
    fn lift(&mut self) -> Result<()> {
        // Also checks direct IO and the dirty-page bound.
        self.pool.stats()?;
        let services = services(&self.slice)?;
        self.loans.retain(|path, _| services.contains(path));
        for path in services {
            let Some(limits) = gone(counters(&path.join("io.max"), &self.pool.id, BANDWIDTH))?
            else {
                continue;
            };
            if limits == Some([ATTEMPT; 2]) {
                // Record the loan first, so that a failure still restores it.
                self.loans.insert(path.clone(), [OPEN; 2]);
                if gone(set(&path, &self.pool.id, [ATTEMPT; 2], [OPEN; 2]))?.is_none() {
                    self.loans.remove(&path);
                }
            } else if limits != Some([OPEN; 2]) && self.loans.contains_key(&path) {
                return Err(Error::other("native IO caps changed"));
            }
            // systemd may still be preparing any other service.
        }
        // Applying a CPU or memory budget rewrites the slice's own baseline.
        let limits = counters(&self.slice.join("io.max"), &self.pool.id, BANDWIDTH)?;
        if limits == Some([SLICE; 2]) {
            self.parent = [OPEN; 2];
            return set(&self.slice, &self.pool.id, [SLICE; 2], [OPEN; 2]);
        }
        if limits == Some([OPEN; 2]) && self.parent == [OPEN; 2] {
            return Ok(());
        }
        Err(Error::other(
            "unexpected bandwidth limit on the shared slice",
        ))
    }
}

fn services(slice: &Path) -> Result<Vec<PathBuf>> {
    let mut services = Vec::new();
    for group in slice.read_dir()? {
        let group = group?;
        if group.file_type()?.is_dir()
            && let Some(path) = gone(service_path(slice, &group.path()))?.flatten()
        {
            services.push(path);
        }
    }
    Ok(services)
}

/// Restores the caps of services that outlived the controller that lifted them.
/// The pool may have moved to another device since, so check every one.
fn lower_survivors(slice: &Path) -> Result<()> {
    for path in gone(services(slice))?.unwrap_or_default() {
        let file = path.join("io.max");
        let Some(text) = gone(fs::read_to_string(&file))? else {
            continue;
        };
        for id in text
            .lines()
            .filter_map(|line| line.split_whitespace().next())
        {
            if gone(counters(&file, id, BANDWIDTH))?.flatten() == Some([OPEN; 2]) {
                gone(set(&path, id, [OPEN; 2], [ATTEMPT; 2]))?;
            }
        }
    }
    Ok(())
}

/// Turns off sharing left by an earlier controller, once every service has its
/// caps again. Otherwise the kernel policy and its record stay.
pub(super) fn release_stale(paths: &Paths, slice: &Path) -> Result<()> {
    if !paths.record.try_exists()? {
        return Ok(());
    }
    lower_survivors(slice)?;
    paths.release()
}

/// A service can stop between listing and reading it.
fn gone<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                || error.raw_os_error() == Some(libc::ENODEV) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(root: &Path) -> PathBuf {
        let disk = root.join("disk");
        fs::create_dir(&disk).unwrap();
        fs::write(disk.join("dev"), "259:0\n").unwrap();
        fs::create_dir(disk.join("queue")).unwrap();
        fs::write(disk.join("queue/rotational"), "0\n").unwrap();
        for file in ["io.cost.qos", "io.cost.model"] {
            fs::write(root.join(file), "").unwrap();
        }
        disk
    }

    fn paths(root: &Path) -> Paths {
        Paths {
            root: root.into(),
            record: root.join("record.json"),
        }
    }

    #[test]
    fn another_policy_is_neither_replaced_nor_turned_off() {
        let root = tempfile::tempdir().unwrap();
        let disk = disk(root.path());
        let foreign = "259:0 enable=1 ctrl=user rpct=99.00 rlat=100 wpct=99.00 wlat=100 min=50.00 max=150.00\n";
        fs::write(root.path().join("io.cost.qos"), foreign).unwrap();
        assert!(Share::enable(&disk, &paths(root.path())).is_err());
        let qos = fs::read_to_string(root.path().join("io.cost.qos")).unwrap();
        assert_eq!(qos, foreign);
        assert_eq!(
            fs::read_to_string(root.path().join("io.cost.model")).unwrap(),
            ""
        );
    }

    #[test]
    fn kernel_formatting_matches_and_any_changed_value_does_not() {
        let line = |latency| {
            format!(
                "8:0 enable=0\n259:0 enable=1 ctrl=user rpct=95.00 rlat={latency} wpct=95.00 wlat=2000 min=1.00 max=10000.00\n"
            )
        };
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("io.cost.qos");
        fs::write(&file, line(2000)).unwrap();
        assert!(matches(&entry(&file, "259:0").unwrap().unwrap(), &QOS));
        assert!(!matches(&entry(&file, "8:0").unwrap().unwrap(), &QOS));
        assert!(entry(&file, "259:1").unwrap().is_none());
        fs::write(&file, line(4000)).unwrap();
        assert!(!matches(&entry(&file, "259:0").unwrap().unwrap(), &QOS));
    }

    #[test]
    fn the_governor_lifts_every_cap_and_restores_them_when_sharing_ends() {
        let root = tempfile::tempdir().unwrap();
        let disk = disk(root.path());
        fs::create_dir(disk.join("bdi")).unwrap();
        fs::write(disk.join("bdi/max_ratio_fine"), "1").unwrap();
        fs::write(disk.join("bdi/strict_limit"), "1").unwrap();
        fs::write(disk.join("stat"), "0 0 0 0 0 0 0 0 0 0").unwrap();
        let slice = root.path().join("cairn.slice");
        let caps = |rate: u64| format!("259:0 rbps={rate} wbps={rate}");
        let service = |digit: char| {
            let attempt = format!("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaa{digit}");
            let path = slice
                .join(format!("cairn-{}.slice", attempt.replace('-', "")))
                .join(format!("cairn-native-{attempt}.service"));
            fs::create_dir_all(&path).unwrap();
            path
        };
        let first = service('a');
        fs::write(first.join("io.max"), caps(ATTEMPT)).unwrap();
        fs::write(slice.join("io.max"), caps(SLICE)).unwrap();
        let limits = |path: &Path| fs::read_to_string(path.join("io.max")).unwrap();
        let qos = || fs::read_to_string(root.path().join("io.cost.qos")).unwrap();
        let mut governor = Governor {
            guards: Loans::new(),
            pool: Pool {
                id: "259:0".into(),
                block: disk.clone(),
                disk,
                ratio: 1,
            },
            slice: slice.clone(),
            loans: Loans::new(),
            parent: [SLICE; 2],
            paths: paths(root.path()),
            share: State::Off,
        };

        let now = Instant::now();
        // An unexpected limit is refused without touching the disk's policy.
        fs::write(slice.join("io.max"), caps(SLICE / 2)).unwrap();
        assert!(!governor.share(now).unwrap());
        assert_eq!(qos(), "");
        fs::write(slice.join("io.max"), caps(SLICE)).unwrap();
        assert!(!governor.share(now + SAMPLE).unwrap());
        let now = now + RETRY;
        assert!(governor.share(now).unwrap());
        assert_eq!(limits(&first), caps(OPEN));
        assert_eq!(limits(&slice), caps(OPEN));

        // A service without its caps yet is left for a later tick.
        let second = service('b');
        fs::write(second.join("io.max"), "").unwrap();
        assert!(governor.share(now).unwrap());
        assert_eq!(limits(&second), "");
        fs::write(second.join("io.max"), caps(ATTEMPT)).unwrap();
        // A budget change resets the slice at the same time.
        fs::write(slice.join("io.max"), caps(SLICE)).unwrap();
        assert!(governor.share(now).unwrap());
        assert_eq!(limits(&second), caps(OPEN));
        assert_eq!(limits(&slice), caps(OPEN));

        // A stopped service is forgotten.
        fs::remove_dir_all(second.parent().unwrap()).unwrap();
        assert!(governor.share(now).unwrap());
        assert_eq!(governor.loans.len(), 1);

        // Someone else takes the disk over: the caps return, their policy stays,
        // and the refusal survives ordinary restores.
        let foreign = "259:0 enable=1 ctrl=user rpct=50.00";
        fs::write(root.path().join("io.cost.qos"), foreign).unwrap();
        assert!(!governor.share(now).unwrap());
        assert!(governor.loans.is_empty());
        assert!(limits(&first).starts_with(&caps(ATTEMPT)));
        assert!(limits(&slice).starts_with(&caps(SLICE)));
        assert_eq!(qos(), foreign);
        governor.restore().unwrap();
        assert!(!governor.share(now).unwrap());

        // It tries again later. Stopping turns the kernel policy off.
        let reset = || {
            fs::write(root.path().join("io.cost.qos"), "").unwrap();
            fs::write(first.join("io.max"), caps(ATTEMPT)).unwrap();
            fs::write(slice.join("io.max"), caps(SLICE)).unwrap();
        };
        reset();
        let now = now + RETRY;
        assert!(governor.share(now).unwrap());
        governor.restore().unwrap();
        assert!(matches!(governor.share, State::Off));
        assert!(qos().starts_with("259:0 enable=0 ctrl=auto"));
        assert!(!root.path().join("record.json").exists());

        // A rotating disk and a kernel without io.cost keep the caps for good.
        reset();
        let rotational = root.path().join("disk/queue/rotational");
        fs::write(&rotational, "1").unwrap();
        assert!(!governor.share(now).unwrap());
        fs::write(&rotational, "0").unwrap();
        assert!(!governor.share(now + RETRY).unwrap());
        governor.share = State::Off;
        fs::remove_file(root.path().join("io.cost.qos")).unwrap();
        assert!(!governor.share(now).unwrap());
        assert_eq!(limits(&first), caps(ATTEMPT));
        governor.share = State::Off;

        // A cap that cannot be restored keeps the kernel policy for the next
        // startup to clean up.
        reset();
        assert!(governor.share(now).unwrap());
        fs::remove_file(first.join("io.max")).unwrap();
        fs::create_dir(first.join("io.max")).unwrap();
        drop(governor);
        assert!(qos().contains("enable=1"));
        let paths = paths(root.path());
        assert!(release_stale(&paths, &slice).is_err());
        assert!(qos().contains("enable=1"));
        assert!(paths.record.exists());

        // The next startup lowers a surviving service first.
        fs::remove_dir(first.join("io.max")).unwrap();
        fs::write(
            first.join("io.max"),
            format!("8:0 rbps=max wbps=max\n{}", caps(OPEN)),
        )
        .unwrap();
        release_stale(&paths, &slice).unwrap();
        assert!(limits(&first).starts_with(&caps(ATTEMPT)));
        assert!(qos().starts_with("259:0 enable=0"));

        // Without a record there is nothing to lower or turn off.
        fs::write(first.join("io.max"), caps(OPEN)).unwrap();
        release_stale(&paths, &slice).unwrap();
        assert_eq!(limits(&first), caps(OPEN));
    }

    #[test]
    fn prepared_settings_are_kept_and_a_damaged_record_does_not_block_sharing() {
        let root = tempfile::tempdir().unwrap();
        let disk = disk(root.path());
        let paths = paths(root.path());
        for (file, prepared) in [
            (paths.model(), "259:0 ctrl=user model=linear rbps=1"),
            (paths.qos(), "259:0 enable=0 ctrl=user rpct=50.00"),
        ] {
            fs::write(&file, prepared).unwrap();
            assert!(Share::enable(&disk, &paths).is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), prepared);
            fs::write(&file, "").unwrap();
        }

        fs::write(&paths.record, "{\"id\":").unwrap();
        let share = Share::enable(&disk, &paths).unwrap();
        // Losing the record while sharing does not leave the policy behind.
        fs::remove_file(&paths.record).unwrap();
        drop(share);
        assert!(
            fs::read_to_string(paths.qos())
                .unwrap()
                .starts_with("259:0 enable=0")
        );
    }

    #[test]
    fn cleanup_only_turns_off_the_recorded_policy() {
        let root = tempfile::tempdir().unwrap();
        let disk = disk(root.path());
        let paths = paths(root.path());
        let qos = || fs::read_to_string(paths.qos()).unwrap();
        std::mem::forget(Share::enable(&disk, &paths).unwrap());
        let ours = qos();

        // An identical policy without a record belongs to someone else.
        let record = fs::read(&paths.record).unwrap();
        fs::remove_file(&paths.record).unwrap();
        paths.release().unwrap();
        assert_eq!(qos(), ours);

        fs::write(&paths.record, record).unwrap();
        paths.release().unwrap();
        assert!(qos().starts_with("259:0 enable=0"));
        assert!(!paths.record.exists());
    }
}
