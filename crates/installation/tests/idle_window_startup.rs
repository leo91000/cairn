use std::{process::Stdio, time::Duration};
use tokio::process::Command;

#[tokio::test]
async fn an_invalid_idle_window_refuses_startup_and_names_the_setting() {
    let root = tempfile::tempdir().unwrap();
    for directory in ["data", "home"] {
        tokio::fs::create_dir(root.path().join(directory))
            .await
            .unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_cairn"))
        .arg("serve")
        .env("DATA_DIR", root.path().join("data"))
        .env("AGENT_HOME", root.path().join("home"))
        .env("WORKSPACE_ROOTS", root.path())
        .env("WORKER_ENABLED", "true")
        .env("RUNNER_URL", "")
        .env("HOST", "127.0.0.1")
        .env("PORT", "0")
        .env("CAIRN_ENVIRONMENT_IDLE_SECONDS", "301")
        .env_remove("CAIRN_BEACON_ORIGIN")
        .env_remove("CAIRN_CONFIG")
        .env_remove("CAIRN_INSTALLATION_CLAIM_CODE")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(20), output)
        .await
        .expect("cairn serve kept running with an invalid idle window")
        .unwrap();
    assert!(!output.status.success());
    let printed = [output.stdout, output.stderr].concat();
    assert!(
        String::from_utf8_lossy(&printed).contains("CAIRN_ENVIRONMENT_IDLE_SECONDS"),
        "{}",
        String::from_utf8_lossy(&printed)
    );
}
