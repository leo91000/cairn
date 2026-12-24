use super::*;
use std::env::VarError;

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
    for field in [
        "model",
        "reasoning",
        "speed",
        "name",
        "description",
        "avatar",
        "revision",
        "codingAgentDefaults",
    ] {
        assert!(same(&|run| run["snapshot"]["agent"][field] = "x".into()));
    }
    assert!(same(&|run| run["status"] = "queued".into()));
    assert!(same(
        &|run| run["snapshot"]["task"]["prompt"] = "Next".into()
    ));
    for field in [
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
    ] {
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
