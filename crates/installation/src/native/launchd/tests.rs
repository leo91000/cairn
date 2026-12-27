//! Exercised on a real Mac: launchd has no substitute elsewhere.
use super::*;

async fn eventually(mut check: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("The expected state did not occur");
}

/// A job whose detached descendant keeps writing after its parents exit.
async fn detached_writer(state: &Path, attempt: &str) -> PathBuf {
    let directory = job_directory(state, attempt).unwrap();
    std::fs::create_dir_all(&directory).unwrap();
    let output = directory.join("output");
    let pid = directory.join("pid");
    let script = format!(
        "echo $$ > '{}'; (while :; do printf x >> '{}'; sleep 0.02; done) & sleep 600",
        pid.display(),
        output.display()
    );
    let plist = directory.join("job.plist");
    let definition = json!({
        "Label": label(attempt).unwrap(),
        "ProgramArguments": ["/bin/sh", "-c", script],
        "LimitLoadToSessionType": SESSIONS,
        "RunAtLoad": true,
    });
    std::fs::write(&plist, property_list(&definition).unwrap()).unwrap();
    job::bootstrap(&plist).unwrap();

    eventually(|| output.exists()).await;
    let pid = std::fs::read_to_string(pid)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let record = Membership {
        boot: host::boot_id().unwrap(),
        coalition: host::coalition(pid).unwrap(),
    };
    std::fs::write(
        directory.join(MEMBERSHIP),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    output
}

async fn grows(output: &Path) -> bool {
    let size = std::fs::metadata(output).unwrap().len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    std::fs::metadata(output).unwrap().len() > size
}

#[tokio::test]
async fn an_attempt_pauses_resumes_and_stops_with_all_its_descendants() {
    let state = tempfile::tempdir().unwrap();
    let attempt = crate::config::id();
    let output = detached_writer(state.path(), &attempt).await;
    assert!(grows(&output).await);
    assert!(memory_of(&jobs(state.path())).unwrap() > 0);

    set_paused_in(state.path(), &attempt, true).await.unwrap();
    assert!(!grows(&output).await);
    set_paused_in(state.path(), &attempt, false).await.unwrap();
    assert!(grows(&output).await);

    // A suspended attempt must stop too.
    set_paused_in(state.path(), &attempt, true).await.unwrap();
    stop_workload_in(state.path(), &attempt).await.unwrap();
    assert!(!grows(&output).await);
    assert_eq!(memory_of(&jobs(state.path())).unwrap(), 0);
}

#[tokio::test]
async fn attempts_do_not_share_a_coalition_with_each_other_or_the_controller() {
    let state = tempfile::tempdir().unwrap();
    let (first, second) = (crate::config::id(), crate::config::id());
    let kept = detached_writer(state.path(), &first).await;
    let stopped = detached_writer(state.path(), &second).await;

    stop_workload_in(state.path(), &second).await.unwrap();
    assert!(!grows(&stopped).await);
    assert!(grows(&kept).await);

    stop_workload_in(state.path(), &first).await.unwrap();
}

#[tokio::test]
async fn an_unknown_attempt_is_already_stopped() {
    let state = tempfile::tempdir().unwrap();
    stop_workload_in(state.path(), &crate::config::id())
        .await
        .unwrap();
}

#[test]
fn a_record_from_an_earlier_boot_names_no_process() {
    let directory = tempfile::tempdir().unwrap();
    let record = json!({ "boot": crate::config::id(), "coalition": 1 });
    std::fs::write(directory.path().join(MEMBERSHIP), record.to_string()).unwrap();
    assert_eq!(Membership::read(directory.path()).unwrap(), None);
}

#[test]
fn job_definitions_keep_special_characters() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("job.plist");
    let value = json!({ "A&B": ["<x>", "é \"q\"", 3, true] });
    std::fs::write(&path, property_list(&value).unwrap()).unwrap();
    let converted = std::process::Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-"])
        .arg(&path)
        .output()
        .unwrap();
    let parsed: Value = serde_json::from_slice(&converted.stdout).unwrap();
    assert_eq!(parsed, value);
    assert!(property_list(&json!({ "key": "a\u{0}b" })).is_err());
}
