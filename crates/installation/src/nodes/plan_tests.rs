//! Archive deferral between a node and its manager, over the production routes.
use super::plan_measurements::{Attempt, Fixture, Project};
use crate::{store::Db, validation::text};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

/// A conversation that kept its tree while the branch moved on.
async fn superseded(fixture: &Fixture, extra: Value) -> (Project, Attempt) {
    let project = fixture.project(3);
    let attempt = fixture.attempt(&project, extra).await;
    fixture.advance(&project);
    let newer = fixture.attempt(&project, json!({})).await;
    assert_ne!(attempt.revision, newer.revision);
    (project, attempt)
}

/// Published archives with their contents' identity.
fn cache(fixture: &Fixture) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files: Vec<_> = std::fs::read_dir(fixture.cache())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|path| (path.clone(), std::fs::read(path).unwrap()))
        .collect();
    files.sort();
    files
}

async fn json_body(response: reqwest::Response) -> Value {
    assert!(response.status().is_success(), "{}", response.status());
    response.json().await.unwrap()
}

async fn received(response: reqwest::Response) -> tempfile::TempDir {
    assert!(response.status().is_success(), "{}", response.status());
    let bytes = response.bytes().await.unwrap();
    let target = tempfile::tempdir().unwrap();
    super::files::receive(&mut bytes.as_ref(), target.path(), 1 << 20)
        .await
        .unwrap();
    target
}

async fn manager_report(exchange: impl AsyncFn()) -> Value {
    report("node_plan_manager", exchange).await
}

