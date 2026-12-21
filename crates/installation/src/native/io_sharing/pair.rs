//! Share spare bandwidth between exactly two services after the device has
//! actually delivered fast transfers. All rates are bytes per second.
use super::*;

const FAST: u64 = 1600 * MIB;
const FRESH: Duration = Duration::from_secs(60);
const BULK_MAX: u64 = 1024 * MIB;
const WITH_LIGHT_PEER: u64 = 512 * MIB;

#[derive(Default)]
pub(super) struct Capacity {
    qualified: [Option<Instant>; 2],
    quick: [bool; 2],
}

impl Capacity {
    pub(super) fn interrupted(&self) -> Self {
        Self {
            qualified: self.qualified,
            ..Self::default()
        }
    }

    pub(super) fn recently_qualified(&self, loans: &Loans, now: Instant) -> bool {
        let mut raised = false;
        for i in 0..2 {
            if loans.values().any(|rates| rates[i] > ATTEMPT) {
                raised = true;
                if !self.qualified[i]
                    .is_some_and(|at| now.duration_since(at) < Duration::from_secs(12))
                {
                    return false;
                }
            }
        }
        loans.len() == 2 && raised
    }

    // Match direction on both block layers. A fast read cannot qualify a
    // write, and a burst in io.stat alone does not demonstrate completion.
    pub(super) fn observe(
        &mut self,
        busy: &[ActiveAttempt],
        progress: Pair,
        elapsed: Duration,
        now: Instant,
    ) {
        // A pair must renew through share(), which also requires a calm
        // queue and actual uptake from each borrower in this direction.
        let [solo] = busy else {
            self.quick = [false; 2];
            return;
        };
        for (i, completed) in progress.into_iter().enumerate() {
            let demand = solo.delta[i];
            let quick = demand.min(completed) as f64 >= FAST as f64 * elapsed.as_secs_f64();
            if quick && self.quick[i] {
                self.qualified[i] = Some(now);
            }
            self.quick[i] = quick;
        }
    }

    pub(super) fn share(
        &mut self,
        busy: &[ActiveAttempt],
        current: Option<&Loans>,
        progress: Pair,
        elapsed: Duration,
        now: Instant,
        calm: bool,
    ) -> Option<Loans> {
        let [a, b] = busy else { return None };
        let valid = |i: usize| self.qualified[i].is_some_and(|t| now.duration_since(t) < FRESH);
        if busy
            .iter()
            .any(|attempt| (0..2).any(|i| attempt.sustained[i] && !valid(i)))
        {
            return None;
        }
        let light = |attempt: &ActiveAttempt| {
            !attempt.batch && attempt.delta.iter().all(|&bytes| bytes < MIB)
        };
        // Pending memory is not device-specific. Let one writer use the
        // existing slice minus the peer's protection, never raise the parent.
        if a.batch || b.batch {
            if valid(1) && ((a.batch && light(b)) || (b.batch && light(a))) {
                return Some(
                    busy.iter()
                        .map(|attempt| {
                            let write = if attempt.batch {
                                SLICE - ATTEMPT
                            } else {
                                ATTEMPT
                            };
                            (attempt.path.clone(), [ATTEMPT, write])
                        })
                        .collect(),
                );
            }
            return None;
        }

        let heavy = busy
            .iter()
            .filter(|attempt| attempt.sustained.contains(&true))
            .count();
        if heavy == 0
            || busy
                .iter()
                .any(|attempt| !attempt.sustained.contains(&true) && !light(attempt))
        {
            return None;
        }

        // A changed pair starts inside the existing slice. Split one
        // service's share across its busy directions, regardless of fanout.
        let (initial, maximum) = if heavy == 1 {
            (SLICE - ATTEMPT, WITH_LIGHT_PEER)
        } else {
            (SLICE / 2, BULK_MAX)
        };
        let mut share = initial;
        if let Some(loans) = current
            && let Some(prior) = previous_share(busy, loans)
            && (initial..=maximum).contains(&prior)
        {
            // Require usage from each borrower and matching progress on
            // disk. Only refresh a direction still using its proven capacity.
            let mut used = true;
            let mut utilized = true;
            let mut total_granted = 0;
            let mut active = [false; 2];
            for (i, completed) in progress.into_iter().enumerate() {
                let mut granted = 0;
                for attempt in busy.iter().filter(|a| a.sustained[i]) {
                    let rate = loans[&attempt.path][i];
                    granted += rate;
                    let expected = rate as f64 * elapsed.as_secs_f64();
                    used &= attempt.delta[i] as f64 >= expected * 0.64;
                    utilized &= attempt.delta[i] as f64 >= expected * 0.8;
                }
                if granted == 0 {
                    continue;
                }
                let expected = granted as f64 * elapsed.as_secs_f64();
                used &= completed as f64 >= expected * 0.64;
                utilized &= completed as f64 >= expected * 0.8;
                total_granted += granted;
                active[i] = true;
            }
            // A copy may split its entire 512 MiB/s share into two 256
            // MiB/s legs. Renew only if every active leg independently passed.
            if calm && utilized && total_granted >= WITH_LIGHT_PEER {
                for (i, raised) in active.into_iter().enumerate() {
                    if raised {
                        self.qualified[i] = Some(now);
                    }
                }
            }
            share = if calm && used {
                (prior * 2).min(maximum)
            } else if used {
                prior
            } else {
                (prior / 2).max(initial)
            };
        }

        Some(
            busy.iter()
                .map(|attempt| {
                    let count = attempt.sustained.iter().filter(|&&b| b).count().max(1);
                    let rates = attempt.sustained.map(|active| {
                        if active {
                            share / count as u64
                        } else {
                            ATTEMPT
                        }
                    });
                    (attempt.path.clone(), rates)
                })
                .collect(),
        )
    }
}

