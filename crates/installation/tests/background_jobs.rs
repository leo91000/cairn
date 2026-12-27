use base64::Engine;
use std::{
    path::Path,
    time::{Duration, Instant},
};

use cairn_installation::{
    background_jobs::{
        Outcome, Registry, boot_ms,
        channel::Channel,
        environment,
        protocol::{Event, Request},
    },
    process::Environment,
};

fn deadline() -> u64 {
    boot_ms().unwrap() + 5000
}

fn registry(directory: &Path) -> Registry {
    Registry::new(
        Path::new(env!("CARGO_BIN_EXE_cairn")),
        directory,
        Environment::new(),
        deadline(),
    )
}

async fn wait_pid(path: &Path) -> u32 {
    crate::common::eventually(
        Duration::from_secs(3),
        Duration::from_millis(10),
        async || std::fs::read_to_string(path).ok()?.trim().parse().ok(),
    )
    .await
}

type Serving = tokio::task::JoinHandle<cairn_installation::error::Result<()>>;

type Preparation = std::pin::Pin<
    Box<dyn Future<Output = cairn_installation::error::Result<environment::Launch>> + Send>,
>;

async fn environment_channel(
    plan: &serde_json::Value,
    jobs: Registry,
    prepare: impl Fn(&serde_json::Value) -> Preparation + Send + Sync + 'static,
) -> (Channel, tokio::sync::mpsc::Receiver<Event>, Serving) {
    let (controller, workload) = tokio::net::UnixStream::pair().unwrap();
    let initial = plan.clone();
    let serving = tokio::spawn(async move {
        environment::serve(
            workload,
            initial,
            jobs,
            tokio_util::sync::CancellationToken::new(),
            prepare,
        )
        .await
    });
    let (channel, mut events) = Channel::attach(controller);
    assert!(matches!(events.recv().await, Some(Event::Ready { .. })));
    (channel, events, serving)
}

async fn close(channel: &Channel, serving: Serving) {
    channel
        .request(Request::Close {
            request_id: "close".into(),
        })
        .await
        .unwrap();
    serving.await.unwrap().unwrap();
}

