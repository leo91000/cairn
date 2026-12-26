//! Opposite-direction transfers can use distinct portions of the existing
//! read and write budgets. Never increase the workload slice for this.
use super::*;

const FRESH: Duration = Duration::from_secs(10);
pub(super) const WATCH: Duration = Duration::from_millis(4);

#[derive(Default)]
pub(super) struct Capacity {
    pub(super) pair: pair::Capacity,
    samples: [[u64; 3]; 2],
    seen: [Option<(Instant, u64)>; 2],
    calm: u8,
}

impl Capacity {
    pub(super) fn reset_split(&mut self) {
        self.calm = 0;
    }

    pub(super) fn interrupt(&mut self) {
        let pair = self.pair.interrupted();
        *self = Self {
            pair,
            ..Self::default()
        };
    }

    pub(super) fn observe(
        &mut self,
        busy: &[ActiveAttempt],
        progress: u64,
        elapsed: Duration,
        now: Instant,
    ) {
        if busy.len() != 2 {
            self.calm = 0;
        }
        let [solo] = busy else {
            self.samples = Default::default();
            return;
        };
        // Require three consecutive fast samples in one direction. Use
        // their median so a partial last window doesn't dominate the next loan.
        for (i, samples) in self.samples.iter_mut().enumerate() {
            samples.rotate_left(1);
            samples[2] = if solo.delta[1 - i] < MIB {
                (solo.delta[i].min(progress) as f64 / elapsed.as_secs_f64()) as u64
            } else {
                0
            };
            let mut sorted = *samples;
            sorted.sort_unstable();
            if sorted[0] > SLICE {
                self.seen[i] = Some((now, sorted[1].min(MAX)));
            }
        }
    }

    pub(super) fn share(
        &mut self,
        busy: &[ActiveAttempt],
        current: Option<&Loans>,
        calm: bool,
        now: Instant,
    ) -> u64 {
        let baseline = SLICE / busy.len() as u64;
        let opposite =
            busy.len() == 2 && (0..2).all(|i| busy.iter().filter(|a| a.sustained[i]).count() == 1);
        let steady = opposite
            && current.is_some_and(|loans| {
                loans.len() == 2
                    && busy.iter().all(|a| {
                        loans.get(&a.path).is_some_and(|rates| {
                            (0..2).all(|i| (rates[i] > ATTEMPT) == a.sustained[i])
                        })
                    })
            });
        // Reconfirm spare capacity at the ordinary share before borrowing.
        // Once running, the short pressure watch guards the higher rate.
        if !steady || (!calm && self.calm < 2) {
            self.calm = 0;
        } else if calm {
            self.calm = (self.calm + 1).min(2);
        }
        if self.calm < 2 {
            return baseline;
        }

        // Reserve 20% of the slower observed throughput. Each direction
        // remains bounded by the kernel's unmodified collective ceiling.
        self.seen
            .iter()
            .map(|sample| {
                sample
                    .filter(|(at, _)| now.duration_since(*at) < FRESH)
                    .map_or(baseline, |(_, rate)| {
                        (rate * 40 / 100).clamp(baseline, SLICE)
                    })
            })
            .min()
            .unwrap_or(baseline)
    }
}

pub(super) fn calm(current: Stats, old: Stats, elapsed: Duration) -> bool {
    let duty = Duration::from_millis(current.busy.saturating_sub(old.busy));
    duty < elapsed.mul_f64(0.45)
        && current.pending <= 2
        && current.millis.saturating_sub(old.millis)
            <= current
                .operations
                .saturating_sub(old.operations)
                .saturating_mul(2)
}

fn pressure(current: Stats, old: Stats, elapsed: Duration) -> bool {
    let busy = Duration::from_millis(current.busy.saturating_sub(old.busy));
    let bytes = current.bytes.saturating_sub(old.bytes);
    let millis = current.millis.saturating_sub(old.millis);
    let operations = current.operations.saturating_sub(old.operations);
    // On a 250 Hz kernel a single fast request can account for a whole
    // 4 ms tick of busy time. Require backlog or measured service time too.
    let slow = (current.pending > 0 || millis >= 2)
        && busy >= elapsed.mul_f64(0.7)
        && (bytes as f64) < (320 * MIB) as f64 * elapsed.as_secs_f64();
    let stalled = current.pending >= 4
        && old.pending >= 4
        && (operations == 0 || millis > operations.saturating_mul(3));
    slow || stalled
}

