use common::AgentFixture;
use common::ProjectFixture;

use crate::common;

use cairn_installation::{config::id, service::Service};
use serde_json::{Value, json};
use tempfile::TempDir;

#[tokio::test]
async fn creation_replays_survive_restart_without_overwriting_later_edits() {
    let root = TempDir::new().unwrap();
    let config = common::config(root.path());
    let service = Service::new(config.clone()).await.unwrap();
    for kind in ["agents", "projects"] {
        let creation_id = id();
        let request = match kind {
            "agents" => json!({ "name": "Agent", "creationId": creation_id }),
            _ => json!({ "name": "Project", "path": root.path(), "creationId": creation_id }),
        };
        let (first, concurrent) = tokio::join!(
            save(&service, kind, request.clone(), None),
            save(&service, kind, request.clone(), None),
        );
        assert_eq!(first, concurrent);
        assert_eq!(first["id"], creation_id);
        assert!(first.get("creationId").is_none());
        let mut edited = request.clone();
        edited["name"] = "Updated after creation".into();
        let edited = save(&service, kind, edited, Some(&creation_id)).await;
        let restarted = Service::new(config.clone()).await.unwrap();
        let replay = save(&restarted, kind, request, None).await;
        assert_eq!(replay, edited, "{kind} replay must preserve later edits");
        assert_eq!(replay["createdAt"], first["createdAt"]);
        let records = if kind == "projects" {
            restarted
                .store
                .projects()
                .await
                .unwrap()
                .into_iter()
                .map(|project| serde_json::to_value(project).unwrap())
                .collect::<Vec<_>>()
        } else {
            restarted.store.agent_snapshots().await.unwrap()
        };
        assert_eq!(
            records
                .iter()
                .filter(|record| record["id"] == creation_id)
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn creation_identity_is_validated_and_cannot_replace_an_update_identity() {
    let root = TempDir::new().unwrap();
    let service = Service::new(common::config(root.path())).await.unwrap();
    for invalid in [
        json!("not-an-id"),
        json!(1),
        Value::Null,
        json!("00000000-0000-0000-0000-000000000000"),
    ] {
        assert!(
            service
                .agent_fixture(json!({ "name": "Agent", "creationId": invalid }), None)
                .await
                .is_err()
        );
        assert!(
            service
                .project_fixture(
                    json!({ "name": "Project", "path": root.path(), "creationId": invalid }),
                    None
                )
                .await
                .is_err()
        );
    }
    let original = service
        .agent_fixture(json!({ "name": "Original" }), None)
        .await
        .unwrap();
    let original_id = original["id"].as_str().unwrap();
    let path = format!("/api/agents/{original_id}");
    let update = common::agent_fixture::agent_command(
        &service,
        json!({ "name": "Updated" }),
        Some(original_id),
    )
    .await
    .unwrap();

    let replacement_id = id();
    let mut invalid = update.clone();
    invalid["creationId"] = json!(replacement_id);
    let error = common::owner_api_route(&service, "PUT", &path, invalid)
        .await
        .unwrap_err();
    assert_eq!(error.status, 400);
    assert!(error.message.contains("creationId"), "{}", error.message);
    assert_eq!(service.agent_snapshot(original_id).await.unwrap(), original);

    let updated = common::owner_api_route(&service, "PUT", &path, update)
        .await
        .unwrap();
    assert_eq!(updated["id"], original["id"]);
    assert_eq!(updated["name"], "Updated");
    assert!(
        service
            .store
            .agent_snapshot(&replacement_id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn creation_identity_cannot_overwrite_another_resource_kind() {
    let root = TempDir::new().unwrap();
    let service = Service::new(common::config(root.path())).await.unwrap();
    let creation_id = id();
    let original = service
        .agent_fixture(json!({ "name": "Agent", "creationId": creation_id }), None)
        .await
        .unwrap();
    assert!(
        service
            .project_fixture(
                json!({ "name": "Project", "path": root.path(), "creationId": creation_id }),
                None
            )
            .await
            .is_err()
    );
    assert_eq!(
        service.agent_snapshot(&creation_id).await.unwrap(),
        original
    );
    assert!(service.store.projects().await.unwrap().is_empty());
}

async fn save(
    service: &std::sync::Arc<Service>,
    kind: &str,
    input: Value,
    existing: Option<&str>,
) -> Value {
    match kind {
        "agents" => service.agent_fixture(input, existing).await,
        _ => service.project_fixture(input, existing).await,
    }
    .unwrap()
}

/// Local SQLite reference: legacy POST identities versus replayable identities.
/// Connection-cold reads keep the host filesystem cache warm; this is not S3 or
/// production network latency. Run alone with --ignored --nocapture.
#[tokio::test]
#[ignore]
async fn measure_creation_retries() {
    use cairn_installation::store::Store;
    use std::time::Instant;

    for replayable in [false, true] {
        let root = TempDir::new().unwrap();
        let config = common::config(root.path());
        let service = Service::new(config.clone()).await.unwrap();
        let cpu_start = cpu_micros();
        let mut writes = Vec::new();
        let mut retries = Vec::new();
        let mut ids = Vec::new();
        for _ in 0..100 {
            let mut request = json!({
                "name": "Measured agent",
            });
            if replayable {
                request["creationId"] = id().into();
            }
            let start = Instant::now();
            let saved = service.agent_fixture(request.clone(), None).await.unwrap();
            writes.push(start.elapsed().as_micros());
            ids.push(saved["id"].as_str().unwrap().to_owned());
            let start = Instant::now();
            service.agent_fixture(request, None).await.unwrap();
            retries.push(start.elapsed().as_micros());
        }
        let mut cold = Vec::new();
        for id in ids.iter().take(20) {
            let store = Store::open(&config.data_dir).unwrap();
            let start = Instant::now();
            store.agent_snapshot(id).await.unwrap().unwrap();
            cold.push(start.elapsed().as_micros());
        }
        let mut warm = Vec::new();
        for id in ids.iter().cycle().take(200) {
            let start = Instant::now();
            service.store.agent_snapshot(id).await.unwrap().unwrap();
            warm.push(start.elapsed().as_micros());
        }
        let records = service.store.agent_snapshots().await.unwrap();
        let bytes: usize = records.iter().map(|record| record.to_string().len()).sum();
        println!(
            "{} records={} encoded_record_bytes={} cpu_us={} write_us={} retry_us={} connection_cold_read_us={} warm_read_us={}",
            if replayable {
                "stable_identity"
            } else {
                "legacy_identity"
            },
            records.len(),
            bytes,
            cpu_micros() - cpu_start,
            percentiles(writes),
            percentiles(retries),
            percentiles(cold),
            percentiles(warm)
        );
    }
}

fn percentiles(mut samples: Vec<u128>) -> String {
    samples.sort_unstable();
    format!(
        "p50:{},p95:{}",
        samples[samples.len() / 2],
        samples[samples.len() * 95 / 100]
    )
}

fn cpu_micros() -> i64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes the provided rusage on success.
    assert_eq!(
        unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) },
        0
    );
    let usage = unsafe { usage.assume_init() };
    usage.ru_utime.tv_sec * 1_000_000
        + usage.ru_utime.tv_usec
        + usage.ru_stime.tv_sec * 1_000_000
        + usage.ru_stime.tv_usec
}
