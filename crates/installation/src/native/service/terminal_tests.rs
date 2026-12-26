use super::tests::fixture;
use super::*;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

fn exhausted_quota() -> super::super::disk_recovery::Observation {
    super::super::disk_recovery::Observation {
        pressure: super::super::disk_recovery::Pressure::Available {
            quota_reached: true,
        },
        quota_bytes: Some(32 << 30),
        sampled_at: std::time::Instant::now(),
    }
}

#[tokio::test]
async fn foreground_capacity_is_verified_before_sealing_an_immediate_turn_end() {
    use crate::background_jobs::{channel::Channel, controller::Control};
    use crate::run_output::{NATIVE_CAPACITY_EXHAUSTED, NATIVE_COMMAND_FAILED};

    for (exhausted, recheck, full_log) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let (_root, controller) = fixture().await;
        let id = crate::config::id();
        let turn = crate::config::id();
        let log = controller.file(&id, "log");
        atomic_write(&log, b"").await.unwrap();
        let (host, _guest) = tokio::net::UnixStream::pair().unwrap();
        let (channel, _events) = Channel::attach(host);
        let control = Control::for_plan(json!({}));
        control.attach(channel, "generation".into()).await.unwrap();
        controller
            .environments
            .lock()
            .await
            .insert(id.clone(), control.clone());
        controller
            .capacity
            .lock()
            .await
            .register(&id, "run", 32 << 30);
        controller.turn_started(&id, &control, &turn).await.unwrap();
        let mut output = super::super::disk_recovery::CommandOutput::default();
        controller
            .workload_output(&id, false, NATIVE_COMMAND_FAILED, &mut output)
            .await
            .unwrap();
        assert!(output.check_capacity);
        if full_log {
            grow(&log, MAX_LOG + 1).await;
        }
        let mut commands = tokio::task::JoinSet::new();
        controller.spawn_command_check(
            &id,
            &mut commands,
            std::future::ready(exhausted.then(exhausted_quota)),
        );
        if recheck {
            controller.spawn_command_check(&id, &mut commands, std::future::ready(None));
        }
        controller
            .finish_command_checks(&id, &mut commands, false)
            .await
            .unwrap();
        controller
            .turn_finished(&id, &control, &turn, 0)
            .await
            .unwrap();
        let activity = controller.capacity.lock().await.disk_activity(&id);
        assert_eq!(activity.is_some_and(|disk| disk.pending), exhausted);
        if full_log {
            assert!(controller.terminal_reason(&id).await.is_none());
            continue;
        }
        let mut log = tokio::io::BufReader::new(tokio::fs::File::open(log).await.unwrap());
        wire::read(&mut log).await.unwrap().unwrap();
        let hint = wire::read(&mut log).await.unwrap();
        assert_eq!(
            hint.map(|event| event["data"].clone()),
            exhausted.then(|| json!(STANDARD.encode(NATIVE_CAPACITY_EXHAUSTED)))
        );
    }
}

#[tokio::test]
async fn antigravity_stop_seals_the_turn_while_a_foreground_probe_is_blocked() {
    use crate::background_jobs::{channel::Channel, controller::Control};
    let (root, controller) = fixture().await;
    let id = crate::config::id();
    atomic_write(&controller.file(&id, "log"), b"")
        .await
        .unwrap();
    let (host, _guest) = tokio::net::UnixStream::pair().unwrap();
    let (channel, _events) = Channel::attach(host);
    let control = Control::for_plan(json!({ "chat": { "provider": "antigravity" } }));
    control.attach(channel, "generation".into()).await.unwrap();
    let turn = crate::config::id();
    controller.turn_started(&id, &control, &turn).await.unwrap();
    let mut commands = tokio::task::JoinSet::new();
    controller
        .capacity
        .lock()
        .await
        .register(&id, "run", 32 << 30);
    controller.spawn_command_check(
        &id,
        &mut commands,
        std::future::ready(Some(exhausted_quota())),
    );
    controller.spawn_command_check(&id, &mut commands, std::future::pending());
    let finished = root.path().join("finished");
    let unstarted = root.path().join("unstarted");
    let seal = async {
        control
            .before_native_stop(controller.finish_command_checks(&id, &mut commands, false))
            .await
            .unwrap();
        controller
            .turn_finished(&id, &control, &turn, 0)
            .await
            .unwrap();
    };
    let stop = async {
        while !controller.capacity.lock().await.disk_recovery_pending(&id) {
            tokio::task::yield_now().await;
        }
        control
            .drain_antigravity_stop_to(&unstarted, &finished, Some(&turn))
            .await;
    };
    tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(seal, stop) })
        .await
        .unwrap();
    assert!(finished.is_file());
    assert!(!unstarted.exists());
    assert!(controller.capacity.lock().await.disk_recovery_pending(&id));
}

