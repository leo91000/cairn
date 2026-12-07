use cairn_protocol::{
    NotificationEvent, NotificationKind, NotificationMember, NotificationRecipients,
};
use serde_json::json;

#[test]
fn recipient_evidence_requires_both_the_account_and_its_membership() {
    let recipients = NotificationRecipients {
        members: vec![NotificationMember {
            account_id: "member".into(),
            access_id: "membership".into(),
        }],
    };
    let encoded = serde_json::to_value(recipients).unwrap();
    let decoded: NotificationRecipients = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.members[0].access_id, "membership");
    for missing in [
        json!({}),
        json!({ "members": ["member"] }),
        json!({ "members": [{ "account_id": "member" }] }),
    ] {
        assert!(serde_json::from_value::<NotificationRecipients>(missing).is_err());
    }
}

#[test]
fn notification_event_round_trips_question_audience() {
    let event = NotificationEvent {
        id: "question".into(),
        chat_id: "chat".into(),
        kind: NotificationKind::Question {
            question_id: "question".into(),
            question_recipients: vec![NotificationMember {
                account_id: "member".into(),
                access_id: "membership".into(),
            }],
        },
        members: None,
    };
    let encoded = serde_json::to_value(&event).unwrap();
    assert_eq!(
        encoded["questionRecipients"][0],
        json!({ "account_id": "member", "access_id": "membership" })
    );
    let decoded: NotificationEvent = serde_json::from_value(encoded.clone()).unwrap();
    let NotificationKind::Question {
        question_recipients: audience,
        ..
    } = decoded.kind
    else {
        panic!("expected a question notification");
    };
    let mut missing = encoded;
    missing
        .as_object_mut()
        .unwrap()
        .remove("questionRecipients");
    assert!(serde_json::from_value::<NotificationEvent>(missing).is_err());
    assert_eq!(audience.len(), 1);
    assert_eq!(audience[0].account_id, "member");
    assert_eq!(audience[0].access_id, "membership");
}