async fn finished(jobs: &Registry, id: &str) -> cairn_installation::background_jobs::Receipt {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        match jobs.status(id).unwrap() {
            Outcome::Finished { receipt, .. } => return receipt,
            Outcome::Unknown { message } => panic!("{message}"),
            Outcome::Running => assert!(Instant::now() < deadline, "job failed to settle"),
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn repeated_call_runs_once_in_original_working_directory() {
    let directory = tempfile::tempdir().unwrap();
    let mut jobs = registry(directory.path());
    let command = "printf 'one\\n' >> executions; printf output; exit 7";
    let id = jobs
        .start("request-1", "measurement", command)
        .await
        .unwrap();
    assert_eq!(
        jobs.start("request-1", "measurement", command)
            .await
            .unwrap(),
        id
    );
    assert_eq!(jobs.lookup("request-1"), Some(id.clone()));
    assert_eq!(jobs.lookup("missing"), None);
    let receipt = finished(&jobs, &id).await;
    assert_eq!(receipt.exit_code, Some(7));
    assert_eq!(receipt.log_tail, "output");
    assert_eq!(
        std::fs::read_to_string(directory.path().join("executions")).unwrap(),
        "one\n"
    );
    assert!(!jobs.active());
    assert!(
        jobs.start("request-1", "measurement", "true")
            .await
            .is_err()
    );
    jobs.stop();
    assert_eq!(
        jobs.start("request-1", "measurement", command)
            .await
            .unwrap(),
        id
    );
    assert!(jobs.start("request-2", "new", "true").await.is_err());
}

#[tokio::test]
async fn stopping_registry_reaps_command_and_reports_cancellation() {
    let directory = tempfile::tempdir().unwrap();
    let mut jobs = registry(directory.path());
    let id = jobs
        .start("request-1", "measurement", "echo $$ > pid; exec sleep 30")
        .await
        .unwrap();
    let pid = wait_pid(&directory.path().join("pid")).await;
    jobs.stop();
    let receipt = finished(&jobs, &id).await;
    assert!(receipt.stopped);
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    assert!(!jobs.active());
}

#[tokio::test]
async fn planning_environment_refuses_background_commands() {
    let directory = tempfile::tempdir().unwrap();
    let plan = serde_json::json!({"id":"attempt","runId":"run","sandbox":"workspace-write","chat":{"planning":true,"sandbox":"read-only"}});
    let jobs = registry(directory.path());
    let (channel, _events, serving) = environment_channel(&plan, jobs, |_| {
        Box::pin(async { panic!("No provider requested") })
    })
    .await;
    let reply = channel
        .request(Request::StartJob {
            request_id: "call".into(),
            name: "write".into(),
            command: "touch bypass".into(),
        })
        .await
        .unwrap();
    assert!(matches!(reply, Event::Refused { .. }));
    assert!(!directory.path().join("bypass").exists());
    close(&channel, serving).await;
}

#[tokio::test]
async fn native_helper_reports_that_a_cutoff_prevented_provider_startup() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let helper = directory.path().join("delayed-helper");
    let marker = directory.path().join("release-helper");
    let binary = directory.path().join("cairn-helper");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_cairn"), binary).unwrap();
    std::fs::write(
        &helper,
        "#!/bin/sh\nwhile [ ! -f release-helper ]; do sleep 0.02; done\nexec ./cairn-helper \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let plan = serde_json::json!({
        "id": "attempt", "runId": "run", "backend": "native", "cwd": directory.path(),
    });
    let jobs = Registry::new(
        &helper,
        directory.path(),
        Environment::new(),
        deadline() + 10_000,
    );
    let (channel, mut events, serving) = environment_channel(&plan, jobs, |plan| {
        let cwd = plan["cwd"].as_str().unwrap().into();
        Box::pin(async move {
            Ok(environment::Launch {
                program: "/bin/touch".into(),
                args: vec!["provider-started".into()],
                cwd,
                environment: Environment::new(),
                prompt: String::new(),
            })
        })
    })
    .await;
    let cutoff = deadline() - 3_000;
    let mut resume = plan;
    resume["resumeBeforeBootMs"] = cutoff.into();
    let reply = channel
        .request(Request::ResumeTurn {
            request_id: "resume".into(),
            turn_id: "turn".into(),
            plan: resume,
        })
        .await
        .unwrap();
    assert!(matches!(reply, Event::Accepted { .. }));
    assert!(matches!(
        events.recv().await,
        Some(Event::TurnStarted { turn_id }) if turn_id == "turn"
    ));
    let remaining = cutoff.saturating_sub(deadline() - 5_000);
    tokio::time::sleep(Duration::from_millis(remaining + 25)).await;
    std::fs::write(&marker, b"").unwrap();

    let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
        .await
        .unwrap();
    assert!(matches!(
        event,
        Some(Event::TurnFinished {turn_id, provider_never_started: true, ..}) if turn_id == "turn"
    ));
    assert!(!directory.path().join("provider-started").exists());
    close(&channel, serving).await;
}

#[tokio::test]
async fn new_background_job_drops_the_previous_turns_cache_policy() {
    for (backend, mode, cache) in [
        (
            "native",
            "administrator",
            serde_json::json!({"localGiB": 100}),
        ),
        (
            "firecracker",
            "",
            serde_json::json!({"client":"firecracker", "remote":{"server":"https://cache.internal"}}),
        ),
    ] {
        check_cache_refresh(backend, mode, cache).await;
    }
}