#[tokio::test]
async fn disconnect_retains_a_foreground_observation_for_exit_diagnosis() {
    let (_root, controller) = fixture().await;
    let id = crate::config::id();
    controller
        .capacity
        .lock()
        .await
        .register(&id, "run", 32 << 30);
    let mut commands = tokio::task::JoinSet::new();
    controller.spawn_command_check(&id, &mut commands, async {
        tokio::task::yield_now().await;
        Some(exhausted_quota())
    });
    Controller::drain_capacity_checks(&id, &mut tokio::task::JoinSet::new(), &mut commands).await;
    assert!(controller.capacity.lock().await.disk_recovery_pending(&id));
}

#[tokio::test]
async fn slow_failed_jobs_do_not_block_terminal_frames() {
    use crate::background_jobs::{Outcome, channel::Channel, controller::Control};

    let (_root, controller) = fixture().await;
    let id = crate::config::id();
    atomic_write(&controller.file(&id, "log"), b"")
        .await
        .unwrap();
    let (host, _guest) = tokio::net::UnixStream::pair().unwrap();
    let (channel, _events) = Channel::attach(host);
    let control = Control::for_plan(json!({}));
    control
        .attach(channel.clone(), "generation".into())
        .await
        .unwrap();
    controller
        .capacity
        .lock()
        .await
        .register(&id, "run", 32 << 30);
    let (tx, rx) = tokio::sync::mpsc::channel(32);
    let turn_id = crate::config::id();
    tx.send(EnvironmentEvent::TurnStarted {
        turn_id: turn_id.clone(),
    })
    .await
    .unwrap();
    let mut observers = tokio::task::JoinSet::new();
    let release = CancellationToken::new();
    let mut jobs = Vec::new();
    for _ in 0..12 {
        let job_id = crate::config::id();
        jobs.push(job_id.clone());
        let outcome = Outcome::Finished {
            receipt: super::super::disk_recovery::failed_receipt(),
            disk_error: None,
            disk_recovery: None,
        };
        let (started, ready) = tokio::sync::oneshot::channel();
        let event = EnvironmentEvent::JobChanged {
            job_id: job_id.clone(),
            outcome: outcome.clone(),
        };
        let (observer, attempt, gate) = (controller.clone(), id.clone(), release.clone());
        observers.spawn(async move {
            let mut started = Some(started);
            observer
                .check_job_with(&attempt, &job_id, &outcome, |_| {
                    started.take().unwrap().send(()).unwrap();
                    async {
                        gate.cancelled().await;
                        Some(exhausted_quota())
                    }
                })
                .await;
        });
        ready.await.unwrap();
        tx.send(event).await.unwrap();
    }
    tx.send(EnvironmentEvent::TurnFinished {
        turn_id: turn_id.clone(),
        code: 0,
        provider_never_started: false,
    })
    .await
    .unwrap();
    drop(tx);
    let read = controller.environment_events(
        &id,
        "run",
        control.clone(),
        (channel, rx),
        CancellationToken::new(),
    );
    tokio::pin!(read);
    let result = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::select! {
            result = &mut read => panic!("reader dropped outstanding probes on disconnect: {result:?}"),
            receipt = control.wait(&turn_id) => { receipt.unwrap(); }
        }
        release.cancel();
        read.await
    }).await.unwrap();
    assert!(
        result.is_err(),
        "the test channel disconnected without Close"
    );
    let mut capacity = controller.capacity.lock().await;
    for job in jobs {
        assert!(capacity.disk_failure_job(&id, &job).is_some());
    }
}

