//! Reconcile the path-based systemd budget with the kernel's device-based
//! limits after a pool migration. Only run before workload admission.
use super::*;
#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;

pub(in crate::native) struct Previous {
    inode: u64,
    devices: Vec<String>,
}

// Require both halves of the historical Cairn budget and no IOPS policy.
// Never infer ownership from a single matching number.
fn defaults(line: &str) -> Option<&str> {
    let mut fields = line.split_whitespace();
    let id = fields.next()?;
    let (major, minor) = id.split_once(':')?;
    major.parse::<u32>().ok()?;
    minor.parse::<u32>().ok()?;
    let mut seen = [false; 4];
    for field in fields {
        let (key, value) = field.split_once('=')?;
        let i = match key {
            "rbps" => 0,
            "wbps" => 1,
            "riops" => 2,
            "wiops" => 3,
            _ => return None,
        };
        let expected = if i < 2 {
            value.parse().ok() == Some(SLICE)
        } else {
            value == "max"
        };
        if !expected || seen[i] {
            return None;
        }
        seen[i] = true;
    }
    (seen == [true; 4]).then_some(id)
}

fn idle(group: &Path) -> Result<bool> {
    Ok(fs::read_to_string(group.join("cgroup.events"))?
        .lines()
        .any(|line| line == "populated 0"))
}

pub(in crate::native) fn snapshot(group: &Path, pool: &fs::File) -> Result<Option<Previous>> {
    snapshot_in(group, pool.metadata()?.dev())
}

fn snapshot_in(group: &Path, dev: u64) -> Result<Option<Previous>> {
    if !group.try_exists()? || !idle(group)? {
        return Ok(None);
    }
    let inode = group.metadata()?.ino();
    let current = device(dev);
    let devices: Vec<_> = fs::read_to_string(group.join("io.max"))?
        .lines()
        .filter_map(defaults)
        .filter(|&id| id != current)
        .map(str::to_owned)
        .collect();
    Ok((!devices.is_empty()).then_some(Previous { inode, devices }))
}

// A systemd rule for another path is an operator decision, even if its
// numerical limit matches ours. Reject missing or additional declarations.
pub(in crate::native) fn pool_only(properties: &str, pool: &Path) -> bool {
    let Some(path) = pool.to_str() else {
        return false;
    };
    let mut lines: Vec<_> = properties.lines().collect();
    lines.sort_unstable();
    lines
        == [
            format!("IOReadBandwidthMax={path} {SLICE}"),
            format!("IOWriteBandwidthMax={path} {SLICE}"),
        ]
}

fn whole_device(sys: &Path, dev: u64) -> Result<String> {
    let mut block = sys.join(device(dev)).canonicalize()?;
    if block.join("partition").try_exists()? {
        block.pop();
    }
    Ok(fs::read_to_string(block.join("dev"))?.trim().to_owned())
}

fn stale_device(sys: &Path, id: &str, backing: Option<&str>) -> bool {
    // An old loop number can now belong to someone else. Only retire
    // detached loops, or the backing device verified from the open pool.
    if id.starts_with("7:") {
        let block = sys.join(id);
        return fs::read_to_string(block.join("size")).is_ok_and(|s| s.trim() == "0")
            && block
                .join("loop")
                .try_exists()
                .is_ok_and(|attached| !attached);
    }
    Some(id) == backing
}

impl Previous {
    pub(in crate::native) fn reconcile(&self, group: &Path, pool: &fs::File) -> Result<()> {
        let sys = Path::new("/sys/dev/block");
        let dev = pool.metadata()?.dev();
        let backing = if libc::major(dev) == 7 {
            Some(whole_device(sys, loop_backing(dev)?)?)
        } else {
            None
        };
        self.reconcile_in(group, sys, dev, backing.as_deref())
    }