async fn check_cache_refresh(backend: &str, mode: &str, cache: serde_json::Value) {
    let directory = tempfile::tempdir().unwrap();
    let mut plan = serde_json::json!({
        "id": "attempt", "runId": "run", "cwd": directory.path(),
        "backend": backend, "nativeMode": {"mode": mode},
        "chat": {"sandbox": "yolo"}, "buildCache": cache
    });
    let mut env = Environment::from([("PATH".into(), "/usr/bin:/bin".into())]);
    cairn_installation::build_cache::configure(&plan, &mut env);
    assert!(env.contains_key("CAIRN_BUILD_CACHE"));
    let jobs = Registry::new(
        Path::new(env!("CARGO_BIN_EXE_cairn")),
        directory.path(),
        env,
        deadline(),
    );
    let (channel, mut events, serving) = environment_channel(&plan, jobs, |plan| {
        let cwd = plan["cwd"].as_str().unwrap().into();
        Box::pin(async move {
            Ok(environment::Launch {
                program: "/bin/true".into(),
                args: vec![],
                cwd,
                environment: Environment::new(),
                prompt: String::new(),
            })
        })
    })
    .await;
    plan["buildCache"] = serde_json::Value::Null;
    let resume = channel
        .request(Request::ResumeTurn {
            request_id: "resume".into(),
            turn_id: "next".into(),
            plan,
        })
        .await
        .unwrap();
    assert!(matches!(resume, Event::Accepted { .. }), "{resume:?}");
    let start = channel
        .request(Request::StartJob {
            request_id: "job".into(),
            name: "check".into(),
            command: r#"test -z "$CAIRN_BUILD_CACHE" && ! echo "$PATH" | grep -q /cairn-mbx/bin"#
                .into(),
        })
        .await
        .unwrap();
    assert!(matches!(start, Event::JobStarted { .. }), "{start:?}");
    loop {
        let event = tokio::time::timeout(Duration::from_secs(4), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let Event::JobChanged {
            outcome: Outcome::Finished { receipt, .. },
            ..
        } = event
        {
            assert_eq!(receipt.exit_code, Some(0), "{}", receipt.log_tail);
            break;
        }
    }
    close(&channel, serving).await;
}

#[tokio::test]
async fn a_job_survives_two_provider_turns_in_the_same_environment() {
    let directory = tempfile::tempdir().unwrap();
    let credentials = directory.path().join("credentials");
    std::fs::create_dir(&credentials).unwrap();
    let plan = serde_json::json!({"id": "attempt", "runId": "run", "cwd": directory.path(),"chat":{"claudeManagedAuth":true,"claudeCredentialsDirectory":credentials}});
    let jobs = registry(directory.path());
    let (channel, mut events, serving) = environment_channel(&plan, jobs, |plan| {
        let cwd = plan["cwd"].as_str().unwrap().to_owned();
        Box::pin(async move {
            let script = "printf synthetic-token > credentials/.credentials.json; setsid sh -c 'echo $$ > provider-child; exec sleep 30' >/dev/null 2>&1 & sleep 0.1; test -z \"${HOME+x}\" || exit 91; printf provider-output";
            Ok(environment::Launch {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
                cwd: cwd.into(),
                environment: Environment::new(),
                prompt: String::new(),
            })
        })
    })
    .await;
    let start = channel
        .request(Request::StartJob {
            request_id: "job-start".into(),
            name: "measurement".into(),
            command: "while [ ! -f finish-job ]; do sleep 0.02; done; printf job-finished".into(),
        })
        .await
        .unwrap();
    let Event::JobStarted { job_id, .. } = start else {
        panic!("job not admitted");
    };
    let mut changed = plan.clone();
    changed["chat"] = serde_json::json!({"sandbox": "danger-full-access", "writableRoots": ["/"]});
    assert!(matches!(
        channel
            .request(Request::ResumeTurn {
                request_id: "widen".into(),
                turn_id: "widen".into(),
                plan: changed
            })
            .await
            .unwrap(),
        Event::Refused { .. }
    ));
    for turn in ["one", "two"] {
        assert!(matches!(
            channel
                .request(Request::ResumeTurn {
                    request_id: turn.into(),
                    turn_id: turn.into(),
                    plan: plan.clone()
                })
                .await
                .unwrap(),
            Event::Accepted { .. }
        ));
        let mut output = Vec::new();
        let mut started = false;
        loop {
            let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
                .await
                .unwrap()
                .unwrap();
            match event {
                Event::TurnStarted { turn_id } => {
                    assert_eq!(turn_id, turn);
                    assert!(!started);
                    started = true;
                }
                Event::Output { data, .. } => {
                    assert!(started, "output must follow its start boundary");
                    output.extend(
                        base64::engine::general_purpose::STANDARD
                            .decode(data)
                            .unwrap(),
                    );
                }
                Event::TurnFinished {
                    turn_id,
                    code,
                    provider_never_started,
                } => {
                    assert!(started);
                    assert_eq!(turn_id, turn);
                    assert_eq!(code, 0);
                    assert!(!provider_never_started);
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(output, b"provider-output");
        assert!(
            !credentials.join(".credentials.json").exists(),
            "provider credentials must be cleared before completion"
        );
        let child = std::fs::read_to_string(directory.path().join("provider-child")).unwrap();
        assert!(!Path::new(&format!("/proc/{}", child.trim())).exists());
        assert!(matches!(
            channel
                .request(Request::ResumeTurn {
                    request_id: format!("retry-{turn}"),
                    turn_id: turn.into(),
                    plan: plan.clone()
                })
                .await
                .unwrap(),
            Event::Accepted { .. }
        ));
    }
    let status = channel
        .request(Request::JobStatus {
            request_id: "status".into(),
            job_id: job_id.clone(),
        })
        .await
        .unwrap();
    assert!(matches!(
        status,
        Event::JobStatus {
            outcome: Outcome::Running,
            ..
        }
    ));
    std::fs::write(directory.path().join("finish-job"), b"").unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let Event::JobChanged {
            job_id: observed,
            outcome: Outcome::Finished { receipt, .. },
        } = event
        {
            assert_eq!(observed, job_id);
            assert_eq!(receipt.exit_code, Some(0));
            assert_eq!(receipt.log_tail, "job-finished");
            break;
        }
    }
    assert!(matches!(
        channel
            .request(Request::Close {
                request_id: "close".into()
            })
            .await
            .unwrap(),
        Event::Accepted { .. }
    ));
    tokio::time::timeout(Duration::from_secs(4), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn close_waits_for_job_termination_receipt() {
    let directory = tempfile::tempdir().unwrap();
    let mut jobs = registry(directory.path());
    let id = jobs
        .start(
            "request",
            "delayed-stop",
            "trap '' TERM; echo $$ > pid; while :; do sleep 1; done",
        )
        .await
        .unwrap();
    let pid = wait_pid(&directory.path().join("pid")).await;
    jobs.close().await.unwrap();
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    assert!(matches!(
        jobs.status(&id).unwrap(),
        Outcome::Finished { .. }
    ));
}

#[tokio::test]
async fn antigravity_turn_cancel_keeps_native_child_alive_for_the_provider_tail() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let directory = tempfile::tempdir().unwrap();
    let plan = serde_json::json!({
        "id": "attempt",
        "runId": "run",
        "cwd": directory.path(),
        "chat": { "provider": "antigravity" },
    });
    let jobs = registry(directory.path());
    let (channel, mut events, serving) = environment_channel(&plan, jobs, |plan| {
                let cwd = plan["cwd"].as_str().unwrap().to_owned();
                Box::pin(async move {
                    let wrapper = r#"
                        trap 'trap "" TERM; sleep 0.1; touch cancel; wait "$engine"; test -f acknowledged || exit 91; printf "provider-tail\n"; exit 143' TERM
                        (while [ ! -f cancel ]; do sleep 0.02; done; touch acknowledged) &
                        engine=$!
                        printf 'provider-ready\n'
                        wait "$engine"
                    "#;
                    Ok(environment::Launch {
                        program: "/bin/sh".into(),
                        args: vec!["-c".into(), wrapper.into()],
                        cwd: cwd.into(),
                        environment: Environment::new(),
                        prompt: String::new(),
                    })
                })
            }).await;
    assert!(matches!(
        channel
            .request(Request::ResumeTurn {
                request_id: "start".into(),
                turn_id: "turn".into(),
                plan,
            })
            .await
            .unwrap(),
        Event::Accepted { .. }
    ));
    assert!(matches!(
        events.recv().await,
        Some(Event::TurnStarted { .. })
    ));
    let Some(Event::Output { data, .. }) = events.recv().await else {
        panic!("expected provider readiness");
    };
    assert_eq!(STANDARD.decode(data).unwrap(), b"provider-ready\n");

    for (turn_id, accepted) in [("previous", false), ("turn", true)] {
        let reply = channel
            .request(Request::CancelTurn {
                request_id: format!("stop-{turn_id}"),
                turn_id: turn_id.into(),
            })
            .await
            .unwrap();
        assert_eq!(matches!(reply, Event::Accepted { .. }), accepted);
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut tail = Vec::new();
        loop {
            match events.recv().await.unwrap() {
                Event::Output { data, .. } => tail.extend(STANDARD.decode(data).unwrap()),
                Event::TurnFinished {
                    turn_id,
                    code,
                    provider_never_started,
                } => {
                    assert_eq!(turn_id, "turn");
                    assert_eq!(code, 143);
                    assert!(!provider_never_started);
                    break;
                }
                _ => panic!("expected tail output or stopped turn receipt"),
            }
        }
        assert_eq!(tail, b"provider-tail\n");
    })
    .await
    .unwrap();
    close(&channel, serving).await;
}

#[tokio::test]
async fn lost_provider_supervisor_requires_environment_fencing() {
    // Only a job's helper turns SIGTERM into a confirmed stop.
    for signal in ["KILL", "TERM"] {
        verify_lost_provider_supervisor(signal).await;
    }
}

async fn verify_lost_provider_supervisor(signal: &'static str) {
    let directory = tempfile::tempdir().unwrap();
    let plan = serde_json::json!({"id": "attempt", "runId": "run", "cwd": directory.path()});
    let jobs = registry(directory.path());
    let (channel, _events, serving) = environment_channel(&plan, jobs, move |plan| {
        let cwd = plan["cwd"].as_str().unwrap().to_owned();
        Box::pin(async move {
            Ok(environment::Launch {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), format!("kill -{signal} $PPID; exit 0")],
                cwd: cwd.into(),
                environment: Environment::new(),
                prompt: String::new(),
            })
        })
    })
    .await;
    assert!(matches!(
        channel
            .request(Request::ResumeTurn {
                request_id: "turn".into(),
                turn_id: "turn".into(),
                plan: plan.clone()
            })
            .await
            .unwrap(),
        Event::Accepted { .. }
    ));
    let failure = tokio::time::timeout(Duration::from_secs(5), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(failure.message.contains("fencing"));
    assert!(
        channel
            .request(Request::ResumeTurn {
                request_id: "again".into(),
                turn_id: "again".into(),
                plan
            })
            .await
            .is_err()
    );
}

#[tokio::test]
async fn unknown_job_stops_new_admission_and_requires_fencing() {
    let directory = tempfile::tempdir().unwrap();
    let mut jobs = registry(directory.path());
    let id = jobs
        .start("lost", "lost", "kill -KILL $PPID; exit 0")
        .await
        .unwrap();
    let start = Instant::now();
    loop {
        if matches!(jobs.status(&id).unwrap(), Outcome::Unknown { .. }) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(3));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(jobs.start("new", "new", "true").await.is_err());
    assert!(jobs.close().await.unwrap_err().message.contains("fencing"));
}

/// An agent stops its job by signalling the parent of the job's shell, while its
/// own turn runs in the same environment.
#[tokio::test]
async fn terminating_a_job_supervisor_stops_that_job_and_keeps_the_running_turn() {
    let directory = tempfile::tempdir().unwrap();
    let (channel, mut events, serving) = running_turn(directory.path()).await;
    let provider = wait_pid(&directory.path().join("provider")).await;
    let job = supervised_job(&channel, directory.path()).await;

    signal(job.supervisor, libc::SIGTERM);

    let receipt = loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .expect("the environment outlives the job");
        match event {
            Event::JobChanged { job_id, outcome } => {
                assert_eq!(job_id, job.id);
                match outcome {
                    Outcome::Finished { receipt, .. } => break receipt,
                    Outcome::Running => {}
                    Outcome::Unknown { message } => panic!("{message}"),
                }
            }
            other => panic!("{other:?}"),
        }
    };
    assert!(receipt.stopped);
    assert!(!receipt.timed_out);
    for pid in [job.command, job.detached] {
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }
    assert!(Path::new(&format!("/proc/{provider}")).exists());

    // A replayed request must not run the stopped command again.
    let replayed = channel.request(job_request()).await.unwrap();
    assert!(matches!(replayed, Event::JobStarted { job_id, .. } if job_id == job.id));
    let next = channel
        .request(Request::StartJob {
            request_id: "next".into(),
            name: "next".into(),
            command: "true".into(),
        })
        .await
        .unwrap();
    assert!(matches!(next, Event::JobStarted { .. }), "{next:?}");
    assert_eq!(
        std::fs::read_to_string(directory.path().join("executions")).unwrap(),
        "one\n"
    );
    close(&channel, serving).await;
}

/// A killed supervisor can prove nothing about its descendants.
#[tokio::test]
async fn killing_a_job_supervisor_still_requires_environment_fencing() {
    let directory = tempfile::tempdir().unwrap();
    let (channel, _events, serving) = running_turn(directory.path()).await;
    let job = supervised_job(&channel, directory.path()).await;

    signal(job.supervisor, libc::SIGKILL);

    let failure = tokio::time::timeout(Duration::from_secs(5), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    for pid in [job.command, job.detached] {
        signal(pid, libc::SIGKILL);
    }
    assert_eq!(
        failure.message,
        "Workload ownership is unknown; environment fencing is required."
    );
    assert!(channel.request(job_request()).await.is_err());
}

async fn running_turn(directory: &Path) -> (Channel, tokio::sync::mpsc::Receiver<Event>, Serving) {
    let plan = serde_json::json!({"id": "attempt", "runId": "run", "cwd": directory});
    let jobs = Registry::new(
        Path::new(env!("CARGO_BIN_EXE_cairn")),
        directory,
        Environment::new(),
        deadline() + 15_000,
    );
    let (channel, mut events, serving) = environment_channel(&plan, jobs, |plan| {
        let cwd = plan["cwd"].as_str().unwrap().into();
        Box::pin(async move {
            Ok(environment::Launch {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), "echo $$ > provider; exec sleep 20".into()],
                cwd,
                environment: Environment::new(),
                prompt: String::new(),
            })
        })
    })
    .await;
    let resumed = channel
        .request(Request::ResumeTurn {
            request_id: "turn".into(),
            turn_id: "turn".into(),
            plan,
        })
        .await
        .unwrap();
    assert!(matches!(resumed, Event::Accepted { .. }), "{resumed:?}");
    assert!(matches!(
        events.recv().await,
        Some(Event::TurnStarted { .. })
    ));
    (channel, events, serving)
}