#[tokio::test]
async fn terminal_reason_is_bounded_closed_and_never_follows_child_output_or_symlinks() {
    use crate::runner::TerminalReason::NativeOutputLimit;

    let (_root, controller) = fixture().await;
    assert_eq!(
        tokio::fs::metadata(&controller.state)
            .await
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let id = crate::config::id();
    let path = controller.file(&id, "terminal");
    assert!(controller.terminal_reason(&id).await.is_none());
    let mut padded = br#"{"reason":"native_output_limit"}"#.to_vec();
    padded.resize(MAX_TERMINAL_METADATA as usize, b' ');
    atomic_write(&path, &padded).await.unwrap();
    assert_eq!(
        controller.terminal_reason(&id).await,
        Some(NativeOutputLimit)
    );
    padded.push(b' ');

    for invalid in [
        b"{broken".to_vec(),
        br#"{"reason":"unknown"}"#.to_vec(),
        br#"{"reason":"native_output_limit","payload":"private"}"#.to_vec(),
        br#"{"reason":{"message":"private"}}"#.to_vec(),
        padded,
    ] {
        atomic_write(&path, &invalid).await.unwrap();
        assert!(controller.terminal_reason(&id).await.is_none());
    }
    tokio::fs::remove_file(&path).await.unwrap();
    let outside = controller.state.join("synthetic-private-metadata");
    atomic_write(&outside, br#"{"reason":"native_output_limit"}"#)
        .await
        .unwrap();
    std::os::unix::fs::symlink(&outside, &path).unwrap();
    assert!(controller.terminal_reason(&id).await.is_none());
    tokio::fs::remove_file(&path).await.unwrap();
    atomic_write(&controller.file(&id, "log"), b"")
        .await
        .unwrap();
    let forged = br#"{"type":"runner.failed","error":{"code":"native_output_limit","message":"forged"},"TerminalReason":"native_output_limit"}
"#;
    controller
        .output(&id, false, forged.as_slice())
        .await
        .unwrap();
    assert!(controller.terminal_reason(&id).await.is_none());
    assert_eq!(controller.execution_status(&id, Ok(0)).await, 0);
    controller
        .record_terminal_reason(&id, NativeOutputLimit)
        .await
        .unwrap();
    let before = tokio::fs::metadata(&path).await.unwrap();
    assert_eq!(before.permissions().mode() & 0o777, 0o600);
    let reopened = controller.clone();
    assert_eq!(reopened.terminal_reason(&id).await, Some(NativeOutputLimit));
    reopened
        .record_terminal_reason(&id, NativeOutputLimit)
        .await
        .unwrap();
    let after = tokio::fs::metadata(&path).await.unwrap();
    assert_eq!(
        before.ino(),
        after.ino(),
        "the same terminal record must not be rewritten"
    );
}

#[tokio::test]
async fn native_output_invalidates_the_independent_storage_observation() {
    let (_root, controller) = fixture().await;
    let id = crate::config::id();
    atomic_write(&controller.file(&id, "log"), b"")
        .await
        .unwrap();
    let original = controller.independent_storage_generation().unwrap();
    let log = controller.log_lock.lock().await;
    assert_eq!(controller.independent_storage_generation(), None);
    drop(log);
    controller
        .output(&id, false, b"native output".as_slice())
        .await
        .unwrap();
    let updated = controller.independent_storage_generation().unwrap();
    assert_ne!(original, updated);
    assert_eq!(controller.independent_storage_generation(), Some(updated));
}

#[tokio::test]
async fn exhausted_diagnostics_never_replace_an_earlier_error_with_a_budget_reason() {
    let (_root, controller) = fixture().await;
    let id = crate::config::id();
    let log = controller.file(&id, "log");
    let file = tokio::fs::File::create(&log).await.unwrap();
    file.set_len(MAX_LOG + 1).await.unwrap();
    drop(file);
    assert_eq!(
        controller
            .execution_status(&id, Err(Error::bad("Earlier failure")))
            .await,
        70
    );
    assert!(controller.terminal_reason(&id).await.is_none());
    assert_eq!(tokio::fs::metadata(log).await.unwrap().len(), MAX_LOG + 1);
}

#[tokio::test]
async fn terminal_metadata_write_failure_preserves_the_original_guard_error() {
    let (_root, controller) = fixture().await;
    let id = crate::config::id();
    let log = controller.file(&id, "log");
    let file = tokio::fs::File::create(&log).await.unwrap();
    file.set_len(MAX_LOG + 1).await.unwrap();
    drop(file);
    tokio::fs::create_dir(controller.file(&id, "terminal"))
        .await
        .unwrap();
    let result = controller
        .output(&id, false, b"synthetic output".as_slice())
        .await;
    let error = result.as_ref().unwrap_err();
    assert_eq!(error.status, 400);
    assert_eq!(
        error.message,
        "Native output exceeded its bounded log budget."
    );
    assert_eq!(
        controller.execution_status(&id, result.map(|()| 0)).await,
        70
    );
    assert!(controller.terminal_reason(&id).await.is_none());
}

#[tokio::test]
async fn native_exit_drains_the_last_process_failure_before_writing_the_receipt() {
    let control = crate::background_jobs::controller::Control::default();
    let uid = control.unstopped_uid.clone();
    let reader = tokio::spawn(async move {
        tokio::task::yield_now().await;
        control.unstopped_uid.set(113).unwrap();
    });
    drain_environment(reader).await;
    let (_root, controller) = fixture().await;
    let id = crate::config::id();
    controller
        .preserve_process_failure(&id, &uid)
        .await
        .unwrap();
    let receipt: Value = serde_json::from_str(&exit_record(
        143,
        false,
        controller.terminal_reason(&id).await,
    ))
    .unwrap();
    let observed = crate::runner::fence_failure(&receipt).unwrap();
    assert_eq!(
        observed.terminal_reason,
        Some(crate::runner::TerminalReason::UnstoppedProcess(113))
    );
}

#[tokio::test]
async fn native_restart_after_failed_stop_recovers_the_uid_without_a_flush_claim() {
    let (_root, controller) = fixture().await;
    let attempt = crate::config::id();
    let marker = controller.file(&attempt, "active");
    let control = crate::background_jobs::controller::Control::default();
    let error = controller.process_failure(&attempt, &control, 113).await;
    assert!(error.message.contains("UID 113"));
    // Simulate losing the in-memory owner during a stalled systemd stop,
    // before the outer cleanup can make its second persistence attempt.
    drop(control);
    let reason = crate::runner::TerminalReason::UnstoppedProcess(113);
    preserve_interrupted_exit(&marker).await.unwrap();
    let exit = controller.stopped_result(&attempt).await;
    let observed = crate::runner::fence_failure(&exit).unwrap();
    assert_eq!(observed.code, crate::runner::CONTROLLER_INTERRUPTED);
    assert_eq!(observed.terminal_reason, Some(reason));
    assert!(!observed.physical_finalized);
}

#[test]
fn finalization_and_other_exit_codes_cannot_carry_a_budget_reason() {
    use crate::runner::TerminalReason::NativeOutputLimit;

    for (code, failed) in [(0, false), (143, false), (75, false), (70, true)] {
        let result: Value =
            serde_json::from_str(&exit_record(code, failed, Some(NativeOutputLimit))).unwrap();
        assert!(result.get("TerminalReason").is_none());
    }
    let reference: Value = serde_json::from_str(&exit_record(70, false, None)).unwrap();
    let result: Value =
        serde_json::from_str(&exit_record(70, false, Some(NativeOutputLimit))).unwrap();
    assert_eq!(result["StatusCode"], reference["StatusCode"]);
    assert_eq!(result["PhysicalFinalized"], reference["PhysicalFinalized"]);
    assert_eq!(result["TerminalReason"], "native_output_limit");
}

fn process_cpu_micros() -> u64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // CLOCK_PROCESS_CPUTIME_ID measures this single-test process, not wall time.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time) },
        0
    );
    time.tv_sec as u64 * 1_000_000 + time.tv_nsec as u64 / 1000
}

