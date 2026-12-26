use super::*;
use crate::config::id;

fn controller(root: &Path, confirmed: Mode) -> Controller {
    let request = json!({
        "mode": confirmed,
        "generation": (confirmed == Mode::Administrator).then(id),
    });
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();
    Controller {
        data: root.join("data"),
        state,
        budget: Arc::new(Mutex::new(Budget {
            slots: 1,
            limits: serde_json::from_value(json!({
                "cpu": 2, "memoryMiB": 4096, "diskMiB": 32768,
            }))
            .unwrap(),
        })),
        active: Arc::default(),
        environments: Arc::default(),
        stop: CancellationToken::new(),
        leases: Arc::default(),
        admission: Arc::default(),
        starting: Arc::default(),
        storage_policy: crate::storage::policy::Control::default(),
        mode: Arc::new(Mutex::new(offered(mode::request(request).unwrap()))),
        logs: Arc::default(),
        changed: Arc::default(),
        usage: Arc::default(),
    }
}

#[tokio::test]
async fn protected_mode_is_reported_as_failed_and_administrator_as_applied() {
    let root = tempfile::tempdir().unwrap();
    let protected = json!(*controller(root.path(), Mode::Protected).mode.lock().await);
    assert_eq!(protected["status"], "failed");
    assert_eq!(protected["error"], ADMINISTRATOR_ONLY);
    let administrator = json!(
        *controller(root.path(), Mode::Administrator)
            .mode
            .lock()
            .await
    );
    assert_eq!(administrator["status"], "applied");
    assert_eq!(administrator["mode"], "administrator");
}

#[tokio::test]
async fn an_attempt_needs_a_current_lease_and_never_starts_twice() {
    let root = tempfile::tempdir().unwrap();
    let controller = controller(root.path(), Mode::Administrator);
    let attempt = id();
    let error = controller.start(&attempt).await.unwrap_err();
    assert_eq!(
        error.code.as_deref(),
        Some(crate::runner::START_LEASE_EXPIRED)
    );

    std::fs::write(controller.file(&attempt, "exit"), "0").unwrap();
    let error = controller.start(&attempt).await.unwrap_err();
    assert_eq!(error.message, "Attempt has already stopped.");
    assert!(controller.active.lock().await.is_empty());
}

#[tokio::test]
async fn a_restart_reports_interrupted_attempts_and_keeps_their_saved_result() {
    let root = tempfile::tempdir().unwrap();
    let (interrupted, finished) = (id(), id());
    for attempt in [&interrupted, &finished] {
        std::fs::write(root.path().join(format!("{attempt}.active")), id()).unwrap();
    }
    std::fs::write(root.path().join(format!("{finished}.exit")), "0").unwrap();
    recover_attempts(root.path()).await.unwrap();

    let read = |name: &str| std::fs::read_to_string(root.path().join(name)).ok();
    assert_eq!(
        read(&format!("{interrupted}.exit")),
        Some(CONTROLLER_INTERRUPTED.to_string())
    );
    assert_eq!(read(&format!("{finished}.exit")).as_deref(), Some("0"));
    for attempt in [interrupted, finished] {
        assert_eq!(read(&format!("{attempt}.active")), None);
    }
}

#[tokio::test]
async fn the_owner_lock_keeps_one_user_of_a_conversation() {
    let root = tempfile::tempdir().unwrap();
    let controller = controller(root.path(), Mode::Administrator);
    let run = id();
    let owner = controller.own(&run).await.unwrap();
    assert!(controller.own(&run).await.is_err());
    drop(owner);
    controller.own(&run).await.unwrap();
}
