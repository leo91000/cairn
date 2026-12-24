//! Probe spare bandwidth with four or more concurrent transfers. Under the
//! collective cap, even a saturated reader can get less than ATTEMPT.
use super::*;

const GROUP_MAX: u64 = 1024 * MIB;

#[derive(Default)]
pub(super) struct Group {
    previous: Option<(usize, std::collections::HashSet<PathBuf>)>,
}

impl Group {
    pub(super) fn share(
        &mut self,
        busy: &[ActiveAttempt],
        current: Option<&Loans>,
        progress: Pair,
        peak: Pair,
        elapsed: Duration,
    ) -> Option<Loans> {
        let last = self.previous.take();
        let count = busy.len() as u64;
        if !(4..=8).contains(&count) {
            return None;
        }

        // Do not infer demand from buffered writes or combined read/write
        // traffic. Small metadata operations can accompany a bulk transfer.
        let i = (0..2).find(|&i| {
            busy.iter().all(|a| !a.batch && a.delta[1 - i] < MIB)
                && peak[1 - i] < 4 * MIB
                && progress[i] > 0
        })?;
        let mut rate = SLICE / count;
        if let Some(loans) = current {
            if loans.len() != busy.len() {
                return None;
            }

            rate = loans.get(&busy[0].path)?[i];
            if rate <= ATTEMPT
                || busy.iter().any(|a| {
                    loans
                        .get(&a.path)
                        .is_none_or(|r| r[i] != rate || r[1 - i] != ATTEMPT)
                })
            {
                return None;
            }
        }

        let expected = rate as f64 * elapsed.as_secs_f64();
        if (progress[i] as f64) < expected * count as f64 * 0.8
            || busy.iter().any(|a| (a.delta[i] as f64) < expected * 0.6)
        {
            return None;
        }

        let same = last.is_some_and(|(previous, paths)| {
            previous == i
                && paths.len() == busy.len()
                && busy.iter().all(|a| paths.contains(&a.path))
        });
        self.previous = Some((i, busy.iter().map(|a| a.path.clone()).collect()));
        if !same {
            return None;
        }

        // For seven or eight peers, doubling the aggregate would still
        // leave individual limits at or below their protective baseline.
        let mut next = [ATTEMPT; 2];
        next[i] = (2 * rate).clamp(ATTEMPT + 16 * MIB, GROUP_MAX / count);
        Some(busy.iter().map(|a| (a.path.clone(), next)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transfers(count: usize, direction: usize, mib: u64) -> Vec<ActiveAttempt> {
        (0..count)
            .map(|index| {
                let mut delta = [0; 2];
                delta[direction] = mib * MIB;
                ActiveAttempt {
                    path: index.to_string().into(),
                    delta,
                    batch: false,
                    sustained: [false; 2],
                    recent: [true; 2],
                }
            })
            .collect()
    }

    #[test]
    fn grow_equal_shares_in_one_direction_and_drop_on_underuse() {
        for count in 4..=8 {
            for i in 0..2 {
                let mut group = Group::default();
                let mut current = None;
                let mut rate = SLICE / count;
                for tick in 0..5 {
                    let busy = transfers(count as usize, i, rate / MIB);
                    let mut progress = [0; 2];
                    progress[i] = rate * count;
                    current = group.share(
                        &busy,
                        current.as_ref(),
                        progress,
                        progress,
                        Duration::from_secs(1),
                    );
                    if tick == 0 {
                        assert!(current.is_none());
                        continue;
                    }
                    let loans = current.as_ref().unwrap();
                    rate = loans[&busy[0].path][i];
                    assert!(rate > ATTEMPT);
                    assert!(loans.values().all(|r| r[i] == rate && r[1 - i] == ATTEMPT));
                    assert_eq!(pair::parent(loans)[i], rate * count);
                    assert!(rate * count <= GROUP_MAX);
                    assert_eq!(pair::parent(loans)[1 - i], SLICE);
                }
                assert_eq!(rate, GROUP_MAX / count);
                let mut busy = transfers(count as usize, i, rate / MIB);
                busy[0].delta[i] = 4096;
                let mut progress = [0; 2];
                progress[i] = GROUP_MAX;
                assert!(
                    group
                        .share(
                            &busy,
                            current.as_ref(),
                            progress,
                            progress,
                            Duration::from_secs(1)
                        )
                        .is_none()
                );
            }
        }
    }

    #[test]
    fn require_stable_members_and_confirmed_progress_in_the_same_direction() {
        let mut group = Group::default();
        let mut busy = transfers(4, 0, 6);
        let progress = [24 * MIB, 0];
        let peak = [24 * MIB, 6 * MIB];
        for _ in 0..2 {
            assert!(
                group
                    .share(&busy, None, [21 * MIB, 0], peak, SAMPLE)
                    .is_none()
            );
            assert!(group.previous.is_none());
        }
        assert!(
            group
                .share(&busy, None, progress, progress, SAMPLE)
                .is_none()
        );
        busy[0].path = "replacement".into();
        assert!(
            group
                .share(&busy, None, progress, progress, SAMPLE)
                .is_none()
        );
        assert!(
            group
                .share(&busy, None, [MIB, 0], [MIB, 0], SAMPLE)
                .is_none()
        );
        assert!(
            group
                .share(&busy, None, progress, progress, SAMPLE)
                .is_none()
        );
        busy[2].batch = true;
        assert!(
            group
                .share(&busy, None, progress, progress, SAMPLE)
                .is_none()
        );
        busy[2].batch = false;
        busy[3].delta[1] = 3 * MIB;
        assert!(
            group
                .share(&busy, None, progress, progress, SAMPLE)
                .is_none()
        );
    }
}