/// Run alone in the exact-head CI backend job; no timing threshold is a gate.
#[tokio::test]
#[ignore = "CI-only terminal metadata measurement; run exactly with --ignored --nocapture"]
async fn terminal_reason_metadata_measurement() {
    use crate::runner::TerminalReason::NativeOutputLimit;

    let (_root, controller) = fixture().await;
    let reference = exit_record(70, false, None);
    let candidate = exit_record(70, false, Some(NativeOutputLimit));
    let mut writes = Vec::new();
    let mut first_reads = Vec::new();
    let mut warm_reads = Vec::new();
    let cpu_started = process_cpu_micros();
    let started = std::time::Instant::now();
    for _ in 0..16 {
        let id = crate::config::id();
        let write = std::time::Instant::now();
        controller
            .record_terminal_reason(&id, NativeOutputLimit)
            .await
            .unwrap();
        writes.push(write.elapsed().as_micros() as u64);
        let read = std::time::Instant::now();
        assert_eq!(
            controller.terminal_reason(&id).await,
            Some(NativeOutputLimit)
        );
        first_reads.push(read.elapsed().as_micros() as u64);
        for _ in 0..64 {
            let read = std::time::Instant::now();
            assert_eq!(
                controller.terminal_reason(&id).await,
                Some(NativeOutputLimit)
            );
            warm_reads.push(read.elapsed().as_micros() as u64);
        }
    }
    let wall_micros = started.elapsed().as_micros() as u64;
    let cpu_micros = process_cpu_micros().saturating_sub(cpu_started);
    let metadata = serde_json::to_vec(&TerminalMetadata {
        reason: NativeOutputLimit,
    })
    .unwrap();
    assert_eq!(metadata, br#"{"reason":"native_output_limit"}"#);
    let cpu_model = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|info| {
            info.lines().find_map(|line| {
                line.strip_prefix("model name")
                    .and_then(|value| value.strip_prefix("\t: "))
                    .map(str::to_owned)
            })
        });
    let measurement = json!({
        "workload": "16 new attempt terminal envelopes; 1 first read and 64 repeated reads per envelope",
        "reference": { "terminalMetadataBytes": 0, "exitBytes": reference.len(), "readWriteLatency": null },
        "candidate": { "terminalMetadataBytes": metadata.len(), "exitBytes": candidate.len(), "maximumMetadataBytes": MAX_TERMINAL_METADATA },
        "writeMicros": writes,
        "firstReadMicros": first_reads,
        "warmReadMicros": warm_reads,
        "processCpuMicros": cpu_micros,
        "wallMicros": wall_micros,
        "host": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "cpuModel": cpu_model,
            "logicalCpus": std::thread::available_parallelism().map(std::num::NonZeroUsize::get).ok(),
            "kernel": std::fs::read_to_string("/proc/sys/kernel/osrelease").ok().map(|value| value.trim().to_owned()),
        },
        "conditions": "CI-only debug test profile; task-owned temporary directory; same process run alone; first read follows fsync write and is NOT OS-cold; OS/provider cache uncontrolled; no production network or kernel workload",
        "referenceLimit": "The reference has no terminal metadata channel, so its metadata read/write latency is inapplicable, not zero-cost measured latency",
    });
    eprintln!("NATIVE_TERMINAL_REASON_MEASUREMENT {measurement}");
}