    fn reconcile_in(
        &self,
        group: &Path,
        sys: &Path,
        pool: u64,
        backing: Option<&str>,
    ) -> Result<()> {
        // systemd applies limits for a mounted partition to its parent disk.
        let current = whole_device(sys, pool)?;
        // An unavailable retired loop must not prevent the independent
        // repair of the backing disk limit.
        let mut result = Ok(());
        for id in &self.devices {
            if id == &current || !stale_device(sys, id, backing) {
                continue;
            }
            if group.metadata()?.ino() != self.inode || !idle(group)? {
                return Err(Error::other(
                    "native workload slice changed or became active",
                ));
            }
            let limits = fs::read_to_string(group.join("io.max"))?;
            let configured =
                |device: &str| limits.lines().any(|line| defaults(line) == Some(device));
            if !configured(&current) {
                return Err(Error::other("current native pool budget is not confirmed"));
            }
            if configured(id) {
                result = result.and(set(group, id, [SLICE; 2], [u64::MAX; 2]));
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: &str) -> String {
        format!("{id} rbps={SLICE} wbps={SLICE} riops=max wiops=max\n")
    }

    #[test]
    fn only_a_single_systemd_pool_budget_is_eligible() {
        let path = Path::new("/data/native-data");
        let properties = format!(
            "IOWriteBandwidthMax=/data/native-data {SLICE}\nIOReadBandwidthMax=/data/native-data {SLICE}\n"
        );
        assert!(pool_only(&properties, path));
        assert!(!pool_only("", path));
        assert!(!pool_only(&properties, Path::new("/other")));
        assert!(!pool_only(
            &properties.replace(&SLICE.to_string(), "1"),
            path
        ));
        assert!(!pool_only(
            &format!("{properties}IOReadBandwidthMax=/dev/vda {SLICE}\n"),
            path
        ));
    }

    #[test]
    fn a_partition_maps_to_its_disk_and_reused_loops_are_left_alone() {
        let sys = tempfile::tempdir().unwrap();
        let disk = sys.path().join("vda");
        let part = disk.join("vda2");
        fs::create_dir_all(&part).unwrap();
        fs::write(disk.join("dev"), "254:0\n").unwrap();
        fs::write(part.join("partition"), "2\n").unwrap();
        std::os::unix::fs::symlink(&part, sys.path().join("254:2")).unwrap();
        assert_eq!(
            whole_device(sys.path(), libc::makedev(254, 2)).unwrap(),
            "254:0"
        );

        let block = sys.path().join("7:0");
        fs::create_dir(&block).unwrap();
        assert!(!stale_device(sys.path(), "7:0", None));
        fs::write(block.join("size"), "0\n").unwrap();
        assert!(stale_device(sys.path(), "7:0", None));
        let group = tempfile::tempdir().unwrap();
        let previous = Previous {
            inode: group.path().metadata().unwrap().ino(),
            devices: vec!["7:0".into()],
        };
        fs::write(group.path().join("cgroup.events"), "populated 0\n").unwrap();
        let limits = group.path().join("io.max");
        fs::write(&limits, rule("254:0") + &rule("7:0")).unwrap();
        previous
            .reconcile_in(group.path(), sys.path(), libc::makedev(254, 2), None)
            .unwrap();
        assert!(
            fs::read_to_string(&limits)
                .unwrap()
                .starts_with("7:0 rbps=max wbps=max")
        );

        fs::create_dir(block.join("loop")).unwrap();
        assert!(!stale_device(sys.path(), "7:0", None));
        fs::write(block.join("size"), "4096\n").unwrap();
        assert!(!stale_device(sys.path(), "7:0", Some("254:0")));
    }

    #[test]
    fn cleanup_requires_the_same_idle_slice_and_fresh_matching_limits() {
        let root = tempfile::tempdir().unwrap();
        let group = root.path();
        let events = group.join("cgroup.events");
        let limits = group.join("io.max");
        let dev = libc::makedev(7, 1);
        let current = device(dev);
        fs::create_dir(group.join(&current)).unwrap();
        fs::write(group.join(&current).join("dev"), &current).unwrap();
        let disk = "254:0";
        let initial = rule(disk);
        fs::write(&limits, &initial).unwrap();
        fs::write(&events, "populated 1\n").unwrap();
        assert!(snapshot_in(group, dev).unwrap().is_none());
        fs::write(&events, "populated 0\n").unwrap();
        let previous = snapshot_in(group, dev).unwrap().unwrap();
        let repair = || previous.reconcile_in(group, group, dev, Some(disk));
        assert!(repair().is_err());
        assert_eq!(fs::read_to_string(&limits).unwrap(), initial);

        let after = format!("{}{}{}", rule(&current), initial, rule("254:1"));
        fs::write(&limits, &after).unwrap();
        fs::write(&events, "populated 1\n").unwrap();
        assert!(repair().is_err());
        fs::write(&events, "populated 0\n").unwrap();
        let replaced = Previous {
            inode: 0,
            devices: vec![disk.into()],
        };
        assert!(
            replaced
                .reconcile_in(group, group, dev, Some(disk))
                .is_err()
        );
        previous
            .reconcile_in(group, group, dev, Some("254:1"))
            .unwrap();
        assert_eq!(fs::read_to_string(&limits).unwrap(), after);

        for custom in [
            initial.replace(&format!("rbps={SLICE}"), "rbps=1"),
            initial.replace(&format!("wbps={SLICE}"), "wbps=max"),
            initial.replace("riops=max", "riops=20"),
            initial.replace("wiops=max", "wiops=1"),
            initial.replace("wiops=max", ""),
        ] {
            let changed = format!("{}{custom}", rule(&current));
            fs::write(&limits, &changed).unwrap();
            repair().unwrap();
            assert_eq!(fs::read_to_string(&limits).unwrap(), changed);
        }

        fs::write(&limits, &after).unwrap();
        repair().unwrap();
        // On regular files the command overwrites only the first bytes.
        assert!(
            fs::read_to_string(&limits)
                .unwrap()
                .starts_with("254:0 rbps=max wbps=max")
        );
    }
}