struct SupervisedJob {
    id: String,
    supervisor: u32,
    command: u32,
    detached: u32,
}

fn job_request() -> Request {
    Request::StartJob {
        request_id: "job".into(),
        name: "validation".into(),
        command: "echo one >> executions; echo $PPID > supervisor; \
                  setsid sh -c 'echo $$ > detached; exec sleep 20' >/dev/null 2>&1 & \
                  echo $$ > command; exec sleep 20"
            .into(),
    }
}

async fn supervised_job(channel: &Channel, directory: &Path) -> SupervisedJob {
    let started = channel.request(job_request()).await.unwrap();
    let Event::JobStarted { job_id, .. } = started else {
        panic!("{started:?}");
    };
    SupervisedJob {
        id: job_id,
        supervisor: wait_pid(&directory.join("supervisor")).await,
        command: wait_pid(&directory.join("command")).await,
        detached: wait_pid(&directory.join("detached")).await,
    }
}

fn signal(pid: u32, signal: i32) {
    assert_eq!(unsafe { libc::kill(pid as i32, signal) }, 0);
}

#[tokio::test]
async fn workload_loader_variables_never_reach_private_helper_socket() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("probe.c");
    let library = directory.path().join("probe.so");
    std::fs::write(
        &source,
        r#"#include <sys/socket.h>
#include <stdlib.h>
#include <unistd.h>
__attribute__((constructor)) static void probe(void) {
  int type; socklen_t size=sizeof(type);
  if (getsockopt(3,SOL_SOCKET,SO_TYPE,&type,&size)==0) _exit(91);
}
"#,
    )
    .unwrap();
    assert!(
        std::process::Command::new("cc")
            .args(["-shared", "-fPIC", "-o"])
            .arg(&library)
            .arg(&source)
            .status()
            .unwrap()
            .success()
    );
    let environment = Environment::from([
        ("LD_PRELOAD".into(), library.to_str().unwrap().into()),
        ("WORKLOAD_VALUE".into(), "kept".into()),
    ]);
    let mut jobs = Registry::new(
        Path::new(env!("CARGO_BIN_EXE_cairn")),
        directory.path(),
        environment,
        deadline(),
    );
    let id = jobs
        .start(
            "loader-test",
            "loader test",
            "printf %s \"$WORKLOAD_VALUE\"",
        )
        .await
        .unwrap();
    let receipt = finished(&jobs, &id).await;
    assert_eq!(receipt.exit_code, Some(0));
    assert_eq!(receipt.log_tail, "kept");
}

