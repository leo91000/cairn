//! Optional proportional sharing of the whole backing disk through `io.cost`.
//!
//! The kernel gives an idle disk to whoever asks and splits a busy one by
//! cgroup weight, so the fixed bandwidth caps can be lifted. It needs the real
//! capacity of the disk: an optimistic value removes the protection of light
//! clients, while a low one only wastes throughput.
use super::*;

/// Sustained capacity measured by the operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Capacity {
    pub read_mib_s: u64,
    pub write_mib_s: u64,
    pub read_iops: u64,
    pub write_iops: u64,
}

impl Capacity {
    pub(super) fn valid(self) -> bool {
        [self.read_mib_s, self.write_mib_s]
            .iter()
            .all(|rate| (50..=65_536).contains(rate))
            && [self.read_iops, self.write_iops]
                .iter()
                .all(|iops| (1_000..=20_000_000).contains(iops))
    }

    // Keep a quarter of the disk in reserve. Queues then stay short enough for
    // light clients, and a moderately optimistic measurement remains safe.
    fn model(self) -> [(&'static str, u64); 6] {
        let bytes = |rate: u64| rate * MIB * 3 / 4;
        let operations = |iops: u64| iops * 3 / 4;
        [
            ("rbps", bytes(self.read_mib_s)),
            ("rseqiops", operations(self.read_iops)),
            ("rrandiops", operations(self.read_iops)),
            ("wbps", bytes(self.write_mib_s)),
            ("wseqiops", operations(self.write_iops)),
            ("wrandiops", operations(self.write_iops)),
        ]
    }
}

const QOS: [(&str, u64); 7] = [
    ("enable", 1),
    ("rpct", 95),
    ("rlat", 5000),
    ("wpct", 95),
    ("wlat", 5000),
    ("min", 10),
    ("max", 100),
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

/// Owns the `io.cost` settings of one disk and turns them off when dropped.
pub(super) struct Share {
    id: String,
    root: PathBuf,
    capacity: Capacity,
}

impl Share {
    pub(super) fn enable(disk: &Path, root: &Path, capacity: Capacity) -> Result<Self> {
        let id = fs::read_to_string(disk.join("dev"))?.trim().to_owned();
        release_stale(&id, root)?;
        if entry(&root.join("io.cost.qos"), &id)?
            .is_some_and(|qos| qos.get("enable").is_none_or(|enabled| enabled != "0"))
        {
            return Err(Error::other("another io.cost policy owns the disk"));
        }
        // From here on, dropping the value undoes a partial setup.
        let share = Self {
            id,
            root: root.to_owned(),
            capacity,
        };
        write(
            &share.root.join("io.cost.model"),
            &format!(
                "{} ctrl=user model=linear{}",
                share.id,
                assignments(&capacity.model())
            ),
        )?;
        write(
            &share.root.join("io.cost.qos"),
            &format!("{} ctrl=user{}", share.id, assignments(&QOS)),
        )?;
        share.verify()?;
        Ok(share)
    }

    /// Fails once anyone else changed the settings the lifted caps rely on.
    pub(super) fn verify(&self) -> Result<()> {
        let qos = entry(&self.root.join("io.cost.qos"), &self.id)?;
        let model = entry(&self.root.join("io.cost.model"), &self.id)?;
        if qos.is_some_and(|qos| matches(&qos, &QOS))
            && model.is_some_and(|model| matches(&model, &self.capacity.model()))
        {
            return Ok(());
        }
        Err(Error::other("io.cost settings changed"))
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        if let Err(error) = release_stale(&self.id, &self.root) {
            tracing::warn!(%error, "Cannot turn off proportional disk sharing");
        }
    }
}

/// Turns off sharing left by a controller that stopped uncleanly.
pub(super) fn release(disk: &Path, root: &Path) -> Result<()> {
    // Kernels without io.cost have nothing to turn off.
    if !root.join("io.cost.qos").try_exists()? {
        return Ok(());
    }
    release_stale(fs::read_to_string(disk.join("dev"))?.trim(), root)
}

/// Turns off settings left by Cairn, including after an unclean stop, and
/// leaves any other policy alone.
fn release_stale(id: &str, root: &Path) -> Result<()> {
    let file = root.join("io.cost.qos");
    if !entry(&file, id)?.is_some_and(|qos| matches(&qos, &QOS)) {
        return Ok(());
    }
    write(&file, &format!("{id} enable=0 ctrl=auto"))?;
    write(&root.join("io.cost.model"), &format!("{id} ctrl=auto"))
}

/// What the governor does with the operator's choice.
#[derive(Default)]
pub(super) enum State {
    #[default]
    Off,
    On(Share),
    /// Setup failed. Keep the ordinary caps until the settings change.
    Refused(Capacity),
}

impl Governor {
    /// Applies the requested mode and reports whether the disk is shared
    /// proportionally. A refusal is logged once, then ordinary loans continue.
    pub(super) fn share(&mut self, wanted: Option<Capacity>) -> Result<bool> {
        let failed = match (&self.share, wanted) {
            (State::Off, None) => return Ok(false),
            (State::Refused(capacity), Some(wanted)) if *capacity == wanted => return Ok(false),
            (State::On(share), Some(wanted)) if share.capacity == wanted => match share.verify() {
                Ok(()) => return Ok(true),
                Err(error) => Some(error),
            },
            _ => None,
        };
        // Lower the caps before the kernel policy that made them unnecessary.
        self.restore()?;
        let Some(wanted) = wanted else {
            self.share = State::Off;
            return Ok(false);
        };
        let result = match failed {
            Some(error) => Err(error),
            None => Share::enable(&self.pool.disk, &self.root, wanted),
        };
        match result {
            Ok(share) => {
                tracing::info!("Sharing the native disk proportionally");
                self.share = State::On(share);
                Ok(true)
            }
            Err(error) => {
                tracing::warn!(%error, "Proportional disk sharing unavailable, using bandwidth caps");
                self.share = State::Refused(wanted);
                Ok(false)
            }
        }
    }

    /// Lifts the caps of every running service, then of the slice.
    pub(super) fn lift(&mut self) -> Result<()> {
        // Also checks direct IO and the dirty-page bound.
        self.pool.stats()?;
        let mut services = Vec::new();
        for group in self.slice.read_dir()? {
            let group = group?;
            if group.file_type()?.is_dir()
                && let Some(path) = gone(service_path(&self.slice, &group.path()))?.flatten()
            {
                services.push(path);
            }
        }
        self.loans.retain(|path, _| services.contains(path));
        for path in services {
            let Some(limits) = gone(counters(&path.join("io.max"), &self.pool.id, BANDWIDTH))?
            else {
                continue;
            };
            if self.loans.contains_key(&path) {
                if limits != Some([MAX; 2]) {
                    return Err(Error::other("native IO caps changed"));
                }
            } else if limits == Some([ATTEMPT; 2]) {
                // systemd may still be preparing a service without these caps.
                set(&path, &self.pool.id, [ATTEMPT; 2], [MAX; 2])?;
                self.loans.insert(path, [MAX; 2]);
            }
        }
        change(&self.slice, &self.pool.id, self.parent, [MAX; 2])?;
        self.parent = [MAX; 2];
        Ok(())
    }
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

    const CAPACITY: Capacity = Capacity {
        read_mib_s: 1000,
        write_mib_s: 800,
        read_iops: 100_000,
        write_iops: 80_000,
    };

    fn disk(root: &Path) -> PathBuf {
        let disk = root.join("disk");
        fs::create_dir(&disk).unwrap();
        fs::write(disk.join("dev"), "259:0\n").unwrap();
        for file in ["io.cost.qos", "io.cost.model"] {
            fs::write(root.join(file), "").unwrap();
        }
        disk
    }

    #[test]
    fn the_model_reserves_a_quarter_and_rejects_implausible_disks() {
        assert!(CAPACITY.valid());
        assert_eq!(CAPACITY.model()[0], ("rbps", 750 * MIB));
        assert_eq!(CAPACITY.model()[5], ("wrandiops", 60_000));
        for bad in [
            Capacity {
                read_mib_s: 49,
                ..CAPACITY
            },
            Capacity {
                write_mib_s: 65_537,
                ..CAPACITY
            },
            Capacity {
                read_iops: 999,
                ..CAPACITY
            },
            Capacity {
                write_iops: 0,
                ..CAPACITY
            },
        ] {
            assert!(!bad.valid());
        }
    }

    #[test]
    fn another_policy_is_neither_replaced_nor_turned_off() {
        let root = tempfile::tempdir().unwrap();
        let disk = disk(root.path());
        let foreign = "259:0 enable=1 ctrl=user rpct=99.00 rlat=100 wpct=99.00 wlat=100 min=50.00 max=150.00\n";
        fs::write(root.path().join("io.cost.qos"), foreign).unwrap();
        assert!(Share::enable(&disk, root.path(), CAPACITY).is_err());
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
                "8:0 enable=0\n259:0 enable=1 ctrl=user rpct=95.00 rlat={latency} wpct=95.00 wlat=5000 min=10.00 max=100.00\n"
            )
        };
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("io.cost.qos");
        fs::write(&file, line(5000)).unwrap();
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
            root: root.path().into(),
            share: State::Off,
        };

