//! Which idle disk to retire when a node lacks space.

/// The disk of a conversation that could be retired now.
pub(super) struct IdleDisk<'a> {
    activity: i64,
    run: &'a str,
    measured: bool,
    /// What retiring it should free: measured, or estimated.
    expected: u64,
    /// The most it could free.
    at_most: u64,
}

impl<'a> IdleDisk<'a> {
    pub(super) fn measured(activity: i64, run: &'a str, bytes: u64) -> Self {
        Self {
            activity,
            run,
            measured: true,
            expected: bytes,
            at_most: bytes,
        }
    }

    pub(super) fn unmeasured(
        activity: i64,
        run: &'a str,
        retained: u64,
        estimate: Option<u64>,
    ) -> Self {
        Self {
            activity,
            run,
            measured: false,
            expected: estimate.map_or(retained, |bytes| bytes.min(retained)),
            at_most: retained,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Choice<'a> {
    /// The disks cannot cover the need.
    Nothing,
    /// An older disk needs measuring first. The `needed` first of all `runs`,
    /// oldest first, should be enough.
    Measure { runs: Vec<&'a str>, needed: usize },
    /// Retiring disks from this one on, oldest first, covers the need.
    Retire(&'a str),
}

/// The most that retiring every disk could free.
pub(super) fn at_most(disks: &[IdleDisk]) -> u64 {
    disks
        .iter()
        .fold(0, |total: u64, disk| total.saturating_add(disk.at_most))
}

/// Retires the least recently used disk, once measured disks are proven to
/// cover `required` in that order.
pub(super) fn choose<'a>(disks: &mut [IdleDisk<'a>], required: u64) -> Choice<'a> {
    choose_oldest(disks, required, usize::MAX)
}

pub(super) fn choose_for_headroom(mut disks: Vec<IdleDisk<'_>>, required: u64) -> Choice<'_> {
    // Measured empty disks must not crowd a useful candidate out of the scan.
    disks.retain(|disk| disk.at_most > 0);
    choose_oldest(&mut disks, required, 4096)
}

fn choose_oldest<'a>(disks: &mut [IdleDisk<'a>], required: u64, limit: usize) -> Choice<'a> {
    disks.sort_unstable_by_key(|disk| (disk.activity, disk.run));
    let disks = &disks[..limit.min(disks.len())];

    let mut recovered = 0u64;
    let mut victim = None;
    for disk in disks.iter() {
        if !disk.measured {
            return if at_most(disks) >= required {
                measure(disks, required)
            } else {
                Choice::Nothing
            };
        }
        if disk.expected == 0 {
            continue;
        }
        let victim = *victim.get_or_insert(disk.run);
        recovered = recovered.saturating_add(disk.expected);
        if recovered >= required {
            return Choice::Retire(victim);
        }
    }
    Choice::Nothing
}

fn measure<'a>(disks: &[IdleDisk<'a>], required: u64) -> Choice<'a> {
    let mut remaining = required;
    let needed = disks
        .iter()
        .take_while(|disk| {
            let short = remaining > 0;
            remaining = remaining.saturating_sub(disk.expected);
            short
        })
        .count();
    Choice::Measure {
        runs: disks.iter().map(|disk| disk.run).collect(),
        needed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retires_the_oldest_disk_once_measured_ones_cover_the_need() {
        let disks = || {
            [
                IdleDisk::measured(30, "recent", 100),
                IdleDisk::measured(10, "empty", 0),
                IdleDisk::measured(20, "oldest", 5),
            ]
        };
        assert_eq!(choose(&mut disks(), 5), Choice::Retire("oldest"));
        assert_eq!(choose(&mut disks(), 105), Choice::Retire("oldest"));
        assert_eq!(choose(&mut disks(), 106), Choice::Nothing);
        assert_eq!(choose(&mut [], 1), Choice::Nothing);
    }

    #[test]
    fn headroom_limits_the_oldest_nonempty_candidates() {
        let runs: Vec<_> = (0..4098).map(|id| id.to_string()).collect();
        let disks = || {
            runs.iter()
                .enumerate()
                .rev()
                .map(|(index, run)| IdleDisk::measured(index as i64, run, u64::from(index != 0)))
                .collect()
        };
        assert_eq!(choose_for_headroom(disks(), 4096), Choice::Retire("1"));
        assert_eq!(choose_for_headroom(disks(), 4097), Choice::Nothing);
    }

    #[test]
    fn breaks_an_activity_tie_by_conversation() {
        let mut disks = [
            IdleDisk::measured(10, "b", 5),
            IdleDisk::measured(10, "a", 5),
        ];
        assert_eq!(choose(&mut disks, 5), Choice::Retire("a"));
    }

    #[test]
    fn measures_only_a_disk_older_than_a_sufficient_prefix() {
        let mut newer = [
            IdleDisk::measured(10, "measured", 5),
            IdleDisk::unmeasured(20, "unmeasured", 50, None),
        ];
        assert_eq!(choose(&mut newer, 5), Choice::Retire("measured"));
        assert_eq!(
            choose(&mut newer, 6),
            Choice::Measure {
                runs: vec!["measured", "unmeasured"],
                needed: 2,
            }
        );
        assert_eq!(choose(&mut newer, 56), Choice::Nothing);

        let mut older = [
            IdleDisk::measured(20, "measured", 5),
            IdleDisk::unmeasured(10, "unmeasured", 50, None),
        ];
        assert_eq!(
            choose(&mut older, 5),
            Choice::Measure {
                runs: vec!["unmeasured", "measured"],
                needed: 1,
            }
        );
    }

    #[test]
    fn an_estimate_orders_measurements_without_limiting_what_a_disk_could_free() {
        let mut disks = [
            IdleDisk::unmeasured(10, "small", 50, Some(2)),
            IdleDisk::unmeasured(20, "capped", 10, Some(90)),
        ];
        assert_eq!(at_most(&disks), 60);
        assert_eq!(
            choose(&mut disks, 12),
            Choice::Measure {
                runs: vec!["small", "capped"],
                needed: 2,
            }
        );
        assert!(matches!(
            choose(&mut disks, 60),
            Choice::Measure { needed: 2, .. }
        ));
        assert_eq!(choose(&mut disks, 61), Choice::Nothing);
    }
}