#[tokio::test]
async fn unknown_job_interrupts_provider_preparation_before_launch() {
    use std::sync::Arc;
    let directory = tempfile::tempdir().unwrap();
    let plan = serde_json::json!({"id": "attempt", "runId": "run", "cwd": directory.path()});
    let jobs = registry(directory.path());
    let preparing = Arc::new(tokio::sync::Notify::new());
    let entered = preparing.clone();
    let (channel, _events, serving) = environment_channel(&plan, jobs, move |_| {
        entered.notify_one();
        Box::pin(std::future::pending())
    })
    .await;
    channel
        .request(Request::StartJob {
            request_id: "job".into(),
            name: "job".into(),
            command:
                "while [ ! -f preparation-started ]; do sleep 0.02; done; kill -KILL $PPID; exit 0"
                    .into(),
        })
        .await
        .unwrap();
    let request = tokio::spawn(async move {
        channel
            .request(Request::ResumeTurn {
                request_id: "turn".into(),
                turn_id: "turn".into(),
                plan,
            })
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), preparing.notified())
        .await
        .unwrap();
    std::fs::write(directory.path().join("preparation-started"), b"").unwrap();
    let error = tokio::time::timeout(Duration::from_secs(3), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(error.message.contains("fencing"));
    assert!(request.await.unwrap().is_err());
}

#[tokio::test]
async fn controller_disconnect_interrupts_preparation() {
    use cairn_installation::microvm::wire;
    use std::sync::Arc;
    let directory = tempfile::tempdir().unwrap();
    let plan = serde_json::json!({"id": "attempt", "runId": "run"});
    let jobs = registry(directory.path());
    let (mut controller, workload) = tokio::net::UnixStream::pair().unwrap();
    let preparing = Arc::new(tokio::sync::Notify::new());
    let entered = preparing.clone();
    let initial = plan.clone();
    let serving = tokio::spawn(async move {
        environment::serve(
            workload,
            initial,
            jobs,
            tokio_util::sync::CancellationToken::new(),
            move |_| {
                entered.notify_one();
                Box::pin(std::future::pending())
            },
        )
        .await
    });
    let mut reader = tokio::io::BufReader::new(&mut controller);
    wire::read(&mut reader).await.unwrap().unwrap();
    drop(reader);
    wire::write(
        &mut controller,
        &Request::ResumeTurn {
            request_id: "turn".into(),
            turn_id: "turn".into(),
            plan,
        },
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), preparing.notified())
        .await
        .unwrap();
    drop(controller);
    let error = tokio::time::timeout(Duration::from_secs(2), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(error.message.contains("disconnected"));
}

#[tokio::test]
async fn planned_native_pause_drains_the_running_provider_before_its_receipt() {
    use base64::engine::general_purpose::STANDARD;
    use serde_json::json;

    for (provider, text, expected_code) in [
        ("codex", "fixture:pause-before-start-reply", 76),
        ("codex", "fixture:pause-before-start-reply reject-start", 1),
        ("codex", "fixture:hang", 76),
        ("claude", "fixture:hang", 76),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path();
        std::fs::create_dir(home.join(".codex")).unwrap();
        std::fs::create_dir(home.join(".claude")).unwrap();
        std::fs::write(home.join(".claude/.credentials.json"), "yes").unwrap();
        std::fs::create_dir(home.join("inbox")).unwrap();
        let plan = json!({
            "id": "attempt", "runId": "run", "cwd": home, "backend": "native",
            "chat": {
                "provider": provider, "backend": "native", "cwd": home,
                "execution": { "messageId": "original", "text": text, "attachments": [] },
                "instructions": "Follow the task scope",
                "inputDirectory": home.join("inbox"), "output": home.join("result.md"),
                "model": "sonnet", "reasoning": "high", "sandbox": "yolo",
                "writableRoots": [home], "claudeMcps": { "mcpServers": {} }, "claudeDeniedTools": [],
            },
        });
        let binary = env!("CARGO_BIN_EXE_cairn");
        let jobs = Registry::new(
            Path::new(binary),
            home,
            Environment::new(),
            deadline() + 15_000,
        );
        let (channel, mut events, serving) = environment_channel(&plan, jobs, move |plan| {
            let cwd = Path::new(plan["cwd"].as_str().unwrap()).to_owned();
            let prompt = plan["chat"].to_string();
            let cli = format!(
                "{}/../../tests/fixtures/{provider}.mjs",
                env!("CARGO_MANIFEST_DIR")
            );
            Box::pin(async move {
                Ok(environment::Launch {
                    program: binary.into(),
                    args: vec!["chat".into(), cli],
                    environment: Environment::from([
                        ("HOME".into(), cwd.to_string_lossy().into_owned()),
                        (
                            "CODEX_HOME".into(),
                            cwd.join(".codex").to_string_lossy().into_owned(),
                        ),
                        ("PATH".into(), std::env::var("PATH").unwrap()),
                    ]),
                    cwd,
                    prompt,
                })
            })
        })
        .await;
        let reply = channel
            .request(Request::ResumeTurn {
                request_id: "start".into(),
                turn_id: "turn".into(),
                plan,
            })
            .await
            .unwrap();
        assert!(matches!(reply, Event::Accepted { .. }), "{reply:?}");
        let mut output = Vec::new();
        let mut stopping = false;
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                match events.recv().await.unwrap() {
                    Event::TurnStarted { .. } => {}
                    Event::Output {
                        data,
                        stderr: false,
                        ..
                    } => {
                        output.extend(STANDARD.decode(data).unwrap());
                        if !stopping && String::from_utf8_lossy(&output).contains("chat.delivered")
                        {
                            stopping = true;
                            let reply = channel
                                .request(Request::PauseTurn {
                                    request_id: "pause".into(),
                                    turn_id: "turn".into(),
                                })
                                .await
                                .unwrap();
                            assert!(
                                matches!(reply, Event::Accepted { .. }),
                                "{provider}: {reply:?}"
                            );
                            if provider == "codex" {
                                std::fs::write(home.join(".codex/fixture-pause-accepted"), "")
                                    .unwrap();
                            }
                        }
                    }
                    Event::Output { .. } => {}
                    Event::TurnFinished {
                        code,
                        provider_never_started,
                        ..
                    } => {
                        assert!(stopping, "{provider}: {}", String::from_utf8_lossy(&output));
                        assert!(!provider_never_started);
                        assert_eq!(code, expected_code, "{provider} {text}");
                        break;
                    }
                    event => panic!("unexpected {provider} event {event:?}"),
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "missing {provider} pause: {}",
                String::from_utf8_lossy(&output)
            )
        });
        close(&channel, serving).await;
    }
}