        assert!(!governor.share(None).unwrap());
        assert_eq!(qos(), "");
        assert!(governor.share(Some(CAPACITY)).unwrap());
        governor.lift().unwrap();
        assert_eq!(limits(&first), caps(MAX));
        assert_eq!(limits(&slice), caps(MAX));

        // A service without its caps yet is left for a later tick.
        let second = service('b');
        fs::write(second.join("io.max"), "").unwrap();
        governor.lift().unwrap();
        assert_eq!(limits(&second), "");
        fs::write(second.join("io.max"), caps(ATTEMPT)).unwrap();
        governor.lift().unwrap();
        assert_eq!(limits(&second), caps(MAX));

        // A stopped service is forgotten. An unexpected cap is an error.
        fs::remove_dir_all(second.parent().unwrap()).unwrap();
        governor.lift().unwrap();
        assert_eq!(governor.loans.len(), 1);
        fs::write(first.join("io.max"), caps(ATTEMPT)).unwrap();
        assert!(governor.lift().is_err());
        fs::write(first.join("io.max"), caps(MAX)).unwrap();

        // Someone else takes the disk over: the caps return, their policy stays,
        // and the refusal lasts until the settings change.
        let foreign = "259:0 enable=1 ctrl=user rpct=50.00";
        fs::write(root.path().join("io.cost.qos"), foreign).unwrap();
        assert!(!governor.share(Some(CAPACITY)).unwrap());
        assert!(governor.loans.is_empty());
        assert!(limits(&first).starts_with(&caps(ATTEMPT)));
        assert!(limits(&slice).starts_with("259:0 rbps=268435456 wbps=268435456"));
        assert_eq!(qos(), foreign);
        governor.restore().unwrap();
        fs::write(root.path().join("io.cost.qos"), "").unwrap();
        assert!(!governor.share(Some(CAPACITY)).unwrap());
        assert!(!governor.share(None).unwrap());
        assert!(governor.share(Some(CAPACITY)).unwrap());

        // Removing the setting, like stopping, turns the kernel policy off.
        assert!(!governor.share(None).unwrap());
        assert!(qos().starts_with("259:0 enable=0 ctrl=auto"));
    }

    #[test]
    fn sharing_left_by_an_unclean_stop_is_turned_off() {
        let root = tempfile::tempdir().unwrap();
        let disk = disk(root.path());
        std::mem::forget(Share::enable(&disk, root.path(), CAPACITY).unwrap());
        release(&disk, root.path()).unwrap();
        let qos = fs::read_to_string(root.path().join("io.cost.qos")).unwrap();
        assert!(qos.starts_with("259:0 enable=0"));
        fs::remove_file(root.path().join("io.cost.qos")).unwrap();
        release(&disk, root.path()).unwrap();
    }
}