/// A retained environment serves every continuation of its attempt from one
/// journal. Earlier sealed turns must not consume the budget of a later turn,
/// including output drained after the environment's control is removed.
#[tokio::test]
async fn output_budget_applies_to_the_current_turn_of_a_retained_environment() {
    use crate::background_jobs::{channel::Channel, controller::Control};

    let (_root, controller) = fixture().await;
    let attempt = crate::config::id();
    let log = controller.file(&attempt, "log");
    atomic_write(&log, b"").await.unwrap();
    let (host, _guest) = tokio::net::UnixStream::pair().unwrap();
    let (channel, _events) = Channel::attach(host);
    let control = Control::for_plan(json!({}));
    control.attach(channel, "generation".into()).await.unwrap();
    controller
        .environments
        .lock()
        .await
        .insert(attempt.clone(), control.clone());
    let output = b"{\"type\":\"item.completed\"}\n";

    let sealed = crate::config::id();
    controller
        .turn_started(&attempt, &control, &sealed)
        .await
        .unwrap();
    grow(&log, MAX_LOG + 1).await;
    controller
        .turn_finished(&attempt, &control, &sealed, 0)
        .await
        .unwrap();
    controller
        .output(&attempt, false, output.as_slice())
        .await
        .unwrap();

    let continuation = crate::config::id();
    controller
        .turn_started(&attempt, &control, &continuation)
        .await
        .unwrap();
    let before = tokio::fs::metadata(&log).await.unwrap().len();
    controller
        .output(&attempt, false, output.as_slice())
        .await
        .unwrap();
    assert!(tokio::fs::metadata(&log).await.unwrap().len() > before);

    controller.environments.lock().await.remove(&attempt);
    controller
        .output(&attempt, true, output.as_slice())
        .await
        .unwrap();
    assert!(controller.terminal_reason(&attempt).await.is_none());

    grow(&log, MAX_LOG + 1).await;
    let error = controller
        .output(&attempt, false, output.as_slice())
        .await
        .unwrap_err();
    assert_eq!(
        error.message,
        "Native output exceeded its bounded log budget."
    );
    assert_eq!(
        controller.terminal_reason(&attempt).await,
        Some(crate::runner::TerminalReason::NativeOutputLimit)
    );
}