/// The report that `operation` leaves of the plan request `exchange` makes. The
/// shared reporting queue may drop one while other tests use it.
async fn report(operation: &str, exchange: impl AsyncFn()) -> Value {
    let log = tempfile::NamedTempFile::new().unwrap();
    let subscriber = tracing_subscriber::fmt()
        .json()
        .with_writer(std::sync::Arc::new(log.reopen().unwrap()))
        .finish();
    let _subscriber = tracing::subscriber::set_default(subscriber);
    for _ in 0..20 {
        exchange().await;
        for _ in 0..20 {
            crate::performance::flush(Duration::from_secs(5));
            let output = std::fs::read_to_string(log.path()).unwrap();
            let report = output.lines().find(|line| line.contains(operation));
            if let Some(report) = report {
                return serde_json::from_str(report).unwrap();
            }
            // The server learns of an abandoned request a little later.
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    panic!("no report was delivered");
}

const RETAINED: &str = r#"{"kind":"initial","workspace":false,"projectsRetained":true}"#;

fn retained() -> Value {
    serde_json::from_str(RETAINED).unwrap()
}

#[tokio::test]
async fn a_node_that_kept_the_disk_starts_without_an_archive_or_project_files() {
    let fixture = Fixture::new().await;
    // Admission required archives when it placed this attempt.
    let extra = json!({ "requiresProjectArchives": true });
    let (project, attempt) = superseded(&fixture, extra).await;
    let home = fixture
        .service
        .config
        .data_dir
        .join("runs")
        .join(&attempt.run)
        .join("home");
    std::fs::write(home.join("fresh-configuration"), "current").unwrap();
    let before = cache(&fixture);

    let response = fixture
        .post(&attempt.id, "plan", json!({ "deferArchives": true }))
        .await;
    let manager_ms = response.headers()["x-cairn-plan-manager-ms"].clone();
    manager_ms.to_str().unwrap().parse::<u64>().unwrap();
    let descriptor = json_body(response).await;
    assert_eq!(descriptor["archivesDeferred"], true);
    assert!(descriptor.get("projectArchives").is_none());
    assert_eq!(descriptor["plan"]["id"], attempt.id);

    // The branch may also move after archives were offered with the plan.
    let mut offered = retained();
    offered["projectArchives"] = true.into();
    received(fixture.post(&attempt.id, "seed", offered).await).await;
    assert!(cache(&fixture) == before, "the seed packed the project");

    let seed = received(fixture.post(&attempt.id, "seed", retained()).await).await;
    assert_eq!(
        std::fs::read(seed.path().join("home/fresh-configuration")).unwrap(),
        b"current"
    );
    let generation = attempt.project_root.file_name().unwrap();
    assert!(!seed.path().join(generation).exists());
    assert!(
        cache(&fixture) == before,
        "resuming replaced a published archive"
    );

    // A node that lost the disk still gets the exact revision it needs.
    let complete = json_body(fixture.post(&attempt.id, "plan", json!({})).await).await;
    assert!(complete.get("archivesDeferred").is_none());
    let archive = &complete["projectArchives"][0];
    assert_eq!(archive["revision"], attempt.revision);
    let selection = json!({ "projectId": project.value["id"], "hash": archive["hash"] });
    let served = fixture.post(&attempt.id, "archive", selection).await;
    let bytes = served.bytes().await.unwrap();
    assert_eq!(blake3::hash(&bytes).to_hex().as_str(), archive["hash"]);
}

#[tokio::test]
async fn a_pinned_project_is_offered_at_once_and_stays_pinned_for_a_retained_disk() {
    let fixture = Fixture::new().await;
    let project = fixture.project(3);
    fixture.attempt(&project, json!({})).await;
    let attempt = fixture.attempt(&project, json!({})).await;
    let tree = attempt.project_root.join(text(&project.value, "id"));
    assert!(!tree.exists());

    let request = json!({ "deferArchives": true });
    let descriptor = json_body(fixture.post(&attempt.id, "plan", request).await).await;
    assert!(descriptor.get("archivesDeferred").is_none());
    assert_eq!(
        descriptor["projectArchives"][0]["revision"],
        attempt.revision
    );
    received(fixture.post(&attempt.id, "seed", retained()).await).await;
    assert!(!tree.exists(), "the project was expanded for nothing");

    // Without the claim, the same selection must bring the project files.
    let selection = json!({ "kind": "initial", "workspace": false });
    received(fixture.post(&attempt.id, "seed", selection).await).await;
    assert!(tree.exists());
}

#[tokio::test]
async fn only_a_native_plan_can_claim_retained_projects() {
    let fixture = Fixture::new().await;
    let project = fixture.project(3);
    let extra = json!({ "backend": "firecracker", "resumeWorkspace": false });
    let attempt = fixture.attempt(&project, extra).await;

    let seed = received(fixture.post(&attempt.id, "seed", retained()).await).await;
    let generation = attempt.project_root.file_name().unwrap();
    let tree = seed
        .path()
        .join(generation)
        .join(text(&project.value, "id"));
    assert!(tree.join("package-0/part-0/file-0").exists());
}

#[tokio::test]
async fn an_abandoned_build_is_reported_as_pending_with_the_step_it_waited_for() {
    let fixture = Fixture::new().await;
    let (_project, attempt) = superseded(&fixture, json!({})).await;
    let packing = crate::project_archives::lock().lock().await;
    let mut report = Value::Null;
    // The test holds the lock throughout. A slow host only needs more time to reach it.
    for patience in [3, 10, 30] {
        report = manager_report(async || {
            let request = fixture.post(&attempt.id, "plan", json!({}));
            let waited = tokio::time::timeout(Duration::from_secs(patience), request).await;
            assert!(waited.is_err(), "the archive was offered without its lock");
        })
        .await;
        if report["fields"]["phase"] == "archive_queue" {
            break;
        }
    }
    drop(packing);

    let report = &report["fields"];
    assert_eq!(report["phase"], "archive_queue");
    assert_eq!(report["outcome"], "abandoned");
    assert_eq!(report["archives"], "pending");
}

#[tokio::test]
async fn a_node_reports_the_manager_time_and_status_of_its_plan_requests() {
    let fixture = Fixture::new().await;
    let (_project, attempt) = superseded(&fixture, json!({})).await;
    let session = |token: &str| super::executor::Session {
        client: fixture.client.clone(),
        master: fixture.master.clone(),
        token: token.into(),
        attempt: attempt.id.clone(),
    };

    let accepted = session(&fixture.token);
    let node = report("node_plan_request", async || {
        let plan = accepted.plan(true).await.unwrap();
        assert_eq!(plan["archivesDeferred"], true);
    })
    .await;
    let node = &node["fields"];
    assert_eq!(node["attempt_id"], attempt.id.as_str());
    assert_eq!(
        (&node["outcome"], &node["phase"]),
        (&json!("received"), &json!("decode"))
    );
    assert_eq!(
        (&node["status"], &node["defer_archives"]),
        (&json!(200), &json!(true))
    );
    assert!(node["received_bytes"].as_u64().unwrap() > 0);
    assert!(node["manager_ms"].is_u64() && node["outside_manager_ms"].is_u64());

    // The manager times nothing for a caller it does not know.
    let refused = session(&crate::auth::token());
    let node = report("node_plan_request", async || {
        assert!(refused.plan(true).await.is_err());
    })
    .await;
    let node = &node["fields"];
    assert_eq!(
        (&node["outcome"], &node["status"]),
        (&json!("failed"), &json!(401))
    );
    assert!(node.get("manager_ms").is_none());
}

#[tokio::test]
async fn deferral_keeps_every_authorization_check() {
    let fixture = Fixture::new().await;
    let (_project, attempt) = superseded(&fixture, json!({})).await;
    let requests = [
        ("plan", json!({ "deferArchives": true })),
        ("plan", json!({})),
        ("seed", retained()),
    ];

    let other = crate::auth::token();
    for (operation, body) in &requests {
        let path = format!("internal/node-workspace/{}/{operation}", attempt.id);
        let response = fixture
            .client
            .post(fixture.master.join(&path).unwrap())
            .bearer_auth(&other)
            .json(body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401);
        assert!(!response.headers().contains_key("x-cairn-plan-manager-ms"));
    }

    let id = attempt.id.clone();
    let release = move |released: bool| {
        let id = id.clone();
        move |db: &mut Db<'_>| {
            let mut record = db.attempt(&id)?.unwrap();
            record.released = released;
            db.save_attempt(&record)
        }
    };
    let store = &fixture.service.store;
    store.transaction(release(true)).await.unwrap();
    for (operation, body) in &requests {
        let response = fixture.post(&attempt.id, operation, body.clone()).await;
        assert_eq!(response.status(), 403);
        // A refusal can be slow too.
        let timed = response.headers().contains_key("x-cairn-plan-manager-ms");
        assert_eq!(timed, *operation == "plan");
    }
    store.transaction(release(false)).await.unwrap();

    // Access withdrawn between the deferred and the complete answer.
    let (operation, body) = &requests[0];
    let first = fixture.post(&attempt.id, operation, body.clone()).await;
    assert!(first.status().is_success());
    store.transaction(release(true)).await.unwrap();
    for (operation, body) in &requests[1..] {
        let response = fixture.post(&attempt.id, operation, body.clone()).await;
        assert_eq!(response.status(), 403);
    }
}

#[tokio::test]
async fn a_served_plan_reports_each_of_its_steps_without_its_contents() {
    let fixture = Fixture::new().await;
    let (project, attempt) = superseded(&fixture, json!({})).await;
    let report = manager_report(async || {
        let request = json!({ "deferArchives": true });
        json_body(fixture.post(&attempt.id, "plan", request).await).await;
    })
    .await;

    let fields = &report["fields"];
    assert_eq!(fields["attempt_id"], attempt.id);
    assert_eq!(fields["outcome"], "served");
    assert_eq!(fields["archives"], "deferred");
    let completed = fields["completed_phases"].as_str().unwrap();
    for phase in [
        "request_body",
        "authentication",
        "runner_plan",
        "authorization",
        "credential_files",
        "archive_lookup",
    ] {
        assert!(completed.contains(phase), "{completed}");
    }
    for content in [
        text(&project.value, "id"),
        &attempt.run,
        &fixture.token,
        &fixture.node,
        fixture.root.path().to_str().unwrap(),
    ] {
        assert!(!report.to_string().contains(content));
    }
}