fn watch_delay(stats: [Stats; 2], old: [Stats; 2], elapsed: Duration) -> Option<Duration> {
    if elapsed >= Duration::from_millis(25) {
        return Some(Duration::from_secs(30));
    }
    stats
        .into_iter()
        .zip(old)
        .filter(|&(s, p)| pressure(s, p, elapsed))
        .map(|(s, p)| {
            s.pressure_delay(p, elapsed)
                .unwrap_or(Duration::from_secs(30))
        })
        .max()
}

const UNLIMITED: Pair = [u64::MAX; 2];

// Each write to io.max restarts both throttle windows, including the
// unmodified direction. Protect that direction independently above the
// entire service (runner and all Docker descendants) before pacing.
fn guards(loans: &Loans) -> Loans {
    if loans.len() != 2
        || !(0..2).all(|i| loans.values().any(|r| r[i] == SLICE && r[1 - i] == ATTEMPT))
    {
        return Loans::new();
    }
    loans
        .iter()
        .map(|(path, rates)| {
            let guard = path.parent().expect("service has a slice");
            (
                guard.to_owned(),
                rates.map(|rate| if rate == ATTEMPT { ATTEMPT } else { u64::MAX }),
            )
        })
        .collect()
}

fn check_limits(path: &Path, id: &str, expected: Pair) -> Result<()> {
    let file = path.join("io.max");
    if counters(&file, id, BANDWIDTH)?.unwrap_or(UNLIMITED) != expected
        || counters(&file, id, ["riops", "wiops"])?.unwrap_or(UNLIMITED) != UNLIMITED
    {
        return Err(Error::other("native IO policy changed"));
    }
    Ok(())
}

impl Governor {
    pub(super) fn protect(&mut self, next: &Loans) -> Result<()> {
        let wanted = guards(next);
        if self.guards != wanted {
            self.release_guards()?;
            for (path, rates) in wanted {
                check_limits(&path, &self.pool.id, UNLIMITED)?;
                set(&path, &self.pool.id, UNLIMITED, rates)?;
                self.guards.insert(path, rates);
            }
        }
        Ok(())
    }

    pub(super) fn release_guards(&mut self) -> Result<()> {
        let mut result: Result<()> = Ok(());
        for (path, guard) in &self.guards {
            let release = || {
                if path.try_exists()?
                    && let Some(rates) = counters(&path.join("io.max"), &self.pool.id, BANDWIDTH)?
                {
                    let restored = std::array::from_fn(|i| {
                        if guard[i] == rates[i] {
                            u64::MAX
                        } else {
                            rates[i]
                        }
                    });
                    set(path, &self.pool.id, rates, restored)?;
                }
                Ok(())
            };
            result = result.and(release());
        }
        result?;
        self.guards.clear();
        Ok(())
    }