/// Per-turn budgets do not let one retained journal grow without bound.
#[tokio::test]
async fn attempt_ceiling_bounds_a_retained_journal_across_turns() {
    use crate::background_jobs::{channel::Channel, controller::Control};

    let (_root, controller) = fixture().await;
    let attempt = crate::config::id();
    let log = controller.file(&attempt, "log");
    atomic_write(&log, b"").await.unwrap();
    let (host, _guest) = tokio::net::UnixStream::pair().unwrap();
    let (channel, _events) = Channel::attach(host);
    let control = Control::for_plan(json!({}));
    control.attach(channel, "generation".into()).await.unwrap();
    let output = b"{\"type\":\"item.completed\"}\n";

    grow(&log, MAX_ATTEMPT_LOG - 1).await;
    let continuation = crate::config::id();
    controller
        .turn_started(&attempt, &control, &continuation)
        .await
        .unwrap();
    controller
        .output(&attempt, false, output.as_slice())
        .await
        .unwrap();

    controller
        .turn_finished(&attempt, &control, &continuation, 0)
        .await
        .unwrap();
    grow(&log, 1).await;
    let error = controller
        .output(&attempt, false, output.as_slice())
        .await
        .unwrap_err();
    assert_eq!(
        error.message,
        "Native output exceeded its bounded log budget."
    );
    assert_eq!(
        controller.terminal_reason(&attempt).await,
        Some(crate::runner::TerminalReason::NativeOutputLimit)
    );
}

/// Sparse growth models a turn's output without storing child payloads.
async fn grow(log: &std::path::Path, bytes: u64) {
    let file = tokio::fs::OpenOptions::new()
        .write(true)
        .open(log)
        .await
        .unwrap();
    let length = file.metadata().await.unwrap().len();
    file.set_len(length + bytes).await.unwrap();
}
