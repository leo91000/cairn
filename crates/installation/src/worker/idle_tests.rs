use super::*;
use std::{collections::BTreeSet, env::VarError, sync::Arc};

#[test]
fn the_window_is_bounded_and_can_be_disabled() {
    let parse = |value: &str| window(Ok(value.to_owned()));
    assert_eq!(
        window(Err(VarError::NotPresent)).unwrap(),
        Duration::from_secs(120)
    );
    assert_eq!(parse("0").unwrap(), Duration::ZERO);
    assert_eq!(parse("300").unwrap(), Duration::from_secs(300));
    for value in ["301", "-1", "", "2m"] {
        assert!(parse(value).is_err(), "{value}");
    }
    assert!(Worker::default().idle_window().is_zero());
}

#[test]
fn only_per_turn_choices_keep_the_same_identity() {
    let run = json!({
        "snapshot": {
            "task": { "prompt": "First" },
            "agent": {
                "id": "agent", "model": "one", "instructions": "Work",
                "access": { "sandbox": "workspace-write", "nodes": ["node"] },
            },
            "projects": [{ "id": "project" }],
        },
        "nativePrincipals": ["person"],
        "status": "succeeded",
    });
    let same = |change: &dyn Fn(&mut Value)| {
        let mut next = run.clone();
        change(&mut next);
        identity(&run) == identity(&next)
    };
    // Written out here, so a field added to either list needs its own review.
    let per_turn = [
        "model",
        "reasoning",
        "speed",
        "name",
        "description",
        "avatar",
        "revision",
        "codingAgentDefaults",
    ];
    assert_eq!(
        BTreeSet::from(per_turn),
        BTreeSet::from(PER_TURN_AGENT_FIELDS)
    );
    for field in per_turn {
        assert!(same(&|run| run["snapshot"]["agent"][field] = "x".into()));
    }
    assert!(same(&|run| run["status"] = "queued".into()));
    assert!(same(
        &|run| run["snapshot"]["task"]["prompt"] = "Next".into()
    ));
    let execution = [
        "nativePrincipals",
        "nativeAuthorityNodes",
        "nativeParentChatId",
        "nativeParentAccess",
        "nativePluginGrants",
        "nativeProvenanceUnknown",
        "nativeModeInterruption",
        "pinnedNodeId",
        "preferredNodeId",
        "targetNodeId",
        "requiredTags",
        "environmentAdmissionRevision",
        "environmentExpired",
    ];
    assert_eq!(BTreeSet::from(execution), BTreeSet::from(EXECUTION_FIELDS));
    for field in execution {
        assert!(!same(&|run| run[field] = "x".into()), "{field}");
    }
    assert!(!same(
        &|run| run["snapshot"]["agent"]["access"]["sandbox"] = "read-only".into()
    ));
    assert!(!same(
        &|run| run["snapshot"]["agent"]["futureField"] = true.into()
    ));
    assert!(!same(&|run| run["snapshot"]["projects"] = json!([])));
}

#[tokio::test]
async fn closing_an_idle_environment_does_not_wait_for_the_next_owner_of_its_run() {
    let worker = Arc::new(Worker::default());
    let next = Arc::new(Hold::default());
    let (started, hold) = (worker.clone(), next.clone());
    worker
        .hold_idle_fixture("run", "node", async move {
            // The scheduler starts the queued message before anyone looks again.
            tokio::spawn(async move {
                let mut active = started.active.lock().await;
                while active.contains_key("run") {
                    drop(active);
                    tokio::task::yield_now().await;
                    active = started.active.lock().await;
                }
                active.insert("run".into(), CancellationToken::new());
                started.held.lock().await.insert("run".into(), hold);
            });
            tokio::task::yield_now().await;
        })
        .await;
    tokio::time::timeout(RELEASE_TIMEOUT / 3, worker.release_idle("run"))
        .await
        .expect("the wait continued with the next owner");
    assert!(worker.active.lock().await.contains_key("run"));
    assert!(!next.release.is_cancelled());
    assert!(worker.leaving.lock().await.is_empty());
}