// The ordinary split grants bandwidth per direction. A copy can thus
// have twice a reader's total. Resume a ramp only from equal service shares.
fn previous_share(busy: &[ActiveAttempt], current: &Loans) -> Option<u64> {
    if current.len() != 2 {
        return None;
    }
    let mut previous = None;
    for attempt in busy {
        let rates = current.get(&attempt.path)?;
        // A copy starts at 128 MiB/s split across two 64 MiB/s limits.
        let initial_copy = rates == &[ATTEMPT; 2] && attempt.sustained == [true; 2];
        if !initial_copy && (0..2).any(|i| (rates[i] > ATTEMPT) != attempt.sustained[i]) {
            return None;
        }
        let total = (0..2)
            .filter(|&i| attempt.sustained[i])
            .map(|i| rates[i])
            .sum::<u64>();
        if total == 0 {
            continue;
        }
        if previous.is_some_and(|share| share != total) {
            return None;
        }
        previous = Some(total);
    }
    previous
}

// Combine active shares per direction. A light peer retains its full
// allowance. The ordinary opposite-direction split stays inside SLICE
// so the parent still guards pacing.
pub(super) fn parent(loans: &Loans) -> Pair {
    let light_peer = loans.len() == 2 && loans.values().any(|rates| *rates == [ATTEMPT; 2]);
    std::array::from_fn(|i| {
        let mut total = 0;
        for rates in loans.values() {
            if light_peer || rates[i] > ATTEMPT {
                total += rates[i];
            }
        }
        total.max(SLICE)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader(name: &str, bytes: u64) -> ActiveAttempt {
        ActiveAttempt {
            path: name.into(),
            delta: [bytes, 0],
            recent: [true, false],
            sustained: [bytes >= 4 * MIB, false],
            batch: false,
        }
    }

    #[test]
    fn only_a_calm_utilized_share_can_renew_a_direction() {
        let start = Instant::now();
        let mut speed = Capacity::default();
        let fast = [reader("a", 200 * MIB)];
        let busy = [reader("a", 50 * MIB), reader("b", 4096)];
        let progress = [50 * MIB, 0];
        let loans = Loans::from([
            ("a".into(), [WITH_LIGHT_PEER, ATTEMPT]),
            ("b".into(), [ATTEMPT; 2]),
        ]);

        speed.observe(&fast, fast[0].delta, SAMPLE, start);
        assert!(
            speed
                .share(&busy, None, progress, SAMPLE, start, true)
                .is_none()
        );
        speed = speed.interrupted();
        speed.observe(&fast, fast[0].delta, SAMPLE, start + SAMPLE);
        assert!(
            speed
                .share(&busy, None, progress, SAMPLE, start + SAMPLE, true)
                .is_none()
        );
        let now = start + SAMPLE * 2;
        speed.observe(&fast, fast[0].delta, SAMPLE, now);

        let last = now + FRESH - SAMPLE;
        let mut expired = speed.interrupted();
        expired.share(&busy, Some(&loans), progress, SAMPLE, last, false);
        assert!(
            expired
                .share(&busy, None, progress, SAMPLE, now + FRESH, true)
                .is_none()
        );
        let mut idle = speed.interrupted();
        idle.share(&busy, Some(&loans), [6 * MIB, 0], SAMPLE, last, true);
        assert!(
            idle.share(&busy, None, progress, SAMPLE, now + FRESH, true)
                .is_none()
        );

        speed.share(&busy, Some(&loans), progress, SAMPLE, last, true);
        assert_eq!(
            speed.share(&busy, Some(&loans), progress, SAMPLE, now + FRESH, true),
            Some(loans)
        );
        assert!(speed.qualified[1].is_none());
    }

    #[test]
    fn fast_reads_cannot_shorten_a_write_pressure_pause() {
        let now = Instant::now();
        let speed = Capacity {
            qualified: [Some(now), None],
            ..Default::default()
        };
        let mut loans = Loans::from([
            ("a".into(), [SLICE, ATTEMPT]),
            ("b".into(), [SLICE, ATTEMPT]),
        ]);
        assert!(speed.recently_qualified(&loans, now));
        assert!(!speed.recently_qualified(&loans, now + Duration::from_secs(12)));
        loans.insert("a".into(), [ATTEMPT, SLICE]);
        assert!(!speed.recently_qualified(&loans, now));
        loans.insert("b".into(), [ATTEMPT, SLICE]);
        assert!(!speed.recently_qualified(&loans, now));
    }

    #[test]
    fn a_copy_with_a_light_peer_renews_only_when_both_legs_keep_up() {
        let start = Instant::now();
        for (written, expected) in [(25, true), (18, false)] {
            let mut speed = Capacity {
                qualified: [Some(start); 2],
                ..Default::default()
            };
            let mut a = reader("a", 25 * MIB);
            a.sustained = [true; 2];
            a.delta = [25 * MIB, written * MIB];
            let busy = [a, reader("b", 4096)];
            let full = Loans::from([("a".into(), [SLICE; 2]), ("b".into(), [ATTEMPT; 2])]);
            let mut loans = Some(full.clone());
            for tick in 1..=610 {
                loans = speed.share(
                    &busy,
                    loans.as_ref(),
                    busy[0].delta,
                    SAMPLE,
                    start + SAMPLE * tick,
                    true,
                );
            }
            assert_eq!(loans, expected.then_some(full));
        }
    }

    #[test]
    fn ordinary_copy_and_reader_restart_at_equal_shares_before_growing() {
        let now = Instant::now();
        let mut speed = Capacity {
            qualified: [Some(now); 2],
            ..Default::default()
        };
        let mut copy = reader("copy", 12 * MIB);
        copy.sustained = [true; 2];
        copy.delta = [12 * MIB; 2];
        let busy = [copy, reader("reader", 12 * MIB)];
        let ordinary = Loans::from([
            ("copy".into(), [SLICE / 2; 2]),
            ("reader".into(), [SLICE / 2, ATTEMPT]),
        ]);
        let progress = [24 * MIB, 12 * MIB];

        for calm in [false, true] {
            let reset = speed
                .share(&busy, Some(&ordinary), progress, SAMPLE, now, calm)
                .unwrap();
            assert_eq!(reset[&busy[0].path], [ATTEMPT; 2]);
            assert_eq!(reset[&busy[1].path], [SLICE / 2, ATTEMPT]);
            assert_eq!(parent(&reset), [SLICE; 2]);

            let next = speed
                .share(&busy, Some(&reset), progress, SAMPLE, now + SAMPLE, true)
                .unwrap();
            assert_eq!(next[&busy[0].path], [SLICE / 2; 2]);
            assert_eq!(next[&busy[1].path], [SLICE, ATTEMPT]);
        }
    }

    #[test]
    fn copies_share_a_service_budget_and_mixed_pacing_keeps_the_parent() {
        let now = Instant::now();
        let mut speed = Capacity {
            qualified: [Some(now); 2],
            ..Default::default()
        };
        let mut a = reader("a", 50 * MIB);
        a.sustained = [true; 2];
        a.delta = [50 * MIB; 2];
        let mut b = reader("b", 100 * MIB);
        let mut current = None;
        for _ in 0..5 {
            current = speed.share(
                &[a.clone(), b.clone()],
                current.as_ref(),
                [150 * MIB, 50 * MIB],
                SAMPLE,
                now,
                true,
            );
        }
        let pair = current.unwrap();
        assert_eq!(pair[&a.path], [BULK_MAX / 2; 2]);
        assert_eq!(pair[&b.path], [BULK_MAX, ATTEMPT]);
        assert_eq!(parent(&pair), [1536 * MIB, 512 * MIB]);

        b.sustained = [false, true];
        b.delta = [0, 100 * MIB];
        let opposite = Loans::from([
            (a.path.clone(), [SLICE, ATTEMPT]),
            (b.path.clone(), [ATTEMPT, SLICE]),
        ]);
        assert_eq!(parent(&opposite), [SLICE; 2]);
        let pair = speed
            .share(
                &[reader("a", 25 * MIB), b],
                Some(&opposite),
                [25 * MIB; 2],
                SAMPLE,
                now,
                true,
            )
            .unwrap();
        assert_eq!(parent(&pair), [512 * MIB; 2]);
    }
}
