//! Probe spare bandwidth with four or more concurrent transfers.
use super::*;

#[derive(Default)]
pub(super) struct Group {
    previous: Option<HashMap<PathBuf, usize>>,
}

impl Group {
    pub(super) fn share(
        &mut self,
        busy: &[ActiveAttempt],
        current: Option<&Loans>,
        progress: Pair,
        max: u64,
        elapsed: Duration,
    ) -> Option<Loans> {
        let last = self.previous.take();
        let count = busy.len() as u64;
        if !(4..=8).contains(&count) || max / count <= ATTEMPT {
            return None;
        }

        // Each peer borrows in one direction. Keep the opposite limit,
        // even for a copy. Measure actual IO, never pending writeback.
        let mut directions = HashMap::new();
        let mut peers = [0_u32; 2];
        for attempt in busy {
            let direction = usize::from(attempt.delta[1] > attempt.delta[0]);
            directions.insert(attempt.path.clone(), direction);
            peers[direction] += 1;
        }
        let mut rate = SLICE / count;
        if let Some(loans) = current {
            if loans.len() != busy.len() {
                return None;
            }
            rate = loans.get(&busy[0].path)?[directions[&busy[0].path]];
            if rate <= ATTEMPT
                || directions.iter().any(|(path, &i)| {
                    loans
                        .get(path)
                        .is_none_or(|r| r[i] != rate || r[1 - i] != ATTEMPT)
                })
            {
                return None;
            }
        }

        // Require usage from each borrower and matching completed bytes
        // on both devices in each direction. Don't count unrelated writes
        // towards the read threshold or vice versa.
        // The baseline slice has independent read and write budgets.
        // Only borrowers in the same direction compete for that budget.
        let expected = peers.map(|n| {
            let share = if current.is_some() {
                rate
            } else {
                ATTEMPT.min(SLICE / u64::from(n.max(1)))
            };
            share as f64 * elapsed.as_secs_f64()
        });
        let mut charges = [0_u64; 2];
        for attempt in busy {
            let i = directions[&attempt.path];
            if (attempt.delta[i] as f64) < expected[i] * 0.6 {
                return None;
            }
            charges[i] = charges[i].saturating_add(attempt.delta[i]);
        }
        let used = |fraction: f64| {
            (0..2).all(|i| {
                progress[i].min(charges[i]) as f64 >= expected[i] * f64::from(peers[i]) * fraction
            })
        };
        if !used(if current.is_some() { 0.65 } else { 0.8 }) {
            return None;
        }

        let same = last.as_ref() == Some(&directions);
        self.previous = Some(directions.clone());
        if !same {
            return None;
        }

        // Hold a well-used loan instead of oscillating back to the floor
        // when the next doubling would outrun demand.
        let next = if used(0.8) {
            (2 * rate).max(ATTEMPT + 16 * MIB)
        } else {
            rate
        }
        .min(max / count);
        Some(
            directions
                .into_iter()
                .map(|(path, i)| {
                    let mut limits = [ATTEMPT; 2];
                    limits[i] = next;
                    (path, limits)
                })
                .collect(),
        )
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
                        1024 * MIB,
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
                    assert!(rate * count <= 1024 * MIB);
                    assert_eq!(pair::parent(loans)[1 - i], SLICE);
                }
                assert_eq!(rate, 1024 * MIB / count);
                let mut busy = transfers(count as usize, i, rate / MIB);
                busy[0].delta[i] = 4096;
                let mut progress = [0; 2];
                progress[i] = 1024 * MIB;
                assert!(
                    group
                        .share(
                            &busy,
                            current.as_ref(),
                            progress,
                            1024 * MIB,
                            Duration::from_secs(1)
                        )
                        .is_none()
                );
            }
        }
    }

    #[test]
    fn split_groups_must_use_the_available_baseline_in_each_direction() {
        for count in 5..=8 {
            let mut group = Group::default();
            let mut sample = |mib| {
                let mut busy = transfers(count, 0, mib);
                for writer in &mut busy[4..] {
                    writer.delta.swap(0, 1);
                }
                let progress = [4 * mib * MIB, (count as u64 - 4) * mib * MIB];
                group.share(&busy, None, progress, 1024 * MIB, Duration::from_secs(1))
            };
            assert!(sample(26).is_none());
            assert!(sample(26).is_none());
            assert!(sample(60).is_none());
            assert!(sample(60).is_some());
        }
    }

    #[test]
    fn split_directions_share_one_budget_and_must_each_prove_progress() {
        let mut group = Group::default();
        let mut busy = transfers(4, 0, 6);
        busy[3].delta = [MIB, 6 * MIB];
        let max = 768 * MIB;
        let progress = [18 * MIB, 6 * MIB];
        assert!(
            group
                .share(&busy, None, [24 * MIB, 0], max, SAMPLE)
                .is_none()
        );
        assert!(group.share(&busy, None, progress, max, SAMPLE).is_none());
        let loans = group.share(&busy, None, progress, max, SAMPLE).unwrap();
        assert_eq!(loans[&busy[3].path], [ATTEMPT, 128 * MIB]);
        assert_eq!(pair::parent(&loans), [384 * MIB, SLICE]);
        for a in &mut busy {
            a.delta = a.delta.map(|n| n * 3 / 2);
        }
        let held = group
            .share(&busy, Some(&loans), [27 * MIB, 9 * MIB], max, SAMPLE)
            .unwrap();
        assert_eq!(held, loans);
        for a in &mut busy {
            a.delta = a.delta.map(|n| n * 2);
        }
        let raised = group
            .share(&busy, Some(&held), [54 * MIB, 18 * MIB], max, SAMPLE)
            .unwrap();
        assert_eq!(pair::parent(&raised), [576 * MIB, SLICE]);
        assert_eq!(raised[&busy[3].path], [ATTEMPT, 192 * MIB]);
        busy[3].delta.swap(0, 1);
        assert!(
            group
                .share(&busy, Some(&raised), [72 * MIB, 0], max, SAMPLE)
                .is_none()
        );
    }

    #[test]
    fn require_stable_members_and_confirmed_progress_in_the_same_direction() {
        let mut group = Group::default();
        let mut busy = transfers(4, 0, 6);
        let progress = [24 * MIB, 0];
        let max = 1024 * MIB;
        assert!(group.share(&busy, None, progress, max, SAMPLE).is_none());
        busy[0].path = "replacement".into();
        assert!(group.share(&busy, None, progress, max, SAMPLE).is_none());
        assert!(group.share(&busy, None, [MIB, 0], max, SAMPLE).is_none());
        assert!(group.share(&busy, None, progress, max, SAMPLE).is_none());
        busy[2].batch = true;
        busy[2].delta = [0; 2];
        assert!(group.share(&busy, None, progress, max, SAMPLE).is_none());
        assert!(group.previous.is_none());
    }
}
