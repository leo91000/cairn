use cairn_installation::{
    config::id,
    storage::{image, policy::Policy},
};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

/// How a VM controller command is exercised, and which acknowledgement is lost.
#[derive(Clone, Copy)]
enum ControlScenario {
    Pause,
    Resume,
    Starting,
    Healthy,
}

impl ControlScenario {
    /// Whether the disk is below its reserve, so the VM must be paused.
    fn emergency(self) -> bool {
        matches!(self, Self::Pause | Self::Starting | Self::Healthy)
    }

    /// Whether the VM starts paused, so the lost acknowledgement is a resume.
    fn resume_ack(self) -> bool {
        matches!(self, Self::Resume)
    }

    fn lose_ack(self) -> bool {
        !matches!(self, Self::Healthy)
    }
}

#[tokio::test]
async fn monitor_retries_unknown_cpu_state_after_a_lost_pause_acknowledgement() {
    exercise_vm_control(ControlScenario::Pause).await;
}

#[tokio::test]
async fn monitor_retries_unknown_cpu_state_after_a_lost_resume_acknowledgement() {
    exercise_vm_control(ControlScenario::Resume).await;
}

#[tokio::test]
async fn monitor_waits_for_vm_identity_during_boot() {
    exercise_vm_control(ControlScenario::Starting).await;
}

#[tokio::test]
async fn monitor_applies_and_releases_pressure_with_acknowledged_commands() {
    exercise_vm_control(ControlScenario::Healthy).await;
}

fn reserve(reserve_mi_b: u64) -> Policy {
    Policy {
        reserve_mi_b,
        reserve_percent: 1,
    }
}

/// Serves the Firecracker API: records the requested VM state, and never
/// acknowledges the first transition whose acknowledgement the scenario loses.
fn spawn_firecracker_api(
    controller: UnixListener,
    commands: Arc<Mutex<Vec<String>>>,
    case: ControlScenario,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let (socket, _) = controller.accept().await.unwrap();
            let commands = commands.clone();
            tokio::spawn(async move {
                let mut socket = BufReader::new(socket);
                let body = read_http_body(&mut socket).await;
                let value: Value = serde_json::from_slice(&body).unwrap();
                let state = value["state"].as_str().unwrap();
                let first = {
                    let mut commands = commands.lock().unwrap();
                    commands.push(state.to_owned());
                    commands.len() == 1
                };

                if case.lose_ack() && first {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    return;
                }
                let _ = socket
                    .get_mut()
                    .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
                    .await;
            });
        }
    })
}

async fn read_http_body(socket: &mut BufReader<UnixStream>) -> Vec<u8> {
    let mut line = String::new();
    let mut size = 0;
    loop {
        line.clear();
        assert_ne!(
            socket.read_line(&mut line).await.unwrap(),
            0,
            "unexpected EOF in Firecracker request headers"
        );
        if line == "\r\n" {
            break;
        }
        if let Some(n) = line.strip_prefix("Content-Length: ") {
            size = n.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; size];
    socket.read_exact(&mut body).await.unwrap();
    body
}

/// The storage monitor enforces the reserve through the Firecracker API.
async fn check_monitor(
    case: ControlScenario,
    root: &Path,
    disk: &Path,
    attempt: &str,
    commands: &Mutex<Vec<String>>,
) {
    let stop = CancellationToken::new();
    if matches!(case, ControlScenario::Starting) {
        std::fs::remove_file(root.join(format!("{attempt}.vm.json"))).unwrap();
    }
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        image::enforce_limits(root, attempt, &stop),
    )
    .await
    .unwrap();
    match case {
        ControlScenario::Starting => {
            result.unwrap();
            assert!(!stop.is_cancelled());
            assert!(commands.lock().unwrap().is_empty());
        }
        ControlScenario::Healthy => {
            result.unwrap();
            assert_eq!(commands.lock().unwrap().as_slice(), ["Paused"]);
            std::fs::write(
                root.join("storage-policy.json"),
                serde_json::to_vec(&reserve(64)).unwrap(),
            )
            .unwrap();
            image::enforce_limits(root, attempt, &stop).await.unwrap();
            assert_eq!(commands.lock().unwrap().as_slice(), ["Paused", "Resumed"]);
            assert!(!stop.is_cancelled());
        }
        _ => {
            assert_eq!(result.unwrap_err().status, 408);
            let expected = if case.resume_ack() {
                "Resumed"
            } else {
                "Paused"
            };
            assert_eq!(
                commands.lock().unwrap().as_slice(),
                [expected],
                "the VM applied the command even though its acknowledgement was lost"
            );
            assert!(
                !stop.is_cancelled(),
                "a lost reply must not restart the attempt"
            );
            image::enforce_limits(root, attempt, &stop).await.unwrap();
            assert_eq!(commands.lock().unwrap().as_slice(), [expected, expected]);
            assert!(!stop.is_cancelled());
        }
    }
    assert_eq!(std::fs::read(disk.join("canary")).unwrap(), b"unsaved");
}

async fn exercise_vm_control(case: ControlScenario) {
    let root = TempDir::new().unwrap();
    let (run, attempt, vm) = (id(), id(), id());
    let disk = root.path().join("disks").join(&run);
    std::fs::create_dir_all(&disk).unwrap();
    let _physical = cairn_installation::file_lock::exclusive(&disk.join("lock"), "busy").unwrap();
    std::fs::write(
        root.path().join(format!("{attempt}.vm.json")),
        json!({ "vmId": vm, "runId": run }).to_string(),
    )
    .unwrap();
    let policy = reserve(if case.emergency() {
        16 * 1024 * 1024
    } else {
        64
    });
    std::fs::write(
        root.path().join("storage-policy.json"),
        serde_json::to_vec(&policy).unwrap(),
    )
    .unwrap();
    std::fs::write(disk.join("canary"), b"unsaved").unwrap();
    let api = root.path().join("jails/firecracker").join(&vm).join("root");
    std::fs::create_dir_all(&api).unwrap();
    std::fs::write(
        root.path().join(format!("{attempt}.suspension.json")),
        json!({
            "vmId": vm,
            "ready": true,
            "reasons": if case.resume_ack() { json!([{ "type": "storage" }]) } else { json!([]) },
            "confirmedPaused": case.resume_ack(),
            "administrativeSince": null,
            "administrativeSuspendedMs": 0,
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        api.join("suspension-owner.json"),
        json!({ "attempt": attempt }).to_string(),
    )
    .unwrap();
    let commands = Arc::new(Mutex::new(Vec::new()));
    let controller_task = spawn_firecracker_api(
        UnixListener::bind(api.join("api.sock")).unwrap(),
        commands.clone(),
        case,
    );
    check_monitor(case, root.path(), &disk, &attempt, &commands).await;
    controller_task.abort();
}