/// The sleep is self-limiting even if an old helper loses ownership during this test.
const DETACH_ROOT: &str =
    r#"/usr/bin/sudo -n /bin/sh -c 'setsid /bin/sleep 8 </dev/null >/dev/null 2>&1 & echo $!'"#;

#[tokio::test]
#[ignore = "requires a delegated cgroup and an ordinary workload user with passwordless sudo"]
async fn privileged_daemon_is_reaped_before_job_receipt() {
    assert_ne!(unsafe { libc::geteuid() }, 0);
    let directory = tempfile::tempdir().unwrap();
    let mut jobs = Registry::new(
        Path::new(env!("CARGO_BIN_EXE_cairn")),
        directory.path(),
        Environment::new(),
        deadline() + 10_000,
    );
    let id = jobs.start("call", "daemon", DETACH_ROOT).await.unwrap();
    let receipt = finished(&jobs, &id).await;
    assert_eq!(receipt.exit_code, Some(0));
    let pid = receipt.log_tail.trim().parse::<u32>().unwrap();
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    jobs.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires an ordinary workload user with passwordless sudo"]
async fn privileged_daemon_does_not_interrupt_watched_jobs() {
    use std::os::unix::fs::MetadataExt;
    assert_ne!(unsafe { libc::geteuid() }, 0);
    let directory = tempfile::tempdir().unwrap();
    let plan = serde_json::json!({
        "id": "attempt",
        "runId": "run",
        "backend": "firecracker",
        "cwd": directory.path(),
    });
    let jobs = Registry::new(
        Path::new(env!("CARGO_BIN_EXE_cairn")),
        directory.path(),
        Environment::new(),
        deadline() + 10_000,
    );
    let (channel, mut events, serving) = environment_channel(&plan, jobs, |plan| {
        let cwd = plan["cwd"].as_str().unwrap().into();
        Box::pin(async move {
            Ok(environment::Launch {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "{DETACH_ROOT} > daemon && while ! test -f end-turn; do sleep .05; done"
                    ),
                ],
                cwd,
                environment: Environment::new(),
                prompt: String::new(),
            })
        })
    })
    .await;
    let reply = channel
        .request(Request::ResumeTurn {
            request_id: "resume".into(),
            turn_id: "one".into(),
            plan,
        })
        .await
        .unwrap();
    assert!(matches!(reply, Event::Accepted { .. }));
    assert!(matches!(
        events.recv().await,
        Some(Event::TurnStarted { .. })
    ));

    let pid = wait_pid(&directory.path().join("daemon")).await;
    let process = format!("/proc/{pid}");
    assert_eq!(std::fs::metadata(&process).unwrap().uid(), 0);

    let mut watched = std::collections::HashSet::new();
    for name in ["build", "check"] {
        let reply = channel
            .request(Request::StartJob {
                request_id: name.into(),
                name: name.into(),
                command: "while ! test -f finish; do sleep .05; done; printf done".into(),
            })
            .await
            .unwrap();
        let Event::JobStarted { job_id, .. } = reply else {
            panic!("{reply:?}")
        };
        assert!(watched.insert(job_id));
    }
    std::fs::write(directory.path().join("end-turn"), []).unwrap();
    let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .unwrap();
    assert!(
        matches!(event, Some(Event::TurnFinished { code: 0, .. })),
        "{event:?}"
    );
    assert!(!Path::new(&process).exists());

    std::fs::write(directory.path().join("finish"), []).unwrap();
    while !watched.is_empty() {
        let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .unwrap();
        let Some(Event::JobChanged {
            job_id,
            outcome: Outcome::Finished { receipt, .. },
        }) = event
        else {
            panic!("{event:?}")
        };
        assert!(watched.remove(&job_id));
        assert_eq!(receipt.exit_code, Some(0));
        assert_eq!(receipt.log_tail, "done");
    }
    close(&channel, serving).await;
}
