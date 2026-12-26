//! Per-installation host policy for groups of four through eight native jobs.
use super::*;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;

pub(super) const FILE: &str = "/etc/cairn/native-io.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Tuning {
    pub group_max_mib_s: u64,
    pub latency_us: u64,
    pub backing_slack_mib_s: u64,
    /// Opts in to proportional sharing with this measured disk capacity.
    pub disk_share: Option<share::Capacity>,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            group_max_mib_s: 1024,
            latency_us: 1250,
            backing_slack_mib_s: 160,
            disk_share: None,
        }
    }
}

impl Tuning {
    pub(super) fn read(path: &Path) -> Result<Self> {
        let file = match fs::File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error),
        };
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > 4096 {
            return Err(Error::other("expected a small native IO settings file"));
        }
        let mut bytes = Vec::new();
        file.take(4097).read_to_end(&mut bytes)?;
        // Serde also accepts positional arrays for structs with defaults.
        if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return Err(Error::other("expected a native IO settings object"));
        }
        let settings: Self = serde_json::from_slice(&bytes)?;
        if bytes.len() > 4096
            || !(256..=4096).contains(&settings.group_max_mib_s)
            || !(100..=2000).contains(&settings.latency_us)
            || settings.backing_slack_mib_s > 512
            || settings.disk_share.is_some_and(|share| !share.valid())
        {
            return Err(Error::other("native IO settings outside allowed range"));
        }
        Ok(settings)
    }

    pub(super) fn responsive(self, s: Stats, old: Stats) -> bool {
        let operations = s.operations - old.operations;
        s.pending <= 3
            && operations > 0
            && (s.millis - old.millis).saturating_mul(1000)
                <= operations.saturating_mul(self.latency_us)
    }
}

#[derive(Default)]
pub(super) struct Reload {
    next: Option<Instant>,
    invalid: bool,
}

impl Reload {
    pub(super) fn update(&mut self, policy: &mut Policy, path: &Path, now: Instant) -> bool {
        if self.next.is_some_and(|next| now < next) {
            return false;
        }
        self.next = Some(now + Duration::from_secs(2));
        let loaded = Tuning::read(path);
        if loaded.is_err() && !self.invalid {
            tracing::warn!("Invalid native IO settings, suspending group loans");
        }
        self.invalid = loaded.is_err();
        let settings = loaded.unwrap_or(Tuning {
            group_max_mib_s: 256,
            ..Tuning::default()
        });
        if policy.tuning == settings {
            return false;
        }
        policy.tuning = settings;
        policy.group = group::Group::default();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reload_bounds_invalid_input_and_removal() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("native-io.json");
        let mut policy = Policy::default();
        let mut reload = Reload::default();
        let now = Instant::now();
        let step = Duration::from_secs(2);
        assert!(!reload.update(&mut policy, &path, now));
        fs::write(
            &path,
            r#"  {"groupMaxMibS":2048,"latencyUs":1500,"backingSlackMibS":64}"#,
        )
        .unwrap();
        assert!(!reload.update(&mut policy, &path, now + SAMPLE));
        assert!(reload.update(&mut policy, &path, now + step));
        assert_eq!(policy.tuning.group_max_mib_s, 2048);
        assert_eq!(policy.tuning.latency_us, 1500);
        assert_eq!(policy.tuning.backing_slack_mib_s, 64);
        for bad in [
            r#"{"groupMaxMibS":4097}"#,
            r#"{"groupMaxMibS":255}"#,
            r#"{"latencyUs":0}"#,
            r#"{"latencyUs":2001}"#,
            r#"{"backingSlackMibS":513}"#,
            r#"{"unknown":1}"#,
            r#"{"diskShare":{}}"#,
            r#"{"diskShare":{"readMibS":1,"writeMibS":900,"readIops":9000,"writeIops":9000}}"#,
            r#"{"diskShare":{"readMibS":900,"writeMibS":900,"readIops":9000,"writeIops":9000,"x":1}}"#,
            r#"{"latencyUs":100,"latencyUs":200}"#,
            "{",
            "[4096,2000,512]",
            "[]",
        ] {
            fs::write(&path, bad).unwrap();
            assert!(Tuning::read(&path).is_err());
        }
        assert!(reload.update(&mut policy, &path, now + step * 2));
        assert_eq!(policy.tuning.group_max_mib_s, 256);
        assert!(policy.tuning.disk_share.is_none());
        fs::write(
            &path,
            r#"{"diskShare":{"readMibS":3000,"writeMibS":900,"readIops":9000,"writeIops":8000}}"#,
        )
        .unwrap();
        assert_eq!(
            Tuning::read(&path).unwrap().disk_share.unwrap().write_mib_s,
            900
        );
        fs::remove_file(&path).unwrap();
        assert!(reload.update(&mut policy, &path, now + step * 3));
        assert_eq!(policy.tuning, Tuning::default());
    }
}