    pub(super) fn pace(&self) -> Result<()> {
        if self.guards.is_empty() {
            return Ok(());
        }
        check_limits(&self.slice, &self.pool.id, [SLICE; 2])?;
        for (path, guard) in &self.guards {
            check_limits(path, &self.pool.id, *guard)?;
        }
        for (path, rates) in &self.loans {
            check_limits(path, &self.pool.id, *rates)?;
            // Only refresh a direction already independently bounded by
            // the workload slice. Queued IO retains its elapsed credit.
            let name = if rates[0] == SLICE { "rbps" } else { "wbps" };
            fs::OpenOptions::new()
                .write(true)
                .open(path.join("io.max"))?
                .write_all(format!("{} {name}={SLICE}", self.pool.id).as_bytes())?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Watch {
    last: Option<Instant>,
    previous_pressure: bool,
    previous: Option<([Stats; 2], Instant)>,
}

impl Watch {
    fn sample(&mut self, stats: [Stats; 2], now: Instant) -> Option<Duration> {
        let Some((old, then)) = self.previous else {
            self.previous = Some((stats, now));
            self.previous_pressure = false;
            return None;
        };
        let elapsed = now.duration_since(then);
        if elapsed < Duration::from_millis(3) {
            return None;
        }
        self.previous = Some((stats, now));
        let delay = watch_delay(stats, old, elapsed);
        // A scheduling delay can dominate one short window.
        // Confirm pressure on the next sample unless a
        // queue is building or the watchdog itself has missed its deadline.
        let immediate =
            elapsed >= Duration::from_millis(25) || stats.iter().any(|s| s.pending >= 4);
        let confirmed = self.previous_pressure || immediate;
        self.previous_pressure = delay.is_some();
        if confirmed { delay } else { None }
    }

    pub(super) fn wait(&self, governor: &Governor) -> Duration {
        let remaining = self
            .last
            .map_or(SAMPLE, |last| SAMPLE.saturating_sub(last.elapsed()));
        if governor.loans.len() > 1 && !matches!(governor.share, share::State::On(_)) {
            remaining.min(WATCH)
        } else {
            remaining
        }
    }

    pub(super) fn poll(&mut self, governor: &mut Governor, policy: &mut Policy) -> Result<()> {
        let now = Instant::now();
        let shared = matches!(governor.share, share::State::On(_));
        if governor.loans.len() > 1 && !shared {
            let stats = governor.pool.stats()?;
            let (timely, saturated) = self.previous.map_or((false, false), |(old, time)| {
                let elapsed = now.duration_since(time);
                let saturated = stats
                    .iter()
                    .zip(old)
                    .any(|(layer, old)| layer.saturated(old, elapsed));
                (elapsed < Duration::from_millis(25), saturated)
            });
            if let Some(delay) = self.sample(stats, now) {
                // Drop all evidence even on a transient alert. A recently
                // qualified pair can retry the ordinary split after a second.
                // A missed deadline or another alert without new evidence keeps the
                // full pause. Policy::alert handles a loan beside light peers.
                let qualified = policy
                    .capacity
                    .pair
                    .recently_qualified(&governor.loans, now)
                    && timely;
                policy.alert(delay, qualified, !timely && saturated, now);
                self.previous = None;
                return governor.restore();
            }
        } else {
            self.previous = None;
            self.previous_pressure = false;
        }

        if self
            .last
            .is_some_and(|last| now.duration_since(last) < SAMPLE)
        {
            return governor.pace();
        }
        self.last = Some(now);
        if governor.share(policy.tuning.disk_share, now)? {
            // Start observing afresh if the fixed caps return.
            policy.discard_samples();
            return Ok(());
        }
        governor.tick(policy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_watch_preserves_small_io_recovery_unless_either_layer_is_slow() {
        let old = [Stats::default(); 2];
        let small = Stats {
            busy: 4,
            read_bytes: 0,
            operations: 128,
            bytes: 128 * 4096,
            millis: 4,
            pending: 1,
        };
        let slow = Stats {
            operations: 1,
            ..small
        };
        assert_eq!(watch_delay([small; 2], old, WATCH), Some(ACTIVE));
        for layers in [[small, slow], [slow, small]] {
            assert_eq!(
                watch_delay(layers, old, WATCH),
                Some(Duration::from_secs(30))
            );
        }
    }

    #[test]
    fn short_scheduling_spikes_need_confirmation_but_backlog_does_not() {
        let start = Instant::now();
        let initial = [Stats::default(); 2];
        // Real loop/backing sample on a busy guest. Both queues drained
        // within 4.46 ms despite one full tick of reported device activity.
        let spike = [
            Stats {
                busy: 5,
                read_bytes: 0,
                bytes: 1_052_672,
                millis: 2,
                operations: 3,
                pending: 0,
            },
            Stats {
                busy: 0,
                read_bytes: 0,
                bytes: 1_056_768,
                millis: 1,
                operations: 4,
                pending: 0,
            },
        ];
        let interval = Duration::from_micros(4463);
        let mut watch = Watch::default();
        assert_eq!(watch.sample(initial, start), None);
        assert_eq!(watch.sample(spike, start + interval), None);
        assert_eq!(watch.sample(spike, start + interval * 2), None);
        let next = Stats {
            busy: 10,
            read_bytes: 0,
            bytes: 2_105_344,
            millis: 4,
            operations: 6,
            pending: 0,
        };
        assert_eq!(watch.sample([next, spike[1]], start + interval * 3), None);
        let repeated = Stats {
            busy: 15,
            read_bytes: 0,
            bytes: 3_158_016,
            millis: 6,
            operations: 9,
            pending: 0,
        };
        let long = Some(Duration::from_secs(30));
        assert_eq!(
            watch.sample([repeated, spike[1]], start + interval * 4),
            long
        );

        let mut watch = Watch::default();
        assert_eq!(watch.sample(initial, start), None);
        let queued = Stats {
            pending: 4,
            ..spike[0]
        };
        assert_eq!(watch.sample([queued, spike[1]], start + interval), long);

        let mut late = Watch::default();
        assert_eq!(late.sample(initial, start), None);
        assert_eq!(
            late.sample(initial, start + Duration::from_millis(25)),
            long
        );
    }

    #[test]
    fn one_accounting_tick_does_not_suspend_fast_transfers() {
        let old = [Stats::default(); 2];
        let drained = Stats {
            busy: 4,
            operations: 1,
            bytes: MIB,
            ..Stats::default()
        };
        for millis in [0, 1] {
            let quick = Stats { millis, ..drained };
            assert_eq!(watch_delay([quick; 2], old, WATCH), None);
        }

        for slow in [
            Stats {
                pending: 4,
                ..drained
            },
            Stats {
                millis: 4,
                ..drained
            },
        ] {
            assert_eq!(
                watch_delay([drained, slow], old, WATCH),
                Some(Duration::from_secs(30))
            );
        }
        let stuck = Stats {
            pending: 4,
            ..Stats::default()
        };
        assert!(pressure(stuck, stuck, WATCH));
    }

    #[test]
    fn pressure_is_detected_before_the_long_observation() {
        let previous = Stats {
            pending: 6,
            ..Stats::default()
        };
        let fast = Stats {
            bytes: 3 * MIB,
            busy: 4,
            operations: 3,
            millis: 3,
            ..previous
        };
        assert!(!pressure(fast, previous, WATCH));
        assert!(pressure(Stats { bytes: MIB, ..fast }, previous, WATCH));
        assert!(pressure(Stats { millis: 12, ..fast }, previous, WATCH));
    }

    #[test]
    fn pacing_checks_each_limit_and_releases_only_the_guards_it_owns() {
        let root = tempfile::tempdir().unwrap();
        let make = |name: &str| {
            let path = root.path().join(name).join("attempt.service");
            fs::create_dir_all(&path).unwrap();
            fs::write(path.parent().unwrap().join("io.max"), "").unwrap();
            path
        };
        let reader = make("reader");
        let writer = make("writer");
        let id = "7:1";
        let record = |path: &Path, read: &str, write: &str| {
            fs::write(
                path.join("io.max"),
                format!("{id} rbps={read} wbps={write} riops=max wiops=max"),
            )
            .unwrap();
        };
        let mut governor = Governor {
            pool: Pool {
                id: id.into(),
                block: PathBuf::new(),
                disk: PathBuf::new(),
                ratio: 1,
            },
            slice: root.path().to_owned(),
            parent: [SLICE; 2],
            loans: Loans::new(),
            guards: Loans::new(),
            paths: share::Paths::default(),
            share: share::State::Off,
        };
        let pair = Loans::from([
            (reader.clone(), [SLICE, ATTEMPT]),
            (writer.clone(), [ATTEMPT, SLICE]),
        ]);
        let limit = SLICE.to_string();
        let base = ATTEMPT.to_string();
        let r = reader.parent().unwrap();
        let w = writer.parent().unwrap();
        record(r, "max", "123");
        assert!(governor.protect(&pair).is_err());
        assert!(
            fs::read_to_string(r.join("io.max"))
                .unwrap()
                .contains("wbps=123")
        );
        // Model kernel readback of a possibly successful first write.
        record(w, &base, "max");
        governor.release_guards().unwrap();
        for group in [r, w] {
            fs::write(group.join("io.max"), "").unwrap();
        }
        governor.protect(&pair).unwrap();
        assert_eq!(
            fs::read_to_string(r.join("io.max")).unwrap(),
            format!("{id} wbps={base}")
        );
        assert_eq!(
            fs::read_to_string(w.join("io.max")).unwrap(),
            format!("{id} rbps={base}")
        );
        record(r, "max", &base);
        record(w, &base, "max");
        record(root.path(), &limit, &limit);
        record(&reader, &limit, &base);
        record(&writer, &base, &limit);
        governor.loans = pair;
        governor.pace().unwrap();
        assert!(
            fs::read_to_string(reader.join("io.max"))
                .unwrap()
                .starts_with(&format!("{id} rbps={limit}"))
        );
        record(&reader, &limit, &base);
        record(&writer, &base, &limit);
        record(w, "123", "max");
        assert!(governor.pace().is_err());
        governor.restore().unwrap();
        assert!(
            fs::read_to_string(w.join("io.max"))
                .unwrap()
                .contains("rbps=123")
        );
        assert!(
            fs::read_to_string(r.join("io.max"))
                .unwrap()
                .starts_with(&format!("{id} wbps=max"))
        );
    }
}
